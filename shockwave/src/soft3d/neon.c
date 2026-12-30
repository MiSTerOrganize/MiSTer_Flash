// The triangles of the 3D pictures, written for the Cortex-A9. What counts there (measured on the MiSTer):
// a vector that is stored and loaded again right away costs 15 cycles, most work on a vector 1 or 2. So
// this is cut into small loops that need no more than the registers there are: the depth of a line, then
// for up to 16 dots at a time the places, the texture and the colour. Bytes are multiplied eight at a time.
// Textures have a border of one dot on the right and at the bottom, so the four dots around a place are
// always two pairs. Draws the same as Raster::flat in softgl.rs, the plain way to do this.
#include <arm_neon.h>
#include <stdint.h>

typedef struct {
    const uint32_t *px;
    int32_t stride, w, h;
    uint32_t two; // 8 16: size is a power of two (across, down)
    float tw, th; // the size times 65536
} Level;
typedef struct {
    const Level *lv; // 0: no texture
    int32_t levels;
    uint32_t mode;        // 1 nearest, 2 4 held at the edge
    uint32_t how, amount; // 1 multiply, 2 add, 5 mix; 0..255
    int32_t k;            // where its place is among a corner's values
} Tx;
typedef struct {
    uint32_t *px;
    int32_t *z;
    int32_t w, h; // w: 2048 at most
    float line[2]; // for the choice of the level: across, down
    int32_t cull;
    uint32_t values;             // how many times four values a corner has
    uint32_t test, write, blend; // blend: 0 none, 1 see-through, 2 add
    uint32_t textured, black;
    uint32_t cut, opacity, fog;  // fog: 0 none, 1 even, 2 e, 3 e squared
    uint32_t fc;
    float near, far;
    Tx t[3];
} Draw;
typedef struct {
    float p[4], a[14];
    uint32_t o;
    float s[3];
} Vert;

typedef struct {
    float32x4_t g[4], gx[4], gy[4]; // the values over w at x 0, y 0 and how they change: 1/w, depth, light...
    int32_t easy, lit;
} Tri;
typedef struct { // up to 16 dots
    int32x2_t at[3], step[3];
    const Level *lv[3];
    uint16x4_t l, dl; // light and how solid: 8 bits after the point
    uint16x4_t f, df; // what the fog leaves
} Part;

#define IN static inline __attribute__((always_inline))
#define ALONE static __attribute__((noinline))

IN uint8x8_t m8(uint8x8_t a, uint8x8_t b) { // a * b / 255
    uint16x8_t x = vmull_u8(a, b);
    return vraddhn_u16(x, vrshrq_n_u16(x, 8));
}
IN uint8x8_t mix(uint8x8_t a, uint8x8_t b, uint8x8_t f) { // f of 255 parts b
    uint16x8_t x = vmlal_u8(vmull_u8(b, f), a, vmvn_u8(f));
    return vraddhn_u16(x, vrshrq_n_u16(x, 8));
}
#define RAMP(a, d, k) vshrn_n_u16(vmlaq_lane_u16(vdupq_lane_u16(a, k), at, d, k), 8)
IN float32x2_t over(float32x2_t x) { // 1 / x
    float32x2_t r = vrecpe_f32(x);
    r = vmul_f32(r, vrecps_f32(x, r));
    return vmul_f32(r, vrecps_f32(x, r));
}
IN float32x2_t down(float32x2_t x) { // rounded down
    int32x2_t i = vcvt_s32_f32(x);
    return vcvt_f32_s32(vadd_s32(i, vreinterpret_s32_u32(vclt_f32(x, vcvt_f32_s32(i)))));
}
IN int up(float x) { // rounded up
    int i = (int)x;
    return i + (x > (float)i);
}
static const float PER[17] = {0, 1, 1 / 2.f, 1 / 3.f, 1 / 4.f, 1 / 5.f, 1 / 6.f, 1 / 7.f, 1 / 8.f, 1 / 9.f, 1 / 10.f, 1 / 11.f, 1 / 12.f, 1 / 13.f, 1 / 14.f, 1 / 15.f, 1 / 16.f};
static const int32_t STEP[8] __attribute__((aligned(16))) = {0, 1, 2, 3, 4, 5, 6, 7};

// Which of n dots are in front; those get their depth if save is on. see: a byte for every dot.
ALONE int depth(int32_t *z, int n, int32x2_t zz, uint8_t *see, int test, int save) {
    int32x4_t z0 = vmlaq_lane_s32(vdupq_lane_s32(zz, 0), vld1q_s32(STEP), zz, 1);
    int32x4_t z1 = vaddq_s32(z0, vdupq_lane_s32(vshl_n_s32(zz, 2), 1)), dz = vdupq_lane_s32(vshl_n_s32(zz, 3), 1);
    uint32_t any = 0;
    for (; n > 0; n -= 8, z += 8, see += 8) {
        int32x4_t o0 = vld1q_s32(z), o1 = vld1q_s32(z + 4);
        uint32x4_t v0, v1;
        if (test) v0 = vcleq_s32(z0, o0), v1 = vcleq_s32(z1, o1);
        else v0 = v1 = vdupq_n_u32(~0u);
        if (n < 8) {
            int32x4_t rest = vdupq_n_s32(n);
            v0 = vandq_u32(v0, vcgtq_s32(rest, vld1q_s32(STEP)));
            v1 = vandq_u32(v1, vcgtq_s32(rest, vld1q_s32(STEP + 4)));
        }
        uint8x8_t v = vmovn_u16(vcombine_u16(vmovn_u32(v0), vmovn_u32(v1)));
        vst1_u8(see, v);
        uint32_t s = vget_lane_u32(vreinterpret_u32_u8(vpadd_u8(vshr_n_u8(v, 7), v)), 0);
        if (s) {
            any = 1;
            if (save) {
                vst1q_s32(z, vbslq_s32(v0, z0, o0));
                vst1q_s32(z + 4, vbslq_s32(v1, z1, o1));
            }
        }
        z0 = vaddq_s32(z0, dz);
        z1 = vaddq_s32(z1, dz);
    }
    return any;
}
// The same for textures with holes: the depth after the holes are known. n: 8 or 16.
ALONE void redepth(int32_t *z, int n, int32x2_t zz, const uint8_t *see) {
    int32x4_t z0 = vmlaq_lane_s32(vdupq_lane_s32(zz, 0), vld1q_s32(STEP), zz, 1);
    int32x4_t z1 = vaddq_s32(z0, vdupq_lane_s32(vshl_n_s32(zz, 2), 1)), dz = vdupq_lane_s32(vshl_n_s32(zz, 3), 1);
    for (; n > 0; n -= 8, z += 8, see += 8) {
        int16x8_t v = vmovl_s8(vreinterpret_s8_u8(vld1_u8(see)));
        vst1q_s32(z, vbslq_s32(vreinterpretq_u32_s32(vmovl_s16(vget_low_s16(v))), z0, vld1q_s32(z)));
        vst1q_s32(z + 4, vbslq_s32(vreinterpretq_u32_s32(vmovl_s16(vget_high_s16(v))), z1, vld1q_s32(z + 4)));
        z0 = vaddq_s32(z0, dz);
        z1 = vaddq_s32(z1, dz);
    }
}

IN int32x4_t hold(int32x4_t x, int32_t n, float per, uint32_t clamp, uint32_t two) {
    if (clamp) return vminq_s32(vmaxq_s32(x, vdupq_n_s32(0)), vdupq_n_s32(n - 1));
    if (two) return vandq_s32(x, vdupq_n_s32(n - 1));
    // What is left after dividing by n; the CPU cannot divide, so times 1 / n and put right.
    int32x4_t s = vdupq_n_s32(n);
    x = vmlsq_s32(x, vcvtq_s32_f32(vmulq_n_f32(vcvtq_f32_s32(x), per)), s);
    x = vaddq_s32(x, vandq_s32(vshrq_n_s32(x, 31), s));
    return vsubq_s32(x, vandq_s32(vreinterpretq_s32_u32(vcgeq_s32(x, s)), s));
}
// n (8 or 16) dots of a texture, from the place on. Leaves out eight that nobody sees.
ALONE void sample(const Level *t, uint32_t mode, int32x2_t at0, int32x2_t step, int n, const uint8_t *see, uint8_t *out) {
    int32_t at[16] __attribute__((aligned(16)));
    uint32_t fx[16] __attribute__((aligned(16))), fy[16] __attribute__((aligned(16)));
    mode |= t->two;
    int32x4_t u = vmlaq_lane_s32(vdupq_lane_s32(at0, 0), vld1q_s32(STEP), step, 0);
    int32x4_t v = vmlaq_lane_s32(vdupq_lane_s32(at0, 1), vld1q_s32(STEP), step, 1);
    step = vshl_n_s32(step, 2);
    int32x4_t du = vdupq_lane_s32(step, 0), dv = vdupq_lane_s32(step, 1), sx = vdupq_n_s32(t->stride);
    if ((mode & 30) == 24) {
        int32x4_t mw = vdupq_n_s32(t->w - 1), mh = vdupq_n_s32(t->h - 1);
        for (int i = 0; i < n; i += 4) {
            vst1q_s32(at + i, vmlaq_s32(vandq_s32(vshrq_n_s32(u, 16), mw), vandq_s32(vshrq_n_s32(v, 16), mh), sx));
            // How far on the way to the next dot, of 128: four times the same byte.
            uint32x4_t a = vshrq_n_u32(vreinterpretq_u32_s32(vshlq_n_s32(u, 16)), 25), b = vshrq_n_u32(vreinterpretq_u32_s32(vshlq_n_s32(v, 16)), 25);
            a = vsliq_n_u32(a, a, 8);
            b = vsliq_n_u32(b, b, 8);
            vst1q_u32(fx + i, vsliq_n_u32(a, a, 16));
            vst1q_u32(fy + i, vsliq_n_u32(b, b, 16));
            u = vaddq_s32(u, du);
            v = vaddq_s32(v, dv);
        }
    } else {
        float pw = 1.0f / t->w, ph = 1.0f / t->h;
        for (int i = 0; i < n; i += 4) {
            int32x4_t x = vshrq_n_s32(u, 16), y = vshrq_n_s32(v, 16);
            uint32x4_t a = vshrq_n_u32(vreinterpretq_u32_s32(vshlq_n_s32(u, 16)), 25), b = vshrq_n_u32(vreinterpretq_u32_s32(vshlq_n_s32(v, 16)), 25);
            // Left of or above a held edge: not at all.
            if (mode & 2) a = vbicq_u32(a, vreinterpretq_u32_s32(vshrq_n_s32(x, 31)));
            if (mode & 4) b = vbicq_u32(b, vreinterpretq_u32_s32(vshrq_n_s32(y, 31)));
            a = vsliq_n_u32(a, a, 8);
            b = vsliq_n_u32(b, b, 8);
            vst1q_u32(fx + i, vsliq_n_u32(a, a, 16));
            vst1q_u32(fy + i, vsliq_n_u32(b, b, 16));
            vst1q_s32(at + i, vmlaq_s32(hold(x, t->w, pw, mode & 2, mode & 8), hold(y, t->h, ph, mode & 4, mode & 16), vdupq_n_s32(t->stride)));
            u = vaddq_s32(u, du);
            v = vaddq_s32(v, dv);
        }
    }
    const uint32_t *p = t->px;
    if (mode & 1) {
        for (int i = 0; i < n; i++) ((uint32_t *)out)[i] = p[at[i]];
        return;
    }
    int s = t->stride;
    uint8x8_t full = vdup_n_u8(128);
    for (int i = 0; i < n; i += 2) {
        if (!(i & 7) && !(*(const uint32_t *)(see + i) | *(const uint32_t *)(see + i + 4))) {
            i += 6;
            continue;
        }
        const uint32_t *a = p + at[i], *b = p + at[i + 1];
        uint8x8_t wa = vreinterpret_u8_u32(vld1_dup_u32(fy + i)), wb = vreinterpret_u8_u32(vld1_dup_u32(fy + i + 1));
        uint16x8_t ra = vmull_u8(vreinterpret_u8_u32(vld1_u32(a)), vsub_u8(full, wa));
        uint16x8_t rb = vmull_u8(vreinterpret_u8_u32(vld1_u32(b)), vsub_u8(full, wb));
        ra = vmlal_u8(ra, vreinterpret_u8_u32(vld1_u32(a + s)), wa);
        rb = vmlal_u8(rb, vreinterpret_u8_u32(vld1_u32(b + s)), wb);
        uint32x2x2_t c = vtrn_u32(vreinterpret_u32_u8(vrshrn_n_u16(ra, 7)), vreinterpret_u32_u8(vrshrn_n_u16(rb, 7)));
        uint8x8_t wx = vreinterpret_u8_u32(vld1_u32(fx + i));
        vst1_u8(out + 4 * i, vrshrn_n_u16(vmlal_u8(vmull_u8(vreinterpret_u8_u32(c.val[0]), vsub_u8(full, wx)), vreinterpret_u8_u32(c.val[1]), wx), 7));
    }
}

static float left(const Draw *j, float d) { // what the fog leaves, of 65280
    float f;
    if (j->fog == 1) f = (j->far - d) / (j->far - j->near);
    else {
        float x = (j->fog == 2 ? 4.6051702f : 2.145966f) / j->far * d;
        f = __builtin_expf(j->fog == 2 ? -x : -x * x);
    }
    return (f > 0 ? f < 1 ? f : 1 : f <= 0 ? 0 : 1) * 65280.0f;
}

// Where in a texture the dots from a on are. a: the values there, d: how much they change with every dot,
// gy: how they change downwards (only for the choice of the level). w: 1 / (1/w).
IN void place(const Draw *j, Part *o, int i, float32x2_t a, float32x2_t d, float32x2_t gy, float32x2_t gy0, float32x2_t w) {
    const Tx *t = &j->t[i];
    const Level *l = t->lv;
    if (t->levels > 1) {
        // How many texture dots to the next dot, squared: 0.5 * log2 of it is the level.
        float32x2_t size = vmul_n_f32(vld1_f32(&l->tw), 1 / 65536.0f);
        float32x2_t x = vmul_f32(d, size), y = vmul_f32(vmul_lane_f32(vmls_lane_f32(gy, a, gy0, 0), w, 0), size);
        float32x2_t r = vmul_f32(vpadd_f32(vmul_f32(x, x), vmul_f32(y, y)), vld1_f32(j->line));
        int32_t e = vget_lane_s32(vreinterpret_s32_f32(vpmax_f32(r, r)), 0);
        if (e > 0x40000000) {
            e = ((e >> 23) - 127 + 1) / 2;
            l += e < t->levels - 1 ? e : t->levels - 1;
        }
    }
    o->lv[i] = l;
    float32x2_t s = vld1_f32(&l->tw), whole = down(a);
    if (t->mode & 6) whole = vreinterpret_f32_u32(vbic_u32(vreinterpret_u32_f32(whole), vcreate_u32((t->mode & 2 ? 0xffffffffull : 0) | (t->mode & 4 ? 0xffffffffull << 32 : 0))));
    int32x2_t at = vcvt_s32_f32(vmul_f32(vsub_f32(a, whole), s));
    if (!(t->mode & 1)) at = vsub_s32(at, vdup_n_s32(0x8000));
    o->at[i] = at;
    o->step[i] = vcvt_s32_f32(vmul_f32(d, s));
}
ALONE void places(const Draw *j, const Tri *t, int x, int y, int n, int last, Part *o) {
    // Exact at both ends, straight between. The last end is the last dot: 1/w can turn over past it.
    float fx = x, fy = y;
    float32x4_t x0 = t->gx[0], x1 = t->gx[1];
    float32x4_t a0 = vmlaq_n_f32(vmlaq_n_f32(t->g[0], x0, fx), t->gy[0], fy);
    float32x4_t a1 = vmlaq_n_f32(vmlaq_n_f32(t->g[1], x1, fx), t->gy[1], fy);
    int m = last ? n - 1 : 16;
    float32x2_t w = vdup_n_f32(1), we = w, per = vld1_dup_f32(&PER[m]);
    if (!t->easy) {
        w = over(vzip_f32(vget_low_f32(a0), vget_low_f32(vmlaq_n_f32(a0, x0, m))).val[0]);
        we = vdup_lane_f32(w, 1);
        // d = ((a + m * x) * we - a * w) / m
        float32x4_t e0 = vmulq_lane_f32(vmlaq_n_f32(a0, x0, m), we, 0), e1 = vmulq_lane_f32(vmlaq_n_f32(a1, x1, m), we, 0);
        a0 = vmulq_lane_f32(a0, w, 0);
        a1 = vmulq_lane_f32(a1, w, 0);
        x0 = vmulq_lane_f32(vsubq_f32(e0, a0), per, 0);
        x1 = vmulq_lane_f32(vsubq_f32(e1, a1), per, 0);
    }
    if (t->lit || j->blend) { // the light and how solid it is: values 2 to 5
        float32x4_t a = vextq_f32(a0, a1, 2), e = vmlaq_n_f32(a, vextq_f32(x0, x1, 2), n);
        float32x4_t zero = vdupq_n_f32(0), top = vdupq_n_f32(255.996f);
        a = vminq_f32(vmaxq_f32(a, zero), top);
        e = vminq_f32(vmaxq_f32(e, zero), top);
        o->l = vmovn_u32(vcvtq_n_u32_f32(a, 8));
        o->dl = vmovn_u32(vreinterpretq_u32_s32(vcvtq_n_s32_f32(vmulq_lane_f32(vsubq_f32(e, a), vld1_dup_f32(&PER[n]), 0), 8)));
    }
    float32x2_t gy0 = vget_low_f32(t->gy[0]);
    if (j->t[0].lv) place(j, o, 0, vget_high_f32(a1), vget_high_f32(x1), vget_high_f32(t->gy[1]), gy0, w);
    for (int i = 1; i < 3; i++) {
        int k = j->t[i].k;
        if (!j->t[i].lv) continue;
        if (k == 6) {
            place(j, o, i, vget_high_f32(a1), vget_high_f32(x1), vget_high_f32(t->gy[1]), gy0, w);
        } else {
#define PAIR(v) vld1_f32((const float *)t->v + k)
            float32x2_t a = vmla_n_f32(vmla_n_f32(PAIR(g), PAIR(gx), fx), PAIR(gy), fy), d = PAIR(gx);
            if (!t->easy) {
                float32x2_t e = vmul_lane_f32(vmla_n_f32(a, d, m), we, 0);
                a = vmul_lane_f32(a, w, 0);
                d = vmul_lane_f32(vsub_f32(e, a), per, 0);
            }
            place(j, o, i, a, d, PAIR(gy), gy0, w);
        }
    }
    if (j->fog) {
#define ONE(v) vld1_dup_f32((const float *)&t->v[3])
        float32x2_t a = vmla_n_f32(vmla_n_f32(ONE(g), ONE(gx), fx), ONE(gy), fy), e = vmla_n_f32(a, ONE(gx), n);
        if (!t->easy) {
            float32x2_t b = vmla_n_f32(a, ONE(gx), m);
            a = vmul_lane_f32(a, w, 0);
            e = vmla_n_f32(a, vmul_f32(vsub_f32(vmul_lane_f32(b, we, 0), a), per), n);
        }
        float p = left(j, vget_lane_f32(a, 0)), q = left(j, vget_lane_f32(e, 0));
        o->f = vdup_n_u16((int)p);
        o->df = vdup_n_u16((int)((q - p) * PER[n]));
    }
}

// The colour of n (8 or 16) dots, onto the picture.
ALONE void colour(const Draw *j, const Tri *t, const Part *o, int n, uint8_t *see, uint8_t *px, uint8_t (*tex)[64]) {
    uint16x8_t at = vmovl_u8(vcreate_u8(0x0706050403020100ull));
    for (int i = 0; i < n; i += 8, px += 32, at = vaddq_u16(at, vdupq_n_u16(8))) {
        uint8x8_t v = vld1_u8(see + i), al = vdup_n_u8(255);
        uint32_t seen = *(const uint32_t *)(see + i), seen2 = *(const uint32_t *)(see + i + 4);
        if (!(seen | seen2)) continue;
        uint8x8x4_t c;
        if (o->lv[0]) {
            c = vld4_u8(tex[0] + 4 * i);
            if (j->cut) {
                v = vand_u8(v, vcge_u8(c.val[3], vdup_n_u8(j->cut)));
                vst1_u8(see + i, v);
                seen = 0;
            }
        } else {
            c.val[0] = c.val[1] = c.val[2] = vdup_n_u8(j->black ? 0 : 255);
            c.val[3] = al;
        }
        if (j->blend) al = m8(m8(RAMP(o->l, o->dl, 3), vdup_n_u8(j->opacity)), c.val[3]);
        if (t->lit) {
            uint16x4_t l = o->l, d = o->dl;
            uint8x8_t r = RAMP(l, d, 0), g = RAMP(l, d, 1), b = RAMP(l, d, 2);
            if (o->lv[0]) r = m8(r, c.val[0]), g = m8(g, c.val[1]), b = m8(b, c.val[2]);
            c.val[0] = r;
            c.val[1] = g;
            c.val[2] = b;
        }
        for (int l = 1; l < 3; l++) {
            const Tx *q = &j->t[l];
            if (!q->lv) continue;
            uint8x8x4_t e = vld4_u8(tex[l] + 4 * i);
            uint8x8_t am = vdup_n_u8(q->amount);
            if (q->how == 1) {
                if (q->amount != 255) {
                    e.val[0] = vmvn_u8(m8(vmvn_u8(e.val[0]), am));
                    e.val[1] = vmvn_u8(m8(vmvn_u8(e.val[1]), am));
                    e.val[2] = vmvn_u8(m8(vmvn_u8(e.val[2]), am));
                }
                c.val[0] = m8(c.val[0], e.val[0]);
                c.val[1] = m8(c.val[1], e.val[1]);
                c.val[2] = m8(c.val[2], e.val[2]);
            } else if (q->how == 2) {
                c.val[0] = vqadd_u8(c.val[0], m8(e.val[0], am));
                c.val[1] = vqadd_u8(c.val[1], m8(e.val[1], am));
                c.val[2] = vqadd_u8(c.val[2], m8(e.val[2], am));
            } else {
                c.val[0] = mix(c.val[0], e.val[0], am);
                c.val[1] = mix(c.val[1], e.val[1], am);
                c.val[2] = mix(c.val[2], e.val[2], am);
            }
        }
        if (j->fog) {
            uint8x8_t f = RAMP(o->f, o->df, 0);
            c.val[0] = mix(vdup_n_u8(j->fc), c.val[0], f);
            c.val[1] = mix(vdup_n_u8(j->fc >> 8), c.val[1], f);
            c.val[2] = mix(vdup_n_u8(j->fc >> 16), c.val[2], f);
        }
        if (!j->blend) {
            c.val[3] = al;
            if ((seen & seen2) == ~0u) {
                vst4_u8(px, c);
                continue;
            }
        }
        uint8x8x4_t w = vld4_u8(px);
        if (j->blend == 1) {
            c.val[0] = mix(w.val[0], c.val[0], al);
            c.val[1] = mix(w.val[1], c.val[1], al);
            c.val[2] = mix(w.val[2], c.val[2], al);
            c.val[3] = mix(w.val[3], vdup_n_u8(255), al);
        } else if (j->blend == 2) {
            c.val[0] = vqadd_u8(w.val[0], m8(c.val[0], al));
            c.val[1] = vqadd_u8(w.val[1], m8(c.val[1], al));
            c.val[2] = vqadd_u8(w.val[2], m8(c.val[2], al));
            c.val[3] = vqadd_u8(w.val[3], al);
        }
        w.val[0] = vbsl_u8(v, c.val[0], w.val[0]);
        w.val[1] = vbsl_u8(v, c.val[1], w.val[1]);
        w.val[2] = vbsl_u8(v, c.val[2], w.val[2]);
        w.val[3] = vbsl_u8(v, c.val[3], w.val[3]);
        vst4_u8(px, w);
    }
}

IN float32x4_t value(const Vert *v, int q, float iw) {
    if (q) return vmulq_n_f32(vld1q_f32(v->a + 4 * q - 2), iw);
    float32x2_t first = vset_lane_f32(v->p[2] * v->s[2] * 0.5f + 0.5f, vdup_n_f32(iw), 1);
    return vcombine_f32(first, vmul_n_f32(vld1_f32(v->a), iw));
}

// How many dots were in front (in steps of 16).
int soft3d_triangle(const Draw *j, const Vert *a, const Vert *b, const Vert *c, int easy) {
    float dx1 = b->s[0] - a->s[0], dy1 = b->s[1] - a->s[1], dx2 = c->s[0] - a->s[0], dy2 = c->s[1] - a->s[1];
    float area = dx1 * dy2 - dx2 * dy1;
    if (area == 0 || !__builtin_isfinite(area) || (j->cull > 0 && area > 0) || (j->cull < 0 && area < 0)) return 0;
    const Vert *t = a, *m = b, *e = c, *x;
    if (m->s[1] < t->s[1]) x = t, t = m, m = x;
    if (e->s[1] < m->s[1]) x = m, m = e, e = x;
    if (m->s[1] < t->s[1]) x = t, t = m, m = x;
    int y0 = up(t->s[1] - 0.5f), y1 = up(m->s[1] - 0.5f), y2 = up(e->s[1] - 0.5f);
    if (y0 < 0) y0 = 0;
    if (y2 > j->h) y2 = j->h;
    if (y0 >= y2) return 0;

    Tri tr;
    float ia = 1 / area, ox = 0.5f - a->s[0], oy = 0.5f - a->s[1];
    for (int q = 0; q < (int)j->values; q++) {
        float32x4_t g = value(a, q, easy ? 1 : a->s[2]);
        float32x4_t d1 = vsubq_f32(value(b, q, easy ? 1 : b->s[2]), g), d2 = vsubq_f32(value(c, q, easy ? 1 : c->s[2]), g);
        float32x4_t gx = vmulq_n_f32(vmlsq_n_f32(vmulq_n_f32(d1, dy2), d2, dy1), ia);
        float32x4_t gy = vmulq_n_f32(vmlsq_n_f32(vmulq_n_f32(d2, dx1), d1, dx2), ia);
        tr.gx[q] = gx;
        tr.gy[q] = gy;
        tr.g[q] = vmlaq_n_f32(vmlaq_n_f32(g, gx, ox), gy, oy);
    }
    tr.easy = easy;
    tr.lit = 0;
    if (!j->black)
        for (int k = 0; k < 3; k++) tr.lit |= a->a[k] < 254.99f || b->a[k] < 254.99f || c->a[k] < 254.99f;

    // Both edges of a line: x = edge + slope * y, already moved so that rounding up gives the first dot.
    float along = (e->s[0] - t->s[0]) / (e->s[1] - t->s[1]);
    float s0 = (m->s[0] - t->s[0]) / (m->s[1] - t->s[1]), s1 = (e->s[0] - m->s[0]) / (e->s[1] - m->s[1]);
    int middle_left = m->s[0] < t->s[0] + along * (m->s[1] - t->s[1]); // of the long side
    float32x2_t zg = vdup_lane_f32(vget_low_f32(tr.g[0]), 1), zx = vdup_lane_f32(vget_low_f32(tr.gx[0]), 1), zy = vdup_lane_f32(vget_low_f32(tr.gy[0]), 1);
    int32x2_t dz = vcvt_n_s32_f32(zx, 30);
    int total = j->w * j->h, count = 0, save = j->write && !j->cut;
    uint8_t see[2048 + 16] __attribute__((aligned(16)));
    for (int half = 0; half < 2; half++) {
        int from = half && y1 > y0 ? y1 : y0, to = half || y1 > y2 ? y2 : y1;
        if (from >= to) continue;
        const Vert *k = half ? m : t;
        float s = half ? s1 : s0;
        float32x2_t edge = {t->s[0] + along * (0.5f - t->s[1]) - 0.5f, k->s[0] + s * (0.5f - k->s[1]) - 0.5f}, slope = {along, s};
        if (middle_left) edge = vrev64_f32(edge), slope = vrev64_f32(slope);
        int32x2_t most = vdup_n_s32(j->w), least = vdup_n_s32(0);
        for (int y = from; y < to; y++) {
            float32x2_t fy = vcvt_f32_s32(vdup_n_s32(y));
            float32x2_t at = vmla_f32(edge, slope, fy);
            int32x2_t i = vcvt_s32_f32(at);
            i = vsub_s32(i, vreinterpret_s32_u32(vcgt_f32(at, vcvt_f32_s32(i))));
            i = vmin_s32(vmax_s32(i, least), most);
            int32x2_t zz = vcvt_n_s32_f32(vmla_f32(vmla_f32(zg, zx, vcvt_f32_s32(i)), zy, fy), 30);
            zz = vtrn_s32(zz, dz).val[0];
            int x0 = vget_lane_s32(i, 0), x1 = vget_lane_s32(i, 1), n = x1 - x0;
            if (n <= 0) continue;
            uint32_t *px = j->px + y * j->w + x0;
            int32_t *z = j->z + y * j->w + x0;
            int end = y * j->w + x0 + ((n + 15) & ~15) > total; // no room for whole steps: next to the picture
            if (__builtin_expect(end, 0)) {
                int32_t tz[2048 + 16];
                __builtin_memcpy(tz, z, n * 4);
                int any = depth(tz, n, zz, see, j->test, save);
                __builtin_memcpy(z, tz, n * 4);
                if (!any) continue;
            } else if (!depth(z, n, zz, see, j->test, save)) {
                continue;
            }
            for (int s = 0; s < n; s += 16) {
                int k = n - s < 16 ? n - s : 16, w = k > 8 ? 16 : 8;
                const uint32_t *q = (const uint32_t *)(see + s);
                if (!(q[0] | q[1] | (w == 16 ? q[2] | q[3] : 0))) continue;
                Part o;
                uint8_t tex[3][64] __attribute__((aligned(16)));
                o.lv[0] = 0;
                places(j, &tr, x0 + s, y, k, s + 16 >= n, &o);
                for (int l = 0; l < 3; l++)
                    if (j->t[l].lv) sample(o.lv[l], j->t[l].mode, o.at[l], o.step[l], w, see + s, tex[l]);
                if (__builtin_expect(end, 0)) {
                    uint32_t tp[16];
                    __builtin_memcpy(tp, px + s, k * 4);
                    colour(j, &tr, &o, w, see + s, (uint8_t *)tp, tex);
                    __builtin_memcpy(px + s, tp, k * 4);
                    if (j->write && !save)
                        for (int d = 0; d < k; d++)
                            if (see[s + d]) z[s + d] = vget_lane_s32(zz, 0) + (s + d) * vget_lane_s32(zz, 1);
                } else {
                    colour(j, &tr, &o, w, see + s, (uint8_t *)(px + s), tex);
                    if (j->write && !save) redepth(z + s, w, vset_lane_s32(vget_lane_s32(zz, 0) + s * vget_lane_s32(zz, 1), zz, 0), see + s);
                }
                count += k;
            }
        }
    }
    return count;
}
