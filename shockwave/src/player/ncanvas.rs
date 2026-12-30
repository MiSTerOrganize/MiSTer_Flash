//! Text without a browser: the few canvas calls the text code makes. White on black, one byte a dot.
//! Arial, Times and Courier are drawn with the Liberation fonts, which have the same letter widths.
//! For other known fonts each letter is made as wide as the real one (widths.rs), so lines break where they should.
use ab_glyph::{Font, FontVec, GlyphId, PxScale};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::JsValue;
include!("widths.rs");
type Table = Option<&'static [u16; 95]>;

struct Face { font: FontVec, em: f32, px: f32, top: f32, asc: f32, desc: f32 }
struct Glyph { x: i32, y: i32, w: usize, dots: Vec<u8> }
#[derive(Default)]
struct Fonts { faces: HashMap<&'static str, Option<Rc<Face>>>, glyphs: HashMap<(&'static str, u32, u32, u16), Rc<Glyph>>, bytes: usize }
thread_local!(static FONTS: RefCell<Fonts> = RefCell::new(Fonts::default()));

/// The font file for a font name as a movie gives it.
fn file(name: &str, bold: bool, italic: bool) -> &'static str {
    let n = name.to_lowercase();
    let has = |l: &[&str]| l.iter().any(|w| n.contains(w));
    let set: [&'static str; 4] = if has(&["courier", "mono", "console", "monaco", "terminal", "fixedsys", "typewriter"]) {
        ["LiberationMono-Regular", "LiberationMono-Bold", "LiberationMono-Italic", "LiberationMono-BoldItalic"]
    } else if has(&["times", "georgia", "garamond", "palatino", "bookman", "schoolbook", "new york", "roman", "minion", "cambria"]) || (n.contains("serif") && !n.contains("sans")) {
        ["LiberationSerif-Regular", "LiberationSerif-Bold", "LiberationSerif-Italic", "LiberationSerif-BoldItalic"]
    } else if has(&["narrow"]) {
        ["LiberationSansNarrow-Regular", "LiberationSansNarrow-Bold", "LiberationSansNarrow-Italic", "LiberationSansNarrow-BoldItalic"]
    } else if has(&["verdana"]) {
        ["DejaVuSans", "DejaVuSans-Bold", "DejaVuSans", "DejaVuSans-Bold"]
    } else {
        ["LiberationSans-Regular", "LiberationSans-Bold", "LiberationSans-Italic", "LiberationSans-BoldItalic"]
    };
    set[bold as usize + 2 * italic as usize]
}
fn bytes(name: &str) -> Option<Vec<u8>> {
    let dirs = [std::env::var("SW_FONTS").unwrap_or_default(), "/media/fat/games/Flash/Fonts".into(),
                "/usr/share/fonts/truetype/liberation".into(), "/usr/share/fonts/truetype/dejavu".into()];
    let data = dirs.iter().find_map(|d| std::fs::read(format!("{d}/{name}.ttf")).ok());
    if data.is_none() { log::warn!("font file {name}.ttf is missing"); }
    data
}
fn load(name: &'static str) -> Option<Rc<Face>> {
    let data = bytes(name)?;
    let (em, top, asc, desc) = {
        let f = ttf_parser::Face::parse(&data, 0).ok()?;
        let em = f.units_per_em() as f32;
        // "top": where a browser puts the letters when they hang from the top of a line one em high.
        let (a, d) = f.tables().os2.map(|o| (o.typographic_ascender() as f32, -o.typographic_descender() as f32)).unwrap_or((f.ascender() as f32, -f.descender() as f32));
        (em, a / (a + d), f.ascender() as f32 / em, -f.descender() as f32 / em)
    };
    let font = FontVec::try_from_vec(data).ok()?;
    Some(Rc::new(Face { px: font.height_unscaled() / em, font, em, top, asc, desc }))
}
fn face(name: &'static str) -> Option<Rc<Face>> {
    if let Some(f) = FONTS.with(|f| f.borrow().faces.get(name).cloned()) { return f; }
    let f = load(name);
    FONTS.with(|s| s.borrow_mut().faces.insert(name, f.clone()));
    f
}
/// The width of a letter, 1 being the font's size, and how much it is squeezed or stretched for that.
fn advance(f: &Face, t: Table, c: char, id: GlyphId) -> (f32, f32) {
    let own = f.font.h_advance_unscaled(id) / f.em;
    match t.and_then(|t| t.get((c as usize).wrapping_sub(32))) {
        Some(w) if own > 0.0 => { let w = *w as f32 / 1000.0; (w, (w / own).clamp(0.7, 1.2)) }
        _ => (own, 1.0),
    }
}
/// The font that has Japanese letters: read only when a movie shows one.
const JAPANESE: &str = "VL-PGothic-Regular";
/// The font a letter comes from: the asked one, or the Japanese one for letters that one lacks.
fn font_of(name: &'static str, f: &Rc<Face>, c: char) -> (&'static str, Rc<Face>, GlyphId) {
    let id = f.font.glyph_id(c);
    if id.0 == 0 && c >= '\u{2000}' {
        if let Some(j) = face(JAPANESE) {
            let other = j.font.glyph_id(c);
            if other.0 != 0 { return (JAPANESE, j, other); }
        }
    }
    (name, f.clone(), id)
}
fn glyph(name: &'static str, f: &Face, px: f32, wide: f32, id: GlyphId) -> Rc<Glyph> {
    let key = (name, px.to_bits(), wide.to_bits(), id.0);
    if let Some(g) = FONTS.with(|s| s.borrow().glyphs.get(&key).cloned()) { return g; }
    let mut g = Glyph { x: 0, y: 0, w: 0, dots: Vec::new() };
    if let Some(o) = f.font.outline_glyph(id.with_scale(PxScale { x: px * f.px * wide, y: px * f.px })) {
        let b = o.px_bounds();
        (g.x, g.y, g.w) = (b.min.x as i32, b.min.y as i32, b.width() as usize);
        g.dots = vec![0; g.w * b.height() as usize];
        let w = g.w;
        o.draw(|x, y, c| if let Some(d) = g.dots.get_mut(y as usize * w + x as usize) { *d = (c * 255.0 + 0.5).min(255.0) as u8 });
    }
    let g = Rc::new(g);
    FONTS.with(|s| {
        let mut s = s.borrow_mut();
        s.bytes += g.dots.len() + 64;
        if s.bytes > 8 << 20 { s.glyphs.clear(); s.bytes = g.dots.len(); }
        s.glyphs.insert(key, g.clone());
    });
    g
}

pub struct Metrics { width: f64, asc: f64, desc: f64 }
impl Metrics {
    pub fn width(&self) -> f64 { self.width }
    pub fn font_bounding_box_ascent(&self) -> f64 { self.asc }
    pub fn font_bounding_box_descent(&self) -> f64 { self.desc }
}

pub struct Canvas { w: usize, h: usize, dots: RefCell<Vec<u8>>, zoom: f64, dy: Cell<f64>, name: Cell<&'static str>, px: Cell<f32>, table: Cell<Table> }
impl Canvas {
    pub fn new(w: u32, h: u32, zoom: f64) -> Canvas {
        Canvas { w: w as usize, h: h as usize, dots: RefCell::new(vec![0; w as usize * h as usize]), zoom, dy: Cell::new(0.0), name: Cell::new("LiberationSans-Regular"), px: Cell::new(12.0), table: Cell::new(None) }
    }
    pub fn translate(&self, _x: f64, y: f64) { self.dy.set(self.dy.get() + y) }
    /// "italic bold 12px Name"
    pub fn set_font(&self, s: &str) {
        let (mut bold, mut italic, mut rest) = (false, false, s.trim());
        loop {
            let (a, b) = rest.split_once(' ').unwrap_or((rest, ""));
            match a { "bold" => bold = true, "italic" => italic = true, _ => break }
            rest = b;
        }
        let (size, name) = rest.split_once(' ').unwrap_or((rest, "Arial"));
        self.px.set(size.trim_end_matches("px").parse().unwrap_or(12.0));
        self.name.set(file(name, bold, italic));
        let n = name.to_lowercase();
        self.table.set(WIDTHS.iter().find(|w| n.contains(w.0)).map(|w| if bold { &w.2 } else { &w.1 }));
    }
    fn face(&self) -> Option<Rc<Face>> { face(self.name.get()) }
    pub fn measure_text(&self, t: &str) -> Result<Metrics, JsValue> {
        let f = self.face().ok_or(JsValue::UNDEFINED)?;
        let (k, table) = (self.px.get(), self.table.get());
        let w: f32 = t.chars().map(|c| { let (_, f, id) = font_of(self.name.get(), &f, c); advance(&f, table, c, id).0 }).sum();
        Ok(Metrics { width: (w * k) as f64, asc: (f.asc * self.px.get()) as f64, desc: (f.desc * self.px.get()) as f64 })
    }
    pub fn fill_text(&self, t: &str, x: f64, y: f64) {
        let Some(f) = self.face() else { return };
        let (px, mut dots) = (self.px.get(), self.dots.borrow_mut());
        let base = ((y + self.dy.get() + (f.top * px) as f64) * self.zoom).round() as i32;
        let mut x = x * self.zoom;
        for c in t.chars() {
            let (name, f, id) = font_of(self.name.get(), &f, c);
            let (step, wide) = advance(&f, self.table.get(), c, id);
            if !c.is_whitespace() && !c.is_control() {
                let g = glyph(name, &f, px * self.zoom as f32, wide, id);
                let left = x.round() as i32 + g.x;
                for (r, row) in g.dots.chunks(g.w.max(1)).enumerate() {
                    let y = base + g.y + r as i32;
                    if y < 0 || y >= self.h as i32 { continue; }
                    for (i, d) in row.iter().enumerate() {
                        let x = left + i as i32;
                        if *d > 0 && x >= 0 && x < self.w as i32 {
                            let o = &mut dots[y as usize * self.w + x as usize];
                            *o = o.saturating_add(*d);
                        }
                    }
                }
            }
            x += (step * px) as f64 * self.zoom;
        }
    }
    /// A line one unit thick.
    pub fn underline(&self, x0: f64, x1: f64, y: f64) {
        let z = |v: f64| (v * self.zoom).round().max(0.0) as usize;
        let (a, b) = (z(x0).min(self.w), z(x1).min(self.w));
        let y = y + self.dy.get();
        if y < -0.5 { return; }
        let mut dots = self.dots.borrow_mut();
        for r in z(y - 0.5).min(self.h)..z(y + 0.5).min(self.h) { dots[r * self.w + a..r * self.w + b.max(a)].fill(255); }
    }
    pub fn dots(&self) -> std::cell::Ref<'_, Vec<u8>> { self.dots.borrow() }
}

/// The file of a font, for a Flash clip.
pub fn font_data(name: &str, bold: bool, italic: bool) -> Option<Vec<u8>> { bytes(file(name, bold, italic)) }
