//! Stage3D textures: storage, uploads and sampling.

use naga_agal::{Filter, SamplerConfig, Wrapping};
use ruffle_render::backend::{Context3DTextureFilter, Context3DTextureFormat, Context3DWrapMode, Texture};
use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug)]
pub enum Texels {
    Bytes(Vec<u8>),
    Floats(Vec<f32>),
}

#[derive(Debug)]
pub struct TextureData {
    pub width: u32,
    pub height: u32,
    /// The source data arrives as DXT5 blocks.
    dxt5: bool,
    /// Every layer (a cube has six), four values to a texel.
    pub texels: RefCell<Texels>,
    /// The first layer made smaller: halved so many times across and down.
    small: RefCell<BTreeMap<[u8; 2], Rc<Small>>>,
}

#[derive(Debug)]
struct Small {
    width: u32,
    height: u32,
    texels: Vec<u32>,
}

/// The average of two pixels.
#[inline(always)]
fn middle(a: u32, b: u32) -> u32 {
    (a | b) - (((a ^ b) & 0xFEFE_FEFE) >> 1)
}

impl Texture for TextureData {
    fn width(&self) -> u32 {
        self.width
    }
    fn height(&self) -> u32 {
        self.height
    }
}

impl TextureData {
    pub fn new(width: u32, height: u32, layers: u32, format: Context3DTextureFormat) -> Self {
        let len = width as usize * height as usize * layers as usize * 4;
        let texels = match format {
            Context3DTextureFormat::RgbaHalfFloat => Texels::Floats(vec![0.0; len]),
            _ => Texels::Bytes(vec![0; len]),
        };
        Self {
            width,
            height,
            dxt5: matches!(format, Context3DTextureFormat::CompressedAlpha),
            texels: RefCell::new(texels),
            small: RefCell::default(),
        }
    }

    /// Its contents changed.
    pub fn changed(&self) {
        self.small.borrow_mut().clear();
    }

    /// The first layer halved so many times across and down, as far as it goes.
    fn small(&self, times: [u8; 2]) -> Option<Rc<Small>> {
        if let Some(small) = self.small.borrow().get(&times) {
            return Some(small.clone());
        }
        // From the one a step larger.
        let down = times[1] > 0;
        let before = if down { [times[0], times[1] - 1] } else { [times[0].checked_sub(1)?, 0] };
        let halve = |t: &[u32], width: u32, height: u32| {
            if t.len() < (width * height) as usize || (if down { height } else { width }) < 2 {
                return Small { width, height, texels: t.to_vec() };
            }
            let w = width as usize;
            if down {
                let texels = t.chunks_exact(w * 2).take(height as usize / 2).flat_map(|rows| {
                    let (a, b) = rows.split_at(w);
                    a.iter().zip(b).map(|(a, b)| middle(*a, *b))
                });
                Small { width, height: height / 2, texels: texels.collect() }
            } else {
                let texels = t.chunks_exact(w).take(height as usize).flat_map(|row| {
                    row.chunks_exact(2).map(|p| middle(p[0], p[1]))
                });
                Small { width: width / 2, height, texels: texels.collect() }
            }
        };
        let small = if before == [0, 0] {
            let texels = self.texels.borrow();
            let Texels::Bytes(t) = &*texels else { return None };
            halve(bytemuck::try_cast_slice(t.get(..self.layer_len())?).ok()?, self.width, self.height)
        } else {
            let larger = self.small(before)?;
            halve(&larger.texels, larger.width, larger.height)
        };
        let small = Rc::new(small);
        self.small.borrow_mut().insert(times, small.clone());
        Some(small)
    }

    /// Values in one layer.
    pub fn layer_len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    pub fn upload(&self, source: &[u8], source_width: u32, source_height: u32, layer: u32) {
        self.changed();
        let start = self.layer_len() * layer as usize;
        let row = self.width as usize * 4;
        let copied = self.width.min(source_width) as usize * 4;
        let source_row = source_width as usize * 4;
        let rows = self.height.min(source_height) as usize;
        if source_row == 0 || row == 0 {
            return;
        }
        match &mut *self.texels.borrow_mut() {
            Texels::Bytes(texels) => {
                let decoded;
                let source = if self.dxt5 {
                    decoded = decode_dxt5(source, source_width as usize, source_height as usize);
                    &decoded[..]
                } else {
                    source
                };
                let Some(dest) = texels.get_mut(start..) else { return };
                for (d, s) in dest.chunks_exact_mut(row).zip(source.chunks_exact(source_row)).take(rows) {
                    d[..copied].copy_from_slice(&s[..copied]);
                }
            }
            Texels::Floats(texels) => {
                let Some(dest) = texels.get_mut(start..) else { return };
                for (d, s) in dest.chunks_exact_mut(row).zip(source.chunks_exact(source_row * 2)).take(rows) {
                    for (d, s) in d[..copied].iter_mut().zip(s.chunks_exact(2)) {
                        *d = half_to_f32(u16::from_le_bytes([s[0], s[1]]));
                    }
                }
            }
        }
    }
}

fn half_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let mantissa = f32::from(h & 0x3ff);
    sign * match h >> 10 & 31 {
        0 => mantissa * 2f32.powi(-24),
        31 if mantissa == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        e => (1.0 + mantissa / 1024.0) * 2f32.powi(i32::from(e) - 15),
    }
}

fn decode_dxt5(source: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0; width * height * 4];
    let across = width.div_ceil(4).max(1);
    for (i, block) in source.chunks_exact(16).enumerate() {
        let (bx, by) = (i % across * 4, i / across * 4);
        let (a0, a1) = (u32::from(block[0]), u32::from(block[1]));
        let mut alphas = [a0 as u8, a1 as u8, 0, 0, 0, 0, 0, 255];
        if a0 > a1 {
            for k in 1..7 {
                alphas[k as usize + 1] = ((a0 * (7 - k) + a1 * k) / 7) as u8;
            }
        } else {
            for k in 1..5 {
                alphas[k as usize + 1] = ((a0 * (5 - k) + a1 * k) / 5) as u8;
            }
        }
        let alpha_bits = (0..6).fold(0u64, |v, k| v | u64::from(block[2 + k]) << (8 * k));

        let expand = |c: u16| {
            let (r, g, b) = (u32::from(c >> 11), u32::from(c >> 5 & 63), u32::from(c & 31));
            [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
        };
        let c0 = expand(u16::from_le_bytes([block[8], block[9]]));
        let c1 = expand(u16::from_le_bytes([block[10], block[11]]));
        let mix = |a: u32, b: u32| [0, 1, 2].map(|k| (c0[k] * a + c1[k] * b) / 3);
        let colors = [c0, c1, mix(2, 1), mix(1, 2)];
        let color_bits = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);

        for k in 0..16 {
            let (x, y) = (bx + k % 4, by + k / 4);
            if x < width && y < height {
                let c = colors[(color_bits >> (2 * k) & 3) as usize];
                let a = alphas[(alpha_bits >> (3 * k) & 7) as usize];
                let at = (y * width + x) * 4;
                out[at..at + 4].copy_from_slice(&[c[0] as u8, c[1] as u8, c[2] as u8, a]);
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Sampler {
    pub repeat_u: bool,
    pub repeat_v: bool,
    pub linear: bool,
}

impl From<SamplerConfig> for Sampler {
    fn from(c: SamplerConfig) -> Self {
        Self {
            repeat_u: matches!(c.wrapping, Wrapping::Repeat | Wrapping::RepeatUClampV),
            repeat_v: matches!(c.wrapping, Wrapping::Repeat | Wrapping::ClampURepeatV),
            linear: c.filter != Filter::Nearest,
        }
    }
}

impl Sampler {
    pub fn new(wrap: Context3DWrapMode, filter: Context3DTextureFilter) -> Self {
        Self {
            repeat_u: matches!(wrap, Context3DWrapMode::Repeat | Context3DWrapMode::RepeatUClampV),
            repeat_v: matches!(wrap, Context3DWrapMode::Repeat | Context3DWrapMode::ClampURepeatV),
            linear: !matches!(filter, Context3DTextureFilter::Nearest),
        }
    }
}

/// A texture bound for a draw.
pub struct TextureView<'a> {
    source: &'a TextureData,
    texels: Ref<'a, Texels>,
    /// A smaller version to use instead.
    small: Option<Rc<Small>>,
    width: i32,
    height: i32,
    layer_len: usize,
    pub sampler: Sampler,
}

/// One size of a texture.
pub struct Level<'a> {
    whole: &'a [u32],
    small: Option<Rc<Small>>,
    pub width: i32,
    pub height: i32,
}

impl Level<'_> {
    pub fn texels(&self) -> &[u32] {
        self.small.as_ref().map_or(self.whole, |s| &s.texels)
    }
}

/// Texel positions either side of a coordinate, and how far between them
/// (0-255) it is. Without filtering both are the same.
#[inline(always)]
fn texel(coord: f32, size: i32, repeat: bool, linear: bool) -> (i32, i32, u32) {
    let coord = if repeat { coord - coord.floor() } else { coord };
    let at = coord * size as f32;
    let wrap = |v: i32| {
        if repeat {
            if v < 0 {
                v + size
            } else if v >= size {
                v - size
            } else {
                v
            }
        } else {
            v.clamp(0, size - 1)
        }
    };
    if linear {
        let at = ((at - 0.5) * 256.0).round();
        // A float to integer cast saturates, so any coordinate is safe here.
        let at = at as i32;
        let i = at >> 8;
        (wrap(i), wrap(i.saturating_add(1)), (at & 255) as u32)
    } else {
        let i = wrap(at.floor() as i32);
        (i, i, 0)
    }
}

impl<'a> TextureView<'a> {
    pub fn new(texture: &'a TextureData, sampler: Sampler) -> Option<Self> {
        if texture.width == 0 || texture.height == 0 {
            return None;
        }
        Some(Self {
            source: texture,
            small: None,
            texels: texture.texels.try_borrow().ok()?,
            width: texture.width as i32,
            height: texture.height as i32,
            layer_len: texture.layer_len(),
            sampler,
        })
    }

    /// Read a version halved so many times across and down.
    pub fn shrink(&mut self, times: [u8; 2]) {
        if times != [0, 0] && let Some(small) = self.source.small(times) {
            (self.width, self.height) = (small.width as i32, small.height as i32);
            self.small = Some(small);
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.source.width, self.source.height)
    }

    /// Packed texels of the first layer, halved so many times; none if they
    /// are not bytes.
    pub fn level(&self, times: [u8; 2]) -> Option<Level<'_>> {
        if times != [0, 0] {
            let small = self.source.small(times)?;
            return Some(Level { whole: &[], width: small.width as i32, height: small.height as i32, small: Some(small) });
        }
        let Texels::Bytes(t) = &*self.texels else { return None };
        let whole = bytemuck::try_cast_slice(t.get(..self.layer_len)?).ok()?;
        Some(Level { whole, small: None, width: self.source.width as i32, height: self.source.height as i32 })
    }

    pub fn flat(&self, u: f32, v: f32) -> [f32; 4] {
        self.sample(0, u, v)
    }

    /// Sample the cube face that `d` points at.
    pub fn cube(&self, d: [f32; 3]) -> [f32; 4] {
        let a = d.map(f32::abs);
        let (face, u, v, major) = if a[0] >= a[1] && a[0] >= a[2] {
            if d[0] >= 0.0 { (0, -d[2], -d[1], a[0]) } else { (1, d[2], -d[1], a[0]) }
        } else if a[1] >= a[2] {
            if d[1] >= 0.0 { (2, d[0], d[2], a[1]) } else { (3, d[0], -d[2], a[1]) }
        } else if d[2] >= 0.0 {
            (4, d[0], -d[1], a[2])
        } else {
            (5, -d[0], -d[1], a[2])
        };
        self.sample(face, (u / major + 1.0) * 0.5, (v / major + 1.0) * 0.5)
    }

    #[inline(always)]
    fn sample(&self, layer: usize, u: f32, v: f32) -> [f32; 4] {
        let s = self.sampler;
        let (x0, x1, fx) = texel(u, self.width, s.repeat_u, s.linear);
        let (y0, y1, fy) = texel(v, self.height, s.repeat_v, s.linear);
        let base = layer * self.layer_len;
        let at = |x: i32, y: i32| base + (y * self.width + x) as usize * 4;
        match &*self.texels {
            Texels::Bytes(t) => {
                let get = |x, y| -> [u32; 4] {
                    let i = at(x, y);
                    if let Some(small) = &self.small {
                        return small.texels.get(i / 4).map_or([0; 4], |p| p.to_le_bytes().map(u32::from));
                    }
                    t.get(i..i + 4).map_or([0; 4], |p| [p[0], p[1], p[2], p[3]].map(u32::from))
                };
                if fx == 0 && fy == 0 {
                    return get(x0, y0).map(|v| v as f32 * (1.0 / 255.0));
                }
                let (a, b, c, d) = (get(x0, y0), get(x1, y0), get(x0, y1), get(x1, y1));
                let (gx, gy) = (256 - fx, 256 - fy);
                let (wa, wb, wc, wd) = (gx * gy, fx * gy, gx * fy, fx * fy);
                [0, 1, 2, 3].map(|k| {
                    (a[k] * wa + b[k] * wb + c[k] * wc + d[k] * wd) as f32 * (1.0 / (65536.0 * 255.0))
                })
            }
            Texels::Floats(t) => {
                let get = |x, y| -> [f32; 4] {
                    let i = at(x, y);
                    t.get(i..i + 4).map_or([0.0; 4], |p| [p[0], p[1], p[2], p[3]])
                };
                let (a, b, c, d) = (get(x0, y0), get(x1, y0), get(x0, y1), get(x1, y1));
                let (fx, fy) = (fx as f32 / 256.0, fy as f32 / 256.0);
                [0, 1, 2, 3].map(|k| {
                    let top = a[k] + (b[k] - a[k]) * fx;
                    let bottom = c[k] + (d[k] - c[k]) * fx;
                    top + (bottom - top) * fy
                })
            }
        }
    }
}
