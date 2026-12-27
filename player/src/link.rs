//! The link with the FPGA. The memory map is at the top of
//! `fpga/rtl/flash_ddr.sv`; each word has one writer.

use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering, fence};
use std::time::Duration;

use crate::clock::real_ns;
use crate::input::{Raw, stick_as_pad};

pub const WIDTH: usize = 512;
pub const HEIGHT: usize = 224;
/// Stereo samples in the ring.
pub const RING: u32 = 4096;

const PHYS: libc::off_t = 0x3A00_0000;
const SIZE: usize = 0x28_0000;
const CTRL: usize = 0x000;
const JOY0: usize = 0x008;
const JOY1: usize = 0x010;
const ANALOG: usize = 0x028;
const MOUSE: usize = 0x030;
const STATUS: usize = 0x038;
const AUD_W: usize = 0x040;
const AUD_R: usize = 0x048;
const KEYS: usize = 0x200;
const AUDIO: usize = 0x1_0000;
const FRAMES: usize = 0x10_0000;
const FRAME_SIZE: usize = 0x8_0000;
const LAYOUT: u32 = 1;

struct Ctrl {
    frame: u32,
    buffer: u32,
    slot: u32,
    slot_seq: u32,
    written_ns: u64,
}

/// What the main loop remembers between two reads of the inputs.
#[derive(Default)]
struct Seen {
    mouse: u32,
    wheel: u8,
    keys: u8,
    resets: u8,
    plays: u8,
    slot: u32,
    /// The left stick as pad directions.
    stick: u32,
    /// Reads left during which the menu's slot is our own echo.
    echo: u8,
}

pub struct Link {
    base: *mut u8,
    ctrl: Mutex<Ctrl>,
    audio_w: AtomicU32,
    taps: Mutex<Taps>,
    pub fake: Option<crate::fake::Fake>,
}
// Shared by the main and the sound thread: every word they both touch is
// behind `ctrl`, and the sound words belong to the sound thread alone.
unsafe impl Send for Link {}
unsafe impl Sync for Link {}

/// Buttons pressed since the main thread last asked: pad 1, pad 2, mouse.
#[derive(Default)]
struct Taps {
    old: [u32; 3],
    pressed: [u32; 3],
}

impl Taps {
    fn watch(&mut self, held: [u32; 3]) {
        for i in 0..3 {
            self.pressed[i] |= held[i] & !self.old[i];
        }
        self.old = held;
    }

    /// What was pressed since the last call, and is new to the caller.
    fn take(&mut self) -> [u32; 3] {
        std::mem::take(&mut self.pressed)
    }
}

#[cfg(test)]
#[test]
fn quick_taps_are_kept_once() {
    let mut t = Taps::default();
    t.watch([1, 0, 0]);
    assert_eq!(t.take(), [1, 0, 0]);
    // Still held is not a new tap; let go and pressed again is.
    t.watch([1, 0, 0]);
    assert_eq!(t.take(), [0; 3]);
    for held in [0, 1, 0] {
        t.watch([held, held * 2, held * 4]);
    }
    assert_eq!(t.take(), [1, 2, 4]);
    assert_eq!(t.take(), [0; 3]);
}

#[cfg(test)]
#[test]
fn a_press_already_read_is_no_tap() {
    let link = Link::open(Some(Default::default())).unwrap();
    let mut reader = link.reader();
    link.write(JOY0, 16);
    let (raw, requests) = link.inputs(&mut reader);
    assert_eq!((raw.pads[0], requests.taps), (16, [16, 0, 0]));
    link.watch();
    link.write(JOY0, 0);
    link.watch();
    let (raw, requests) = link.inputs(&mut reader);
    assert_eq!((raw.pads[0], requests.taps), (0, [0; 3]));
}

/// What the FPGA's menu asked for since the last read.
#[derive(Default)]
pub struct Requests {
    /// Pad 1, pad 2 and mouse buttons that were pressed since the last read.
    pub taps: [u32; 3],
    pub reset: bool,
    pub play: bool,
    /// A slot newly chosen in the MiSTer menu, 1 to 8.
    pub slot: Option<u32>,
}

pub struct Reader(Seen);

/// Copies to memory shared with the FPGA. The processor does not cache it, so
/// it is much faster with 64 bytes to an instruction than 8.
///
/// # Safety
/// `to` must be 8-byte aligned and have room for `pixels`, whose length must be
/// a multiple of 64.
unsafe fn copy_out(to: *mut u8, pixels: &[u8]) {
    assert_eq!(pixels.len() % 64, 0);
    #[cfg(target_arch = "arm")]
    unsafe {
        std::arch::asm!(
            "2:",
            "pld [{from}, #256]",
            "vld1.8 {{d0-d3}}, [{from}]!",
            "vld1.8 {{d4-d7}}, [{from}]!",
            "vstmia {to}!, {{d0-d7}}",
            "subs {left}, {left}, #64",
            "bhi 2b",
            from = inout(reg) pixels.as_ptr() => _,
            to = inout(reg) to => _,
            left = inout(reg) pixels.len() => _,
            out("d0") _, out("d1") _, out("d2") _, out("d3") _,
            out("d4") _, out("d5") _, out("d6") _, out("d7") _,
            options(nostack),
        );
    }
    #[cfg(not(target_arch = "arm"))]
    for (i, p) in pixels.as_chunks::<8>().0.iter().enumerate() {
        unsafe { to.cast::<u64>().add(i).write_volatile(u64::from_ne_bytes(*p)) };
    }
}

impl Link {
    pub fn open(fake: Option<crate::fake::Fake>) -> io::Result<Self> {
        let base = unsafe {
            if fake.is_some() {
                libc::mmap(std::ptr::null_mut(), SIZE, libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0)
            } else {
                let fd = libc::open(c"/dev/mem".as_ptr(), libc::O_RDWR | libc::O_SYNC);
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                let p = libc::mmap(std::ptr::null_mut(), SIZE, libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED, fd, PHYS);
                libc::close(fd);
                p
            }
        };
        if base == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let link = Link {
            base: base.cast(),
            ctrl: Mutex::new(Ctrl { frame: 0, buffer: 0, slot: 0, slot_seq: 0, written_ns: 0 }),
            audio_w: AtomicU32::new(0),
            taps: Mutex::default(),
            fake,
        };
        if link.fake.is_some() {
            link.write(STATUS + 4, LAYOUT << 24);
        }
        // A core that has just been loaded needs a moment to write its status.
        let mut tries = 0;
        while link.read(STATUS + 4) >> 24 != LAYOUT {
            tries += 1;
            if tries > 500 {
                return Err(io::Error::other("the Flash core is not answering"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // The core keeps running when this program is started again, so carry on
        // from the counts it already knows.
        {
            let mut c = link.ctrl.lock().unwrap();
            c.frame = link.read(CTRL) >> 2;
            c.buffer = link.read(CTRL) & 3;
            c.slot = link.read(JOY0 + 4) & 7;
            c.slot_seq = (link.read(CTRL + 4) >> 8) & 0xFF;
        }
        link.audio_w.store(link.read(AUD_W), Ordering::Relaxed);
        Ok(link)
    }

    fn read(&self, at: usize) -> u32 {
        unsafe { u32::from_le(self.base.add(at).cast::<u32>().read_volatile()) }
    }

    fn write(&self, at: usize, value: u32) {
        unsafe { self.base.add(at).cast::<u32>().write_volatile(value.to_le()) }
    }

    pub fn reader(&self) -> Reader {
        Reader(Seen {
            mouse: self.read(MOUSE),
            wheel: self.read(MOUSE + 4) as u8,
            keys: (self.read(STATUS) >> 20) as u8,
            resets: ((self.read(STATUS + 4) << 4) | (self.read(STATUS) >> 28)) as u8,
            plays: (self.read(JOY0 + 4) >> 8) as u8,
            slot: self.read(JOY0 + 4) & 7,
            stick: 0,
            echo: 0,
        })
    }

    /// The slot the MiSTer menu shows now, 1 to 8.
    pub fn menu_slot(&self) -> u32 {
        (self.read(JOY0 + 4) & 7) + 1
    }

    pub fn vblank(&self) -> u16 {
        self.read(STATUS) as u16
    }

    /// Waits until the picture count moves past `last`; returns how far it moved.
    pub fn wait_vblank(&self, last: &mut u16) -> u16 {
        if let Some(fake) = &self.fake {
            fake.vblank(self);
        }
        loop {
            let now = self.vblank();
            let passed = now.wrapping_sub(*last);
            if passed != 0 {
                *last = now;
                return passed;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    /// Looks at the buttons. The sound thread calls this about every 8 ms, so a
    /// quick tap counts even while a slow picture is being drawn.
    pub fn watch(&self) {
        let mut taps = self.taps.lock().unwrap();
        taps.watch(self.held());
    }

    /// Both pads, then the mouse buttons.
    fn held(&self) -> [u32; 3] {
        [self.read(JOY0), self.read(JOY1), self.read(MOUSE + 4) >> 8 & 7]
    }

    /// Everything the player did since the last call.
    pub fn inputs(&self, reader: &mut Reader) -> (Raw, Requests) {
        let seen = &mut reader.0;
        // The count is written after the event, so read it first.
        let status = self.read(STATUS);
        let status_hi = self.read(STATUS + 4);
        fence(Ordering::Acquire);

        let mouse = self.read(MOUSE);
        let mouse_hi = self.read(MOUSE + 4);
        let part = |v: u32, n: u32| (v >> (16 * n)) as u16;
        let sticks = self.read(ANALOG).to_le_bytes().map(|b| b as i8);
        seen.stick = stick_as_pad(sticks[0], sticks[1], seen.stick);
        // Both under one lock, so that what is read here is never seen as new
        // by the sound thread.
        let (held, taps) = {
            let mut taps = self.taps.lock().unwrap();
            let held = self.held();
            taps.watch(held);
            (held, taps.take())
        };
        let down = [0, 1, 2].map(|i| held[i] | taps[i]);
        let mut raw = Raw {
            pads: [down[0] | seen.stick, down[1]],
            sticks,
            mouse: [0, 1].map(|n| part(mouse, n).wrapping_sub(part(seen.mouse, n)) as i16),
            wheel: (mouse_hi as u8).wrapping_sub(seen.wheel) as i8,
            buttons: down[2] as u8,
            slow_audio: status_hi >> 4 & 1 != 0,
            keys: Vec::new(),
        };
        seen.mouse = mouse;
        seen.wheel = mouse_hi as u8;

        let count = (status >> 20) as u8;
        // More than the 64 the list holds: the oldest are gone.
        if count.wrapping_sub(seen.keys) > 64 {
            seen.keys = count.wrapping_sub(64);
        }
        while seen.keys != count {
            raw.keys.push(self.read(KEYS + usize::from(seen.keys % 64) * 8) as u16 & 0x3FF);
            seen.keys = seen.keys.wrapping_add(1);
        }

        let resets = ((status_hi << 4) | (status >> 28)) as u8;
        let osd = self.read(JOY0 + 4);
        let plays = (osd >> 8) as u8;
        let requests = Requests {
            taps,
            reset: resets != seen.resets,
            play: plays != seen.plays,
            // After we set it, the menu shows our value a picture or more
            // later. Taking that for a new choice would undo a quick second
            // press, so changes do not count for a moment.
            slot: (osd & 7 != seen.slot && seen.echo == 0).then_some((osd & 7) + 1),
        };
        seen.slot = osd & 7;
        seen.echo = seen.echo.saturating_sub(1);
        seen.resets = resets;
        seen.plays = plays;
        (raw, requests)
    }

    /// Copies a finished picture (R G B x) to a buffer nobody is looking at
    /// and has the FPGA show it from the next picture on.
    pub fn show(&self, pixels: &[u8]) {
        assert_eq!(pixels.len(), WIDTH * HEIGHT * 4);
        let mut c = self.ctrl.lock().unwrap();
        let on_screen = self.read(STATUS) >> 16 & 3;
        let next = (0..3).find(|b| *b != on_screen && *b != c.buffer).unwrap();
        unsafe {
            copy_out(self.base.add(FRAMES + next as usize * FRAME_SIZE), pixels);
        }
        fence(Ordering::SeqCst);
        c.buffer = next;
        self.bump(&mut c);
    }

    fn bump(&self, c: &mut Ctrl) {
        c.frame = (c.frame + 1) & 0x3FFF_FFFF;
        if c.frame == 0 {
            c.frame = 1;
        }
        c.written_ns = real_ns(libc::CLOCK_MONOTONIC);
        self.write(CTRL, c.frame << 2 | c.buffer);
    }

    /// The FPGA goes black after half a second without news. Called often by
    /// the sound thread, so a long load or a slow frame keeps its picture.
    pub fn keep_alive(&self) {
        let mut c = self.ctrl.lock().unwrap();
        if c.frame != 0 && real_ns(libc::CLOCK_MONOTONIC) - c.written_ns > 150_000_000 {
            self.bump(&mut c);
        }
    }

    /// Tells the MiSTer menu which slot (1 to 8) the pause menu picked.
    pub fn set_slot(&self, reader: &mut Reader, slot: u32) {
        reader.0.echo = 12;
        let mut c = self.ctrl.lock().unwrap();
        c.slot = slot - 1;
        c.slot_seq = (c.slot_seq + 1) & 0xFF;
        self.write(CTRL + 4, c.slot | c.slot_seq << 8);
    }

    /// Samples waiting in the ring.
    pub fn audio_level(&self) -> u32 {
        self.audio_w.load(Ordering::Relaxed).wrapping_sub(self.read(AUD_R)).min(RING)
    }

    /// Adds samples, dropping what does not fit.
    pub fn push_audio(&self, samples: impl Iterator<Item = [i16; 2]>) {
        let mut w = self.audio_w.load(Ordering::Relaxed);
        let room = RING - self.audio_level();
        for [l, r] in samples.take(room as usize) {
            self.write(AUDIO + (w % RING) as usize * 4, u32::from(l as u16) | u32::from(r as u16) << 16);
            w = w.wrapping_add(1);
        }
        fence(Ordering::SeqCst);
        self.write(AUD_W, w);
        self.audio_w.store(w, Ordering::Relaxed);
    }

    // The FPGA's side, for `fake`.
    /// A tap that begins and ends between two reads.
    pub(crate) fn fake_tap(&self, which: usize, bits: u32) {
        let mut taps = self.taps.lock().unwrap();
        let mut held = self.held();
        taps.watch(held);
        held[which] |= bits;
        taps.watch(held);
        held[which] &= !bits;
        taps.watch(held);
    }

    pub(crate) fn fake_inputs(&self, raw: &Raw, keys: &mut u8, play: &mut u8, press_play: bool) {
        self.write(JOY0, raw.pads[0]);
        self.write(JOY1, raw.pads[1]);
        self.write(ANALOG, u32::from_le_bytes(raw.sticks.map(|b| b as u8)));
        let old = self.read(MOUSE);
        let x = (old as u16).wrapping_add(raw.mouse[0] as u16);
        let y = ((old >> 16) as u16).wrapping_add(raw.mouse[1] as u16);
        self.write(MOUSE, u32::from(x) | u32::from(y) << 16);
        self.write(MOUSE + 4, u32::from(raw.buttons) << 8);
        for k in &raw.keys {
            self.write(KEYS + usize::from(*keys % 64) * 8, u32::from(*k) | u32::from(*keys) << 16);
            *keys = keys.wrapping_add(1);
        }
        *play = play.wrapping_add(u8::from(press_play));
        // As in replay_slot_ui.sv: a new count means take the slot over.
        let sent = self.read(CTRL + 4);
        let slot = if sent >> 8 & 0xFF != 0 { sent & 7 } else { self.read(JOY0 + 4) & 7 };
        self.write(JOY0 + 4, slot | u32::from(*play) << 8);
        let status = (self.read(STATUS) as u16).wrapping_add(1);
        let shown = self.read(CTRL) & 3;
        self.write(STATUS, u32::from(status) | shown << 16 | u32::from(*keys) << 20);
    }

    pub(crate) fn fake_picture(&self) -> &[u8] {
        let b = (self.read(CTRL) & 3) as usize;
        unsafe { std::slice::from_raw_parts(self.base.add(FRAMES + b * FRAME_SIZE), WIDTH * HEIGHT * 4) }
    }

    pub(crate) fn fake_play_audio(&self, n: u32, out: &mut Vec<u8>) {
        let r = self.read(AUD_R);
        let take = n.min(self.read(AUD_W).wrapping_sub(r));
        for i in 0..take {
            out.extend(self.read(AUDIO + (r.wrapping_add(i) % RING) as usize * 4).to_le_bytes());
        }
        out.resize(out.len() + (n - take) as usize * 4, 0);
        self.write(AUD_R, r.wrapping_add(take));
    }
}
