//! Stands in for the FPGA when `FLASH_FAKE=<script>` is set, so the whole
//! program can be run and checked on a PC.
//!
//! One line per event, `<picture> <what>`:
//!   `60 + A`         press a pad button (`2A` for the second pad)
//!   `65 - A`         let go of it
//!   `70 mouse 10 -5` move the mouse; `70 click 1` / `72 click 0`
//!   `80 key 29`      press a PS/2 key (hex); `82 key -29` let go
//!   `90 play`        Play Replay in the MiSTer menu
//!   `95 lag 4`       the next picture takes this long
//!   `100 shot name`  write the picture on screen to `name.png`
//!   `200 end`        write `sound.raw` and stop
//! Files go to `FLASH_OUT`, with `trace`: a checksum of the movie's own picture
//! after each step that was drawn.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::input::{BUTTONS, Raw};
use crate::link::{HEIGHT, Link, WIDTH};

#[derive(Default)]
pub struct Fake {
    events: Vec<(u32, Vec<String>)>,
    out: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    picture: u32,
    next: usize,
    keys: u8,
    play: u8,
    raw: Raw,
    sound: Vec<u8>,
    trace: String,
}

impl Fake {
    pub fn from_env() -> Option<Self> {
        let script = std::fs::read_to_string(std::env::var_os("FLASH_FAKE")?).expect("the script");
        let events = script
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let mut words = l.split_whitespace().map(String::from);
                (words.next().unwrap().parse().expect("picture number"), words.collect())
            })
            .collect();
        let out = std::env::var_os("FLASH_OUT").map_or_else(|| ".".into(), PathBuf::from);
        Some(Fake { events, out, state: Mutex::default() })
    }

    pub fn trace(&self, step: u64, picture: &[u8]) {
        let mut crc = flate2::Crc::new();
        crc.update(picture);
        self.state.lock().unwrap().trace += &format!("{step} {:08x}\n", crc.sum());
    }

    pub fn vblank(&self, link: &Link) {
        let s = &mut *self.state.lock().unwrap();
        s.picture += 1;
        let mut lag = 1;
        let mut play = false;
        (s.raw.mouse, s.raw.keys) = ([0, 0], Vec::new());
        while let Some((_, words)) = self.events.get(s.next).filter(|(at, _)| *at <= s.picture) {
            s.next += 1;
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            match words[..] {
                [sign @ ("+" | "-"), name] => {
                    let (pad, name) = name.strip_prefix('2').map_or((0, name), |n| (1, n));
                    let bit = 1 << if name == "Pause" { 11 } else {
                        BUTTONS.iter().position(|b| *b == name).expect("button name")
                    };
                    if sign == "+" { s.raw.pads[pad] |= bit } else { s.raw.pads[pad] &= !bit }
                }
                ["mouse", x, y] => s.raw.mouse = [x, y].map(|v| v.parse().unwrap()),
                ["click", b] => s.raw.buttons = b.parse().unwrap(),
                ["quick", "click"] => link.fake_tap(2, 1),
                ["quick", name] => link.fake_tap(0, 1 << BUTTONS.iter().position(|b| *b == name).expect("button name")),
                ["key", code] => s.raw.keys.push(match code.strip_prefix('-') {
                    Some(c) => u16::from_str_radix(c, 16).unwrap(),
                    None => u16::from_str_radix(code, 16).unwrap() | 0x200,
                }),
                ["play"] => play = true,
                ["lag", n] => lag = n.parse().unwrap(),
                ["shot", name] => {
                    let size = tiny_skia::IntSize::from_wh(WIDTH as u32, HEIGHT as u32).unwrap();
                    let mut data = link.fake_picture().to_vec();
                    data.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
                    let picture = tiny_skia::Pixmap::from_vec(data, size).unwrap();
                    picture.save_png(self.out.join(format!("{name}.png"))).expect("write the picture");
                }
                ["end"] => {
                    std::fs::write(self.out.join("sound.raw"), &s.sound).expect("write the sound");
                    std::fs::write(self.out.join("trace"), &s.trace).expect("write the trace");
                    eprintln!("end of script");
                    std::process::exit(0);
                }
                _ => panic!("bad line in the script: {words:?}"),
            }
        }
        for _ in 0..lag {
            link.fake_inputs(&s.raw, &mut s.keys, &mut s.play, std::mem::take(&mut play));
            link.fake_play_audio(533, &mut s.sound);
            (s.raw.mouse, s.raw.keys) = ([0, 0], Vec::new());
        }
    }
}
