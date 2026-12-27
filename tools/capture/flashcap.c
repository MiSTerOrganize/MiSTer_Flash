// flashcap <seconds> <file>: on the MiSTer, save what the Flash core shows and
// plays, read from the same DDR3 memory the FPGA sends to the screen.
//
// File: "FCAP", then records. 'V' u32 when, u32 length, a picture as
// words against the one before: top two bits 0 = leave n pixels, 1 = n pixels
// follow, 2 = n pixels of the one colour that follows.
// 'A' u32 first sample, u32 count, stereo s16 samples.
// Both are placed by the clock, in samples of 1/32,070 s from the start, so a
// moment when the game stood still stands still in the video too.
//
// While the game runs this only copies, at 16 bits a pixel; anything more would
// take the memory the game needs and slow down what is being filmed. The file
// is made afterwards. A minute of a 24-picture movie takes 330 MB of memory; it
// stops early rather than leave the MiSTer less than 64 MB.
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
#ifdef __ARM_NEON
#include <arm_neon.h>
#endif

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

// One picture, as 5-6-5 bits, straight past the cache's reach.
static void copy_picture(uint16_t *to, const uint8_t *from) {
#ifdef __ARM_NEON
    for (int i = 0; i < PIXELS; i += 16, from += 64, to += 16) {
        uint8x16x4_t p = vld4q_u8(from);
        uint16x8_t a = vshll_n_u8(vget_low_u8(p.val[0]), 8), b = vshll_n_u8(vget_high_u8(p.val[0]), 8);
        a = vsriq_n_u16(a, vshll_n_u8(vget_low_u8(p.val[1]), 8), 5);
        b = vsriq_n_u16(b, vshll_n_u8(vget_high_u8(p.val[1]), 8), 5);
        a = vsriq_n_u16(a, vshll_n_u8(vget_low_u8(p.val[2]), 8), 11);
        b = vsriq_n_u16(b, vshll_n_u8(vget_high_u8(p.val[2]), 8), 11);
        vst1q_u16(to, a);
        vst1q_u16(to + 8, b);
    }
#else
    for (int i = 0; i < PIXELS; i++, from += 4)
        to[i] = (from[0] >> 3) << 11 | (from[1] >> 2) << 5 | from[2] >> 3;
#endif
}

static void unpack(uint32_t *to, const uint16_t *from) {
    for (int i = 0; i < PIXELS; i++) {
        uint32_t r = from[i] >> 11, g = from[i] >> 5 & 63, b = from[i] & 31;
        to[i] = (r << 3 | r >> 2) | (g << 2 | g >> 4) << 8 | (b << 3 | b >> 2) << 16;
    }
}

// Memory that can be used, in bytes.
static double available(void) {
    char line[128];
    double kb = 0;
    FILE *f = fopen("/proc/meminfo", "r");
    while (f && fgets(line, sizeof line, f)) if (sscanf(line, "MemAvailable: %lf", &kb) == 1) break;
    if (f) fclose(f);
    return kb * 1024;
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
    double seconds = atof(argv[1]);
    uint32_t samples = (seconds + 1) * 32100, most = seconds * 60 + 60;
    double room = available() - 64e6 - samples * 4.0;
    if (room < most * PIXELS * 2.0) most = room < 0 ? 0 : room / (PIXELS * 2.0);
    uint16_t *kept = mmap(0, (size_t)most * PIXELS * 2, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    uint32_t *sound = malloc(samples * 4), *when = malloc(most * 4);
    if (kept == MAP_FAILED || !sound || !when) return 1;
    memset(sound, 0, samples * 4);
    const volatile uint32_t *ctrl = (void *)m, *read = (void *)(m + 0x48);
    const volatile uint32_t *ring = (void *)(m + 0x10000);
    double start = clock_s(), end = start + seconds;
    uint32_t heard = *read, last = 0, pictures = 0, missed = 0, late = 0, total = 0, gaps = 0;
    while (clock_s() < end && pictures < most) {
        uint32_t played = *read, now_at = (clock_s() - start) * 32070;
        if (played - heard >= 1024) {
            if (played - heard > RING - 1024) { late++; heard = played - 512; }
            // One stretch after another, unless the clock says there was a gap.
            uint32_t n = played - heard, at = now_at > n ? now_at - n : 0;
            if (at > total + 1600) { gaps++; total = at; }
            for (; heard != played && total < samples; heard++) sound[total++] = ring[heard % RING];
            heard = played;
        }
        uint32_t c = *ctrl;
        if (c >> 2 && c != last) {
            // Three buffers: this one stays whole until two more are drawn.
            copy_picture(kept + (size_t)pictures * PIXELS, (const uint8_t *)(m + 0x100000 + (c & 3) * 0x80000));
            if ((*ctrl >> 2) - (c >> 2) >= 2) { missed++; last = 0; continue; }
            if (last) missed += (c >> 2) - (last >> 2) - 1;
            last = c;
            when[pictures++] = now_at;
        }
        usleep(3000);
    }
    double took = seconds - (end - clock_s());
    fwrite("FCAP", 1, 4, f);
    for (uint32_t at = 0; at < total; at += RING) {
        uint32_t n = total - at < RING ? total - at : RING;
        record(f, 'A', at, n, sound + at, n * 4);
    }
    for (uint32_t p = 0; p < pictures; p++) {
        uint16_t *from = kept + (size_t)p * PIXELS;
        unpack(now, from);
        madvise(from, PIXELS * 2 & ~4095, MADV_DONTNEED);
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
        record(f, 'V', when[p], w * 4, out, w * 4);
        memcpy(old, now, sizeof old);
    }
    if (fclose(f)) return 1;
    printf("%u pictures in %.0f s, %u missed, sound: %u read late, %u pauses\n", pictures, took, missed, late, gaps);
    return 0;
}
