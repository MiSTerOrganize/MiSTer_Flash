//! Path filling for the Cortex-A9.
//!
//! tiny-skia's own filler pushes every pixel through a generic pipeline that
//! has no fast version for 32-bit ARM. This one keeps to what Flash content
//! needs: Flash's 4x4 sample grid (1x1 when smoothing is off), integer blending on packed premultiplied RGBA, and
//! plain writes for the solid inside of shapes.
//!
//! Coverage and alpha scales run 0..=256, so 256 means "all of it".

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tiny_skia as sk;

/// Gradient positions use 20 fraction bits.
const T_ONE: i32 = 1 << 20;

/// Edges further out than this are pulled in to it, so that positions fit 16.16.
const FAR: f32 = 16000.0;

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Edge {
    /// Position at the current sub-scanline and step to the next, 16.16.
    x: i32,
    dx: i32,
    /// One past the last sub-scanline.
    end: i32,
    winding: i32,
    /// The next edge starting on the same sub-scanline.
    next: u32,
}

/// Reusable scratch memory.
#[derive(Default)]
pub struct Raster {
    edges: Vec<Edge>,
    /// First edge starting on each sub-scanline; all NONE between fills.
    starts: Vec<u32>,
    active: Vec<Edge>,
    /// Change of coverage at each x, and a bit for each x that has one.
    cover: Vec<i32>,
    marks: Vec<u32>,
    line: Vec<u32>,
    kept: Kept,
}

/// A run of equal coverage on one line.
#[derive(Clone, Copy, Debug)]
struct Run {
    y: u16,
    x0: u16,
    x1: u16,
    cov: u16,
}

/// Everything besides the path itself that decides where a shape's runs lie.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Placement {
    pub ts: sk::Transform,
    /// For strokes: the object's own transform and the width. Zero for fills.
    pub object: sk::Transform,
    pub width: f32,
    pub winding: bool,
}

impl Placement {
    /// A number that stands for this part drawn here in a picture of this size.
    fn key(&self, part: &Part, size: (u32, u32), smooth: bool) -> u64 {
        let (t, o) = (&self.ts, &self.object);
        let floats = [t.sx, t.kx, t.ky, t.sy, t.tx, t.ty, o.sx, o.kx, o.ky, o.sy, o.tx, o.ty, self.width];
        let flags = u32::from(self.winding) | u32::from(smooth) << 1;
        let mut key = 0u64;
        for word in floats.map(f32::to_bits).into_iter().chain([part.0 as u32, size.0, size.1, flags]) {
            key = (key ^ u64::from(word)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            key ^= key >> 32;
        }
        key
    }
}

/// One fill or stroke of a shape; tells its runs from those of the others.
#[derive(Debug)]
pub struct Part(usize);

impl Default for Part {
    fn default() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// The keys are mixed well enough already.
#[derive(Default)]
struct AsIs(u64);

impl Hasher for AsIs {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {
        unreachable!("only u64 keys");
    }
    fn write_u64(&mut self, key: u64) {
        self.0 = key;
    }
}

/// How many runs (8 bytes each) and places to remember. Twice this at most.
const MAX_RUNS: usize = 1 << 20;
const MAX_PLACES: usize = 1 << 15;

/// The runs of shapes that were drawn in the same place more than once.
/// Scenery stands still and animations go round, so most drawing is a repeat.
///
/// Each half fills up in turn and then replaces the older one, which lets go
/// of whatever has not been drawn for a while.
#[derive(Default)]
struct Kept {
    new: Half,
    old: Half,
}

#[derive(Default)]
struct Half {
    /// Places drawn once so far.
    seen: HashSet<u64, BuildHasherDefault<AsIs>>,
    runs: HashMap<u64, Rc<[Run]>, BuildHasherDefault<AsIs>>,
    size: usize,
}

impl Kept {
    fn get(&mut self, key: u64) -> Option<Rc<[Run]>> {
        if let Some(runs) = self.new.runs.get(&key) {
            return Some(runs.clone());
        }
        let runs = self.old.runs.remove(&key)?;
        self.put(key, runs.clone());
        Some(runs)
    }

    fn put(&mut self, key: u64, runs: Rc<[Run]>) {
        if self.new.size + runs.len() > MAX_RUNS || self.new.runs.len() >= MAX_PLACES {
            self.old = std::mem::take(&mut self.new);
        }
        self.new.size += runs.len();
        self.new.runs.insert(key, runs);
    }

    /// Whether this place was drawn before; remembers that it is now.
    fn seen(&mut self, key: u64) -> bool {
        if self.new.seen.remove(&key) || self.old.seen.remove(&key) {
            return true;
        }
        if self.new.seen.len() >= MAX_PLACES {
            self.old.seen = std::mem::take(&mut self.new.seen);
        }
        self.new.seen.insert(key);
        false
    }
}

pub enum Source<'a> {
    Solid(u32),
    Gradient(&'a Gradient),
    Bitmap(&'a Bitmap<'a>),
}

// ---------------------------------------------------------------------------
// Pixels: premultiplied RGBA packed in memory order
// ---------------------------------------------------------------------------

/// Multiply all four channels by `k`/256, rounded.
#[inline(always)]
fn scale(p: u32, k: u32) -> u32 {
    const M: u32 = 0x00FF_00FF;
    const R: u32 = 0x0080_0080;
    let even = ((p & M) * k + R) >> 8 & M;
    let odd = (((p >> 8) & M) * k + R) & !M;
    even | odd
}

/// Multiply all four channels by `k`/255, exactly rounded.
#[inline(always)]
fn scale255(p: u32, k: u32) -> u32 {
    const M: u32 = 0x00FF_00FF;
    const R: u32 = 0x0080_0080;
    let even = (p & M) * k + R;
    let odd = ((p >> 8) & M) * k + R;
    let even = (even + ((even >> 8) & M)) >> 8 & M;
    let odd = (odd + ((odd >> 8) & M)) & !M;
    even | odd
}

/// `s` over `d`. Saturates per channel, since rounding can pass 255 by one.
#[inline(always)]
fn over(s: u32, d: u32) -> u32 {
    let d = scale255(d, 255 - (s >> 24));
    let sum = s.wrapping_add(d);
    // Carry out of any channel?
    let carry = ((s & d) | ((s | d) & !sum)) & 0x8080_8080;
    if carry == 0 {
        return sum;
    }
    let mut out = [0; 4];
    for (o, (a, b)) in out.iter_mut().zip(s.to_le_bytes().into_iter().zip(d.to_le_bytes())) {
        *o = a.saturating_add(b);
    }
    u32::from_le_bytes(out)
}

/// Pack a straight-alpha colour.
pub fn premultiply(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let m = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
    u32::from_le_bytes([m(r), m(g), m(b), a])
}

fn pixels(target: &mut sk::Pixmap) -> &mut [u32] {
    bytemuck::cast_slice_mut(target.data_mut())
}

/// Split a mask into stretches that are all shut (left out), all open, or
/// something between, so the first two can be drawn without looking at it.
fn mask_runs(mask: &[u8], mut f: impl FnMut(std::ops::Range<usize>, bool)) {
    let kind = |i: usize| match mask.get(i..i + 4) {
        Some(&[a, b, c, d]) => match u32::from_ne_bytes([a, b, c, d]) {
            0 => 0,
            u32::MAX => 1,
            _ => 2,
        },
        _ => 2,
    };
    let mut at = 0;
    while at < mask.len() {
        let (from, k) = (at, kind(at));
        at += 4;
        while at < mask.len() && kind(at) == k {
            at += 4;
        }
        if k != 0 {
            f(from..at.min(mask.len()), k == 1);
        }
    }
}

fn blend_solid(row: &mut [u32], color: u32, cov: u32, mask: Option<&[u8]>) {
    if let Some(mask) = mask {
        mask_runs(mask, |part, open| {
            if open {
                return blend_solid(&mut row[part], color, cov, None);
            }
            for (d, m) in row[part.clone()].iter_mut().zip(&mask[part]) {
                let m = u32::from(*m);
                if m != 0 {
                    *d = over(scale(color, cov * (m + (m >> 7)) >> 8), *d);
                }
            }
        });
        return;
    }
    let color = if cov == 256 { color } else { scale(color, cov) };
    if color >> 24 == 255 {
        row.fill(color);
        return;
    }
    over_all(row, |_| color);
}

/// `over` for a whole row, eight pixels at a time so that the compiler can use
/// vector instructions. `source` gives the pixel to put over pixel `i`.
#[inline(always)]
fn over_all(row: &mut [u32], source: impl Fn(usize) -> u32) {
    let (eights, rest) = row.as_chunks_mut::<8>();
    let done = eights.len() * 8;
    for (n, d) in eights.iter_mut().enumerate() {
        let s: [u32; 8] = std::array::from_fn(|i| source(n * 8 + i));
        let mut under = [0; 8];
        for i in 0..8 {
            under[i] = scale255(d[i], 255 - (s[i] >> 24));
        }
        let (s, under): ([u8; 32], [u8; 32]) = (bytemuck::cast(s), bytemuck::cast(under));
        let mut sum = [0; 32];
        for i in 0..32 {
            sum[i] = s[i].saturating_add(under[i]);
        }
        *d = bytemuck::cast(sum);
    }
    for (i, d) in rest.iter_mut().enumerate() {
        *d = over(source(done + i), *d);
    }
}

pub fn blend_line(row: &mut [u32], line: &[u32], cov: u32, mask: Option<&[u8]>) {
    if let Some(mask) = mask {
        mask_runs(mask, |part, open| {
            if open {
                return blend_line(&mut row[part.clone()], &line[part], cov, None);
            }
            for ((d, s), m) in row[part.clone()].iter_mut().zip(&line[part.clone()]).zip(&mask[part]) {
                let m = u32::from(*m);
                if m != 0 {
                    *d = over(scale(*s, cov * (m + (m >> 7)) >> 8), *d);
                }
            }
        });
    } else if cov == 256 {
        // Pictures are mostly solid with see-through surroundings.
        for (d, s) in row.chunks_mut(8).zip(line.chunks(8)) {
            let (all, any) = s.iter().fold((u32::MAX, 0), |(all, any), p| (all & p, any | p));
            if all >> 24 == 255 {
                d.copy_from_slice(s);
            } else if any >> 24 != 0 {
                over_all(d, |i| s[i]);
            }
        }
    } else {
        over_all(row, |i| scale(line[i], cov));
    }
}

/// Draw a layer over a target of the same size.
pub fn draw_layer(target: &mut sk::Pixmap, layer: &sk::Pixmap) {
    blend_line(pixels(target), bytemuck::cast_slice(layer.data()), 256, None);
}

// ---------------------------------------------------------------------------
// Edges
// ---------------------------------------------------------------------------

struct Builder<'a> {
    edges: &'a mut Vec<Edge>,
    starts: &'a mut [u32],
    /// The sub-scanlines used so far.
    top: i32,
    bottom: i32,
    ts: sk::Transform,
    sub: f32,
    last: i32,
    start: (f32, f32),
    at: (f32, f32),
}

impl Builder<'_> {
    fn map(&self, p: sk::Point) -> (f32, f32) {
        let t = &self.ts;
        (p.x * t.sx + p.y * t.kx + t.tx, p.x * t.ky + p.y * t.sy + t.ty)
    }

    fn line_to(&mut self, to: (f32, f32)) {
        let from = std::mem::replace(&mut self.at, to);
        if from.0.abs() < FAR && to.0.abs() < FAR {
            self.edge(from, to);
        } else if from.0.is_finite() && from.1.is_finite() && to.0.is_finite() && to.1.is_finite() {
            // Cut where it crosses the limits; the parts outside go straight
            // along them, which looks the same from inside the picture.
            let cross = |x: f32| ((x - from.0) / (to.0 - from.0)).clamp(0.0, 1.0);
            let (a, b) = (cross(-FAR), cross(FAR));
            let point = |t: f32| {
                let x = from.0 + (to.0 - from.0) * t;
                (x.clamp(-FAR, FAR), from.1 + (to.1 - from.1) * t)
            };
            let clamp = |p: (f32, f32)| (p.0.clamp(-FAR, FAR), p.1);
            // NaN when the line is vertical: then there is nothing to cut.
            let (a, b) = if a <= b { (point(a), point(b)) } else if a > b { (point(b), point(a)) } else { (clamp(from), clamp(from)) };
            self.edge(clamp(from), a);
            self.edge(a, b);
            self.edge(b, clamp(to));
        }
    }

    #[inline(always)]
    fn edge(&mut self, from: (f32, f32), to: (f32, f32)) {
        let (winding, (x0, y0), (x1, y1)) = if from.1 <= to.1 { (1, from, to) } else { (-1, to, from) };
        // The first sub-scanline whose centre is at or below y: ceil(y - 0.5),
        // in 1/256ths. `as` keeps huge values safe.
        let line = |y: f32| ((y * self.sub * 256.0) as i32).saturating_add(127) >> 8;
        let start = line(y0).max(0);
        let end = line(y1).min(self.last);
        if start >= end {
            return;
        }
        let slope = (x1 - x0) / (y1 - y0);
        // Rounding of y above can put the centre just outside the line.
        let x = (x0 + ((start as f32 + 0.5) / self.sub - y0) * slope).clamp(x0.min(x1), x0.max(x1));
        let next = std::mem::replace(&mut self.starts[start as usize], self.edges.len() as u32);
        self.edges.push(Edge {
            x: (x * 65536.0) as i32,
            dx: (slope / self.sub * 65536.0) as i32,
            end,
            winding,
            next,
        });
        self.top = self.top.min(start);
        self.bottom = self.bottom.max(end);
    }

    fn quad_to(&mut self, c: (f32, f32), p: (f32, f32)) {
        let a = self.at;
        let bend = (a.0 - 2.0 * c.0 + p.0).abs().max((a.1 - 2.0 * c.1 + p.1).abs()) * 0.25;
        let n = pieces(bend);
        for i in 1..n {
            let t = i as f32 / n as f32;
            let (k0, k1, k2) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
            self.line_to((k0 * a.0 + k1 * c.0 + k2 * p.0, k0 * a.1 + k1 * c.1 + k2 * p.1));
        }
        self.line_to(p);
    }

    fn cubic_to(&mut self, c: (f32, f32), d: (f32, f32), p: (f32, f32)) {
        let a = self.at;
        let bend = |a: f32, c: f32, d: f32, p: f32| (a - 2.0 * c + d).abs().max((c - 2.0 * d + p).abs());
        let n = pieces(bend(a.0, c.0, d.0, p.0).max(bend(a.1, c.1, d.1, p.1)) * 0.75);
        for i in 1..n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let k = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            self.line_to((
                k[0] * a.0 + k[1] * c.0 + k[2] * d.0 + k[3] * p.0,
                k[0] * a.1 + k[1] * c.1 + k[2] * d.1 + k[3] * p.1,
            ));
        }
        self.line_to(p);
    }
}

/// Line count that keeps a curve within 1/32 of a pixel. Chords all lie inside
/// the curve, so a looser limit visibly shrinks round shapes.
fn pieces(bend: f32) -> u32 {
    ((bend * 32.0).sqrt().ceil() as u32).clamp(1, 64)
}

/// Put `e` in x order among the first `len` edges, moving later ones up one.
#[inline(always)]
fn insert(edges: &mut [Edge], len: usize, e: Edge) {
    let mut at = len;
    while at > 0 && edges[at - 1].x > e.x {
        edges[at] = edges[at - 1];
        at -= 1;
    }
    edges[at] = e;
}

impl Raster {
    /// Collect the path's edges and return the sub-scanlines they cover.
    fn build(&mut self, path: &sk::Path, ts: sk::Transform, size: (u32, u32), sub: i32) -> std::ops::Range<i32> {
        self.edges.clear();
        if let Some(b) = path.bounds().transform(ts)
            && (b.right() <= 0.0 || b.bottom() <= 0.0 || b.left() >= size.0 as f32 || b.top() >= size.1 as f32)
        {
            return 0..0;
        }
        let last = size.1 as i32 * sub;
        if self.starts.len() < last as usize {
            self.starts.resize(last as usize, NONE);
        }
        let mut b = Builder {
            edges: &mut self.edges,
            starts: &mut self.starts,
            top: last,
            bottom: 0,
            ts,
            sub: sub as f32,
            last,
            start: (0.0, 0.0),
            at: (0.0, 0.0),
        };
        for segment in path.segments() {
            match segment {
                sk::PathSegment::MoveTo(p) => {
                    b.line_to(b.start);
                    b.start = b.map(p);
                    b.at = b.start;
                }
                sk::PathSegment::LineTo(p) => b.line_to(b.map(p)),
                sk::PathSegment::QuadTo(c, p) => b.quad_to(b.map(c), b.map(p)),
                sk::PathSegment::CubicTo(c, d, p) => b.cubic_to(b.map(c), b.map(d), b.map(p)),
                sk::PathSegment::Close => b.line_to(b.start),
            }
        }
        b.line_to(b.start);
        b.top..b.bottom
    }

    /// Call `emit(y, x0, x1, coverage)` for each run of equal, non-zero coverage.
    fn scan(
        &mut self,
        path: &sk::Path,
        ts: sk::Transform,
        size: (u32, u32),
        rule: sk::FillRule,
        smooth: bool,
        mut emit: impl FnMut(usize, usize, usize, u32),
    ) {
        let (sub, shift) = if smooth { (4, 2) } else { (1, 0) };
        let lines = self.build(path, ts, size, sub);
        if lines.is_empty() {
            return;
        }
        let width = size.0 as usize;
        let Self {
            edges,
            starts,
            active,
            cover,
            marks,
            ..
        } = self;
        cover.resize(width + 2, 0);
        marks.resize(width / 32 + 1, 0);
        active.clear();
        let inside_mask = if rule == sk::FillRule::EvenOdd { 1 } else { !0 };
        let limit = (width as i32) << 8;
        let step = if smooth { 64 } else { 256 };

        for y in lines.start / sub..(lines.end + sub - 1) / sub {
            for s in y * sub..(y + 1) * sub {
                // Drop the edges that ended and put the rest in order. They are
                // nearly in order from the line above, so insertion is quick.
                let mut kept = 0;
                for i in 0..active.len() {
                    let e = active[i];
                    if e.end > s {
                        insert(active, kept, e);
                        kept += 1;
                    }
                }
                active.truncate(kept);
                let mut at = std::mem::replace(&mut starts[s as usize], NONE);
                while at != NONE {
                    let e = edges[at as usize];
                    at = e.next;
                    active.push(e);
                    let last = active.len() - 1;
                    insert(active, last, e);
                }
                if active.is_empty() {
                    continue;
                }
                let mut winding = 0;
                let mut from = 0;
                for e in active.iter_mut() {
                    let mut x = (e.x >> 8).clamp(0, limit);
                    // Flash samples a 4x4 grid (1x1 unsmoothed): snap to it.
                    x = (x + (step >> 1) - 1) & !(step - 1);
                    e.x = e.x.wrapping_add(e.dx);
                    let was = winding & inside_mask;
                    winding += e.winding;
                    let is = winding & inside_mask;
                    if was == 0 && is != 0 {
                        from = x;
                    } else if was != 0 && is == 0 && x > from {
                        let (ia, fa) = ((from >> 8) as usize, from & 255);
                        let (ib, fb) = ((x >> 8) as usize, x & 255);
                        cover[ia] += 256 - fa;
                        cover[ia + 1] += fa;
                        cover[ib] -= 256 - fb;
                        cover[ib + 1] -= fb;
                        for i in [ia, ib] {
                            marks[i / 32] |= 1 << (i % 32);
                            // The neighbour's bit; past the end never matters.
                            if let Some(m) = marks.get_mut((i + 1) / 32) {
                                *m |= 1 << ((i + 1) % 32);
                            }
                        }
                    }
                }
            }
            let mut sum = 0;
            let mut x0 = 0;
            for (w, word) in marks.iter_mut().enumerate() {
                let mut bits = std::mem::take(word);
                while bits != 0 {
                    let x = w * 32 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let cov = sum >> shift;
                    if cov > 0 && x0 < width {
                        emit(y as usize, x0, x.min(width), cov.min(256) as u32);
                    }
                    if let Some(c) = cover.get_mut(x) {
                        sum += std::mem::take(c);
                    }
                    x0 = x;
                }
            }
            cover[width] = 0;
            cover[width + 1] = 0;
        }
    }

    /// `scan` for a shape that may have been in this place before. `outline` makes
    /// the path to fill and its transform.
    fn scan_cached(
        &mut self,
        part: &Part,
        at: &Placement,
        outline: impl FnOnce() -> Option<(sk::Path, sk::Transform)>,
        path: Option<&sk::Path>,
        size: (u32, u32),
        smooth: bool,
        mut emit: impl FnMut(usize, usize, usize, u32),
    ) {
        let key = at.key(part, size, smooth);
        if let Some(runs) = self.kept.get(key) {
            for r in runs.iter() {
                emit(r.y.into(), r.x0.into(), r.x1.into(), r.cov.into());
            }
            return;
        }
        let keep = size.0.max(size.1) < 65536 && self.kept.seen(key);
        let made;
        let (path, ts) = match path {
            Some(path) => (path, at.ts),
            None => match outline() {
                Some(o) => {
                    made = o;
                    (&made.0, made.1)
                }
                None => return,
            },
        };
        let rule = if at.winding { sk::FillRule::Winding } else { sk::FillRule::EvenOdd };
        let mut runs = Vec::new();
        self.scan(path, ts, size, rule, smooth, |y, x0, x1, cov| {
            if keep {
                runs.push(Run { y: y as u16, x0: x0 as u16, x1: x1 as u16, cov: cov as u16 });
            }
            emit(y, x0, x1, cov);
        });
        if keep && runs.len() <= MAX_RUNS / 8 {
            self.kept.put(key, runs.into());
        }
    }

    /// Fill a path that is not kept.
    #[expect(clippy::too_many_arguments)]
    pub fn fill(
        &mut self,
        target: &mut sk::Pixmap,
        mask: Option<&sk::Mask>,
        path: &sk::Path,
        ts: sk::Transform,
        rule: sk::FillRule,
        smooth: bool,
        source: &Source<'_>,
    ) {
        let size = (target.width(), target.height());
        self.paint(target, mask, source, |raster, emit| raster.scan(path, ts, size, rule, smooth, emit));
    }

    /// Fill part of a shape. `path` is a fill's own path; strokes give None
    /// and an `outline` to make theirs.
    #[expect(clippy::too_many_arguments)]
    pub fn fill_cached(
        &mut self,
        target: &mut sk::Pixmap,
        mask: Option<&sk::Mask>,
        part: &Part,
        at: &Placement,
        path: Option<&sk::Path>,
        outline: impl FnOnce() -> Option<(sk::Path, sk::Transform)>,
        smooth: bool,
        source: &Source<'_>,
    ) {
        let size = (target.width(), target.height());
        self.paint(target, mask, source, |raster, emit| {
            raster.scan_cached(part, at, outline, path, size, smooth, emit);
        });
    }

    /// Paint the runs that `scan` gives.
    #[inline(always)]
    fn paint(
        &mut self,
        target: &mut sk::Pixmap,
        mask: Option<&sk::Mask>,
        source: &Source<'_>,
        scan: impl FnOnce(&mut Self, &mut dyn FnMut(usize, usize, usize, u32)),
    ) {
        if matches!(source, Source::Solid(c) if c >> 24 == 0) {
            return;
        }
        let width = target.width() as usize;
        let px = pixels(target);
        let mask = mask.map(sk::Mask::data);
        let mut line = std::mem::take(&mut self.line);
        line.resize(width, 0);
        scan(self, &mut |y, x0, x1, cov| {
            let at = y * width;
            let row = &mut px[at + x0..at + x1];
            let mask = mask.map(|m| &m[at + x0..at + x1]);
            let line = &mut line[..x1 - x0];
            match source {
                Source::Solid(color) => blend_solid(row, *color, cov, mask),
                Source::Gradient(g) => {
                    g.line(x0, y, line);
                    blend_line(row, line, cov, mask);
                }
                Source::Bitmap(b) => {
                    b.line(x0, y, line);
                    blend_line(row, line, cov * b.opacity >> 8, mask);
                }
            }
        });
        self.line = line;
    }

    /// Add the path to a mask (union).
    pub fn cover(
        &mut self,
        mask: &mut sk::Mask,
        part: Option<&Part>,
        path: &sk::Path,
        ts: sk::Transform,
        smooth: bool,
    ) {
        let size = (mask.width(), mask.height());
        let width = size.0 as usize;
        let data = mask.data_mut();
        let emit = |y: usize, x0: usize, x1: usize, cov: u32| {
            let row = &mut data[y * width + x0..y * width + x1];
            if cov == 256 {
                row.fill(255);
            } else {
                for m in row {
                    *m = 255 - ((255 - u32::from(*m)) * (256 - cov) >> 8) as u8;
                }
            }
        };
        match part {
            Some(part) => {
                let at = Placement { ts, object: sk::Transform::identity(), width: 0.0, winding: true };
                self.scan_cached(part, &at, || None, Some(path), size, smooth, emit);
            }
            None => self.scan(path, ts, size, sk::FillRule::Winding, smooth, emit),
        }
    }
}

// ---------------------------------------------------------------------------
// Gradients
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum Spread {
    Pad,
    Reflect,
    Repeat,
}

/// A gradient's packed colours; entry i covers positions i/256 to (i + 1)/256.
#[derive(Debug)]
pub struct Colors {
    lut: [u32; 256],
    /// Neighbouring entries differ enough that in-between colours are needed.
    coarse: bool,
}

impl Colors {
    pub fn new(lut: [u32; 256]) -> Self {
        let coarse = lut.windows(2).any(|w| {
            let (a, b) = (w[0].to_le_bytes(), w[1].to_le_bytes());
            a.into_iter().zip(b).any(|(a, b)| a.abs_diff(b) > 2)
        });
        Self { lut, coarse }
    }
}

pub struct Gradient {
    colors: Rc<Colors>,
    /// Output pixels -> the gradient's own space, where it spans -1..1.
    inverse: sk::Transform,
    /// Focal point for radial gradients.
    focal: Option<f32>,
    spread: Spread,
}

#[inline(always)]
fn wrap(t: i32, spread: Spread) -> usize {
    let t = match spread {
        Spread::Pad => t.clamp(0, T_ONE),
        Spread::Repeat => t & (T_ONE - 1),
        Spread::Reflect => {
            let t = t & (2 * T_ONE - 1);
            if t > T_ONE { 2 * T_ONE - t } else { t }
        }
    };
    t as usize
}

impl Gradient {
    /// None when `ts` squashes the gradient flat.
    pub fn new(ts: sk::Transform, focal: Option<f32>, spread: Spread, colors: Rc<Colors>) -> Option<Self> {
        Some(Self {
            colors,
            inverse: ts.invert()?,
            focal: focal.map(|f| f.clamp(-0.998, 0.998)),
            spread,
        })
    }

    /// The colour at `t`, 0..=T_ONE.
    #[inline(always)]
    fn color(&self, t: usize) -> u32 {
        if self.colors.coarse {
            // Entries sit at the middle of what they cover.
            let p = (t >> 4).clamp(128, 255 * 256 + 128) - 128;
            let i = p >> 8;
            mix(self.colors.lut[i], self.colors.lut[(i + 1).min(255)], p as u32 & 255)
        } else {
            self.colors.lut[(t >> 12).min(255)]
        }
    }

    fn line(&self, x: usize, y: usize, out: &mut [u32]) {
        let m = &self.inverse;
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let gx = px * m.sx + py * m.kx + m.tx;
        let gy = px * m.ky + py * m.sy + m.ty;
        let Some(focal) = self.focal else {
            let (t, dt) = ((gx + 1.0) * 0.5, m.sx * 0.5);
            let end = t + dt * out.len() as f32;
            if t.abs() < 1000.0 && end.abs() < 1000.0 {
                let mut t = (t * T_ONE as f32) as i32;
                let dt = (dt * T_ONE as f32) as i32;
                // Chosen once, so each loop is simple.
                match self.spread {
                    Spread::Pad => self.run(out, &mut t, dt, Spread::Pad),
                    Spread::Reflect => self.run(out, &mut t, dt, Spread::Reflect),
                    Spread::Repeat => self.run(out, &mut t, dt, Spread::Repeat),
                }
            } else {
                for (i, o) in out.iter_mut().enumerate() {
                    *o = self.at(t + dt * i as f32);
                }
            }
            return;
        };
        if focal == 0.0 {
            for (i, o) in out.iter_mut().enumerate() {
                let (x, y) = (gx + m.sx * i as f32, gy + m.ky * i as f32);
                *o = self.at((x * x + y * y).sqrt());
            }
        } else {
            let k = 1.0 - focal * focal;
            for (i, o) in out.iter_mut().enumerate() {
                let (x, y) = (gx + m.sx * i as f32 - focal, gy + m.ky * i as f32);
                *o = self.at((x * focal + (x * x + y * y * k).sqrt()) / k);
            }
        }
    }

    #[inline(always)]
    fn run(&self, out: &mut [u32], t: &mut i32, dt: i32, spread: Spread) {
        for o in out {
            *o = self.color(wrap(*t, spread));
            *t = t.wrapping_add(dt);
        }
    }

    #[inline(always)]
    fn at(&self, t: f32) -> u32 {
        let t = match self.spread {
            Spread::Pad => t.clamp(0.0, 1.0),
            _ if t.abs() < 1000.0 => t,
            _ => t % 2.0,
        };
        self.color(wrap((t * T_ONE as f32) as i32, self.spread))
    }
}

// ---------------------------------------------------------------------------
// Bitmaps
// ---------------------------------------------------------------------------

/// Channel multipliers in 1/256ths, and offsets.
#[derive(Clone, Copy)]
pub struct Tint {
    pub multiply: [i32; 4],
    pub add: [i32; 4],
}

/// Pixels of a row done together.
const PART: usize = 64;

pub struct Bitmap<'a> {
    data: &'a [u32],
    width: i32,
    height: i32,
    /// Output pixels -> bitmap pixels.
    inverse: sk::Transform,
    smooth: bool,
    /// Across and down.
    repeat: (bool, bool),
    opacity: u32,
    tint: Option<Tint>,
}

#[inline(always)]
pub fn mix(a: u32, b: u32, k: u32) -> u32 {
    const M: u32 = 0x00FF_00FF;
    let j = 256 - k;
    let even = ((a & M) * j + (b & M) * k) >> 8 & M;
    let odd = (((a >> 8) & M) * j + ((b >> 8) & M) * k) & !M;
    even | odd
}

impl<'a> Bitmap<'a> {
    /// `opacity` is 0..=256. None when `ts` squashes the bitmap flat.
    pub fn new(
        pixmap: &'a sk::Pixmap,
        ts: sk::Transform,
        smooth: bool,
        repeat: bool,
        opacity: u32,
        tint: Option<Tint>,
    ) -> Option<Self> {
        let inverse = ts.invert()?;
        // Drawn 1:1 on whole pixels, smoothing changes nothing.
        let exact = inverse.sx == 1.0
            && inverse.sy == 1.0
            && inverse.kx == 0.0
            && inverse.ky == 0.0
            && inverse.tx.fract() == 0.0
            && inverse.ty.fract() == 0.0;
        Some(Self {
            data: bytemuck::cast_slice(pixmap.data()),
            width: pixmap.width() as i32,
            height: pixmap.height() as i32,
            inverse,
            smooth: smooth && !exact,
            repeat: (repeat, repeat),
            opacity,
            tint,
        })
    }

    /// Part of a Stage3D texture; `inverse` turns output pixels into texels.
    pub fn texture(data: &'a [u32], width: i32, height: i32, inverse: sk::Transform, sampler: crate::texture3d::Sampler) -> Self {
        let repeat = (sampler.repeat_u, sampler.repeat_v);
        Self { data, width, height, inverse, smooth: sampler.linear, repeat, opacity: 256, tint: None }
    }

    /// The pixels from `x`, `y` rightwards.
    pub fn line(&self, x: usize, y: usize, out: &mut [u32]) {
        let m = &self.inverse;
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let half = if self.smooth { 0.5 } else { 0.0 };
        let u = px * m.sx + py * m.kx + m.tx - half;
        let v = px * m.ky + py * m.sy + m.ty - half;
        self.sample(u, v, m.sx, m.ky, out);
        if let Some(tint) = &self.tint {
            tint.apply(out);
        }
    }

    fn sample(&self, u: f32, v: f32, du: f32, dv: f32, out: &mut [u32]) {
        let fix = |v: f32| (v * 65536.0) as i64;
        let (mut u, mut v, du, dv) = (fix(u), fix(v), fix(du), fix(dv));
        // Positions from which every texel needed is inside.
        let limit = |size: i32| i64::from(size - i32::from(self.smooth)) << 16;
        let (width, height) = (limit(self.width), limit(self.height));
        // Rows cut straight across only ever need the same two rows of texels.
        let rows = (dv == 0).then(|| {
            let row = |y: i64| &self.data[self.fit(y, self.height, self.repeat.1) * self.width as usize..][..self.width as usize];
            (row(v >> 16), row((v >> 16) + i64::from(self.smooth)))
        });
        let steps = |at: i64, step: i64, limit: i64| match step {
            0 => usize::MAX,
            // All of these fit in 32 bits, or it is one step.
            1.. if step >= limit => 1,
            1.. => (limit - at + step - 1) as u32 as usize / step as u32 as usize,
            _ if -step > at => 1,
            _ => at as u32 as usize / -step as u32 as usize + 1,
        };
        let large = self.width >= 32768 || self.height >= 32768;
        let mut at = 0;
        while at < out.len() {
            // Bring a repeated position back to the first copy.
            let home = |p: i64, size: i32, repeat: bool| {
                let size = i64::from(size) << 16;
                if repeat && !(0..size).contains(&p) { p.rem_euclid(size) } else { p }
            };
            u = home(u, self.width, self.repeat.0);
            v = home(v, self.height, self.repeat.1);
            let inside = (0..width).contains(&u) && (rows.is_some() || (0..height).contains(&v)) && !large;
            if !inside {
                out[at] = self.one(u, v);
                at += 1;
                u = u.saturating_add(du);
                v = v.saturating_add(dv);
                continue;
            }
            let mut count = (out.len() - at).min(steps(u, du, width));
            if rows.is_none() {
                count = count.min(steps(v, dv, height));
            }
            let part = &mut out[at..at + count];
            // One step can be too long for 32 bits, but then nothing follows it.
            let (su, sv) = (du as i32, dv as i32);
            match rows {
                Some((top, bottom)) if self.smooth => mix_rows(top, bottom, (v >> 8 & 255) as u32, u as i32, su, part),
                Some((row, _)) => {
                    let mut u = u as i32;
                    for o in part {
                        *o = row[(u >> 16) as usize];
                        u = u.wrapping_add(su);
                    }
                }
                None => {
                    let (mut u, mut v) = (u as i32, v as i32);
                    let width = self.width as usize;
                    for o in part {
                        let i = (v >> 16) as usize * width + (u >> 16) as usize;
                        *o = if self.smooth {
                            let (fu, fv) = ((u >> 8 & 255) as u32, (v >> 8 & 255) as u32);
                            let two = &self.data[i..i + width + 2];
                            mix(mix(two[0], two[1], fu), mix(two[width], two[width + 1], fu), fv)
                        } else {
                            self.data[i]
                        };
                        u = u.wrapping_add(su);
                        v = v.wrapping_add(sv);
                    }
                }
            }
            at += count;
            u = u.saturating_add(du.saturating_mul(count as i64));
            v = v.saturating_add(dv.saturating_mul(count as i64));
        }
    }

    /// Any one pixel, from texels inside or outside.
    fn one(&self, u: i64, v: i64) -> u32 {
        let (iu, iv) = (u >> 16, v >> 16);
        if !self.smooth {
            return self.texel(iu, iv);
        }
        let (fu, fv) = ((u >> 8 & 255) as u32, (v >> 8 & 255) as u32);
        let top = mix(self.texel(iu, iv), self.texel(iu + 1, iv), fu);
        let bottom = mix(self.texel(iu, iv + 1), self.texel(iu + 1, iv + 1), fu);
        mix(top, bottom, fv)
    }

    fn fit(&self, v: i64, size: i32, repeat: bool) -> usize {
        let size = i64::from(size);
        (if (0..size).contains(&v) {
            v
        } else if repeat {
            v.rem_euclid(size)
        } else {
            v.clamp(0, size - 1)
        }) as usize
    }

    fn texel(&self, x: i64, y: i64) -> u32 {
        self.data[self.fit(y, self.height, self.repeat.1) * self.width as usize + self.fit(x, self.width, self.repeat.0)]
    }
}

/// Smoothed pixels between two rows of texels, `fv` of the way down. `u` and
/// its last step are inside the row.
fn mix_rows(top: &[u32], bottom: &[u32], fv: u32, mut u: i32, du: i32, out: &mut [u32]) {
    if du.unsigned_abs() > 2 << 16 {
        for o in out {
            let (i, fu) = ((u >> 16) as usize, (u >> 8 & 255) as u32);
            *o = mix(mix(top[i], bottom[i], fv), mix(top[i + 1], bottom[i + 1], fv), fu);
            u = u.wrapping_add(du);
        }
        return;
    }
    // Mix the rows first: that goes many texels at a time.
    let mut mixed = [0; 2 * PART + 3];
    for part in out.chunks_mut(PART) {
        let end = u + du * (part.len() as i32 - 1);
        let first = (u.min(end) >> 16) as usize;
        let count = (u.max(end) >> 16) as usize + 2 - first;
        let mixed = &mut mixed[..count];
        for ((m, a), b) in mixed.iter_mut().zip(&top[first..][..count]).zip(&bottom[first..][..count]) {
            *m = mix(*a, *b, fv);
        }
        if du == 1 << 16 {
            let fu = (u >> 8 & 255) as u32;
            for ((o, a), b) in part.iter_mut().zip(&*mixed).zip(&mixed[1..]) {
                *o = mix(*a, *b, fu);
            }
        } else {
            let mut at = u - ((first as i32) << 16);
            for o in &mut *part {
                let i = (at >> 16) as usize;
                *o = mix(mixed[i], mixed[i + 1], (at >> 8 & 255) as u32);
                at = at.wrapping_add(du);
            }
        }
        u = u.wrapping_add(du.wrapping_mul(part.len() as i32));
    }
}

impl Tint {
    fn apply(&self, line: &mut [u32]) {
        let (mut last, mut result) = (0, self.one(0));
        for p in line {
            // Neighbouring pixels are often equal.
            if *p != last {
                last = *p;
                result = self.one(last);
            }
            *p = result;
        }
    }

    fn one(&self, p: u32) -> u32 {
        let [r, g, b, a] = p.to_le_bytes();
        let a = i32::from(a);
        let straight = |c: u8| match a {
            0 => 0,
            255 => i32::from(c),
            _ => (i32::from(c) * 255 / a).min(255),
        };
        let turn = |c: i32, i: usize| ((c * self.multiply[i] >> 8) + self.add[i]).clamp(0, 255) as u8;
        premultiply(turn(straight(r), 0), turn(straight(g), 1), turn(straight(b), 2), turn(a, 3))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: u32 = 0xFF00_00FF;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> sk::Path {
        sk::PathBuilder::from_rect(sk::Rect::from_xywh(x, y, w, h).unwrap())
    }

    fn draw(path: &sk::Path, rule: sk::FillRule, smooth: bool, source: &Source<'_>) -> Vec<u32> {
        let mut target = sk::Pixmap::new(40, 8).unwrap();
        Raster::default().fill(&mut target, None, path, sk::Transform::identity(), rule, smooth, source);
        pixels(&mut target).to_vec()
    }

    #[test]
    fn whole_pixels_are_exact() {
        let out = draw(&rect(3.0, 2.0, 34.0, 4.0), sk::FillRule::Winding, true, &Source::Solid(RED));
        for (i, p) in out.iter().enumerate() {
            let inside = (3..37).contains(&(i % 40)) && (2..6).contains(&(i / 40));
            assert_eq!(*p, if inside { RED } else { 0 }, "pixel {i}");
        }
    }

    #[test]
    fn partial_pixels_get_their_share() {
        let out = draw(&rect(1.25, 1.5, 2.0, 1.0), sk::FillRule::Winding, true, &Source::Solid(RED));
        let alpha = |x: usize, y: usize| out[y * 40 + x] >> 24;
        assert!(alpha(1, 1).abs_diff(96) <= 1, "{}", alpha(1, 1)); // 3/4 wide, 1/2 high
        assert!(alpha(2, 1).abs_diff(128) <= 1);
        assert!(alpha(3, 2).abs_diff(32) <= 1);
        assert_eq!(alpha(4, 1), 0);
    }

    #[test]
    fn shapes_past_every_edge_are_clipped() {
        let out = draw(&rect(-1e7, -1e7, 2e7, 2e7), sk::FillRule::Winding, true, &Source::Solid(RED));
        assert!(out.iter().all(|p| *p == RED));
    }

    #[test]
    fn far_slanted_edges_keep_their_place_inside() {
        // A half-plane whose edge runs through the picture from very far away.
        for far in [1000.0, 1e5, 1e6] {
            let mut pb = sk::PathBuilder::new();
            pb.move_to(20.0 - far, 4.0 - far);
            pb.line_to(20.0 + far, 4.0 + far);
            pb.line_to(20.0 - far, 4.0 + far);
            pb.close();
            let out = draw(&pb.finish().unwrap(), sk::FillRule::Winding, true, &Source::Solid(RED));
            for y in 0..8 {
                for x in 0..40 {
                    let right = x as i32 - 16 - y as i32;
                    if right.abs() > 1 {
                        assert_eq!(out[y * 40 + x], if right < 0 { RED } else { 0 }, "{far}: {x},{y}");
                    }
                }
            }
        }
    }

    #[test]
    fn overlap_follows_the_fill_rule() {
        let mut pb = sk::PathBuilder::new();
        pb.push_rect(sk::Rect::from_xywh(0.0, 0.0, 10.0, 8.0).unwrap());
        pb.push_rect(sk::Rect::from_xywh(4.0, 0.0, 10.0, 8.0).unwrap());
        let path = pb.finish().unwrap();
        for smooth in [true, false] {
            let hole = draw(&path, sk::FillRule::EvenOdd, smooth, &Source::Solid(RED));
            assert_eq!((hole[2], hole[6], hole[12]), (RED, 0, RED));
            let full = draw(&path, sk::FillRule::Winding, smooth, &Source::Solid(RED));
            assert_eq!((full[2], full[6], full[12]), (RED, RED, RED));
        }
    }

    #[test]
    fn a_circle_has_the_right_area() {
        let path = sk::PathBuilder::from_circle(20.3, 4.1, 3.6).unwrap();
        let out = draw(&path, sk::FillRule::Winding, true, &Source::Solid(RED));
        let area = out.iter().map(|p| (p >> 24) as f32).sum::<f32>() / 255.0;
        assert!((area - std::f32::consts::PI * 3.6 * 3.6).abs() < 0.5, "{area}");
    }

    #[test]
    fn over_never_wraps() {
        for s in [0x80FF_FFFF_u32, 0x8080_8080, 0xFE_FE_FE_FE, 0x01010101] {
            for d in [0xFFFF_FFFF_u32, 0xFF00_FF00, 0] {
                let got = over(s, d).to_le_bytes();
                let k = 255 - (s >> 24);
                for i in 0..4 {
                    let want = (u32::from(s.to_le_bytes()[i]) + (u32::from(d.to_le_bytes()[i]) * k + 127) / 255).min(255);
                    assert!(u32::from(got[i]).abs_diff(want) <= 2, "{s:x} over {d:x}: {got:?}");
                }
            }
        }
    }

    #[test]
    fn bitmaps_copy_clamp_and_repeat() {
        let mut bitmap = sk::Pixmap::new(4, 2).unwrap();
        for (i, p) in pixels(&mut bitmap).iter_mut().enumerate() {
            *p = 0xFF00_0000 + i as u32;
        }
        let whole = rect(0.0, 0.0, 40.0, 8.0);
        for smooth in [false, true] {
            let fill = |repeat| {
                let b = Bitmap::new(&bitmap, sk::Transform::from_translate(1.0, 0.0), smooth, repeat, 256, None).unwrap();
                draw(&whole, sk::FillRule::Winding, true, &Source::Bitmap(&b))
            };
            let pad = fill(false);
            assert_eq!(pad[..7], [0, 0, 1, 2, 3, 3, 3].map(|v| 0xFF00_0000 + v));
            let tiled = fill(true);
            assert_eq!(tiled[..7], [3, 0, 1, 2, 3, 0, 1].map(|v| 0xFF00_0000 + v));
            assert_eq!(tiled[80..87], tiled[..7]);
        }
    }

    #[test]
    fn quick_rows_match_slow_pixels() {
        let (w, h) = (23, 9);
        let data: Vec<u32> = (0..w * h).map(|i| (i as u32).wrapping_mul(0x9E37_79B9)).collect();
        let turns = [
            (1.0, 0.0), (0.37, 0.0), (-0.8, 0.0), (1.9, 0.0), (5.3, 0.0), (-40.0, 0.0), (0.0, 0.0),
            (0.6, 0.3), (-0.2, 0.9), (0.0, -0.5), (3.0, -7.0), (0.0, 1.0),
        ];
        for (n, (du, dv)) in turns.into_iter().enumerate() {
            for i in 0..64 {
                let (smooth, repeat) = (i & 1 == 0, (i & 2 == 0, i & 4 == 0));
                let (u, v) = ((i * 7 + n) as f32 * 0.83 - 100.0, (i * 5) as f32 * 0.21 - 20.0);
                let b = Bitmap {
                    data: &data, width: w, height: h, inverse: sk::Transform::identity(), smooth, repeat, opacity: 256, tint: None,
                };
                let mut row = [0; 300];
                b.sample(u, v, du, dv, &mut row);
                let fix = |v: f32| (v * 65536.0) as i64;
                for (x, p) in row.iter().enumerate() {
                    let at = |p: f32, d: f32| fix(p) + fix(d) * x as i64;
                    let (u, v) = (at(u, du), at(v, dv));
                    let want = if smooth && dv == 0.0 {
                        // This way rounds down in the other order.
                        let texel = |x, y| mix(b.texel(x, y), b.texel(x, y + 1), (v >> 8 & 255) as u32);
                        let inside = |u: i64| (0..i64::from(w - 1) << 16).contains(&u);
                        let near = if repeat.0 { u.rem_euclid(i64::from(w) << 16) } else { u };
                        if inside(near) {
                            mix(texel(u >> 16, v >> 16), texel((u >> 16) + 1, v >> 16), (u >> 8 & 255) as u32)
                        } else {
                            b.one(u, v)
                        }
                    } else {
                        b.one(u, v)
                    };
                    assert_eq!(*p, want, "turn {n}, case {i}, pixel {x}");
                }
            }
        }
    }

    #[test]
    fn kept_shapes_draw_the_same() {
        let path = sk::PathBuilder::from_circle(10.0, 10.0, 7.3).unwrap();
        let part = Part::default();
        let mut raster = Raster::default();
        // Settle, get replayed, move, settle again, shrink the picture.
        for (x, size) in [(0.0, 32), (0.0, 32), (0.0, 32), (3.4, 32), (3.4, 32), (3.4, 32), (3.4, 12), (3.4, 12), (3.4, 12), (0.0, 32), (3.4, 32)] {
            let ts = sk::Transform::from_translate(x, 0.0);
            let source = Source::Solid(0xFF20_4060);
            let mut plain = sk::Pixmap::new(size, size).unwrap();
            raster.fill(&mut plain, None, &path, ts, sk::FillRule::Winding, true, &source);
            let mut kept = sk::Pixmap::new(size, size).unwrap();
            let at = Placement { ts, object: sk::Transform::identity(), width: 0.0, winding: true };
            raster.fill_cached(&mut kept, None, &part, &at, Some(&path), || None, true, &source);
            assert!(plain.data() == kept.data() && plain.data().iter().any(|b| *b != 0), "x {x}, size {size}");
        }
        // Three places, all still there after the shape left them.
        assert_eq!(raster.kept.new.runs.len(), 3);
        // Another part in the same place is not mixed up with it, and the store stays small.
        let at = Placement { ts: sk::Transform::identity(), object: sk::Transform::identity(), width: 0.0, winding: true };
        assert!(raster.kept.get(at.key(&part, (32, 32), true)).is_some());
        assert!(raster.kept.get(at.key(&Part::default(), (32, 32), true)).is_none());
        for key in 0..100_000 {
            raster.kept.seen(key);
            raster.kept.put(key, vec![Run { y: 0, x0: 0, x1: 1, cov: 256 }; 100].into());
        }
        let kept = &raster.kept;
        assert!(kept.new.size + kept.old.size <= 2 * MAX_RUNS && kept.new.seen.len() + kept.old.seen.len() <= 2 * MAX_PLACES);
    }

    #[test]
    fn gradients_reach_both_ends() {
        let lut = || Rc::new(Colors::new(std::array::from_fn(|i| 0xFF00_0000 | i as u32)));
        // -1..1 mapped onto x 0..40.
        let ts = sk::Transform::from_row(20.0, 0.0, 0.0, 20.0, 20.0, 0.0);
        let whole = rect(0.0, 0.0, 40.0, 8.0);
        for spread in [Spread::Pad, Spread::Reflect, Spread::Repeat] {
            let g = Gradient::new(ts, None, spread, lut()).unwrap();
            let out = draw(&whole, sk::FillRule::Winding, true, &Source::Gradient(&g));
            for x in 0..40 {
                let want = (x as f32 + 0.5) / 40.0 * 255.0;
                assert!(((out[x] & 255) as f32 - want).abs() <= 1.0, "{x}: {:x} {want}", out[x]);
            }
        }
        let g = Gradient::new(ts, Some(0.0), Spread::Pad, lut()).unwrap();
        let out = draw(&whole, sk::FillRule::Winding, true, &Source::Gradient(&g));
        assert!(out[20] & 255 < 10 && out[0] & 255 > 245);
    }

    /// The eight-at-a-time loops against one pixel at a time.
    #[test]
    fn rows_match_single_pixels() {
        let mut seed = 1u32;
        let mut pixel = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let a = [0, 255, seed >> 24][(seed >> 8) as usize % 3];
            scale255(seed | 0xFF00_0000, a)
        };
        for length in [1, 7, 8, 9, 40, 300] {
            for cov in [256, 128, 3] {
                let row: Vec<u32> = (0..length).map(|_| pixel()).collect();
                let line: Vec<u32> = (0..length).map(|_| pixel()).collect();
                let s = |p| if cov == 256 { p } else { scale(p, cov) };
                let mut got = row.clone();
                blend_line(&mut got, &line, cov, None);
                assert_eq!(got, row.iter().zip(&line).map(|(d, l)| over(s(*l), *d)).collect::<Vec<_>>());
                let mut got = row.clone();
                blend_solid(&mut got, line[0], cov, None);
                assert_eq!(got, row.iter().map(|d| over(s(line[0]), *d)).collect::<Vec<_>>());
            }
        }
    }
}
