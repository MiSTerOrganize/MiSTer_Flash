//! Quick versions of the ordinary blits onto a 32-bit picture.
//!
//! `Bitmap::copy_pixels_with_params` decides everything again for every pixel. For a picture with a
//! palette the answer depends on the palette number and, sometimes, the pixel underneath, so here
//! the original routine is asked once for each palette number and the answers are kept. True-colour
//! pictures get the few common inks written out. Anything else returns false and is drawn by the
//! original routine. BLIT_CHECK=1 draws everything both ways and reports any difference.
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use fxhash::FxHashMap;

use super::{
    bitmap::{resolve_color_ref, resolve_palette_table, Bitmap, PaletteRef},
    drawing::{blend_color_alpha, blend_pixel, director_blend_ink0, CopyPixelsParams},
    mask::BitmapMask,
    palette_map::PaletteMap,
};
use crate::player::{geometry::IntRect, sprite::is_skew_flip};

type Rgb = (u8, u8, u8);

/// Set while the original routine runs for us.
static ORIGINAL: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Skip,
    Set([u8; 4]),
    /// Colour mixed with what is underneath, at the blit's own strength.
    Mix(Rgb),
    /// One of the inks that compute with what is underneath.
    Ink(Rgb),
}

struct Table {
    act: Vec<Act>,
    /// No entry looks at the pixel underneath.
    plain: bool,
    /// ... and none is left out either.
    solid: bool,
    /// Entries as the 4 bytes in the picture.
    pixel: Vec<[u8; 4]>,
}

thread_local! {
    static TABLES: RefCell<FxHashMap<u64, Option<std::rc::Rc<Table>>>> = RefCell::default();
    static MATTES: RefCell<FxHashMap<u64, std::rc::Rc<Vec<bool>>>> = RefCell::default();
    static COUNTS: RefCell<FxHashMap<String, u64>> = RefCell::default();
}

fn checking() -> bool {
    static C: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *C.get_or_init(|| std::env::var("BLIT_CHECK").is_ok())
}

fn hash_bytes(b: &[u8], mut h: u64) -> u64 {
    let mut c = b.chunks_exact(8);
    for w in &mut c {
        h = (h.rotate_left(5) ^ u64::from_le_bytes(w.try_into().unwrap())).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    for x in c.remainder() {
        h = (h.rotate_left(5) ^ *x as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    h
}

/// Where each destination column (or row) reads the source; -1 = nothing there.
/// The same sums, in the same order, as the original.
fn map_axis(first: i32, end: i32, limit: i32, src_a: i32, src_b: i32, size: i32, scale: f64, phase: f64, flip: bool) -> Vec<i32> {
    let (from, to) = (first.max(0), end.min(limit));
    let len = (src_b - src_a) as f64;
    (from..to)
        .map(|d| {
            let f = src_a as f64 + (d as f64 - first as f64 + phase) * scale;
            let f = if flip { src_a as f64 + len - (f - src_a as f64) } else { f };
            let s = (f.floor() as i32).clamp(src_a, src_b - 1) as u16 as i32;
            if s >= size { -1 } else { s }
        })
        .collect()
}

/// Asks the original what it does with each palette number, on several backgrounds.
fn build(dst: &Bitmap, palettes: &PaletteMap, src: &Bitmap, params: &CopyPixelsParams, mask: Option<bool>, colours: &[Rgb], bg: Rgb, fg: Rgb) -> Option<Table> {
    let n: usize = match src.bit_depth { 1 => 2, 4 => 16, _ => 256 };
    let mut row = Bitmap::new(n as u16, 1, src.bit_depth, src.original_bit_depth, 0, src.palette_ref.clone());
    row.use_alpha = src.use_alpha;
    row.trim_white_space = false;
    match src.bit_depth {
        1 => row.data[0] = 0x40,
        4 => (0..8).for_each(|i| row.data[i] = (i as u8 * 2) << 4 | (i as u8 * 2 + 1)),
        _ => (0..256).for_each(|i| row.data[i] = i as u8),
    }
    let m = mask.map(|on| BitmapMask::new(n as u16, 1, on));
    let r = IntRect::from(0, 0, n as i32, 1);
    let ask = |under: [u8; 4], blend: i32| {
        let p = CopyPixelsParams {
            mask_image: m.as_ref(), mask_offset: (0, 0), blend, original_dst_rect: None,
            color: params.color.clone(), bg_color: params.bg_color.clone(), rotation: 0.0, skew: 0.0,
            ink9_mask_bitmap: None, ..*params
        };
        let mut out = Bitmap::new(n as u16, 1, 32, 32, 0, dst.palette_ref.clone());
        out.use_alpha = dst.use_alpha;
        for c in out.data.chunks_exact_mut(4) { c.copy_from_slice(&under); }
        out.copy_pixels_with_params(palettes, &row, r.clone(), r.clone(), &p);
        out.data
    };
    const UNDER: [[u8; 4]; 4] = [[0, 0, 0, 0], [255, 255, 255, 255], [10, 100, 201, 128], [173, 58, 91, 255]];
    // A picture without transparency only ever has solid pixels underneath.
    let unders: Vec<[u8; 4]> = UNDER.iter().map(|u| if dst.use_alpha { *u } else { [u[0], u[1], u[2], 255] }).collect();
    let was = ORIGINAL.swap(true, Relaxed);
    let got: Vec<Vec<u8>> = unders.iter().map(|u| ask(*u, params.blend)).collect();
    let full = if params.blend == 100 { got[0].clone() } else { ask(unders[0], 100) };
    ORIGINAL.store(was, Relaxed);
    let alpha = params.blend as f32 / 100.0;
    let at = |v: &Vec<u8>, i: usize| -> [u8; 4] { v[i * 4..i * 4 + 4].try_into().unwrap() };
    let mut act = Vec::with_capacity(256);
    for i in 0..n {
        let g: Vec<[u8; 4]> = got.iter().map(|v| at(v, i)).collect();
        if g.iter().zip(&unders).all(|(a, b)| a == b) {
            act.push(Act::Skip);
        } else if g.iter().all(|x| *x == g[0]) {
            act.push(Act::Set(g[0]));
        } else if dst.use_alpha {
            return None;
        } else {
            let f = at(&full, i);
            let f = (f[0], f[1], f[2]);
            let fits = |make: &dyn Fn(Rgb) -> Rgb| g.iter().zip(&unders).all(|(x, u)| {
                let w = make((u[0], u[1], u[2]));
                *x == [w.0, w.1, w.2, 255]
            });
            let c = colours[i];
            if fits(&|u| blend_color_alpha(u, f, alpha)) {
                act.push(Act::Mix(f));
            } else if fits(&|u| blend_pixel(u, c, params.ink, bg, fg, true, alpha, 1.0)) {
                act.push(Act::Ink(c));
            } else {
                return None;
            }
        }
    }
    let plain = act.iter().all(|a| matches!(a, Act::Skip | Act::Set(_)));
    let solid = act.iter().all(|a| matches!(a, Act::Set(_)));
    let pixel = act.iter().map(|a| if let Act::Set(p) = a { *p } else { [0; 4] }).collect();
    Some(Table { act, plain, solid, pixel })
}

fn table(dst: &Bitmap, palettes: &PaletteMap, src: &Bitmap, params: &CopyPixelsParams, mask: Option<bool>, key: u64, colours: &[Rgb], bg: Rgb, fg: Rgb, area: usize) -> Option<std::rc::Rc<Table>> {
    let key = key ^ match mask { None => 0, Some(false) => 0x5555, Some(true) => 0xAAAA };
    if let Some(t) = TABLES.with(|t| t.borrow().get(&key).cloned()) {
        return t;
    }
    if area < 400 {
        return None; // not worth asking for
    }
    let t = build(dst, palettes, src, params, mask, colours, bg, fg).map(std::rc::Rc::new);
    TABLES.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() > 600 { m.clear(); }
        m.insert(key, t.clone());
    });
    t
}

/// The background-coloured area connected to the edges, as the original finds it. true = left out.
fn matte(src: &Bitmap, colour: &dyn Fn(usize, usize) -> Rgb, back: Rgb) -> std::rc::Rc<Vec<bool>> {
    let (w, h) = (src.width as usize, src.height as usize);
    let key = hash_bytes(&src.data, (w as u64) << 40 ^ (h as u64) << 24 ^ (back.0 as u64) << 16 ^ (back.1 as u64) << 8 ^ back.2 as u64);
    if let Some(m) = MATTES.with(|m| m.borrow().get(&key).cloned()) {
        return m;
    }
    let mut out = vec![false; w * h];
    let mut todo: Vec<(usize, usize)> = Vec::new();
    for x in 0..w { todo.push((x, 0)); todo.push((x, h - 1)); }
    for y in 0..h { todo.push((0, y)); todo.push((w - 1, y)); }
    while let Some((x, y)) = todo.pop() {
        if out[y * w + x] || colour(x, y) != back { continue; }
        out[y * w + x] = true;
        if x > 0 { todo.push((x - 1, y)); }
        if x + 1 < w { todo.push((x + 1, y)); }
        if y > 0 { todo.push((x, y - 1)); }
        if y + 1 < h { todo.push((x, y + 1)); }
    }
    let out = std::rc::Rc::new(out);
    MATTES.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() > 400 { m.clear(); }
        m.insert(key, out.clone());
    });
    out
}

/// Mixes in whole numbers (`a` of 256): at most a step or two from the original's result.
#[inline(always)]
fn mix(d: &mut [u8], c: Rgb, a: u32) {
    let m = |u: u8, s: u8| ((s as u32 * a + u as u32 * (256 - a) + 128) >> 8) as u8;
    d[0] = m(d[0], c.0); d[1] = m(d[1], c.1); d[2] = m(d[2], c.2); d[3] = 0xFF;
}

#[inline(always)]
fn put(d: &mut [u8], c: Rgb) {
    d[0] = c.0; d[1] = c.1; d[2] = c.2; d[3] = 0xFF;
}

/// Draws and returns true, or returns false having touched nothing.
pub fn blit(dst: &mut Bitmap, palettes: &PaletteMap, src: &Bitmap, dst_rect: &IntRect, src_rect: &IntRect, params: &CopyPixelsParams) -> bool {
    if ORIGINAL.load(Relaxed) {
        return false;
    }
    if !checking() {
        return go(dst, palettes, src, dst_rect, src_rect, params);
    }
    let area = ((dst_rect.right - dst_rect.left).abs() as u64) * ((dst_rect.bottom - dst_rect.top).abs() as u64);
    let mut want = dst.clone();
    let was = ORIGINAL.swap(true, Relaxed);
    want.copy_pixels_with_params(palettes, src, dst_rect.clone(), src_rect.clone(), params);
    ORIGINAL.store(was, Relaxed);
    let before = dst.data.clone();
    let done = go(dst, palettes, src, dst_rect, src_rect, params);
    let what = format!("depth {}/{} ink {} blend {} alpha {} onto {} alpha {} rot {} mask {} trim {} text {} scaled {}",
        src.bit_depth, src.original_bit_depth, params.ink, (params.blend < 100) as u8, src.use_alpha, dst.bit_depth, dst.use_alpha,
        params.rotation != 0.0 || is_skew_flip(params.skew), params.mask_image.is_some(), src.trim_white_space, params.is_text_rendering,
        (dst_rect.right - dst_rect.left) != src_rect.width() || (dst_rect.bottom - dst_rect.top) != src_rect.height());
    if done && std::env::var("BLIT_BREAK").is_ok() { dst.data[0] ^= 4; }
    let far = |a: &u8, b: &u8| a.abs_diff(*b) > 2;
    if done && want.data.iter().zip(&dst.data).any(|(a, b)| far(a, b)) {
        let i = want.data.iter().zip(&dst.data).position(|(a, b)| far(a, b)).unwrap() / 4 * 4;
        println!("BLIT differs: {what}: was {:?} want {:?} got {:?}", &before[i..i + 4], &want.data[i..i + 4], &dst.data[i..i + 4]);
    }
    if !done && dst.data != before { println!("BLIT touched: {what}"); }
    if done { dst.data = want.data; }
    COUNTS.with(|c| *c.borrow_mut().entry(format!("{} {what}", if done { "quick" } else { "SLOW" })).or_default() += area);
    done
}

/// For the test program: how much was drawn each way.
pub fn report() {
    COUNTS.with(|c| for (k, v) in c.borrow().iter() { println!("BLIT {v} {k}"); });
}

fn go(dst: &mut Bitmap, palettes: &PaletteMap, src: &Bitmap, dst_rect: &IntRect, src_rect: &IntRect, params: &CopyPixelsParams) -> bool {
    if dst.bit_depth != 32 || params.rotation.abs() > 0.1 || is_skew_flip(params.skew) || (params.ink == 9 && params.ink9_mask_bitmap.is_some()) {
        return false;
    }
    let (x0, x1) = (dst_rect.left.min(dst_rect.right), dst_rect.left.max(dst_rect.right));
    let (y0, y1) = (dst_rect.top.min(dst_rect.bottom), dst_rect.top.max(dst_rect.bottom));
    if src_rect.left < 0 || src_rect.top < 0 || src_rect.right <= src_rect.left || src_rect.bottom <= src_rect.top || src.width == 0 || src.height == 0 {
        return false;
    }
    let (scale_w, scale_h) = match &params.original_dst_rect {
        Some(o) => ((o.right - o.left) as f64, (o.bottom - o.top) as f64),
        None => ((x1 - x0) as f64, (y1 - y0) as f64),
    };
    let (sx, sy) = (src_rect.width() as f64 / scale_w, src_rect.height() as f64 / scale_h);
    if !sx.is_finite() || !sy.is_finite() {
        return false;
    }
    let phase = if sx < 1.0 || sy < 1.0 || !params.floor_rule { 0.5 } else { 0.0 };
    let (dw, dh) = (dst.width as i32, dst.height as i32);
    if x1 <= 0 || y1 <= 0 || x0 >= dw || y0 >= dh || x0 == x1 || y0 == y1 {
        return true;
    }
    let cols = map_axis(x0, x1, dw, src_rect.left, src_rect.right, src.width as i32, sx, phase, dst_rect.right < dst_rect.left);
    let rows = map_axis(y0, y1, dh, src_rect.top, src_rect.bottom, src.height as i32, sy, phase, dst_rect.bottom < dst_rect.top);
    let (x0, y0, dw) = (x0.max(0) as usize, y0.max(0) as usize, dw as usize);
    let straight = cols[0] >= 0 && *cols.last().unwrap() == cols[0] + cols.len() as i32 - 1 && cols.windows(2).all(|w| w[1] == w[0] + 1);
    let (depth, ink) = (src.original_bit_depth, params.ink);
    let alpha = params.blend as f32 / 100.0;
    let a256 = (alpha.clamp(0.0, 1.0) * 256.0).round() as u32;
    let bg = resolve_color_ref(palettes, &params.bg_color, &src.palette_ref, depth);
    let fg = resolve_color_ref(palettes, &params.color, &src.palette_ref, depth);
    let has_fg = params.fore_color_explicit || params.sprite.map_or(false, |s| s.has_fore_color);
    let has_bg = params.bg_color_explicit || params.sprite.map_or(false, |s| s.has_back_color);
    let sw = src.width as usize;
    // Does the mask let this source pixel through?
    let shows = |m: &BitmapMask, x: usize, y: usize| m.get_bit(
        (x as i32 - params.mask_offset.0).max(0) as u16, (y as i32 - params.mask_offset.1).max(0) as u16);

    if depth <= 8 {
        if !matches!(src.bit_depth, 1 | 4 | 8) {
            return false;
        }
        let colours = resolve_palette_table(palettes, &src.palette_ref, depth);
        let index = |x: usize, y: usize| -> usize {
            let i = y * sw + x;
            match src.bit_depth {
                1 => (src.data[i / 8] >> (7 - i % 8) & 1) as usize,
                4 => (src.data[i / 2] >> (if x % 2 == 0 { 4 } else { 0 }) & 15) as usize,
                _ => src.data[i] as usize,
            }
        };
        let mut key = 7u64;
        for c in &colours { key = (key.rotate_left(5) ^ (c.0 as u64 | (c.1 as u64) << 8 | (c.2 as u64) << 16)).wrapping_mul(0x517c_c1b7_2722_0a95); }
        let grey = matches!(&src.palette_ref, PaletteRef::BuiltIn(p) if p.symbol() == crate::player::symbols::builtin::BuiltInSymbol::Grayscale);
        let bg_index = if let crate::player::sprite::ColorRef::PaletteIndex(i) = &params.bg_color { *i } else { 0 };
        let flags = [src.bit_depth, depth, ink as u8, params.blend as u8, bg.0, bg.1, bg.2, fg.0, fg.1, fg.2, bg_index, src.use_alpha as u8,
            grey as u8, params.bg_color_explicit as u8, params.fore_color_explicit as u8, params.is_text_rendering as u8,
            params.sprite.map_or(0, |s| 1 + s.has_fore_color as u8 * 2 + s.has_back_color as u8 * 4), dst.use_alpha as u8];
        key = hash_bytes(&flags, key);
        let area = cols.len() * rows.len();
        let Some(open) = table(dst, palettes, src, params, params.mask_image.map(|_| true), key, &colours, bg, fg, area) else { return false };
        let shut = match params.mask_image {
            None => None,
            Some(_) => match table(dst, palettes, src, params, Some(false), key, &colours, bg, fg, area) { Some(t) => Some(t), None => return false },
        };
        let hole = (ink == 8 && src.trim_white_space && !params.is_text_rendering).then(|| matte(src, &|x, y| colours[index(x, y)], bg));
        for (r, &y) in rows.iter().enumerate() {
            if y < 0 { continue; }
            let y = y as usize;
            let line = &mut dst.data[((y0 + r) * dw + x0) * 4..][..cols.len() * 4];
            if open.plain && shut.is_none() && hole.is_none() && straight && src.bit_depth == 8 {
                let from = &src.data[y * sw + cols[0] as usize..][..cols.len()];
                if open.solid {
                    for (d, s) in line.chunks_exact_mut(4).zip(from) { d.copy_from_slice(&open.pixel[*s as usize]); }
                } else {
                    for (d, s) in line.chunks_exact_mut(4).zip(from) {
                        if let Act::Set(p) = &open.act[*s as usize] { d.copy_from_slice(p); }
                    }
                }
                continue;
            }
            for (d, &x) in line.chunks_exact_mut(4).zip(&cols) {
                if x < 0 { continue; }
                let x = x as usize;
                if let Some(h) = &hole { if h[y * sw + x] { continue; } }
                let t = match (&shut, params.mask_image) { (Some(s), Some(m)) if !shows(m, x, y) => s, _ => &open };
                match t.act[index(x, y)] {
                    Act::Skip => {}
                    Act::Set(p) => d.copy_from_slice(&p),
                    Act::Mix(c) => mix(d, c, a256),
                    Act::Ink(c) => put(d, blend_pixel((d[0], d[1], d[2]), c, ink, bg, fg, true, alpha, 1.0)),
                }
            }
        }
        return true;
    }

    // True colour.
    if params.is_text_rendering || (depth != 16 && depth != 32) || !(src.bit_depth == 32 || src.bit_depth == 16) || (depth == 32 && src.bit_depth != 32) {
        return false;
    }
    let clear = src.use_alpha && depth == 32;
    if dst.use_alpha {
        // Only the exact copy, transparency and all.
        if !(clear && ink == 0 && params.mask_image.is_none() && !has_fg && !has_bg) { return false; }
        for (r, &y) in rows.iter().enumerate() {
            if y < 0 { continue; }
            let line = &mut dst.data[((y0 + r) * dw + x0) * 4..][..cols.len() * 4];
            let from = &src.data[y as usize * sw * 4..][..sw * 4];
            for (d, &x) in line.chunks_exact_mut(4).zip(&cols) {
                if x >= 0 { d.copy_from_slice(&from[x as usize * 4..][..4]); }
            }
        }
        return true;
    }
    let keyed = ink == 36 || ink == 2;
    if !(keyed || ink == 8 || (ink == 32 && depth == 32 && params.mask_image.is_none()) || (ink == 0 && !((has_fg || has_bg) && depth == 32))) {
        return false;
    }
    let mask = if keyed { None } else { params.mask_image };
    let read = |x: usize, y: usize| -> (u8, u8, u8, u8) {
        let i = y * sw + x;
        if src.bit_depth == 32 {
            let p = &src.data[i * 4..i * 4 + 4];
            (p[0], p[1], p[2], p[3])
        } else {
            let v = u16::from_le_bytes([src.data[i * 2], src.data[i * 2 + 1]]);
            let (r, g, b) = (v >> 11, v >> 5 & 63, v & 31);
            ((r as f32 / 31.0 * 255.0) as u8, (g as f32 / 63.0 * 255.0) as u8, (b as f32 / 31.0 * 255.0) as u8, 255)
        }
    };
    let find_hole = || (ink == 8 && depth == 32 && src.trim_white_space && !clear).then(|| {
        let e = read(0, 0);
        matte(src, &|x, y| { let p = read(x, y); (p.0, p.1, p.2) }, (e.0, e.1, e.2))
    });
    // Under the picture's own mask: which parts show is known from the first time.
    if let (Some(m), Some(own), true) = (mask, &src.matte, straight && ink == 8 && depth == 32 && !clear && !(has_fg && fg != (0, 0, 0)) && params.mask_offset == (0, 0)) {
        if std::ptr::eq(m, &**own) && (m.width, m.height) == (src.width, src.height) {
            let shown = m.shown[src.trim_white_space as usize].get_or_init(|| {
                let hole = find_hole();
                super::mask::Shown::new(sw, src.height as usize, |x, y| m.get_bit(x as u16, y as u16) && !hole.as_ref().is_some_and(|h| h[y * sw + x]))
            });
            let (first, last) = (cols[0] as usize, cols[0] as usize + cols.len());
            for (r, &y) in rows.iter().enumerate() {
                if y < 0 { continue; }
                let y = y as usize;
                let line = &mut dst.data[((y0 + r) * dw + x0) * 4..][..cols.len() * 4];
                for &(a, b) in shown.line(y) {
                    let (a, b) = ((a as usize).max(first), (b as usize).min(last));
                    if a >= b { continue; }
                    let (to, from) = (&mut line[(a - first) * 4..(b - first) * 4], &src.data[(y * sw + a) * 4..(y * sw + b) * 4]);
                    if alpha >= 0.999 {
                        to.copy_from_slice(from);
                        for d in to.chunks_exact_mut(4) { d[3] = 0xFF; }
                    } else {
                        for (d, s) in to.chunks_exact_mut(4).zip(from.chunks_exact(4)) { mix(d, (s[0], s[1], s[2]), a256); }
                    }
                }
            }
            return true;
        }
    }
    let hole = find_hole();
    let solid = ink == 0 && depth == 32 && alpha >= 0.999 && !clear && mask.is_none();
    for (r, &y) in rows.iter().enumerate() {
        if y < 0 { continue; }
        let y = y as usize;
        let line = &mut dst.data[((y0 + r) * dw + x0) * 4..][..cols.len() * 4];
        if solid && straight {
            line.copy_from_slice(&src.data[(y * sw + cols[0] as usize) * 4..][..cols.len() * 4]);
            for d in line.chunks_exact_mut(4) { d[3] = 0xFF; }
            continue;
        }
        if straight && ink == 0 && depth == 32 && !clear && mask.is_none() {
            let from = &src.data[(y * sw + cols[0] as usize) * 4..][..cols.len() * 4];
            let (a, b) = (a256 as u16, 256 - a256 as u16);
            for (d, s) in line.iter_mut().zip(from) { *d = ((*s as u16 * a + *d as u16 * b).wrapping_add(128) >> 8) as u8; }
            for d in line.chunks_exact_mut(4) { d[3] = 0xFF; }
            continue;
        }
        if ink == 32 {
            for (d, &x) in line.chunks_exact_mut(4).zip(&cols) {
                if x < 0 { continue; }
                let s = &src.data[(y * sw + x as usize) * 4..][..4];
                let a = if s[3] == 255 { a256 } else { (s[3] as u32 * a256 + 127) / 255 };
                if a > 0 { mix(d, (s[0], s[1], s[2]), a); }
            }
            continue;
        }
        for (d, &x) in line.chunks_exact_mut(4).zip(&cols) {
            if x < 0 { continue; }
            let x = x as usize;
            let (r, g, b, a) = read(x, y);
            if clear && a == 0 { continue; }
            let mut c = (r, g, b);
            let mut eff = alpha;
            if keyed {
                if depth == 16 {
                    if r.abs_diff(bg.0) <= 4 && g.abs_diff(bg.1) <= 4 && b.abs_diff(bg.2) <= 4 { continue; }
                } else {
                    if c == bg { continue; }
                    if c == (0, 0, 0) { c = fg; }
                    if clear { eff = a as f32 / 255.0 * alpha; }
                }
            } else {
                if let Some(m) = mask { if !shows(m, x, y) { continue; } }
                if ink == 8 {
                    if let Some(h) = &hole { if h[y * sw + x] { continue; } }
                    if depth == 32 && has_fg && fg != (0, 0, 0) { c = Bitmap::apply_forecolor_tint(c, fg); }
                    if clear { eff = a as f32 / 255.0 * alpha; }
                } else if depth == 32 {
                    let u = (d[0], d[1], d[2]);
                    let s = if clear { a as f32 / 255.0 } else { 1.0 };
                    if alpha < 0.999 && clear { put(d, director_blend_ink0(u, c, s, alpha)); continue; }
                    eff = s * alpha;
                }
            }
            if eff >= 0.999 { put(d, c) } else { mix(d, c, if clear { (eff.clamp(0.0, 1.0) * 256.0 + 0.5) as u32 } else { a256 }) }
        }
    }
    true
}

/// Fills a rectangle of a 32-bit picture, or returns false for other pictures.
pub fn rect(dst: &mut Bitmap, x1: i32, y1: i32, x2: i32, y2: i32, c: Rgb) -> bool {
    if dst.bit_depth != 32 {
        return false;
    }
    let (w, h) = (dst.width as i32, dst.height as i32);
    let (x1, x2, y1, y2) = (x1.max(0), x2.min(w), y1.max(0), y2.min(h));
    if x1 < x2 && y1 < y2 {
        dst.matte = None;
        let n = (x2 - x1) as usize * 4;
        let first = (y1 * w + x1) as usize * 4;
        for p in dst.data[first..first + n].chunks_exact_mut(4) { put(p, c); }
        for y in y1 + 1..y2 {
            dst.data.copy_within(first..first + n, (y * w + x1) as usize * 4);
        }
    }
    true
}

/// The same for an 8x8 pattern of two colours, or a colour mixed with what is there.
pub fn pattern(dst: &mut Bitmap, x1: i32, y1: i32, x2: i32, y2: i32, pattern: &[u8; 8], fore: Rgb, back: Rgb, alpha: f32) -> bool {
    if dst.bit_depth != 32 {
        return false;
    }
    let (w, h) = (dst.width as i32, dst.height as i32);
    let (left, right, top, bottom) = (x1.max(0), x2.min(w), y1.max(0), y2.min(h));
    if left >= right || top >= bottom {
        return true;
    }
    if (right - left) * (bottom - top) < 400 {
        return false; // not worth the tables
    }
    dst.matte = None;
    let table = |c: Rgb| {
        let mut t = Box::new([[0u8; 4]; 256]);
        for (v, t) in t.iter_mut().enumerate() {
            let m = blend_color_alpha((v as u8, v as u8, v as u8), c, alpha);
            *t = [m.0, m.1, m.2, 0];
        }
        t
    };
    let (fore, back) = (table(fore), table(back));
    for y in top..bottom {
        let row = pattern[(y - y1).rem_euclid(8) as usize];
        let line = &mut dst.data[(y * w + left) as usize * 4..][..(right - left) as usize * 4];
        let mix = |p: &mut [u8; 4], t: &[[u8; 4]; 256]| *p = [t[p[0] as usize][0], t[p[1] as usize][1], t[p[2] as usize][2], 0xFF];
        let line = line.as_chunks_mut::<4>().0;
        match row {
            0xFF => line.iter_mut().for_each(|p| mix(p, &fore)),
            0 => line.iter_mut().for_each(|p| mix(p, &back)),
            _ => {
                let first = (left - x1) as u32;
                for (i, p) in line.iter_mut().enumerate() {
                    mix(p, if row >> (7 - (i as u32 + first) % 8) & 1 != 0 { &fore } else { &back });
                }
            }
        }
    }
    true
}

thread_local! {
    static SHAPES: RefCell<(usize, FxHashMap<Vec<u32>, std::rc::Rc<Bitmap>>)> = RefCell::default();
}

/// A vector shape on a clear picture of its own, kept so that it is drawn only once.
pub fn shape(v: &crate::player::cast_member::VectorShapeMember, w: i32, h: i32, palettes: &PaletteMap) -> std::rc::Rc<Bitmap> {
    let rgb = |c: Rgb| (c.0 as u32) << 16 | (c.1 as u32) << 8 | c.2 as u32;
    let mut key = vec![w as u32, h as u32, rgb(v.stroke_color), rgb(v.fill_color), rgb(v.end_color), v.stroke_width.to_bits(), v.fill_mode, v.closed as u32];
    for p in &v.vertices {
        key.extend([p.x, p.y, p.handle1_x, p.handle1_y, p.handle2_x, p.handle2_y].map(f32::to_bits));
    }
    if let Some(b) = SHAPES.with(|s| s.borrow().1.get(&key).cloned()) {
        return b;
    }
    let mut b = Bitmap::new(w as u16, h as u16, 32, 32, 0, PaletteRef::BuiltIn(super::bitmap::get_system_default_palette()));
    b.data.fill(0);
    b.use_alpha = true;
    b.draw_vector_shape(v, IntRect::from_tuple((0, 0, w, h)), palettes, 1.0);
    let b = std::rc::Rc::new(b);
    SHAPES.with(|s| {
        let mut s = s.borrow_mut();
        s.0 += b.data.len();
        if s.0 > 24 << 20 { s.1.clear(); s.0 = b.data.len(); }
        s.1.insert(key, b.clone());
    });
    b
}
