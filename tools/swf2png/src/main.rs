//! swf2png: run a SWF headless with the tiny-skia backend and save frames.
//!
//! usage: swf2png <file.swf> <out_dir> [frames=60] [every=10]
//!                [--out WxH] [--logical WxH] [--quality low|medium|high|best]
//!                [--no-png] [--script "FRAME:ACTION;..."] [--mash SEED]
//!                [--profile FILE] [--from FRAME, where timing and profile start]
//!                [--over MS, profile only the logic of frames where it took longer]
//!
//! Script actions: `click X,Y` (logical stage pixels), `move X,Y`, `down KEY`,
//! `up KEY`, `tap KEY`. KEY is Left, Right, Up, Down, Space, Enter, Ctrl, Shift,
//! or a single letter or digit. `--mash` presses arrows, action keys and mouse at random (the
//! same way for the same seed) to get past menus unattended.
//!
//! Defaults match the MiSTer core: 512x224 output (SNES hires) laid out as a
//! 293x224 square-pixel stage. Use `--out 550x400 --logical 550x400` to
//! render at a movie's own size for comparison with Ruffle's references.
//! Prints per-frame timing (run_frame + render) so CPU cost is visible.

mod profile;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ruffle_core::events::{
    KeyDescriptor, KeyLocation, LogicalKey, MouseButton, NamedKey, PhysicalKey, PlayerEvent,
};
use ruffle_core::limits::ExecutionLimit;
use ruffle_core::tag_utils::SwfMovieData;
use ruffle_core::{FloatDuration, PlayerBuilder};
use ruffle_render::quality::StageQuality;
use ruffle_render_tinyskia::TinySkiaRenderBackend;

fn parse_size(s: &str) -> (u32, u32) {
    let (w, h) = s.split_once('x').expect("size must be WxH");
    (w.parse().expect("width"), h.parse().expect("height"))
}

fn key(name: &str) -> KeyDescriptor {
    let (physical_key, logical_key, key_location) = match name {
        "Left" => (PhysicalKey::ArrowLeft, LogicalKey::Named(NamedKey::ArrowLeft), KeyLocation::Standard),
        "Right" => (PhysicalKey::ArrowRight, LogicalKey::Named(NamedKey::ArrowRight), KeyLocation::Standard),
        "Up" => (PhysicalKey::ArrowUp, LogicalKey::Named(NamedKey::ArrowUp), KeyLocation::Standard),
        "Down" => (PhysicalKey::ArrowDown, LogicalKey::Named(NamedKey::ArrowDown), KeyLocation::Standard),
        "Space" => (PhysicalKey::Space, LogicalKey::Character(' '), KeyLocation::Standard),
        "Enter" => (PhysicalKey::Enter, LogicalKey::Named(NamedKey::Enter), KeyLocation::Standard),
        "Ctrl" => (PhysicalKey::ControlLeft, LogicalKey::Named(NamedKey::Control), KeyLocation::Left),
        "Shift" => (PhysicalKey::ShiftLeft, LogicalKey::Named(NamedKey::Shift), KeyLocation::Left),
        // Flash reads letters and digits from the logical key.
        _ if name.chars().count() == 1 => (
            PhysicalKey::Unknown,
            LogicalKey::Character(name.chars().next().unwrap().to_ascii_lowercase()),
            KeyLocation::Standard,
        ),
        _ => panic!("unknown key {name}"),
    };
    KeyDescriptor {
        physical_key,
        logical_key,
        key_location,
    }
}

fn click(events: &mut Vec<(u32, PlayerEvent)>, frame: u32, x: f64, y: f64) {
    let button = MouseButton::Left;
    events.push((frame, PlayerEvent::MouseMove { x, y }));
    events.push((frame + 1, PlayerEvent::MouseDown { x, y, button, index: None }));
    events.push((frame + 3, PlayerEvent::MouseUp { x, y, button }));
}

fn parse_script(script: &str) -> Vec<(u32, PlayerEvent)> {
    let mut events = Vec::new();
    for step in script.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (frame, action) = step.split_once(':').expect("FRAME:ACTION");
        let frame: u32 = frame.trim().parse().expect("script frame");
        let (verb, arg) = action.trim().split_once(' ').expect("ACTION ARG");
        let point = || {
            let (x, y) = arg.split_once(',').expect("X,Y");
            (x.trim().parse::<f64>().expect("X"), y.trim().parse::<f64>().expect("Y"))
        };
        match verb {
            "click" => {
                let (x, y) = point();
                click(&mut events, frame, x, y);
            }
            "move" => {
                let (x, y) = point();
                events.push((frame, PlayerEvent::MouseMove { x, y }));
            }
            "down" => events.push((frame, PlayerEvent::KeyDown { key: key(arg) })),
            "up" => events.push((frame, PlayerEvent::KeyUp { key: key(arg) })),
            "tap" => {
                events.push((frame, PlayerEvent::KeyDown { key: key(arg) }));
                events.push((frame + 3, PlayerEvent::KeyUp { key: key(arg) }));
            }
            _ => panic!("unknown action {verb}"),
        }
    }
    events
}

fn mash(seed: u32, frames: u32, (w, h): (u32, u32)) -> Vec<(u32, PlayerEvent)> {
    let mut state = seed.wrapping_mul(2654435761) | 1;
    let mut next = |n: u32| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state % n
    };
    const KEYS: [&str; 10] = ["Right", "Right", "Left", "Up", "Down", "Space", "Enter", "a", "s", "Ctrl"];
    let mut events = Vec::new();
    let mut frame = 5;
    while frame < frames {
        if next(2) == 0 {
            click(&mut events, frame, f64::from(next(w)), f64::from(next(h)));
        } else {
            let name = KEYS[next(KEYS.len() as u32) as usize];
            events.push((frame, PlayerEvent::KeyDown { key: key(name) }));
            events.push((frame + 2 + next(20), PlayerEvent::KeyUp { key: key(name) }));
        }
        frame += 3 + next(6);
    }
    events
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let mut positional = Vec::new();
    let mut out_size = (512, 224);
    let mut logical = (293, 224);
    let mut quality = StageQuality::High;
    let mut save = true;
    let mut script = String::new();
    let mut profile_path = None;
    let mut over = None;
    let mut mash_seed = None;
    let mut from = 1;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out_size = parse_size(&args.next().expect("--out WxH")),
            "--logical" => logical = parse_size(&args.next().expect("--logical WxH")),
            "--quality" => {
                let q = args.next().expect("--quality NAME");
                quality = q.parse().unwrap_or_else(|_| panic!("unknown quality {q}"));
            }
            "--no-png" => save = false,
            "--over" => over = Some(args.next().and_then(|s| s.parse::<f64>().ok()).expect("--over MS")),
            "--profile" => profile_path = Some(PathBuf::from(args.next().expect("--profile FILE"))),
            "--script" => script = args.next().expect("--script TEXT"),
            "--from" => from = args.next().expect("--from FRAME").parse().expect("frame"),
            "--mash" => mash_seed = Some(args.next().expect("--mash SEED").parse().expect("seed")),
            _ => positional.push(a),
        }
    }
    if positional.len() < 2 {
        eprintln!("usage: swf2png <file.swf> <out_dir> [frames=60] [every=10] [--out WxH] [--logical WxH]");
        std::process::exit(2);
    }
    let swf = PathBuf::from(&positional[0]);
    let out_dir = PathBuf::from(&positional[1]);
    let frames: u32 = positional.get(2).map(|s| s.parse().expect("frames")).unwrap_or(60);
    let every: u32 = positional.get(3).map(|s| s.parse().expect("every")).unwrap_or(10).max(1);
    std::fs::create_dir_all(&out_dir).expect("create out_dir");

    let data = std::fs::read(&swf).expect("read swf");
    let movie = SwfMovieData::from_data(&data, format!("file:///{}", swf.display()), None, None)
        .unwrap_or_else(|e| {
            eprintln!("error parsing SWF: {e}");
            std::process::exit(1);
        });

    let renderer = TinySkiaRenderBackend::new(out_size.0, out_size.1, logical.0, logical.1);
    let player = PlayerBuilder::new()
        .with_renderer(renderer)
        .with_viewport_dimensions(logical.0, logical.1, 1.0)
        .with_max_execution_duration(Duration::from_secs(30))
        .with_movie(movie)
        .with_quality(quality)
        .with_autoplay(true)
        .build();

    let mut lock = player.lock().expect("player lock");
    while !lock.preload(&mut ExecutionLimit::exhausted()) {}

    let rate = lock.frame_rate();
    // One frame step exactly as Ruffle's test runner does it, so timers and
    // intervals advance with the timeline.
    let frame_time = FloatDuration::from_millis(1000.0 / rate);
    let mut events = parse_script(&script);
    if let Some(seed) = mash_seed {
        events.extend(mash(seed, frames, logical));
    }
    events.sort_by_key(|(frame, _)| *frame);
    let mut events = events.into_iter().peekable();

    let (mut logic, mut draw) = (Vec::new(), Vec::new());
    for frame in 1..=frames {
        if frame == from {
            (logic, draw) = (Vec::new(), Vec::new());
            if profile_path.is_some() {
                profile::start();
            }
        }
        let samples = profile::count();
        let t = Instant::now();
        while let Some((_, event)) = events.next_if(|(f, _)| *f <= frame) {
            lock.handle_event(event);
        }
        // The player takes 60 steps a second; most have no frame to run.
        lock.run_frame();
        lock.update_timers(frame_time);
        for _ in 1..(60.0 / rate).round() as u32 {
            lock.tick(FloatDuration::ZERO);
        }
        logic.push(t.elapsed());
        let short = over.is_some_and(|ms| t.elapsed().as_secs_f64() * 1000.0 < ms);
        let samples = if short { samples } else { profile::count() };
        let t = Instant::now();
        lock.render();
        draw.push(t.elapsed());
        if over.is_some() {
            profile::keep(samples);
        }
        if save && (frame % every == 0 || frame == frames) {
            let backend: &mut dyn std::any::Any = lock.renderer_mut();
            let backend = backend
                .downcast_mut::<TinySkiaRenderBackend>()
                .expect("renderer is tiny-skia");
            save_png(backend.frame(), &out_dir.join(format!("frame_{frame:04}.png")));
        }
    }
    if let Some(path) = &profile_path {
        profile::finish(path).expect("write profile");
    }
    let whole: Vec<Duration> = logic.iter().zip(&draw).map(|(a, b)| *a + *b).collect();
    let mut slow: Vec<usize> = (0..whole.len()).collect();
    slow.sort_by_key(|i| std::cmp::Reverse(whole[*i]));
    let slow: Vec<String> = slow
        .iter()
        .take(12)
        .map(|i| format!("{}: {:.1}+{:.1}", from + *i as u32, logic[*i].as_secs_f64() * 1000.0, draw[*i].as_secs_f64() * 1000.0))
        .collect();
    println!("slowest frames (logic+draw ms): {}", slow.join(", "));
    let (logic_avg, _, _) = stats(logic);
    let (draw_avg, _, _) = stats(draw);
    let budget = Duration::from_secs_f64(1.0 / rate);
    let late = whole.iter().filter(|t| **t > budget).count();
    let (avg, p95, worst) = stats(whole);
    println!(
        "{}: frames {from}-{frames}, movie rate {rate:.1} fps, avg {avg:.2} ms/frame \
         (logic {logic_avg:.2}, draw {draw_avg:.2}), p95 {p95:.2}, worst {worst:.2} ms, \
         {late} over the {:.1} ms budget",
        swf.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
        budget.as_secs_f64() * 1000.0,
    );
}

/// Average, 95th percentile and worst, in milliseconds.
fn stats(mut times: Vec<Duration>) -> (f64, f64, f64) {
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let n = times.len().max(1);
    let at = |i: usize| times.get(i).copied().map_or(0.0, ms);
    (ms(times.iter().sum()) / n as f64, at((n * 95 / 100).min(n - 1)), at(n - 1))
}

fn save_png(pixmap: &tiny_skia::Pixmap, path: &Path) {
    pixmap.save_png(path).expect("write png");
}
