//! The common case of Stage3D: flat pictures. 2D engines (Starling and the
//! like) draw everything as triangles without perspective whose colour is a
//! texture, a colour, or one times the other. Those go a row at a time in
//! packed pixels here, many times faster than through the shader.

use crate::agal::{Factor, Simple};
use crate::context3d::{Colors, Rasterizer, Slope, State, Vertex, to_depth};
use crate::raster::{Bitmap, blend_line, mix};
use ruffle_render::backend::{Context3DBlendFactor, Context3DCompareMode};
use tiny_skia as sk;

/// Colours are interpolated in 1/65536ths of 0..255.
const ONE: f32 = 255.0 * 65536.0;

/// One side of a triangle: the pixel where a row starts or ends, stepped
/// exactly from row to row.
struct Side {
    at: i64,
    rest: i64,
    step: i64,
    step_rest: i64,
    size: i64,
}

impl Side {
    /// The first pixel of `n / size`, rounded down, when `n` grows by `dn` a row.
    fn new(n: i64, dn: i64, size: i64) -> Self {
        Self {
            at: n.div_euclid(size),
            rest: n.rem_euclid(size),
            step: dn.div_euclid(size),
            step_rest: dn.rem_euclid(size),
            size,
        }
    }

    fn next(&mut self) {
        self.at += self.step;
        self.rest += self.step_rest;
        if self.rest >= self.size {
            self.rest -= self.size;
            self.at += 1;
        }
    }
}

/// The colour that multiplies the texture, or stands alone.
enum Tone {
    White,
    Even([u32; 4]),
    /// Value at the triangle's origin and slopes, for each channel.
    Sloped([Slope; 4]),
}

/// What a fragment of the picture under it keeps, and what is added.
#[derive(Clone, Copy)]
enum Mode {
    /// Premultiplied source over destination.
    Over,
    Replace,
    Factors(Context3DBlendFactor, Context3DBlendFactor),
}

pub struct Flat<'a> {
    simple: &'a Simple,
    /// For each colour channel, what the constants come to, and which
    /// interpolated value multiplies that.
    tone: Option<[(f32, Option<usize>); 4]>,
    /// Which interpolated values are u and v.
    at: [usize; 2],
    mode: Mode,
    writes_depth: bool,
}

impl<'a> Flat<'a> {
    /// None when this draw is something else.
    pub fn new(simple: &'a Simple, file: &[[[f32; 4]; 4]], wanted: &[(usize, usize)], state: &State, has_depth: bool) -> Option<Self> {
        if state.color_mask != [true; 4] {
            return None;
        }
        if has_depth
            && !(matches!(state.depth_compare, Context3DCompareMode::Always)
                && state.stencil_front.is_ignore()
                && state.stencil_back.is_ignore())
        {
            return None;
        }
        let find = |f: Factor| wanted.iter().position(|&w| w == (usize::from(f.slot), usize::from(f.component)));
        let mut at = [0; 2];
        if let Some((_, uv)) = simple.texture {
            at = [find(uv[0])?, find(uv[1])?];
        }
        let mut tone = None;
        if simple.texture.is_none() || simple.factors.iter().any(|f| !f.is_empty()) {
            let mut parts = [(1.0, None); 4];
            for (part, factors) in parts.iter_mut().zip(&simple.factors) {
                for &f in factors {
                    if f.is_varying() {
                        // The product of two would not change evenly.
                        if part.1.replace(find(f)?).is_some() {
                            return None;
                        }
                    } else {
                        part.0 *= file[usize::from(f.slot)][usize::from(f.component)][0];
                    }
                }
            }
            tone = Some(parts);
        }
        use Context3DBlendFactor as F;
        let mode = match (state.source_factor, state.dest_factor) {
            (F::One, F::OneMinusSourceAlpha) => Mode::Over,
            (F::One, F::Zero) => Mode::Replace,
            (s, d) => Mode::Factors(s, d),
        };
        Some(Self { simple, tone, at, mode, writes_depth: has_depth && state.depth_write })
    }
}

/// Where a triangle is, as `Rasterizer::triangle` works it out.
pub struct Place<'a> {
    /// Each edge's change for 1/256 pixel right and down, and its value at 0,0.
    pub edge: [(i64, i64, i64); 3],
    /// Left, top, right, bottom of what to draw.
    pub part: [i32; 4],
    pub origin: (f32, f32),
    pub depth: Slope,
    pub slope: &'a dyn Fn([f32; 3]) -> Slope,
    pub corners: [&'a Vertex; 3],
}

impl Rasterizer<'_, '_> {
    /// Draw the triangle a row at a time. False if that cannot be done.
    pub fn flat(&mut self, flat: &Flat<'_>, place: &Place<'_>) -> bool {
        let Colors::Bytes(bytes) = &mut self.target.colors else { return false };
        let Ok(pixels) = bytemuck::try_cast_slice_mut::<u8, u32>(bytes) else { return false };
        let width = self.target.width as usize;
        let slope = place.slope;
        let (ox, oy) = place.origin;

        let tone = match &flat.tone {
            None => Tone::White,
            Some(parts) => {
                let corner = place.corners.map(|v| parts.map(|(k, i)| k * i.map_or(1.0, |i| v.varyings[i])));
                if !corner.iter().flatten().all(|v| (0.0..=1.0).contains(v)) {
                    return false;
                }
                if corner[0] == corner[1] && corner[1] == corner[2] {
                    let even = corner[0].map(|v| (v * 255.0 + 0.5) as u32);
                    if even == [255; 4] { Tone::White } else { Tone::Even(even) }
                } else {
                    Tone::Sloped([0, 1, 2, 3].map(|c| slope(corner.map(|v| v[c]))))
                }
            }
        };

        let level;
        let mut texture = None;
        if let Some((index, _)) = flat.simple.texture {
            let Some(view) = &self.views[usize::from(index)] else { return false };
            let [u, v] = flat.at.map(|i| slope(place.corners.map(|c| c.varyings[i])));
            // How many texels a pixel spans tells which size of it to use.
            let shrink = if self.shrunk {
                let span = |s: &Slope, size: u32| {
                    let texels = (s.dx * s.dx + s.dy * s.dy).sqrt() * size as f32;
                    if texels < 1.5 { 0 } else if texels < 3.0 { 1 } else if texels < 6.0 { 2 } else { 3 }
                };
                [span(&u, view.size().0), span(&v, view.size().1)]
            } else {
                [0, 0]
            };
            let Some(found) = view.level(shrink) else { return false };
            level = found;
            let (w, h) = (level.width as f32, level.height as f32);
            let start = |s: &Slope| s.at - s.dx * ox - s.dy * oy;
            let inverse = sk::Transform::from_row(u.dx * w, v.dx * h, u.dy * w, v.dy * h, start(&u) * w, start(&v) * h);
            if !inverse.is_finite() {
                return false;
            }
            texture = Some(Bitmap::texture(level.texels(), level.width, level.height, inverse, view.sampler));
        }

        let [left, top, right, bottom] = place.part.map(i64::from);
        let mut starts: Vec<Side> = Vec::with_capacity(3);
        let mut ends: Vec<Side> = Vec::with_capacity(3);
        // An edge along the rows only says which of them are inside.
        let mut level_edge: Option<(i64, i64)> = None;
        for (a, b, c) in place.edge {
            let n = 128 * a + b * (256 * top + 128) + c;
            let dn = 256 * b;
            let size = (256 * a).abs();
            if a > 0 {
                starts.push(Side::new(size - 1 - n, -dn, size));
            } else if a < 0 {
                ends.push(Side::new(n + size, dn, size));
            } else {
                level_edge = Some((n, dn));
            }
        }

        for y in top..bottom {
            let from = starts.iter().fold(left, |m, s| m.max(s.at));
            let to = ends.iter().fold(right, |m, s| m.min(s.at));
            starts.iter_mut().chain(&mut ends).for_each(Side::next);
            if let Some((n, dn)) = &mut level_edge {
                let inside = *n >= 0;
                *n += *dn;
                if !inside {
                    continue;
                }
            }
            if from >= to {
                continue;
            }
            let (from, to, y) = (from as usize, to as usize, y as usize);
            let Some(row) = pixels.get_mut(y * width + from..y * width + to) else { continue };
            let line = &mut self.line;
            if line.len() < row.len() {
                line.resize(row.len(), 0);
            }
            let line = &mut line[..row.len()];
            match &texture {
                Some(texture) => texture.line(from, y, line),
                None => line.fill(u32::MAX),
            }
            let (px, py) = (from as f32 + 0.5 - ox, y as f32 + 0.5 - oy);
            match &tone {
                Tone::White => {}
                Tone::Even(k) if texture.is_none() => line.fill(u32::from_le_bytes(k.map(|k| k as u8))),
                Tone::Even(k) => tint(line, k),
                Tone::Sloped(slopes) => {
                    let mut at = slopes.map(|s| ((s.at + s.dx * px + s.dy * py) * ONE) as i32 + 32768);
                    let step = slopes.map(|s| (s.dx * ONE) as i32);
                    for p in line.iter_mut() {
                        let k = at.map(|v| (v >> 16).clamp(0, 255) as u32);
                        *p = times(*p, &k);
                        for (at, step) in at.iter_mut().zip(step) {
                            *at = at.wrapping_add(step);
                        }
                    }
                }
            }
            match flat.mode {
                Mode::Over => blend_line(row, line, 256, None),
                Mode::Replace => row.copy_from_slice(line),
                Mode::Factors(s, d) => blend(row, line, s, d),
            }
            if flat.writes_depth && let Some(depth) = &mut self.target.depth {
                let z = &place.depth;
                for (i, d) in depth.depth[y * width + from..y * width + to].iter_mut().enumerate() {
                    *d = to_depth(z.at + z.dx * (px + i as f32) + z.dy * py);
                }
            }
        }
        true
    }
}

/// Each channel times its own factor of 255.
#[inline(always)]
fn times(p: u32, k: &[u32; 4]) -> u32 {
    const M: u32 = 0x00FF_00FF;
    let one = |c: usize| {
        let v = (p >> (8 * c) & 255) * k[c] + 128;
        (v + (v >> 8)) >> 8
    };
    (one(0) | one(2) << 16) & M | ((one(1) | one(3) << 16) & M) << 8
}

fn tint(line: &mut [u32], k: &[u32; 4]) {
    if k[0] == k[1] && k[1] == k[2] && k[2] == k[3] {
        // Fading: the same for all four.
        let k = k[0] + (k[0] >> 7);
        for p in line {
            *p = mix(0, *p, k);
        }
        return;
    }
    let k: [u16; 16] = std::array::from_fn(|i| k[i & 3] as u16);
    let (fours, rest) = line.as_chunks_mut::<4>();
    for p in fours {
        let mut bytes: [u8; 16] = bytemuck::cast(*p);
        for i in 0..16 {
            let v = u16::from(bytes[i]) * k[i] + 128;
            bytes[i] = ((v + (v >> 8)) >> 8) as u8;
        }
        *p = bytemuck::cast(bytes);
    }
    for p in rest {
        *p = times(*p, &[k[0], k[1], k[2], k[3]].map(u32::from));
    }
}

/// Any other pair of blend factors.
fn blend(row: &mut [u32], line: &[u32], source: Context3DBlendFactor, dest: Context3DBlendFactor) {
    use Context3DBlendFactor as F;
    #[inline(always)]
    fn factor(f: F, s: &[u8; 16], d: &[u8; 16]) -> [u8; 16] {
        let alpha = |v: &[u8; 16]| std::array::from_fn(|i| v[i | 3]);
        match f {
            F::Zero => [0; 16],
            F::One => [255; 16],
            F::SourceAlpha => alpha(s),
            F::OneMinusSourceAlpha => alpha(s).map(|v| 255 - v),
            F::DestinationAlpha => alpha(d),
            F::OneMinusDestinationAlpha => alpha(d).map(|v| 255 - v),
            F::SourceColor => *s,
            F::OneMinusSourceColor => s.map(|v| 255 - v),
            F::DestinationColor => *d,
            F::OneMinusDestinationColor => d.map(|v| 255 - v),
        }
    }
    // See-through pixels leave the picture alone with every pair in common use.
    let idle = matches!(dest, F::One | F::OneMinusSourceAlpha | F::OneMinusSourceColor);
    let four = |d: &mut [u32; 4], s: &[u32; 4]| {
        if idle && (s[0] | s[1] | s[2] | s[3]) == 0 {
            return;
        }
        let (sb, db): ([u8; 16], [u8; 16]) = (bytemuck::cast(*s), bytemuck::cast(*d));
        let (fs, fd) = (factor(source, &sb, &db), factor(dest, &sb, &db));
        let mut out = [0u8; 16];
        for i in 0..16 {
            let a = u16::from(sb[i]) * u16::from(fs[i]) + 128;
            let b = u16::from(db[i]) * u16::from(fd[i]) + 128;
            out[i] = (((a + (a >> 8)) >> 8) as u8).saturating_add(((b + (b >> 8)) >> 8) as u8);
        }
        *d = bytemuck::cast(out);
    };
    let (ds, d_rest) = row.as_chunks_mut::<4>();
    let (ss, s_rest) = line.as_chunks::<4>();
    for (d, s) in ds.iter_mut().zip(ss) {
        four(d, s);
    }
    if !d_rest.is_empty() {
        let (mut d, mut s) = ([0; 4], [0; 4]);
        d[..d_rest.len()].copy_from_slice(d_rest);
        s[..s_rest.len()].copy_from_slice(s_rest);
        four(&mut d, &s);
        let len = d_rest.len();
        d_rest.copy_from_slice(&d[..len]);
    }
}
