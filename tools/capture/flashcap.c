// flashcap <seconds> <file>: on the MiSTer, save what the Flash core shows and
// plays, read from the same DDR3 memory the FPGA sends to the screen.
//
// File: "FCAP", then records. 'V' u32 samples played, u32 length, a picture as
// words against the one before: top two bits 0 = leave n pixels, 1 = n pixels
// follow, 2 = n pixels of the one colour that follows.
// 'A' u32 first sample, u32 count, stereo s16 samples.
// Both are placed by the core's count of samples played, so they stay in step.
#define _GNU_SOURCE
#include <fcntl.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

enum { PIXELS = 512 * 224, RING = 4096 };
static uint32_t now[PIXELS], old[PIXELS], out[PIXELS * 2 + 16];

static double clock_s(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

static void record(FILE *f, char kind, uint32_t at, uint32_t n, const void *data, size_t bytes) {
    fputc(kind, f);
    fwrite(&at, 4, 1, f);
    fwrite(&n, 4, 1, f);
    fwrite(data, 1, bytes, f);
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    cpu_set_t core;
    CPU_ZERO(&core);
    CPU_SET(1, &core);
    sched_setaffinity(0, sizeof core, &core);
    int mem = open("/dev/mem", O_RDONLY | O_SYNC);
    const volatile uint8_t *m = mmap(0, 0x280000, PROT_READ, MAP_SHARED, mem, 0x3A000000);
    FILE *f = fopen(argv[2], "wb");
    if (m == MAP_FAILED || !f) return 1;
    fwrite("FCAP", 1, 4, f);
    const volatile uint32_t *ctrl = (void *)m, *read = (void *)(m + 0x48);
    const volatile uint32_t *ring = (void *)(m + 0x10000);
    double end = clock_s() + atof(argv[1]);
    uint32_t heard = *read, last = 0, pictures = 0, missed = 0, late = 0;
    while (clock_s() < end) {
        uint32_t played = *read;
        if (played - heard >= 512) {
            if (played - heard > RING - 1024) { late++; heard = played - 512; }
            uint32_t n = played - heard, part[RING];
            for (uint32_t i = 0; i < n; i++) part[i] = ring[(heard + i) % RING];
            record(f, 'A', heard, n, part, n * 4);
            heard = played;
        }
        uint32_t c = *ctrl;
        if (c >> 2 && c != last) {
            // Three buffers: this one stays whole until two more are drawn.
            memcpy(now, (const void *)(m + 0x100000 + (c & 3) * 0x80000), sizeof now);
            if ((*ctrl >> 2) - (c >> 2) >= 2) { missed++; last = 0; continue; }
            if (last) missed += (c >> 2) - (last >> 2) - 1;
            last = c;
            uint32_t w = 0, i = 0;
            while (i < PIXELS) {
                uint32_t from = i;
                while (i < PIXELS && now[i] == old[i]) i++;
                if (i - from > 1 || i == PIXELS) { out[w++] = i - from; continue; }
                i = from + 1;
                while (i < PIXELS && now[i] == now[from]) i++;
                if (i - from > 2) { out[w++] = 2u << 30 | (i - from); out[w++] = now[from]; continue; }
                i = from + 1;
                while (i < PIXELS && !(i + 2 < PIXELS && ((now[i] == old[i] && now[i + 1] == old[i + 1])
                        || (now[i] == now[i + 1] && now[i] == now[i + 2])))) i++;
                out[w++] = 1u << 30 | (i - from);
                memcpy(out + w, now + from, (i - from) * 4);
                w += i - from;
            }
            record(f, 'V', played, w * 4, out, w * 4);
            memcpy(old, now, sizeof old);
            pictures++;
        }
        usleep(2000);
    }
    fclose(f);
    printf("%u pictures, %u missed, %u gaps in the sound\n", pictures, missed, late);
    return 0;
}
