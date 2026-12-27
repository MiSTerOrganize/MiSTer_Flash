//! A recording: everything needed to play a session again on any MiSTer.
//!
//! It holds the input of every step, the time the movie started at (which also
//! seeds its random numbers), the settings that change what the movie sees and
//! all of its save data. Nothing is read from the card when it plays.
//!
//! File: `FLREC` 0, container version, engine version, body length, body
//! CRC-32 (u32, little endian), then the body, deflated.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::backends::Saved;
use crate::input::Raw;

pub const SLOTS: u32 = 8;
const MAGIC: &[u8; 6] = b"FLREC\0";
const CONTAINER: u32 = 1;
/// Raise this only when a change makes old recordings play differently.
const ENGINE: u32 = 3;
/// Far more than a real one; stops a bad file from filling the memory.
const MAX_BODY: u64 = 200 << 20;
const MAX_STEPS: u32 = 2_000_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Take {
    /// Which game it is for: `Movie::id`, and its name for the message.
    pub id: String,
    pub name: String,
    /// Nanoseconds since 1970.
    pub start: u64,
    /// Seconds ahead of UTC.
    pub zone: i32,
    pub rate: u32,
    pub quality: u8,
    pub controls: String,
    pub saves: Saved,
    pub(crate) steps: Vec<u8>,
    pub(crate) count: u32,
    pub(crate) last: Raw,
}

fn put(out: &mut Vec<u8>, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
}

struct Parser<'a>(&'a [u8]);
impl<'a> Parser<'a> {
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (a, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*a)
    }
    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        let (a, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(a)
    }
    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
}

impl Take {
    /// Adds a step; false when the recording is full.
    pub fn push(&mut self, raw: &Raw) -> bool {
        if self.count >= MAX_STEPS {
            return false;
        }
        let old = &self.last;
        let flags = [
            raw.pads != old.pads,
            raw.sticks != old.sticks,
            raw.mouse != [0, 0],
            raw.wheel != 0,
            raw.buttons != old.buttons,
            !raw.keys.is_empty(),
        ];
        let out = &mut self.steps;
        out.push(flags.iter().enumerate().map(|(i, f)| u8::from(*f) << i).sum());
        if flags[0] {
            raw.pads.iter().for_each(|p| out.extend(p.to_le_bytes()));
        }
        if flags[1] {
            out.extend(raw.sticks.map(|s| s as u8));
        }
        if flags[2] {
            raw.mouse.iter().for_each(|m| out.extend(m.to_le_bytes()));
        }
        if flags[3] {
            out.push(raw.wheel as u8);
        }
        if flags[4] {
            out.push(raw.buttons);
        }
        if flags[5] {
            out.push(raw.keys.len() as u8);
            raw.keys.iter().for_each(|k| out.extend(k.to_le_bytes()));
        }
        self.last = raw.clone();
        self.count += 1;
        true
    }

    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn player(&self) -> Player<'_> {
        Player { data: Parser(&self.steps), left: self.count, raw: Raw::default() }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        put(&mut body, self.id.as_bytes());
        put(&mut body, self.name.as_bytes());
        body.extend(self.start.to_le_bytes());
        body.extend(self.zone.to_le_bytes());
        body.extend(self.rate.to_le_bytes());
        body.push(self.quality);
        put(&mut body, self.controls.as_bytes());
        body.extend((self.saves.len() as u32).to_le_bytes());
        for (name, value) in &self.saves {
            put(&mut body, name.as_bytes());
            put(&mut body, value);
        }
        body.extend(self.count.to_le_bytes());
        put(&mut body, &self.steps);

        let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&body).unwrap();
        let body = z.finish().unwrap();
        let mut crc = flate2::Crc::new();
        crc.update(&body);
        let mut file = MAGIC.to_vec();
        for v in [CONTAINER, ENGINE, body.len() as u32, crc.sum()] {
            file.extend(v.to_le_bytes());
        }
        file.extend(body);
        file
    }

    /// The error is what to tell the player.
    fn from_bytes(file: &[u8]) -> Result<Self, &'static str> {
        const DAMAGED: &str = "Recording is damaged - not playing";
        let rest = file.strip_prefix(MAGIC).ok_or("That file is not a valid recording")?;
        let mut p = Parser(rest);
        let mut word = || p.u32().ok_or("Recording is truncated - not playing");
        let (container, engine) = (word()?, word()?);
        if container > CONTAINER || engine > ENGINE {
            return Err("Made by a newer core - update to play it");
        }
        if container < CONTAINER || engine < ENGINE {
            return Err("Recorded by an older core - re-record it");
        }
        let (length, sum) = (word()? as usize, word()?);
        let body = p.0.get(..length).ok_or("Recording is truncated - not playing")?;
        let mut crc = flate2::Crc::new();
        crc.update(body);
        if crc.sum() != sum {
            return Err(DAMAGED);
        }
        let mut data = Vec::new();
        let read = flate2::read::DeflateDecoder::new(body).take(MAX_BODY + 1).read_to_end(&mut data);
        if read.is_err() || data.len() as u64 > MAX_BODY {
            return Err(DAMAGED);
        }
        let take = Self::parse(&data).ok_or(DAMAGED)?;
        if take.id.is_empty() {
            return Err("Recording does not say which game - not playing");
        }
        // Walk it once, so playing it can trust it.
        if take.player().count() != take.count as usize {
            return Err(DAMAGED);
        }
        Ok(take)
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut p = Parser(data);
        let mut take = Take {
            id: p.text()?,
            name: p.text()?,
            start: p.array().map(u64::from_le_bytes)?,
            zone: p.array().map(i32::from_le_bytes)?,
            rate: p.u32()?,
            quality: p.array::<1>()?[0],
            controls: p.text()?,
            ..Take::default()
        };
        // The clock has to stay inside what a date can be (year 2200).
        if !(8_000..=96_000).contains(&take.rate)
            || take.zone.unsigned_abs() >= 86_400
            || take.start > 7_258_118_400_000_000_000
        {
            return None;
        }
        for _ in 0..p.u32()? {
            take.saves.insert(p.text()?, p.bytes()?.to_vec());
        }
        take.count = p.u32().filter(|n| *n <= MAX_STEPS)?;
        take.steps = p.bytes()?.to_vec();
        p.0.is_empty().then_some(take)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let new = path.with_extension("new");
        let mut file = std::fs::File::create(&new)?;
        file.write_all(&self.to_bytes()).and_then(|()| file.sync_all()).inspect_err(|_| {
            let _ = std::fs::remove_file(&new);
        })?;
        std::fs::rename(new, path)
    }

    pub fn load(path: &Path) -> Result<Self, &'static str> {
        let too_big = std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BODY);
        if too_big {
            return Err("That recording cannot be opened");
        }
        Self::from_bytes(&std::fs::read(path).map_err(|_| "That recording cannot be opened")?)
    }
}

/// Steps out of a recording.
pub struct Player<'a> {
    data: Parser<'a>,
    left: u32,
    raw: Raw,
}

impl Iterator for Player<'_> {
    type Item = Raw;
    fn next(&mut self) -> Option<Raw> {
        self.left = self.left.checked_sub(1)?;
        let raw = &mut self.raw;
        (raw.mouse, raw.wheel) = ([0, 0], 0);
        raw.keys.clear();
        let [flags] = self.data.array()?;
        if flags >> 6 != 0 {
            return None;
        }
        if flags & 1 != 0 {
            raw.pads = [self.data.u32()?, self.data.u32()?];
        }
        if flags & 2 != 0 {
            raw.sticks = self.data.array::<4>()?.map(|b| b as i8);
        }
        if flags & 4 != 0 {
            raw.mouse = [self.data.array()?, self.data.array()?].map(i16::from_le_bytes);
        }
        if flags & 8 != 0 {
            raw.wheel = self.data.array::<1>()?[0] as i8;
        }
        if flags & 16 != 0 {
            raw.buttons = self.data.array::<1>()?[0] & 7;
        }
        if flags & 32 != 0 {
            for _ in 0..self.data.array::<1>()?[0] {
                raw.keys.push(self.data.array().map(u16::from_le_bytes)? & 0x3FF);
            }
        }
        Some(raw.clone())
    }
}

pub fn path(dir: &Path, name: &str, slot: u32) -> PathBuf {
    dir.join(format!("{name}_{slot}.inp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Take, Vec<Raw>) {
        let mut take = Take {
            id: "1234-5".into(), name: "Game".into(), start: 1_700_000_000_000_000_000,
            zone: -18_000, rate: 32_070, quality: 1, controls: "1 A = Space\n".into(),
            saves: [("a/b".into(), vec![1, 2, 3])].into(), ..Take::default()
        };
        let steps: Vec<Raw> = (0..500u32).map(|i| Raw {
            pads: [i / 7 % 4096, i / 90], sticks: [(i / 3) as i8, 0, 0, -5],
            mouse: [(i % 5) as i16 - 2, 0], wheel: i8::from(i % 50 == 0), buttons: (i / 20 % 8) as u8,
            slow_audio: false, keys: if i % 30 == 0 { vec![0x21C, 0x1C] } else { vec![] },
        }).collect();
        assert!(steps.iter().all(|s| take.push(s)));
        (take, steps)
    }

    #[test]
    fn comes_back_the_same() {
        let (take, steps) = sample();
        let back = Take::from_bytes(&take.to_bytes()).unwrap();
        assert_eq!((&back.id, back.start, &back.saves, back.len()), (&take.id, take.start, &take.saves, 500));
        assert_eq!(back.player().collect::<Vec<_>>(), steps);
    }

    #[test]
    fn bad_files_are_refused() {
        let good = sample().0.to_bytes();
        let err = |f: &[u8]| Take::from_bytes(f).unwrap_err();
        for n in 0..good.len() {
            err(&good[..n]);
        }
        for n in 6..good.len() {
            let mut bad = good.clone();
            bad[n] ^= 0x40;
            err(&bad);
        }
        assert!(err(&good[..good.len() - 1]).contains("truncated"));
        assert!(err(b"hello").contains("not a valid"));
        let mut newer = good.clone();
        newer[10] = ENGINE as u8 + 1;
        assert!(err(&newer).contains("newer"));
    }

    /// Right checksum, wrong contents: what someone would write on purpose.
    #[test]
    fn made_up_bodies_are_refused() {
        let (take, _) = sample();
        let mut lies = vec![take.clone(), take.clone(), take.clone(), take.clone(), take.clone()];
        lies[0].count = 501;
        lies[1].steps[0] = 0xFF;
        lies[2].rate = 0;
        lies[3].start = u64::MAX;
        lies[4].count = u32::MAX;
        for lie in lies {
            assert!(Take::from_bytes(&lie.to_bytes()).unwrap_err().contains("damaged"));
        }
    }
}
