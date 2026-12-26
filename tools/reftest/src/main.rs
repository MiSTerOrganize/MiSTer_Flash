//! Run one of Ruffle's regression tests through Ruffle's own test framework,
//! with the tiny-skia renderer in place of the GPU one. The framework feeds
//! the test's input, files and fonts, and applies the test's own pass rules.
//!
//! usage: reftest <test_dir> <name> <images_dir>
//!
//! Prints one line per test (or subtest): name, PASS / FAIL / SKIP, reason.
//! Every image the test compares is also saved as <images_dir>/<name>.N.png.
//! Exit status 0 = all passed or skipped, 1 = a failure.

use std::any::Any;
use std::cell::Cell;
use std::path::PathBuf;

use ruffle_render_tinyskia::TinySkiaRenderBackend;
use ruffle_test_framework::environment::{CompileMode, Environment, RenderBackend, RenderInterface};
use ruffle_test_framework::options::{RenderOptions, TestOptions};
use ruffle_test_framework::runner::TestStatus;
use ruffle_test_framework::test::Test;
use ruffle_test_framework::vfs::{PhysicalFS, VfsPath};

struct CpuEnvironment {
    images: PathBuf,
    name: String,
}

struct Capture {
    images: PathBuf,
    name: String,
    count: Cell<u32>,
}

impl Environment for CpuEnvironment {
    fn is_render_supported(&self, _requirements: &RenderOptions) -> bool {
        true
    }

    fn create_renderer(&self, width: u32, height: u32) -> Option<(Box<dyn RenderInterface>, Box<dyn RenderBackend>)> {
        Some((
            Box::new(Capture {
                images: self.images.clone(),
                name: self.name.clone(),
                count: Cell::new(0),
            }),
            Box::new(TinySkiaRenderBackend::new(width, height, width, height)),
        ))
    }

    fn compile_mode(&self) -> CompileMode {
        CompileMode::UsePrecompiled
    }
}

impl RenderInterface for Capture {
    fn name(&self) -> String {
        "tinyskia".into()
    }

    fn capture(&self, renderer: &mut dyn RenderBackend) -> image::RgbaImage {
        let renderer = <dyn Any>::downcast_mut::<TinySkiaRenderBackend>(renderer).expect("our renderer");
        let frame = renderer.frame();
        let mut data = Vec::with_capacity(frame.data().len());
        for p in frame.pixels() {
            let c = p.demultiply();
            data.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
        let image = image::RgbaImage::from_raw(frame.width(), frame.height(), data).expect("frame size");
        self.count.set(self.count.get() + 1);
        let path = self.images.join(format!("{}.{:02}.png", self.name, self.count.get()));
        if let Err(e) = image.save(&path) {
            eprintln!("{}: {e}", path.display());
        }
        image
    }
}

fn run(test: &Test, env: &CpuEnvironment) -> anyhow::Result<()> {
    let mut runner = test.create_test_runner(env)?;
    loop {
        match runner.tick()? {
            TestStatus::Continue => {}
            TestStatus::Sleep(time) => std::thread::sleep(time),
            TestStatus::Finished => return Ok(()),
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("off")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, name, images] = args.as_slice() else {
        eprintln!("usage: reftest <test_dir> <name> <images_dir>");
        std::process::exit(2);
    };
    let root = VfsPath::new(PhysicalFS::new(dir));
    let options = TestOptions::read_with_subtests(&root.join("test.toml").expect("test.toml path")).expect("test.toml");
    let mut failed = false;
    for options in options {
        let name = match &options.subtest_name {
            Some(sub) => format!("{name}.{sub}"),
            None => name.clone(),
        };
        let test = Test::from_options(options, root.clone(), name.clone()).expect("load test");
        let env = CpuEnvironment {
            images: PathBuf::from(images),
            name: name.clone(),
        };
        if !test.should_run(false, true, &env) {
            println!("{name}\tSKIP\tnot runnable here");
            continue;
        }
        let known = if test.options.has_known_failure() { " (known failure in Ruffle)" } else { "" };
        match run(&test, &env) {
            Ok(()) => println!("{name}\tPASS\t{known}"),
            Err(e) => {
                failed = true;
                let reason = format!("{e:#}").replace(['\n', '\t'], " ");
                let reason: String = reason.chars().take(160).collect();
                println!("{name}\tFAIL\t{reason}{known}");
            }
        }
    }
    std::process::exit(failed.into());
}
