// Samples where a running program is, from outside: for profiling the player on
// the MiSTer without changing it. Writes the file symbolize.sh reads: one line
// per address, "count address", address 0 for anything outside the program.
// usage: pcsample <pid> <seconds> <output>   (samples the main thread)
// build: arm-linux-gnueabihf-gcc -O2 -static -o pcsample pcsample.c
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ptrace.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <elf.h>

static int by_value(const void *a, const void *b) {
    unsigned long x = *(const unsigned long *)a, y = *(const unsigned long *)b;
    return x < y ? -1 : x > y;
}

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    int pid = atoi(argv[1]);
    char path[64], line[512], exe[256] = "";
    snprintf(path, sizeof path, "/proc/%d/exe", pid);
    if (readlink(path, exe, sizeof exe - 1) < 0) return perror(path), 1;
    unsigned long base = 0, end = 0;
    snprintf(path, sizeof path, "/proc/%d/maps", pid);
    FILE *f = fopen(path, "r");
    while (f && fgets(line, sizeof line, f)) {
        unsigned long a, b;
        if (strstr(line, exe) && sscanf(line, "%lx-%lx", &a, &b) == 2) {
            if (!base) base = a;
            end = b;
        }
    }
    if (f) fclose(f);

    int most = atoi(argv[2]) * 500, n = 0;
    unsigned long *seen = calloc(most, sizeof *seen);
    if (ptrace(PTRACE_SEIZE, pid, 0, 0)) return perror("ptrace"), 1;
    struct timespec from, now;
    clock_gettime(CLOCK_MONOTONIC, &from);
    for (;;) {
        clock_gettime(CLOCK_MONOTONIC, &now);
        if (now.tv_sec - from.tv_sec >= atoi(argv[2]) || n == most) break;
        usleep(2000);
        // Only while it is working, not while it waits for something.
        snprintf(path, sizeof path, "/proc/%d/stat", pid);
        if (!(f = fopen(path, "r"))) break;
        int got = fscanf(f, "%*d %*s %c", line);
        fclose(f);
        if (got != 1 || line[0] != 'R') continue;
        int status;
        if (ptrace(PTRACE_INTERRUPT, pid, 0, 0) || waitpid(pid, &status, __WALL) < 0 || !WIFSTOPPED(status)) break;
        unsigned long regs[18];
        struct iovec v = {regs, sizeof regs};
        if (!ptrace(PTRACE_GETREGSET, pid, (void *)NT_PRSTATUS, &v)) {
            unsigned long pc = regs[15];
            seen[n++] = pc >= base && pc < end ? pc - base : 0;
        }
        int sig = status >> 16 ? 0 : WSTOPSIG(status);
        ptrace(PTRACE_CONT, pid, 0, sig);
    }
    ptrace(PTRACE_INTERRUPT, pid, 0, 0);
    waitpid(pid, 0, __WALL);
    ptrace(PTRACE_DETACH, pid, 0, 0);

    qsort(seen, n, sizeof *seen, by_value);
    f = fopen(argv[3], "w");
    for (int i = 0, j; f && i < n; i = j) {
        for (j = i; j < n && seen[j] == seen[i]; j++) {}
        fprintf(f, "%d %lx\n", j - i, seen[i]);
    }
    if (f) fclose(f);
    printf("%d samples\n", n);
    return 0;
}
