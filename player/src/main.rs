//! The Flash core's program on the ARM side: runs the movie with Ruffle and
//! passes pictures, sound and input to and from the FPGA.
//!
//! The movie advances in steps of exactly one SNES picture (60.1 a second).
//! Everything a step depends on (input, clock, sound position) is given to it,
//! so the same steps always play out the same; see `take`.
//!
//! Leaving a movie always ends the program. `_handler.sh` starts it again, and
//! small files in `/tmp` say what to do next:
//!   flash_reset_marker    keep the loaded movie
//!   flash_hotswap_marker  keep the movie just picked
//!   flash_recmode         REC or PLAY, with flash_recslot = 1 to 8

mod backends;
mod buttons;
mod card;
mod clock;
mod fake;
mod games;
mod input;
mod keys;
mod link;
mod menu;
mod movie;
mod osd;
#[path = "../../tools/swf2png/src/profile.rs"]
mod profile;
mod shock;
mod sound;
mod take;
mod wanted;

use std::any::Any;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, FixedOffset, Local, Offset, Utc};
use ruffle_core::backend::locale::LocaleBackend;
use ruffle_core::backend::navigator::NullExecutor;
use ruffle_core::backend::ui::NullUiBackend;
use ruffle_core::limits::ExecutionLimit;
use ruffle_core::tag_utils::SwfMovieData;
use ruffle_core::{FloatDuration, Player, PlayerBuilder, StageScaleMode};
use ruffle_render::quality::StageQuality;
use ruffle_render_tinyskia::TinySkiaRenderBackend;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use backends::{Files, Pointer, Saves, Sound, Ui};
use input::{Controls, Raw, STAGE, Translator, pad};
use link::{HEIGHT, Link, Reader, WIDTH};
use menu::{Menu, Mode, Outcome, State};
use movie::Movie;
use osd::Canvas;
use sound::SoundThread;
use take::Take;

/// One SNES picture: 357,366 clocks of 21.477270 MHz.
const STEP_NS: u64 = 357_366 * 1_000_000_000 / 21_477_270;
/// Steps to catch up in one go when a picture took too long. Past this the
/// movie slows down instead.
const CATCH_UP: u16 = 5;
/// The same after a picture that was on time: one busy moment is caught up with
/// in full. Always allowing this many would show a heavy movie as a slide show.
const CATCH_UP_ONCE: u16 = 10;
/// The most time to spend on catching up before looking at the pads again.
const TOO_LONG: u64 = 120_000_000;

fn root(path: &str) -> PathBuf {
    std::env::var_os("FLASH_ROOT").map_or_else(|| "/media/fat".into(), PathBuf::from).join(path)
}

fn tmp(name: &str) -> PathBuf {
    std::env::var_os("FLASH_TMP").map_or_else(|| "/tmp".into(), PathBuf::from).join(name)
}

fn mark(name: &str, text: &str) -> bool {
    std::fs::write(tmp(name), text).inspect_err(|e| tracing::error!("{name}: {e}")).is_ok()
}

/// Reads one of the small files and removes it.
fn taken(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(tmp(name)).ok()?;
    let _ = std::fs::remove_file(tmp(name));
    Some(text.trim().to_owned())
}

struct Clocked(FixedOffset);
impl LocaleBackend for Clocked {
    fn get_current_date_time(&self) -> DateTime<Utc> {
        Utc::now()
    }
    fn get_timezone(&self) -> FixedOffset {
        self.0
    }
}

//------------------------------------------------------------------- settings

fn load_settings(s: &mut State) {
    let text = std::fs::read_to_string(root("config/flash_player.cfg")).unwrap_or_default();
    for line in text.lines() {
        let Some((name, value)) = line.split_once('=') else { continue };
        let Ok(value) = value.trim().parse::<u32>() else { continue };
        match name.trim() {
            "volume" => s.volume = value.min(100),
            "quality" => s.quality = value.min(1) as u8,
            _ => {}
        }
    }
}

fn save_settings(s: &State) {
    let text = format!("volume={}\nquality={}\n", s.volume, s.quality);
    if let Err(e) = std::fs::write(root("config/flash_player.cfg"), text) {
        tracing::error!("settings not saved: {e}");
    }
}

/// Also if some of it is not UTF-8. None if there is no such file.
fn read_text(file: &Path) -> Option<String> {
    std::fs::read(file).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The player's own controls for a movie.
fn own_controls(movie: &Movie) -> PathBuf {
    root("config/Flash").join(format!("{}.txt", movie.name))
}

//---------------------------------------------------------------------- .s0

/// Where the MiSTer menu writes the picked file, and when it last did.
fn picked() -> (Option<SystemTime>, Option<PathBuf>) {
    let file = root("config/Flash.s0");
    let time = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
    let data = std::fs::read(&file).unwrap_or_default();
    // It is a fixed size block; the path ends at the first zero.
    let path = data.split(|b| *b == 0).next().unwrap_or_default();
    let path = String::from_utf8_lossy(path).trim_end().to_owned();
    // A menu pick is relative to the card, an MGL file gives a full path.
    (time, (!path.is_empty()).then(|| root(&path)))
}

//------------------------------------------------------------------- session

struct Flash {
    player: Arc<Mutex<Player>>,
    executor: NullExecutor,
    translator: Translator,
    pad: games::Pad,
    buttons: buttons::Buttons,
    pointer: Pointer,
    start: u64,
    rate: u32,
    step: u64,
}

impl Flash {
    fn new(movie: &Movie, data: SwfMovieData, s: &State, saves: Saves, start: u64, zone: i32, rate: u32, sound: &mut SoundThread)
        -> Result<Self, String> {
        let (mixer, proxy) = Sound::new(rate);
        let executor = NullExecutor::new();
        let buttons = buttons::Buttons::default();
        let pointer = Pointer { visible: Rc::new(Cell::new(true)), hand: Rc::new(Cell::new(false)) };
        let player = clock::at(start, 0, || {
            Ok::<_, String>(PlayerBuilder::new()
                .with_renderer(TinySkiaRenderBackend::new(WIDTH as u32, HEIGHT as u32, STAGE.0, STAGE.1))
                .with_viewport_dimensions(STAGE.0, STAGE.1, 1.0)
                .with_audio(mixer)
                .with_navigator(Files {
                    site: movie.site.clone(),
                    base: movie.url.clone(),
                    spawner: executor.spawner(),
                    pages: buttons.pages.clone(),
                })
                .with_storage(Box::new(saves.clone()))
                .with_ui(Ui { pointer: pointer.clone(), clipboard: String::new(), rest: NullUiBackend::new() })
                .with_video(ruffle_video_software::backend::SoftwareVideoBackend::new())
                .with_locale(Clocked(FixedOffset::east_opt(zone).unwrap_or(Utc.fix())))
                .with_max_execution_duration(Duration::from_secs(15))
                .with_movie(data)
                .with_quality([StageQuality::Low, StageQuality::High][usize::from(s.quality)])
                .with_autoplay(true)
                // Whatever the movie asks for, all of it has to be on the screen.
                .with_scale_mode(StageScaleMode::ShowAll, true)
                // What lies outside the stage stays hidden, as on a web page.
                .with_letterbox(ruffle_core::config::Letterbox::On)
                .build())
        })?;
        sound.wait();
        sound.play(Box::new(move |to| proxy.mix(to)));
        Ok(Flash { player, executor, translator: Translator::new(), pad: games::Pad::default(),
            buttons, pointer, start, rate, step: 0 })
    }

    /// One picture's worth of the movie.
    fn step(&mut self, raw: &Raw, controls: &Controls, sound: &mut SoundThread) {
        sound.wait();
        let mut player = self.player.lock().unwrap();
        let (translator, executor, step) = (&mut self.translator, &mut self.executor, self.step);
        let (pad, buttons, hand) = (&mut self.pad, &mut self.buttons, self.pointer.hand.get());
        clock::at(self.start, self.step * STEP_NS, || {
            while !player.preload(&mut ExecutionLimit::exhausted()) {}
            let rest = buttons.step(&mut player, raw, controls, translator.pointer);
            for event in translator.step(&rest, controls, hand && buttons.pointing) {
                player.handle_event(event);
            }
            pad.step(&mut player, raw, controls, translator.pointer);
            player.tick(FloatDuration::from_millis(STEP_NS as f64 / 1e6));
            // People switch a MiSTer off without warning, so save as we go.
            if step % 300 == 299 {
                player.flush_shared_objects();
            }
            drop(player);
            // Loaded files arrive here; they lock the player themselves.
            executor.run();
        });
        let samples = |step: u64| (u128::from(step) * u128::from(STEP_NS) * u128::from(self.rate) / 1_000_000_000) as u64;
        sound.mix((samples(self.step + 1) - samples(self.step)) as usize);
        self.step += 1;
    }

    /// Draws if anything changed. Copies the picture to `to`.
    fn draw(&mut self, to: &mut [u8]) -> bool {
        let mut player = self.player.lock().unwrap();
        if !player.needs_render() {
            return false;
        }
        clock::at(self.start, self.step * STEP_NS, || player.render());
        let backend: &mut dyn Any = player.renderer_mut();
        let backend = backend.downcast_mut::<TinySkiaRenderBackend>().expect("our renderer");
        to.copy_from_slice(backend.frame().data());
        true
    }

    fn frame(&self) -> Option<[f64; 4]> {
        self.pad.frame.or_else(|| self.buttons.frame())
    }

    fn shows_pointer(&self) -> bool {
        self.translator.pointer_used && self.pointer.visible.get()
    }
}

/// The movie that is playing. There is only ever one.
#[expect(clippy::large_enum_variant)]
enum Session {
    Flash(Flash),
    Shockwave(shock::Shock),
}

impl Session {
    #[expect(clippy::too_many_arguments)]
    fn new(movie: &Movie, data: Option<SwfMovieData>, s: &State, saves: Saves, start: u64, zone: i32, rate: u32, sound: &mut SoundThread)
        -> Result<Self, String> {
        match (data, &movie.shockwave) {
            (Some(data), _) => Flash::new(movie, data, s, saves, start, zone, rate, sound).map(Self::Flash),
            (None, Some(line)) => Ok(Self::Shockwave(shock::Shock::new(movie, line, saves, start, zone, rate, sound))),
            (None, None) => Err("there is no movie in it".into()),
        }
    }

    /// Why it cannot go on, if it can't.
    fn step(&mut self, raw: &Raw, controls: &Controls, sound: &mut SoundThread) -> Option<String> {
        match self {
            Self::Flash(f) => {
                f.step(raw, controls, sound);
                None
            }
            Self::Shockwave(s) => {
                s.step(raw, controls, sound);
                s.error.take()
            }
        }
    }

    fn draw(&mut self, to: &mut [u8]) -> bool {
        match self {
            Self::Flash(f) => f.draw(to),
            Self::Shockwave(s) => s.draw(to),
        }
    }

    fn steps(&self) -> u64 {
        match self {
            Self::Flash(f) => f.step,
            Self::Shockwave(s) => s.step,
        }
    }

    fn pointer(&self) -> (f64, f64) {
        match self {
            Self::Flash(f) => f.translator.pointer,
            Self::Shockwave(s) => s.translator.pointer,
        }
    }

    /// The pointer is over something to click.
    fn hand(&self) -> bool {
        match self {
            Self::Flash(f) => f.pointer.hand.get(),
            Self::Shockwave(s) => s.hand(),
        }
    }

    fn shows_pointer(&self) -> bool {
        match self {
            Self::Flash(f) => f.shows_pointer(),
            Self::Shockwave(s) => s.shows_pointer(),
        }
    }

    /// The frame around what the pad has picked.
    fn frame(&self) -> Option<[f64; 4]> {
        match self {
            Self::Flash(f) => f.frame(),
            Self::Shockwave(_) => None,
        }
    }
}

//----------------------------------------------------------------------- app

struct App {
    link: Arc<Link>,
    reader: Reader,
    sound: SoundThread,
    state: State,
    /// The movie's last picture, and the one with everything drawn on it.
    picture: Vec<u8>,
    shown: Vec<u8>,
    notice: Option<(String, u64)>,
    /// The movie seems to need a mouse.
    wants_mouse: bool,
    /// It lies in a folder of animations, which are only watched.
    cartoon: bool,
    last_vblank: u16,
    old: Raw,
    /// Which pick of the MiSTer menu is being played.
    pick_time: Option<SystemTime>,
    /// Another pick was made since; the card thread looks for one.
    new_pick: Arc<AtomicBool>,
    looked: u64,
    /// For saving on the way out.
    player: Option<Arc<Mutex<Player>>>,
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn now_ns() -> u64 {
    clock::real_ns(libc::CLOCK_MONOTONIC)
}

impl App {
    fn say(&mut self, text: &str, seconds: u64) {
        tracing::info!("notice: {text}");
        self.notice = Some((text.to_owned(), now_ns() + seconds * 1_000_000_000));
    }

    /// True when a notice has just run out.
    fn notice_over(&mut self) -> bool {
        self.notice.take_if(|(_, until)| now_ns() > *until).is_some()
    }

    fn wait(&mut self) -> (u16, Raw, link::Requests) {
        let passed = self.link.wait_vblank(&mut self.last_vblank);
        // The core is being changed.
        if STOP.load(Ordering::Relaxed) {
            self.leave(None);
        }
        // Another file picked in the MiSTer menu? The card thread looks.
        if now_ns() - self.looked > 500_000_000 {
            self.looked = now_ns();
            let (old, new) = (self.pick_time, self.new_pick.clone());
            card::later(move || {
                let (time, path) = picked();
                new.store(path.is_some() && time != old, Ordering::Relaxed);
            });
        }
        if self.new_pick.load(Ordering::Relaxed) {
            self.leave(Some("flash_hotswap_marker"));
        }
        let (raw, requests) = self.link.inputs(&mut self.reader);
        if let Some(slot) = requests.slot {
            self.state.slot = slot;
        }
        (passed, raw, requests)
    }

    fn leave(&self, marker: Option<&str>) -> ! {
        if let Some(player) = &self.player {
            player.lock().unwrap().flush_shared_objects();
        }
        if let Some(marker) = marker {
            mark(marker, "1");
        }
        card::finish();
        std::process::exit(0)
    }

    fn quit(&self) -> ! {
        let _ = std::fs::remove_file(root("config/Flash.s0"));
        self.leave(None)
    }

    /// Starts the movie over to record or play a slot.
    fn restart_for(&mut self, mode: &str) {
        let slot = self.state.slot.to_string();
        if mark("flash_recslot", &slot) && mark("flash_recmode", mode) {
            self.leave(Some("flash_reset_marker"));
        }
        self.say(if mode == "REC" { "Could not start recording" } else { "Could not start playback" }, 5);
    }

    fn try_play(&mut self, movie: &Movie) {
        if self.state.mode == Mode::Recording {
            self.say("Stop the recording first", 5);
        } else if !take::path(&replays(), &movie.name, self.state.slot).exists() {
            let any = (1..=take::SLOTS).any(|n| take::path(&replays(), &movie.name, n).exists());
            let text = if any { format!("Slot {} is empty", self.state.slot) } else { "No recording for this game".into() };
            self.say(&text, 5);
        } else {
            self.restart_for("PLAY");
        }
    }

    /// Nothing loaded, or it could not be: wait for a pick.
    fn idle(&mut self, error: Option<String>) -> ! {
        self.picture.fill(0);
        {
            let mut c = Canvas(&mut self.picture);
            c.text(226, 90, "Flash", osd::YELLOW);
            let lines = match &error {
                Some(e) => osd::wrap(&format!("Cannot play this file: {e}"), 38),
                None => vec!["Pick a movie in the MiSTer menu".into()],
            };
            for (i, line) in lines.iter().enumerate().take(8) {
                c.text((WIDTH - line.len() * osd::CELL.0) / 2, 112 + i * 12, line, osd::WHITE);
            }
        }
        let mut shown = false;
        loop {
            let (_, _, requests) = self.wait();
            if self.notice_over() || !shown {
                self.shown.copy_from_slice(&self.picture);
                if let Some((text, _)) = &self.notice {
                    Canvas(&mut self.shown).notice(text);
                }
                self.link.show(&self.shown);
                shown = true;
            }
            if requests.reset {
                self.leave(Some("flash_reset_marker"));
            }
        }
    }

    fn compose(&mut self, session: &Session, fps: u32) {
        let pointer = session.shows_pointer();
        let frame = session.frame();
        if self.notice.is_none() && !self.state.fps && !pointer && frame.is_none() {
            self.link.show(&self.picture);
            return;
        }
        self.shown.copy_from_slice(&self.picture);
        let mut c = Canvas(&mut self.shown);
        if let Some(frame) = frame {
            c.frame(frame, STAGE);
        }
        if pointer {
            let (x, y) = session.pointer();
            c.pointer(x, y, STAGE, session.hand());
        }
        if let Some((text, _)) = &self.notice {
            c.notice(text);
        }
        if self.state.fps {
            c.fps(fps);
        }
        self.link.show(&self.shown);
    }

    fn run(&mut self, movie: &Movie) -> ! {
        let dir = root("saves/Flash").join(&movie.name);
        let data = match &movie.shockwave {
            Some(_) => None,
            None => match movie.unpack() {
                Ok(data) => Some(data),
                Err(e) => self.idle(Some(e)),
            },
        };
        self.load_controls(movie, data.as_ref(), &dir.join("controls.txt"));

        let mut start = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
        if let Some(s) = std::env::var("FLASH_START").ok().and_then(|s| s.parse::<u64>().ok()) {
            start = s * 1_000_000_000;
        }
        let mut zone = Local::now().offset().fix().local_minus_utc();
        let (first, _) = self.link.inputs(&mut self.reader);
        let mut rate = if first.slow_audio { 32_000 } else { 32_070 };
        self.old = first;
        let mut saves = Saves::on_card(dir.clone());

        // A recording or a replay asked for before the restart.
        let mut take = Take::default();
        let slot = taken("flash_recslot").and_then(|s| s.parse().ok()).filter(|n| (1..=take::SLOTS).contains(n));
        let mode = taken("flash_recmode");
        if let Some(slot) = slot {
            self.state.slot = slot;
            self.link.set_slot(&mut self.reader, slot);
        }
        let path = take::path(&replays(), &movie.name, self.state.slot);
        let own_quality = self.state.quality;
        let own_controls = self.state.controls.clone();
        match (mode.as_deref(), slot) {
            (Some("REC"), Some(slot)) => {
                saves = Saves::in_memory(saves.copy());
                take = Take {
                    id: movie.id.clone(),
                    name: movie.name.clone(),
                    start,
                    zone,
                    rate,
                    quality: self.state.quality,
                    controls: self.state.controls.to_text(),
                    saves: saves.copy(),
                    ..Take::default()
                };
                self.state.mode = Mode::Recording;
                self.say(&format!("Recording to slot {slot}"), 3);
            }
            (Some("PLAY"), Some(_)) => match Take::load(&path) {
                Ok(t) if t.id != movie.id => self.say(&format!("Needs {} - load it first", t.name), 6),
                Ok(t) => {
                    (start, zone, rate) = (t.start, t.zone, t.rate);
                    self.state.quality = t.quality.min(1);
                    self.state.controls = Controls::default().changed(&t.controls);
                    saves = Saves::in_memory(t.saves.clone());
                    take = t;
                    self.state.mode = Mode::Playing;
                }
                Err(text) => self.say(text, 6),
            },
            _ => {}
        }
        tracing::info!("playing {} ({}), {:?}, slot {}", movie.name, movie.url, self.state.mode, self.state.slot);

        let mut session = match Session::new(movie, data, &self.state, saves, start, zone, rate, &mut self.sound) {
            Ok(s) => s,
            Err(e) => self.idle(Some(e)),
        };
        if self.wants_mouse && !self.cartoon && self.state.controls.speed != 0 && self.state.mode == Mode::Idle && self.notice.is_none() {
            self.say("Mouse: right stick moves, RB clicks", 5);
        }
        if let Session::Flash(f) = &session { self.player = Some(f.player.clone()); }
        // Loading took a while; start in step with the picture.
        self.last_vblank = self.link.vblank();
        let replay = std::mem::take(&mut take.saves);
        let replaying = (self.state.mode == Mode::Playing).then(|| take.clone());
        let mut steps = replaying.as_ref().map(Take::player);
        take.saves = replay;

        // Buttons still down from the menu do not count until let go of.
        let mut ignored = [u32::MAX; 2];
        // Keys let go of while the menu was open.
        let mut late_keys: Vec<u16> = Vec::new();
        let (mut fps, mut drawn, mut fps_from) = (0, 0, now_ns());
        let mut timing = Timing::default();
        let (mut pointed, mut framed) = (None, None);
        let mut late = true;

        loop {
            let (passed, mut raw, requests) = self.wait();
            if requests.reset {
                self.leave(Some("flash_reset_marker"));
            }
            if requests.play {
                self.try_play(movie);
            }

            let pause = menu::pause_pressed(&raw, &self.old);
            // Never on the first step: a button still held from the menu, or a
            // worn stick, must not end every replay before it starts.
            let took_over = self.state.mode == Mode::Playing && session.steps() > 0 && raw.pressed_since(&self.old);
            let again = input::pressed_again(requests.taps, &self.old);
            self.old = raw.clone();
            if took_over {
                self.state.mode = Mode::Idle;
                steps = None;
                self.say("Took over - saves off until reset.", 6);
                (self.state.quality, self.state.controls) = (own_quality, own_controls.clone());
                ignored = raw.pads;
            }
            if pause {
                raw = self.pause(movie, &mut session, &mut take, &path, raw, &mut late_keys);
                ignored = raw.pads;
                fps_from = now_ns();
                drawn = 0;
                continue;
            }

            // What the movie gets.
            raw.slow_audio = false;
            raw.keys.splice(0..0, late_keys.drain(..));
            raw.keys.retain(|k| k & 0x1FF != 0x78);
            raw.keys.truncate(255);
            for (pad, ignored) in raw.pads.iter_mut().zip(&mut ignored) {
                *ignored &= *pad;
                *pad &= !(*ignored | pad::PAUSE);
            }
            let began = now_ns();
            let mut count = passed.min(if late { CATCH_UP } else { CATCH_UP_ONCE });
            late = passed > CATCH_UP;
            for i in 0..count {
                if i > 0 {
                    // The rest of a longer wait: things stay as they are.
                    (raw.mouse, raw.wheel) = ([0, 0], 0);
                    raw.keys.clear();
                }
                let mut now = raw.clone();
                if i < count / 2 {
                    now.pads[0] &= !again[0];
                    now.pads[1] &= !again[1];
                    now.buttons &= !(again[2] as u8);
                }
                if let Some(steps) = &mut steps {
                    match steps.next() {
                        Some(r) => now = r,
                        None => {
                            self.state.mode = Mode::Idle;
                            self.say("Replay over - saves off until reset.", 6);
                            (self.state.quality, self.state.controls) = (own_quality, own_controls.clone());
                        }
                    }
                }
                if self.state.mode != Mode::Playing {
                    steps = None;
                }
                if self.state.mode == Mode::Recording && !take.push(&now) {
                    self.stop_recording(&take, &path);
                }
                if let Some(error) = session.step(&now, &self.state.controls, &mut self.sound) {
                    self.idle(Some(error));
                }
                if session.steps() == 1 {
                    // It read the whole movie in. Go on from here instead of
                    // skipping the pictures that took.
                    self.last_vblank = self.link.vblank();
                    break;
                }
                // Catching up is no use when the steps themselves are too slow;
                // it only makes the player deaf.
                if now_ns() - began > TOO_LONG {
                    count = i + 1;
                    late = true;
                    break;
                }
            }
            let logic = now_ns();
            let new = session.draw(&mut self.picture);
            // Keeping check of the pictures is not part of drawing them.
            let (mut began, mut logic) = (began, logic);
            if let Some(fake) = &self.link.fake {
                let from = now_ns();
                fake.trace(session.steps(), &self.picture);
                let took = now_ns() - from;
                (began, logic) = (began + took, logic + took);
            }
            let changed = self.notice_over();
            if now_ns() - fps_from >= 500_000_000 {
                fps = (u64::from(drawn) * 1_000_000_000).div_ceil(now_ns() - fps_from) as u32;
                (drawn, fps_from) = (0, now_ns());
            }
            // A pointer or frame that has not moved needs no new picture.
            let pointer = session.shows_pointer().then(|| {
                let (x, y) = session.pointer();
                (x.to_bits(), y.to_bits(), session.hand())
            });
            let frame = session.frame();
            if new || changed || pointer != pointed || frame != framed {
                self.compose(&session, fps);
                (pointed, framed) = (pointer, frame);
            }
            drawn += u32::from(new);
            if let Some(fake) = &self.link.fake {
                fake.took(logic - began, now_ns() - logic);
            }
            timing.add(logic - began, now_ns() - logic, std::mem::take(&mut self.sound.waited), passed, count);
        }
    }

    fn stop_recording(&mut self, take: &Take, path: &Path) {
        if take.len() == 0 {
            self.state.mode = Mode::Idle;
            self.say("Nothing captured - no file. Saves off until reset.", 4);
            return;
        }
        let replaced = path.exists();
        match take.save(path) {
            Ok(()) => {
                self.state.mode = Mode::Idle;
                let slot = self.state.slot;
                let what = if replaced { "Replaced the recording in" } else { "Saved to" };
                self.say(&format!("{what} slot {slot}. Saves off until reset."), 6);
            }
            Err(e) => {
                tracing::error!("{}: {e}", path.display());
                self.say("Could not save the recording - free space and Stop again", 7);
            }
        }
    }

    /// The movie's controls: the usual ones, then what layouts.txt has for it or
    /// else what its own scripts ask for, then the player's own file. `old` is where that was before.
    fn load_controls(&mut self, movie: &Movie, data: Option<&SwfMovieData>, old: &Path) {
        let layouts = read_text(&root("config/Flash/layouts.txt"));
        let known = games::for_movie(layouts.as_deref().unwrap_or(games::LAYOUTS), &movie.name);
        let usual = if let Some(data) = data.filter(|_| known.is_empty()) {
            let from = std::time::Instant::now();
            let wanted = wanted::Wanted::in_movie(movie, data);
            let found = wanted.layout();
            self.wants_mouse = wanted.wants_mouse();
            tracing::info!("controls found in {} ms: {}", from.elapsed().as_millis(), found.trim().replace('\n', "; "));
            Controls::default().changed(&found)
        } else {
            let usual = Controls::default().changed(&known);
            self.wants_mouse = usual.layout.presses.is_empty() && usual.layout.rows.is_empty()
                && data.is_none_or(|data| wanted::Wanted::in_movie(movie, data).wants_mouse());
            usual
        };
        self.state.controls = usual.clone().changed(&read_text(&own_controls(movie)).unwrap_or_default());
        self.state.usual = usual;
        if let Some(text) = read_text(old) {
            if !own_controls(movie).exists() {
                let usual = self.state.usual.clone();
                let before = std::mem::replace(&mut self.state.controls, usual.changed(&input::from_old(&text)));
                if !self.write_controls(movie, &before) {
                    return;
                }
            }
            let _ = std::fs::remove_file(old);
        }
    }

    /// Writes the player's own controls if they are not as `before`.
    fn write_controls(&self, movie: &Movie, before: &Controls) -> bool {
        if self.state.controls == *before {
            return true;
        }
        let file = own_controls(movie);
        let text = self.state.controls.own_text(&self.state.usual, &read_text(&file).unwrap_or_default());
        let done = if text.is_empty() {
            match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            // Not over the old one: someone may have written it by hand.
            let new = file.with_file_name("controls.new");
            std::fs::create_dir_all(root("config/Flash"))
                .and_then(|()| std::fs::write(&new, text))
                .and_then(|()| std::fs::rename(&new, &file))
        };
        if let Err(e) = &done {
            tracing::error!("controls not saved: {e}");
        }
        done.is_ok()
    }

    fn save_changes(&self, movie: &Movie, before: &mut Controls) {
        save_settings(&self.state);
        if self.write_controls(movie, before) {
            before.clone_from(&self.state.controls);
        }
    }

    /// The pause menu; returns the input it closed with.
    #[expect(clippy::too_many_arguments)]
    fn pause(&mut self, movie: &Movie, session: &mut Session, take: &mut Take,
        path: &Path, raw: Raw, late_keys: &mut Vec<u16>) -> Raw {
        self.sound.wait();
        let mut menu = Menu::open(&raw);
        let (mut before, quality) = (self.state.controls.clone(), self.state.quality);
        for n in 1..=take::SLOTS {
            self.state.used[n as usize - 1] = take::path(&replays(), &movie.name, n).exists();
        }
        let mut redraw = true;
        let mut slot = self.state.slot;
        let closed = loop {
            if redraw {
                self.shown.copy_from_slice(&self.picture);
                let mut c = Canvas(&mut self.shown);
                menu.draw(&self.state, &mut c, &movie.name);
                if let Some((text, _)) = &self.notice {
                    c.notice(text);
                }
                self.link.show(&self.shown);
            }
            let (_, raw, requests) = self.wait();
            if requests.reset {
                self.save_changes(movie, &mut before);
                self.leave(Some("flash_reset_marker"));
            }
            if requests.play {
                self.save_changes(movie, &mut before);
                self.try_play(movie);
            }
            late_keys.extend(raw.keys.iter().filter(|k| **k & 0x200 == 0));
            let (outcome, drawn) = menu.step(&raw, &mut self.state);
            self.old = raw.clone();
            redraw = drawn | self.notice_over() | requests.play | (slot != self.state.slot);
            slot = self.state.slot;
            // Most of these restart the program.
            if !matches!(outcome, Outcome::None | Outcome::Refused | Outcome::SlotChanged) {
                self.save_changes(movie, &mut before);
            }
            match outcome {
                Outcome::None => {}
                Outcome::Close => break raw,
                Outcome::Record => self.restart_for("REC"),
                Outcome::Play => self.try_play(movie),
                Outcome::StopRecording => {
                    self.stop_recording(take, path);
                    break raw;
                }
                Outcome::Reset => self.leave(Some(match self.state.mode {
                    // Reset during a recording starts the recording again.
                    Mode::Recording => {
                        mark("flash_recslot", &self.state.slot.to_string());
                        mark("flash_recmode", "REC");
                        "flash_reset_marker"
                    }
                    _ => "flash_reset_marker",
                })),
                Outcome::Quit => self.quit(),
                Outcome::Refused => self.say("Stop the recording first", 5),
                Outcome::SlotChanged => self.link.set_slot(&mut self.reader, self.state.slot),
            }
            self.sound.volume.store(self.state.volume, Ordering::Relaxed);
        };
        if self.state.quality != quality {
            let q = [StageQuality::Low, StageQuality::High][usize::from(self.state.quality)];
            if let Session::Flash(f) = session { f.player.lock().unwrap().set_quality(q); }
        }
        // The menu is still on the screen: put the movie back.
        self.compose(session, 0);
        closed
    }
}

fn replays() -> PathBuf {
    root("replays/Flash")
}

/// How the time is spent, one line in the log every ten seconds.
#[derive(Default)]
struct Timing {
    logic: u64,
    draw: u64,
    /// Part of `logic`.
    sound: u64,
    worst: u64,
    loops: u32,
    pictures: u32,
    dropped: u32,
}

impl Timing {
    fn add(&mut self, logic: u64, draw: u64, sound: u64, passed: u16, steps: u16) {
        self.logic += logic;
        self.draw += draw;
        self.sound += sound;
        self.worst = self.worst.max(logic + draw);
        self.loops += 1;
        self.pictures += u32::from(passed);
        self.dropped += u32::from(passed - steps);
        if self.pictures >= 600 {
            let ms = |ns: u64| ns as f64 / 1e6;
            let n = f64::from(self.loops);
            tracing::info!(
                "{} loops in {} pictures: logic {:.1} ms (waiting for sound {:.1}), drawing {:.1} ms, worst {:.1} ms, {} steps dropped",
                self.loops, self.pictures, ms(self.logic) / n, ms(self.sound) / n, ms(self.draw) / n, ms(self.worst), self.dropped
            );
            *self = Self::default();
        }
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_writer(|| card::Log)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish()
        .with(
            // These can have something to say a dozen times a picture.
            Targets::new()
                .with_default(LevelFilter::INFO)
                .with_target("symphonia", LevelFilter::ERROR)
                .with_target("avm_trace", LevelFilter::OFF)
                .with_target("ruffle_core::avm1", LevelFilter::ERROR)
                .with_target("ruffle_core::avm2", LevelFilter::ERROR)
                .with_target("ruffle_core::focus_tracker", LevelFilter::WARN),
        )
        .init();
    // Flash --what <files>: say what each would start, for checking a collection.
    // --keys: and the keys that each listens for, with the pad layout from them.
    // --swf <folder> <zips>: make one SWF of each, which carries the other files.
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|a| a == "--swf").is_some() {
        let to = std::path::PathBuf::from(args.next().expect("a folder"));
        let mut bad = 0;
        for file in args {
            let made = movie::Movie::open(file.as_ref()).and_then(|m| {
                let to = to.join(format!("{}.swf", m.name));
                m.write_swf(&to)?;
                m.same(&movie::Movie::open(&to)?).inspect_err(|_| drop(std::fs::remove_file(&to)))
            });
            if let Err(e) = made {
                bad += 1;
                println!("{}\tFAILED: {e}", file.to_string_lossy());
            }
        }
        std::process::exit(i32::from(bad != 0));
    }
    if let Some(what) = args.next().filter(|a| a == "--what" || a == "--keys") {
        let mut bad = 0;
        for file in args {
            match movie::Movie::open(file.as_ref()) {
                Ok(m) if what == "--keys" && m.shockwave.is_none() => {
                    let Ok(data) = m.unpack() else {
                        bad += 1;
                        continue;
                    };
                    let from = std::time::Instant::now();
                    let wanted = wanted::Wanted::in_movie(&m, &data);
                    let took = from.elapsed().as_millis();
                    println!("{}\t{}\t{}\t{}\t{took} ms", m.name, wanted.list(), wanted.layout().trim().replace('\n', "; "),
                        if wanted.wants_mouse() { "mouse" } else { "" });
                }
                Ok(m) => println!("{}\t{}", m.name, m.shockwave.as_deref().unwrap_or(m.url.as_str())),
                Err(e) => {
                    bad += 1;
                    println!("{}\tFAILED: {e}", file.to_string_lossy());
                }
            }
        }
        std::process::exit(i32::from(bad > 0));
    }
    unsafe { libc::signal(libc::SIGTERM, stop as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    let fake = fake::Fake::from_env();
    if fake.is_none() {
        sound::pin(0);
    }
    let link = match Link::open(fake) {
        Ok(l) => Arc::new(l),
        Err(e) => {
            eprintln!("no link with the FPGA: {e}");
            std::process::exit(1);
        }
    };
    let mut state = State {
        mode: Mode::Idle,
        volume: 100,
        fps: false,
        quality: 1,
        slot: 1,
        used: [false; take::SLOTS as usize],
        controls: Controls::default(),
        usual: Controls::default(),
    };
    load_settings(&mut state);
    let sound = SoundThread::start(link.clone());
    sound.volume.store(state.volume, Ordering::Relaxed);
    let (pick_time, path) = picked();
    state.slot = link.menu_slot();
    let mut app = App {
        reader: link.reader(),
        last_vblank: link.vblank(),
        sound,
        state,
        picture: vec![0; WIDTH * HEIGHT * 4],
        shown: vec![0; WIDTH * HEIGHT * 4],
        notice: None,
        wants_mouse: false,
        cartoon: path.as_deref().and_then(Path::parent).is_some_and(|p| p.to_string_lossy().contains("Animations")),
        old: Raw::default(),
        pick_time,
        new_pick: Arc::default(),
        looked: 0,
        player: None,
        link,
    };
    // Whatever was on the screen before is not ours.
    app.link.show(&app.picture);
    if let Some(text) = taken("flash_recwarn") {
        app.say(&text, 6);
    }
    match path.map(|p| Movie::open(&p)) {
        Some(Ok(movie)) => app.run(&movie),
        Some(Err(e)) => app.idle(Some(e)),
        None => app.idle(None),
    }
}
