//! A Shockwave movie: the engine of `tools/shockwave.sh`, on the same clock and
//! with the same input, sound and saves as a Flash movie.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ruffle_core::backend::storage::StorageBackend;
use ruffle_core::events::{MouseButton, PlayerEvent};
use vm_rust::player::bitmap::bitmap::Bitmap;
use vm_rust::player::{native, nsound, step};

use crate::backends::Saves;
use crate::input::{Controls, Raw, STAGE, Translator};
use crate::keys;
use crate::link::{HEIGHT, WIDTH};
use crate::movie::{Movie, Site};
use crate::sound::SoundThread;
use crate::{STEP_NS, clock};

pub struct Shock {
    engine: step::Engine,
    pub translator: Translator,
    /// Whether the pointer can be seen, and whether it is a hand.
    cursor: (bool, bool),
    start: u64,
    rate: u32,
    pub step: u64,
    stage: Option<Bitmap>,
    scaler: Scaler,
    /// It cannot go on.
    pub error: Option<String>,
}

/// `<zone>` as the C library writes it, for the engine's own local time.
fn zone_text(seconds: i32) -> String {
    let (sign, s) = (if seconds > 0 { '-' } else { '+' }, seconds.abs());
    format!("<X>{sign}{:02}:{:02}", s / 3600, s / 60 % 60)
}

impl Shock {
    /// Once in a program: the engine keeps itself in statics.
    pub fn new(movie: &Movie, line: &str, saves: Saves, start: u64, zone: i32, rate: u32, sound: &mut SoundThread) -> Self {
        // Nothing else reads or writes these by now.
        unsafe {
            std::env::set_var("TZ", zone_text(zone));
            std::env::set_var("TZ_MINUTES", (zone / 60).to_string());
        }
        nsound::set_rate(rate);
        let site: Arc<Site> = movie.site.clone();
        let movies = site.names(&[".dcr", ".dir", ".dxr"]);
        native::set_files(Box::new(move |name| site.file(name)), movies);
        // Both share the same saves.
        let (from, to) = (saves.clone(), std::cell::RefCell::new(saves));
        let name = |n: &str| format!("shockwave/{}", n.to_lowercase());
        native::set_prefs(
            Box::new(move |n| from.get(&name(n)).map(|d| String::from_utf8_lossy(&d).into_owned())),
            Box::new(move |n, v| { to.borrow_mut().put(&name(n), v.as_bytes()); }),
        );
        let engine = clock::at(start, 0, || step::Engine::new(native::launch(line)));
        sound.wait();
        let mut own = Vec::new();
        sound.play(Box::new(move |to| {
            own.resize(to.len(), 0i16);
            nsound::mix(&mut own);
            to.iter_mut().zip(&own).for_each(|(to, s)| *to = f32::from(*s) / 32768.0);
        }));
        Shock { engine, translator: Translator::new(), cursor: (true, false), start, rate, step: 0,
            stage: None, scaler: Scaler::default(), error: None }
    }

    pub fn step(&mut self, raw: &Raw, controls: &Controls, sound: &mut SoundThread) {
        sound.wait();
        let events = self.translator.step(raw, controls, self.cursor.1);
        let looked = (i32::from(raw.mouse[0]), i32::from(raw.mouse[1]));
        clock::at(self.start, self.step * STEP_NS, || {
            if self.engine.loaded() {
                let size = step::size();
                for event in events {
                    give(event, size, looked);
                }
            }
            if let Err(e) = self.engine.step() {
                self.error.get_or_insert(e);
            }
            if self.engine.loaded() {
                self.cursor = step::cursor();
            }
        });
        let samples = |step: u64| (u128::from(step) * u128::from(STEP_NS) * u128::from(self.rate) / 1_000_000_000) as u64;
        sound.mix((samples(self.step + 1) - samples(self.step)) as usize);
        self.step += 1;
    }

    /// Draws if the stage may have changed. Copies the picture to `to`.
    pub fn draw(&mut self, to: &mut [u8]) -> bool {
        if !self.engine.changed() {
            return false;
        }
        clock::at(self.start, self.step * STEP_NS, || native::draw_stage(&mut self.stage));
        if let Some(b) = &self.stage {
            self.scaler.show(&b.data, (usize::from(b.width), usize::from(b.height)), to);
        }
        true
    }

    pub fn hand(&self) -> bool {
        self.cursor.1
    }

    pub fn shows_pointer(&self) -> bool {
        self.translator.pointer_used && self.cursor.0
    }
}

/// How the stage lies on the screen, whose pixels here are square: its size
/// there compared with its own, and where it starts.
fn fit(size: (usize, usize)) -> (f64, f64, f64) {
    let (w, h) = (size.0 as f64, size.1 as f64);
    let (sw, sh) = (f64::from(STAGE.0), f64::from(STAGE.1));
    let by = (sw / w).min(sh / h);
    (by, (sw - w * by) / 2.0, (sh - h * by) / 2.0)
}

static LAST: AtomicU64 = AtomicU64::new(0);

fn give(event: PlayerEvent, size: (usize, usize), looked: (i32, i32)) {
    let (by, left, top) = fit(size);
    let place = |x: f64, y: f64| (((x - left) / by).floor() as i32, ((y - top) / by).floor() as i32);
    match event {
        PlayerEvent::MouseMove { x, y } => {
            let to = place(x, y);
            let last = LAST.swap(u64::from(to.0 as u32) << 32 | u64::from(to.1 as u32), Ordering::Relaxed);
            let moved = (to.0 - (last >> 32) as i32, to.1 - last as i32);
            // For a movie that only wants to know how far: a mouse is not
            // stopped by the edge of the screen, a stick is no worse for it.
            step::pointer(to, if looked == (0, 0) { moved } else { looked });
        }
        PlayerEvent::MouseDown { x, y, button, .. } => press(place(x, y), button, true),
        PlayerEvent::MouseUp { x, y, button } => press(place(x, y), button, false),
        PlayerEvent::KeyDown { key } => {
            if let Some((name, code)) = keys::for_browser(&key) {
                step::key(true, &name, code);
            }
        }
        PlayerEvent::KeyUp { key } => {
            if let Some((name, code)) = keys::for_browser(&key) {
                step::key(false, &name, code);
            }
        }
        _ => {}
    }
}

fn press(at: (i32, i32), button: MouseButton, down: bool) {
    step::pointer(at, (0, 0));
    match button {
        MouseButton::Left => step::button(down),
        MouseButton::Right => step::right_button(down),
        _ => {}
    }
}

/// Makes the stage as large as the picture, every pixel counted by how much of
/// it falls on the new one.
#[derive(Default)]
struct Scaler {
    from: (usize, usize),
    /// First pixel, and the parts of it and those after it, which add up to 256.
    across: Vec<(usize, Vec<u16>)>,
    down: Vec<(usize, Vec<u16>)>,
    at: (usize, usize),
    row: Vec<[u8; 4]>,
    sums: Vec<u16>,
}

fn parts(from: usize, to: usize) -> Vec<(usize, Vec<u16>)> {
    let by = from as f64 / to as f64;
    (0..to).map(|i| {
        let (a, b) = (i as f64 * by, ((i + 1) as f64 * by).min(from as f64));
        let first = (a + 1e-9).floor() as usize;
        let last = ((b - 1e-9).ceil() as usize).clamp(first + 1, from);
        let mut part: Vec<u16> = (first..last)
            .map(|p| (((p + 1) as f64).min(b) - (p as f64).max(a)) / (b - a) * 256.0).map(|p| p.round() as u16).collect();
        // Rounding must not make a white area grey.
        let sum: i32 = part.iter().map(|p| i32::from(*p)).sum();
        let most = (0..part.len()).max_by_key(|k| part[*k]).unwrap();
        part[most] = (i32::from(part[most]) + 256 - sum) as u16;
        (first, part)
    }).collect()
}

/// One line of the picture. Two colours are counted at a time: the parts add up
/// to 256, so that neither runs into the other.
fn across<const N: usize>(row: &[[u8; 4]], parts: &[(usize, Vec<u16>)], out: &mut [[u8; 4]]) {
    const TWO: u32 = 0x00FF_00FF;
    for (out, (first, part)) in out.iter_mut().zip(parts) {
        let (mut rb, mut g) = (0, 0);
        // One part more or less from pixel to pixel is usual.
        if part.len() == N {
            let (row, part): (&[[u8; 4]; N], &[u16; N]) = (row[*first..][..N].try_into().unwrap(), part[..].try_into().unwrap());
            for (v, p) in row.iter().zip(part) {
                let v = u32::from_le_bytes(*v);
                rb += (v & TWO) * u32::from(*p);
                g += (v >> 8 & 0xFF) * u32::from(*p);
            }
        } else {
            for (v, p) in row[*first..].iter().zip(part) {
                let v = u32::from_le_bytes(*v);
                rb += (v & TWO) * u32::from(*p);
                g += (v >> 8 & 0xFF) * u32::from(*p);
            }
        }
        *out = (rb >> 8 & TWO | g & 0xFF00 | 0xFF00_0000).to_le_bytes();
    }
}

impl Scaler {
    fn show(&mut self, data: &[u8], from: (usize, usize), to: &mut [u8]) {
        if from.0 == 0 || from.1 == 0 || data.len() < from.0 * from.1 * 4 {
            return;
        }
        if self.from != from {
            let (by, left, top) = fit(from);
            let wide = WIDTH as f64 / f64::from(STAGE.0);
            let size = |v: f64, most: usize| (v.round() as usize).clamp(1, most);
            let (w, h) = (size(from.0 as f64 * by * wide, WIDTH), size(from.1 as f64 * by, HEIGHT));
            self.at = (((left * wide).round() as usize).min(WIDTH - w), (top.round() as usize).min(HEIGHT - h));
            (self.across, self.down, self.from) = (parts(from.0, w), parts(from.1, h), from);
            self.row = vec![[0; 4]; from.0];
            to.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
        }
        let stride = from.0 * 4;
        // As many parts as most pixels have.
        let usual = self.across[self.across.len() / 2..].iter().take(2).map(|p| p.1.len()).max().unwrap_or(1);
        for (y, (first, part)) in self.down.iter().enumerate() {
            let line = |k: usize| &data[(first + k) * stride..][..stride];
            let whole = self.row.as_flattened_mut();
            let row = match part[..] {
                [_] => line(0).as_chunks::<4>().0,
                [a, b] => {
                    whole.iter_mut().zip(line(0)).zip(line(1)).for_each(|((to, x), y)| *to = ((u16::from(*x) * a + u16::from(*y) * b) >> 8) as u8);
                    &self.row
                }
                [a, b, c] => {
                    whole.iter_mut().zip(line(0)).zip(line(1)).zip(line(2))
                        .for_each(|(((to, x), y), z)| *to = ((u16::from(*x) * a + u16::from(*y) * b + u16::from(*z) * c) >> 8) as u8);
                    &self.row
                }
                _ => {
                    self.sums.clear();
                    self.sums.resize(stride, 0);
                    for (k, p) in part.iter().enumerate() {
                        self.sums.iter_mut().zip(line(k)).for_each(|(to, v)| *to += u16::from(*v) * p);
                    }
                    whole.iter_mut().zip(&self.sums).for_each(|(to, v)| *to = (*v >> 8) as u8);
                    &self.row
                }
            };
            let out = to[((y + self.at.1) * WIDTH + self.at.0) * 4..][..self.across.len() * 4].as_chunks_mut::<4>().0;
            match usual {
                1 => across::<1>(row, &self.across, out),
                2 => across::<2>(row, &self.across, out),
                _ => across::<3>(row, &self.across, out),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stage_fills_the_picture_without_losing_anything() {
        for from in [(640, 480), (320, 240), (550, 400), (800, 300), (100, 700), (1024, 768), (1, 1)] {
            for (n, to) in [(from.0, WIDTH), (from.1, HEIGHT)] {
                let parts = parts(n, to);
                assert!(parts.iter().all(|(f, p)| p.iter().map(|p| u32::from(*p)).sum::<u32>() == 256 && f + p.len() <= n));
                assert_eq!((parts[0].0, parts[to - 1].0 + parts[to - 1].1.len()), (0, n));
            }
            let mut picture = vec![9; WIDTH * HEIGHT * 4];
            Scaler::default().show(&vec![255; from.0 * from.1 * 4], from, &mut picture);
            // White stays white, and beside it there is black.
            assert!(picture.chunks(4).all(|p| p == [255; 4] || p == [0, 0, 0, 255]), "{from:?}");
            assert_eq!(picture[(HEIGHT / 2 * WIDTH + WIDTH / 2) * 4], 255);
        }
        let (by, left, top) = fit((640, 480));
        assert!((left.abs() < 0.01 && top > 1.0 && top < 3.0), "{by} {left} {top}");
    }

    #[test]
    fn the_zone_is_written_the_other_way_round() {
        assert_eq!((zone_text(-6 * 3600), zone_text(19800)), ("<X>+06:00".into(), "<X>-05:30".into()));
    }
}
