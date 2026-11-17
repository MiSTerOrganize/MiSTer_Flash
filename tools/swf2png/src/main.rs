//! swf2png: run a SWF headless with the tiny-skia backend and save frames.
//!
//! usage: swf2png <file.swf> <out_dir> [frames=60] [every=10]
//!                [--out WxH] [--logical WxH]
//!
//! Defaults match the MiSTer core: 512x224 output (SNES hires) laid out as a
//! 293x224 square-pixel stage. Use `--out 550x400 --logical 550x400` to
//! render at a movie's own size for comparison with Ruffle's references.
//! Prints per-frame timing (run_frame + render) so CPU cost is visible.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ruffle_core::limits::ExecutionLimit;
use ruffle_core::tag_utils::SwfMovieData;
use ruffle_core::{FloatDuration, PlayerBuilder};
use ruffle_render_tinyskia::TinySkiaRenderBackend;

fn parse_size(s: &str) -> (u32, u32) {
    let (w, h) = s.split_once('x').expect("size must be WxH");
    (w.parse().expect("width"), h.parse().expect("height"))
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let mut positional = Vec::new();
    let mut out_size = (512, 224);
    let mut logical = (293, 224);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out_size = parse_size(&args.next().expect("--out WxH")),
            "--logical" => logical = parse_size(&args.next().expect("--logical WxH")),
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
        .with_autoplay(true)
        .build();

    let mut lock = player.lock().expect("player lock");
    while !lock.preload(&mut ExecutionLimit::exhausted()) {}

    let rate = lock.frame_rate();
    // One frame step exactly as Ruffle's test runner does it, so timers and
    // intervals advance with the timeline.
    let frame_time = FloatDuration::from_millis(1000.0 / rate);
    let mut total = Duration::ZERO;
    let mut worst = Duration::ZERO;
    for frame in 1..=frames {
        let t = Instant::now();
        lock.run_frame();
        lock.update_timers(frame_time);
        lock.audio_mut().tick();
        lock.render();
        let dt = t.elapsed();
        total += dt;
        worst = worst.max(dt);
        if frame % every == 0 || frame == frames {
            let backend: &mut dyn std::any::Any = lock.renderer_mut();
            let backend = backend
                .downcast_mut::<TinySkiaRenderBackend>()
                .expect("renderer is tiny-skia");
            save_png(backend.frame(), &out_dir.join(format!("frame_{frame:04}.png")));
        }
    }
    println!(
        "{}: {} frames, movie rate {:.1} fps, avg {:.2} ms/frame, worst {:.2} ms",
        swf.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
        frames,
        rate,
        total.as_secs_f64() * 1000.0 / frames as f64,
        worst.as_secs_f64() * 1000.0
    );
}

fn save_png(pixmap: &tiny_skia::Pixmap, path: &Path) {
    pixmap.save_png(path).expect("write png");
}
