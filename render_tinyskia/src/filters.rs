//! Bitmap filters on the CPU.
//!
//! The maths follows Ruffle's GPU filters (render/wgpu/shaders/filter), which
//! were matched against Flash Player, but works on 8-bit premultiplied RGBA
//! with integer arithmetic. Convolution, gradient glow and gradient bevel,
//! which Ruffle's GPU backend does not have, follow Adobe's documentation.
//!
//! Every filter returns a new pixmap of the source region's size.

use ruffle_render::filters::{DisplacementMapFilter, DisplacementMapFilterMode, Filter};
use swf::{
    BevelFilter, BlurFilter, Color, ColorMatrixFilter, ConvolutionFilter, GlowFilter, GradientFilter,
};
use tiny_skia::Pixmap;

/// The part of a pixmap a filter reads. Blurs may sample outside the region
/// (the pixels exist), but never outside the pixmap.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub pixmap: &'a Pixmap,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl<'a> Source<'a> {
    pub fn whole(pixmap: &'a Pixmap) -> Self {
        Self {
            pixmap,
            x: 0,
            y: 0,
            width: pixmap.width(),
            height: pixmap.height(),
        }
    }

    /// Region clamped to the pixmap; None when nothing is left.
    pub fn region(pixmap: &'a Pixmap, x: u32, y: u32, width: u32, height: u32) -> Option<Self> {
        let width = width.min(pixmap.width().checked_sub(x)?);
        let height = height.min(pixmap.height().checked_sub(y)?);
        (width > 0 && height > 0).then_some(Self {
            pixmap,
            x,
            y,
            width,
            height,
        })
    }

    fn row(&self, y: usize) -> &'a [u8] {
        let stride = self.pixmap.width() as usize * 4;
        let start = (self.y as usize + y) * stride + self.x as usize * 4;
        &self.pixmap.data()[start..start + self.width as usize * 4]
    }

    fn copy(&self) -> Pixmap {
        let mut out = self.empty();
        let stride = self.width as usize * 4;
        for (y, row) in out.data_mut().chunks_exact_mut(stride).enumerate() {
            row.copy_from_slice(self.row(y));
        }
        out
    }

    fn empty(&self) -> Pixmap {
        Pixmap::new(self.width, self.height).expect("filter region is non-empty")
    }
}

/// Every filter: shader filters run in `pixel_bender`, the rest in `apply`.
pub fn is_supported(_filter: &Filter) -> bool {
    true
}

/// Apply `filter`. `map` is the displacement map bitmap, when there is one.
pub fn apply(source: Source<'_>, filter: &Filter, map: Option<&Pixmap>) -> Pixmap {
    match filter {
        Filter::BlurFilter(f) => blur(source, f).unwrap_or_else(|| source.copy()),
        Filter::GlowFilter(f) => glow(source, f, (0.0, 0.0)),
        Filter::DropShadowFilter(f) => {
            let (sin, cos) = f.angle.to_f32().sin_cos();
            let distance = f.distance.to_f32();
            glow(source, &f.inner_glow_filter(), (-cos * distance, -sin * distance))
        }
        Filter::BevelFilter(f) => bevel(source, f),
        Filter::ColorMatrixFilter(f) => color_matrix(source, f),
        Filter::ConvolutionFilter(f) => convolution(source, f),
        Filter::DisplacementMapFilter(f) => match map {
            Some(map) => displacement(source, f, map),
            None => source.copy(),
        },
        Filter::GradientGlowFilter(f) => gradient(source, f, false),
        Filter::GradientBevelFilter(f) => gradient(source, f, true),
        Filter::ShaderFilter(_) => source.copy(),
    }
}

// ---------------------------------------------------------------------------
// Blur
// ---------------------------------------------------------------------------

/// One axis of a box blur `full_size` pixels wide: `m2 + 1` whole pixels in the
/// middle and one partial pixel of weight `edge`/255 at each end.
struct Kernel {
    m: usize,
    edge: u32,
    /// 2^32 / (full_size * 255), rounded up so a flat area keeps its value.
    recip: u64,
}

impl Kernel {
    fn new(blur: f32) -> Option<Self> {
        let full_size = blur.min(255.0);
        if full_size <= 1.0 {
            return None;
        }
        let radius = (full_size - 1.0) / 2.0;
        let m = radius.ceil() - 1.0;
        let edge = ((radius - m) * 255.0).floor();
        Some(Self {
            m: m as usize,
            edge: edge as u32,
            recip: ((1u64 << 32) as f64 / (f64::from(full_size) * 255.0)).ceil() as u64,
        })
    }

    #[inline(always)]
    fn finish(&self, middle: u32, ends: u32) -> u8 {
        let sum = middle * 255 + ends * self.edge;
        ((u64::from(sum) * self.recip) >> 32).min(255) as u8
    }
}

/// None when the filter does nothing (as in Ruffle, a width of 1 or less is a no-op).
fn blur(source: Source<'_>, filter: &BlurFilter) -> Option<Pixmap> {
    let kx = Kernel::new(filter.blur_x.to_f32());
    let ky = Kernel::new(filter.blur_y.to_f32());
    if filter.num_passes() == 0 || (kx.is_none() && ky.is_none()) {
        return None;
    }
    let mut current: Option<Pixmap> = None;
    for _ in 0..filter.num_passes() {
        if let Some(k) = &kx {
            let next = blur_x(current.as_ref().map_or(source, Source::whole), k);
            current = Some(next);
        }
        if let Some(k) = &ky {
            let next = blur_y(current.as_ref().map_or(source, Source::whole), k);
            current = Some(next);
        }
    }
    current
}

fn blur_x(src: Source<'_>, k: &Kernel) -> Pixmap {
    let mut out = src.empty();
    let full_w = src.pixmap.width() as usize;
    let last = full_w - 1;
    let stride = full_w * 4;
    let m = k.m as isize;
    let clamp = |x: isize| x.clamp(0, last as isize) as usize * 4;
    let out_stride = src.width as usize * 4;
    for (y, dst) in out.data_mut().chunks_exact_mut(out_stride).enumerate() {
        let start = (src.y as usize + y) * stride;
        let row = &src.pixmap.data()[start..start + stride];
        // Fast path: most rows of a glow or shadow are fully transparent.
        if row.iter().all(|&b| b == 0) {
            continue;
        }
        let x0 = src.x as isize;
        let mut sum = [0u32; 4];
        for x in x0 - m..=x0 + m {
            let i = clamp(x);
            for c in 0..4 {
                sum[c] += u32::from(row[i + c]);
            }
        }
        for (n, px) in dst.chunks_exact_mut(4).enumerate() {
            let x = x0 + n as isize;
            let left = clamp(x - m - 1);
            let right = clamp(x + m + 1);
            let drop = clamp(x - m);
            for c in 0..4 {
                let (l, r) = (u32::from(row[left + c]), u32::from(row[right + c]));
                px[c] = k.finish(sum[c], l + r);
                sum[c] = sum[c] + r - u32::from(row[drop + c]);
            }
        }
    }
    out
}

/// Vertical pass, a whole row at a time so memory is read in order.
fn blur_y(src: Source<'_>, k: &Kernel) -> Pixmap {
    let mut out = src.empty();
    let full_h = src.pixmap.height() as isize;
    let stride = src.pixmap.width() as usize * 4;
    let width = src.width as usize * 4;
    let m = k.m as isize;
    let row = |y: isize| {
        let start = y.clamp(0, full_h - 1) as usize * stride + src.x as usize * 4;
        &src.pixmap.data()[start..start + width]
    };
    let y0 = src.y as isize;
    let mut sum = vec![0u32; width];
    for y in y0 - m..=y0 + m {
        for (s, &v) in sum.iter_mut().zip(row(y)) {
            *s += u32::from(v);
        }
    }
    for (n, dst) in out.data_mut().chunks_exact_mut(width).enumerate() {
        let y = y0 + n as isize;
        let (top, bottom, drop) = (row(y - m - 1), row(y + m + 1), row(y - m));
        for i in 0..width {
            let b = u32::from(bottom[i]);
            dst[i] = k.finish(sum[i], u32::from(top[i]) + b);
            sum[i] = sum[i] + b - u32::from(drop[i]);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Glow, drop shadow, bevel
// ---------------------------------------------------------------------------

/// Alpha of a blurred image read at a constant, possibly fractional, offset.
/// Outside the image it is zero.
struct AlphaPlane<'a> {
    source: Source<'a>,
    ix: isize,
    iy: isize,
    fx: u32,
    fy: u32,
}

impl<'a> AlphaPlane<'a> {
    fn new(source: Source<'a>, offset: (f32, f32)) -> Self {
        // Work in 1/256 pixel so tiny rounding errors (sin of pi) vanish.
        let ox = (offset.0 * 256.0).round() as isize;
        let oy = (offset.1 * 256.0).round() as isize;
        Self {
            source,
            ix: ox.div_euclid(256),
            iy: oy.div_euclid(256),
            fx: ox.rem_euclid(256) as u32,
            fy: oy.rem_euclid(256) as u32,
        }
    }

    #[inline]
    fn raw(&self, x: isize, y: isize) -> u32 {
        let x = x + self.source.x as isize;
        let y = y + self.source.y as isize;
        let (w, h) = (self.source.pixmap.width() as isize, self.source.pixmap.height() as isize);
        if x < 0 || y < 0 || x >= w || y >= h {
            return 0;
        }
        u32::from(self.source.pixmap.data()[(y * w + x) as usize * 4 + 3])
    }

    fn read_row(&self, y: usize, out: &mut [u8]) {
        let y = y as isize + self.iy;
        for (x, o) in out.iter_mut().enumerate() {
            let x = x as isize + self.ix;
            *o = if self.fx == 0 && self.fy == 0 {
                self.raw(x, y) as u8
            } else {
                let top = self.raw(x, y) * (256 - self.fx) + self.raw(x + 1, y) * self.fx;
                let bottom = self.raw(x, y + 1) * (256 - self.fx) + self.raw(x + 1, y + 1) * self.fx;
                ((top * (256 - self.fy) + bottom * self.fy + 32768) >> 16) as u8
            };
        }
    }
}

/// x / 255, rounded, for x <= 255 * 255.
#[inline(always)]
fn div255(x: u32) -> u32 {
    (x + 128 + ((x + 128) >> 8)) >> 8
}

fn glow(source: Source<'_>, filter: &GlowFilter, offset: (f32, f32)) -> Pixmap {
    let blurred = blur(source, &filter.inner_blur_filter());
    let plane = AlphaPlane::new(blurred.as_ref().map_or(source, Source::whole), offset);
    let color = filter.color;
    let strength = filter.strength.to_f32();
    let (inner, knockout) = (filter.is_inner(), filter.is_knockout());
    let composite = filter.composite_source();

    // Premultiplied glow colour for every possible blurred alpha.
    let mut table = [[0u8; 4]; 256];
    for (i, entry) in table.iter_mut().enumerate() {
        let b = i as f32 / 255.0;
        let b = if inner { 1.0 - b } else { b };
        let alpha = f32::from(color.a) / 255.0 * (b * strength).clamp(0.0, 1.0);
        let p = |c: u8| (f32::from(c) * alpha + 0.5) as u8;
        *entry = [p(color.r), p(color.g), p(color.b), (alpha * 255.0 + 0.5) as u8];
    }

    let mut out = source.empty();
    let width = source.width as usize;
    let mut alphas = vec![0u8; width];
    for (y, dst) in out.data_mut().chunks_exact_mut(width * 4).enumerate() {
        plane.read_row(y, &mut alphas);
        for ((d, s), &a) in dst.chunks_exact_mut(4).zip(source.row(y).chunks_exact(4)).zip(&alphas) {
            let g = &table[usize::from(a)];
            let sa = u32::from(s[3]);
            // How much of the glow and of the source object to keep.
            let (glow_keep, source_keep) = match (inner, knockout, composite) {
                (true, false, true) => (sa, 255 - u32::from(g[3])),
                (true, _, _) => (sa, 0),
                (false, true, _) => (255 - sa, 0),
                (false, false, true) => (255 - sa, 255),
                (false, false, false) => (255, 0),
            };
            for c in 0..4 {
                let v = div255(u32::from(g[c]) * glow_keep) + div255(u32::from(s[c]) * source_keep);
                d[c] = v.min(255) as u8;
            }
        }
    }
    out
}

#[derive(Clone, Copy)]
enum Placement {
    Inner,
    Outer,
    Full,
}

/// Combine a premultiplied effect pixel with the source object.
#[inline]
fn place(d: &mut [u8], s: &[u8], e: &[u8; 4], placement: Placement, knockout: bool) {
    let sa = u32::from(s[3]);
    let ea = u32::from(e[3]);
    let (effect_keep, source_keep) = match (placement, knockout) {
        (Placement::Full, true) => (255, 0),
        (Placement::Full, false) => (255, 255 - ea),
        (Placement::Inner, true) => (sa, 0),
        (Placement::Inner, false) => (sa, 255 - ea),
        (Placement::Outer, true) => (255 - sa, 0),
        (Placement::Outer, false) => (255 - sa, 255),
    };
    for c in 0..4 {
        let v = div255(u32::from(e[c]) * effect_keep) + div255(u32::from(s[c]) * source_keep);
        d[c] = v.min(255) as u8;
    }
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color { r, g, b, a }
}

fn premultiplied(c: Color, amount: f32) -> [u8; 4] {
    let a = f32::from(c.a) / 255.0 * amount;
    let p = |v: u8| (f32::from(v) * a + 0.5) as u8;
    [p(c.r), p(c.g), p(c.b), (a * 255.0 + 0.5) as u8]
}

fn placement(on_top: bool, inner: bool) -> Placement {
    match (on_top, inner) {
        (true, _) => Placement::Full,
        (false, true) => Placement::Inner,
        (false, false) => Placement::Outer,
    }
}

/// Bevels compare the blurred alpha on the two sides of each pixel. `table`
/// maps that difference (-255..=255, stored from index 0) to an effect colour.
fn bevel_with_table(
    source: Source<'_>,
    blur_filter: &BlurFilter,
    offset: (f32, f32),
    table: &[[u8; 4]; 511],
    placement: Placement,
    knockout: bool,
) -> Pixmap {
    let blurred = blur(source, blur_filter);
    let blurred = blurred.as_ref().map_or(source, Source::whole);
    let left = AlphaPlane::new(blurred, offset);
    let right = AlphaPlane::new(blurred, (-offset.0, -offset.1));
    let mut out = source.empty();
    let width = source.width as usize;
    let (mut l, mut r) = (vec![0u8; width], vec![0u8; width]);
    for (y, dst) in out.data_mut().chunks_exact_mut(width * 4).enumerate() {
        left.read_row(y, &mut l);
        right.read_row(y, &mut r);
        let src = source.row(y);
        for (x, d) in dst.chunks_exact_mut(4).enumerate() {
            let e = &table[(255 + i32::from(l[x]) - i32::from(r[x])) as usize];
            place(d, &src[x * 4..x * 4 + 4], e, placement, knockout);
        }
    }
    out
}

fn bevel(source: Source<'_>, f: &BevelFilter) -> Pixmap {
    let (sin, cos) = f.angle.to_f32().sin_cos();
    let distance = f.distance.to_f32();
    let strength = f.strength.to_f32();
    let mut table = [[0u8; 4]; 511];
    for (i, e) in table.iter_mut().enumerate() {
        let diff = (i as f32 - 255.0) / 255.0 * strength;
        *e = if diff >= 0.0 {
            premultiplied(f.highlight_color, diff.min(1.0))
        } else {
            premultiplied(f.shadow_color, (-diff).min(1.0))
        };
    }
    bevel_with_table(
        source,
        &f.inner_blur_filter(),
        (cos * distance, sin * distance),
        &table,
        placement(f.is_on_top(), f.is_inner()),
        f.is_knockout(),
    )
}

/// Gradient glow and gradient bevel: as glow and bevel, but the colour comes
/// from a gradient indexed by intensity (glow) or by signed height (bevel).
fn gradient(source: Source<'_>, f: &GradientFilter, is_bevel: bool) -> Pixmap {
    let (sin, cos) = f.angle.to_f32().sin_cos();
    let distance = f.distance.to_f32();
    let strength = f.strength.to_f32();
    let placement = placement(f.is_on_top(), f.is_inner());
    let blur_filter = f.inner_blur_filter();
    if is_bevel {
        let mut table = [[0u8; 4]; 511];
        for (i, e) in table.iter_mut().enumerate() {
            let diff = ((i as f32 - 255.0) * strength).clamp(-255.0, 255.0);
            // The middle of the gradient (128) is flat ground; the highlight is
            // the low end.
            *e = premultiplied(gradient_color(f, 127.5 - diff / 2.0), 1.0);
        }
        return bevel_with_table(
            source,
            &blur_filter,
            (cos * distance, sin * distance),
            &table,
            placement,
            f.is_knockout(),
        );
    }
    let blurred = blur(source, &blur_filter);
    let plane = AlphaPlane::new(
        blurred.as_ref().map_or(source, Source::whole),
        (-cos * distance, -sin * distance),
    );
    let mut table = [[0u8; 4]; 256];
    for (i, e) in table.iter_mut().enumerate() {
        let v = if matches!(placement, Placement::Inner) { 255 - i } else { i };
        *e = premultiplied(gradient_color(f, (v as f32 * strength).min(255.0)), 1.0);
    }
    let mut out = source.empty();
    let width = source.width as usize;
    let mut alphas = vec![0u8; width];
    for (y, dst) in out.data_mut().chunks_exact_mut(width * 4).enumerate() {
        plane.read_row(y, &mut alphas);
        let src = source.row(y);
        for (x, d) in dst.chunks_exact_mut(4).enumerate() {
            place(d, &src[x * 4..x * 4 + 4], &table[usize::from(alphas[x])], placement, f.is_knockout());
        }
    }
    out
}

fn gradient_color(f: &GradientFilter, ratio: f32) -> Color {
    let Some(first) = f.colors.first() else {
        return rgba(0, 0, 0, 0);
    };
    let mut previous = first;
    for record in &f.colors {
        let at = f32::from(record.ratio);
        if ratio <= at {
            let span = at - f32::from(previous.ratio);
            let t = if span > 0.0 { ((ratio - f32::from(previous.ratio)) / span).clamp(0.0, 1.0) } else { 1.0 };
            let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t + 0.5) as u8;
            let (a, b) = (previous.color, record.color);
            return rgba(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), mix(a.a, b.a));
        }
        previous = record;
    }
    previous.color
}

// ---------------------------------------------------------------------------
// Colour matrix, convolution, displacement map
// ---------------------------------------------------------------------------

fn color_matrix(source: Source<'_>, f: &ColorMatrixFilter) -> Pixmap {
    let m = &f.matrix;
    let mut out = source.empty();
    let width = source.width as usize * 4;
    // Neighbouring pixels are often equal, so remember the last answer.
    let mut last_in = [0u8; 4];
    let mut last_out = matrix_pixel(m, last_in);
    for (y, dst) in out.data_mut().chunks_exact_mut(width).enumerate() {
        for (d, s) in dst.chunks_exact_mut(4).zip(source.row(y).chunks_exact(4)) {
            if *s != last_in {
                last_in.copy_from_slice(s);
                last_out = matrix_pixel(m, last_in);
            }
            d.copy_from_slice(&last_out);
        }
    }
    out
}

fn matrix_pixel(m: &[f32; 20], s: [u8; 4]) -> [u8; 4] {
    let a = f32::from(s[3]);
    let un = |c: u8| if a > 0.0 { f32::from(c) * 255.0 / a } else { 0.0 };
    let v = [un(s[0]), un(s[1]), un(s[2]), a];
    let row = |r: usize| {
        let m = &m[r * 5..r * 5 + 5];
        (m[0] * v[0] + m[1] * v[1] + m[2] * v[2] + m[3] * v[3] + m[4]).clamp(0.0, 255.0)
    };
    let alpha = row(3);
    let k = alpha / 255.0;
    [
        (row(0) * k + 0.5) as u8,
        (row(1) * k + 0.5) as u8,
        (row(2) * k + 0.5) as u8,
        (alpha + 0.5) as u8,
    ]
}

fn convolution(source: Source<'_>, f: &ConvolutionFilter) -> Pixmap {
    let (cols, rows) = (usize::from(f.num_matrix_cols), usize::from(f.num_matrix_rows));
    if cols == 0 || rows == 0 || f.matrix.len() < cols * rows {
        return source.copy();
    }
    let divisor = if f.divisor == 0.0 { 1.0 } else { f.divisor };
    let outside = premultiplied(f.default_color, 1.0).map(f32::from);
    let (w, h) = (source.width as isize, source.height as isize);
    let read = |x: isize, y: isize| -> [f32; 4] {
        if !f.is_clamped() && (x < 0 || y < 0 || x >= w || y >= h) {
            return outside;
        }
        let row = source.row(y.clamp(0, h - 1) as usize);
        let i = x.clamp(0, w - 1) as usize * 4;
        [row[i], row[i + 1], row[i + 2], row[i + 3]].map(f32::from)
    };
    let mut out = source.empty();
    for (i, d) in out.data_mut().chunks_exact_mut(4).enumerate() {
        let (x, y) = (i as isize % w, i as isize / w);
        let mut sum = [0.0f32; 4];
        for r in 0..rows {
            for c in 0..cols {
                let weight = f.matrix[r * cols + c];
                if weight != 0.0 {
                    let p = read(x + c as isize - (cols / 2) as isize, y + r as isize - (rows / 2) as isize);
                    for n in 0..4 {
                        sum[n] += p[n] * weight;
                    }
                }
            }
        }
        let alpha = if f.is_preserve_alpha() {
            read(x, y)[3]
        } else {
            (sum[3] / divisor + f.bias).clamp(0.0, 255.0)
        };
        for n in 0..3 {
            // Premultiplied colour can never exceed alpha.
            d[n] = (sum[n] / divisor + f.bias).clamp(0.0, alpha).round() as u8;
        }
        d[3] = alpha.round() as u8;
    }
    out
}

fn displacement(source: Source<'_>, f: &DisplacementMapFilter, map: &Pixmap) -> Pixmap {
    let (tw, th) = (source.pixmap.width() as f32, source.pixmap.height() as f32);
    let (mw, mh) = (map.width() as f32, map.height() as f32);
    let component = |p: &[u8], c: u8| -> f32 {
        match c {
            1 => f32::from(p[0]) - 128.0,
            2 => f32::from(p[1]) - 128.0,
            4 => f32::from(p[2]) - 128.0,
            8 => f32::from(p[3]) - 128.0,
            _ => 0.0,
        }
    };
    let sx = f.viewscale_x * f.scale_x / 256.0;
    let sy = f.viewscale_y * f.scale_y / 256.0;
    let color = premultiplied(f.color, 1.0);
    let mut out = source.empty();
    let width = source.width as usize;
    for (i, d) in out.data_mut().chunks_exact_mut(4).enumerate() {
        let x = (source.x as usize + i % width) as f32 + 0.5;
        let y = (source.y as usize + i / width) as f32 + 0.5;
        let mx = (x - f.map_point.0 as f32) / f.viewscale_x;
        let my = (y - f.map_point.1 as f32) / f.viewscale_y;
        let (dx, dy) = if mx >= 0.0 && my >= 0.0 && mx < mw && my < mh {
            let m = (my as usize * map.width() as usize + mx as usize) * 4;
            let p = &map.data()[m..m + 4];
            (component(p, f.component_x) * sx, component(p, f.component_y) * sy)
        } else {
            (0.0, 0.0)
        };
        let (mut px, mut py) = (x + dx, y + dy);
        if px < 0.0 || py < 0.0 || px > tw || py > th {
            match f.mode {
                DisplacementMapFilterMode::Wrap => {}
                DisplacementMapFilterMode::Clamp => {
                    px = px.clamp(0.0, tw);
                    py = py.clamp(0.0, th);
                }
                DisplacementMapFilterMode::Ignore => (px, py) = (x, y),
                DisplacementMapFilterMode::Color => {
                    d.copy_from_slice(&color);
                    continue;
                }
            }
        }
        sample_wrapped(source.pixmap, px - 0.5, py - 0.5, d);
    }
    out
}

/// Bilinear sample with wrap-around, at pixel-centre coordinates.
fn sample_wrapped(p: &Pixmap, x: f32, y: f32, d: &mut [u8]) {
    let (w, h) = (p.width() as i32, p.height() as i32);
    let (x0, y0) = (x.floor(), y.floor());
    let fx = ((x - x0) * 256.0) as u32;
    let fy = ((y - y0) * 256.0) as u32;
    let at = |x: i32, y: i32| (y.rem_euclid(h) * w + x.rem_euclid(w)) as usize * 4;
    let (x0, y0) = (x0 as i32, y0 as i32);
    let (a, b, c, e) = (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1));
    let data = p.data();
    for n in 0..4 {
        let top = u32::from(data[a + n]) * (256 - fx) + u32::from(data[b + n]) * fx;
        let bottom = u32::from(data[c + n]) * (256 - fx) + u32::from(data[e + n]) * fx;
        d[n] = ((top * (256 - fy) + bottom * fy + 32768) >> 16) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swf::{BlurFilterFlags, Fixed8, Fixed16, GlowFilterFlags};

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Pixmap {
        let mut p = Pixmap::new(w, h).unwrap();
        p.data_mut().chunks_exact_mut(4).for_each(|d| d.copy_from_slice(&px));
        p
    }

    fn dot(w: u32, h: u32) -> Pixmap {
        let mut p = Pixmap::new(w, h).unwrap();
        let i = ((h / 2 * w + w / 2) * 4) as usize;
        p.data_mut()[i..i + 4].copy_from_slice(&[255; 4]);
        p
    }

    fn blur_filter(x: f64, y: f64, passes: u8) -> BlurFilter {
        BlurFilter {
            blur_x: Fixed16::from_f64(x),
            blur_y: Fixed16::from_f64(y),
            flags: BlurFilterFlags::from_passes(passes),
        }
    }

    #[test]
    fn blur_keeps_a_flat_area_flat() {
        let p = solid(40, 30, [200, 100, 50, 255]);
        for size in [2.0, 3.0, 4.0, 5.0, 7.0, 16.0, 200.0] {
            let out = blur(Source::whole(&p), &blur_filter(size, size, 1)).unwrap();
            for d in out.data().chunks_exact(4) {
                for c in 0..4 {
                    assert!(p.data()[c].abs_diff(d[c]) <= 2, "size {size}: {d:?}");
                }
            }
        }
    }

    /// Every pixel must equal the kernel evaluated directly.
    #[test]
    fn blur_matches_the_direct_sum() {
        let mut p = Pixmap::new(23, 1).unwrap();
        for (i, b) in p.data_mut().iter_mut().enumerate() {
            *b = (i * 37 % 251) as u8;
        }
        for size in [2.0f32, 3.0, 4.5, 6.0, 9.0] {
            let k = Kernel::new(size).unwrap();
            let out = blur_x(Source::whole(&p), &k);
            let at = |x: isize, c: usize| f64::from(p.data()[x.clamp(0, 22) as usize * 4 + c]);
            for x in 0..23isize {
                for c in 0..4 {
                    let m = k.m as isize;
                    let mid: f64 = (x - m..=x + m).map(|n| at(n, c)).sum();
                    let ends = (at(x - m - 1, c) + at(x + m + 1, c)) * f64::from(k.edge) / 255.0;
                    let want = ((mid + ends) / f64::from(size) + 1e-6).floor();
                    let got = f64::from(out.data()[x as usize * 4 + c]);
                    assert_eq!(got, want, "size {size} x {x} c {c}");
                }
            }
        }
    }

    #[test]
    fn horizontal_and_vertical_blur_agree() {
        let p = dot(21, 21);
        let h = blur(Source::whole(&p), &blur_filter(6.0, 1.0, 2)).unwrap();
        let v = blur(Source::whole(&p), &blur_filter(1.0, 6.0, 2)).unwrap();
        for y in 0..21usize {
            for x in 0..21usize {
                assert_eq!(h.data()[(y * 21 + x) * 4 + 3], v.data()[(x * 21 + y) * 4 + 3]);
            }
        }
    }

    #[test]
    fn blur_of_one_pixel_or_no_passes_does_nothing() {
        let p = dot(9, 9);
        assert!(blur(Source::whole(&p), &blur_filter(1.0, 1.0, 1)).is_none());
        assert!(blur(Source::whole(&p), &blur_filter(4.0, 4.0, 0)).is_none());
    }

    #[test]
    fn a_shadow_offset_moves_the_shadow_that_way() {
        let p = dot(21, 21);
        let f = GlowFilter {
            color: rgba(255, 0, 0, 255),
            blur_x: Fixed16::ONE,
            blur_y: Fixed16::ONE,
            strength: Fixed8::ONE,
            flags: GlowFilterFlags::COMPOSITE_SOURCE | GlowFilterFlags::from_passes(1),
        };
        // A shadow 4 right and 2 down is drawn by reading 4 left and 2 up.
        let out = glow(Source::whole(&p), &f, (-4.0, -2.0));
        let px = |x: usize, y: usize| &out.data()[(y * 21 + x) * 4..(y * 21 + x) * 4 + 4];
        assert_eq!(px(14, 12), [255, 0, 0, 255]);
        assert_eq!(px(10, 10), [255; 4]);
        assert_eq!(px(6, 8), [0; 4]);
    }

    #[test]
    fn identity_colour_matrix_is_a_copy() {
        let p = solid(4, 4, [60, 30, 10, 128]);
        let out = color_matrix(Source::whole(&p), &ColorMatrixFilter::default());
        assert_eq!(out.data(), p.data());
    }

    #[test]
    fn regions_are_clamped_to_the_pixmap() {
        let p = solid(4, 4, [0; 4]);
        assert!(Source::region(&p, 4, 0, 1, 1).is_none());
        assert!(Source::region(&p, 5, 0, 1, 1).is_none());
        let r = Source::region(&p, 2, 3, 100, 100).unwrap();
        assert_eq!((r.width, r.height), (2, 1));
    }
}
