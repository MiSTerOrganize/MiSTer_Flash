//! The sound thread. It mixes exactly the samples each step asks for, so where
//! a sound has got to depends only on the steps, never on how fast the machine
//! is. That is what lets a recording replay exactly.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::Arc;
use std::time::Duration;

use crate::link::Link;

/// Silence before the first sound, and after running dry: a thirtieth of a
/// second. The steps a slow picture held up arrive on top of it, so a movie
/// that needs more in hand gets it by itself.
const PRIME: usize = 1066;
/// What should be left at the emptiest moment.
const LOW: usize = 535;
/// Look back this many steps (ten seconds) before giving some of it up.
const WINDOW: u32 = 600;
/// Samples in the FPGA's ring; the rest waits here, where there is room.
const RING_FILL: u32 = 2048;
/// Samples over which sound stops or starts, so that it does not click.
const FADE: usize = 64;

/// Turns sound that is too loud down for a moment instead of cutting its tops
/// off, which would be heard as a rasp.
struct Limiter {
    gain: f32,
}

impl Limiter {
    /// Back to full loudness in about a tenth of a second.
    const RECOVER: f32 = 1.0 / 3207.0;

    /// Two channels at `volume` (0 to 100), as 16 bits.
    fn finish(&mut self, mixed: [f32; 2], volume: u32) -> [i16; 2] {
        let peak = mixed[0].abs().max(mixed[1].abs());
        self.gain = (self.gain + Self::RECOVER).min(1.0);
        if peak * self.gain > 1.0 {
            self.gain = 1.0 / peak;
        }
        let by = self.gain * volume as f32 * (32767.0 / 100.0);
        mixed.map(|s| (s * by) as i16)
    }
}

/// Sound on its way to the FPGA.
#[derive(Default)]
struct Feed {
    queue: VecDeque<[i16; 2]>,
    lowest: usize,
    steps: u32,
    /// Samples still to leave out, or to add if negative.
    extra: i32,
    last: [i16; 2],
}

impl Feed {
    /// Adds one step's sound. `level` is what the FPGA still has.
    fn add(&mut self, level: usize, samples: &[[i16; 2]]) {
        let left = level + self.queue.len();
        let dry = left == 0;
        if dry {
            let part = |s: i16, n: usize| (i32::from(s) * n as i32 / FADE as i32) as i16;
            for i in 0..PRIME {
                self.queue.push_back(self.last.map(|s| part(s, FADE.saturating_sub(i + 1))));
            }
            (self.steps, self.extra) = (0, 0);
            self.queue.extend(samples.iter().enumerate().map(|(i, f)| f.map(|s| part(s, i.min(FADE)))));
        } else {
            // The movie's clock and the sound chip's are not quite the same,
            // and nobody wants more delay than needed. A step made up to two
            // samples shorter or longer is a change in pitch no one can hear.
            let by = self.extra.clamp(-2, 2);
            self.extra -= by;
            stretch(samples, by, &mut self.queue);
        }
        self.last = *self.queue.back().unwrap_or(&[0; 2]);

        self.lowest = if self.steps == 0 { usize::MAX } else { self.lowest.min(left) };
        self.steps += 1;
        if self.steps > WINDOW {
            self.steps = 0;
            self.extra = if self.lowest > LOW * 3 / 2 || self.lowest < LOW / 2 {
                self.lowest as i32 - LOW as i32
            } else {
                0
            };
        }
    }
}

/// Appends `samples` made `by` shorter.
fn stretch(samples: &[[i16; 2]], by: i32, to: &mut VecDeque<[i16; 2]>) {
    let n = samples.len();
    if by == 0 || n < 16 {
        to.extend(samples);
        return;
    }
    let m = (n as i32 - by) as usize;
    for i in 0..m {
        let at = i * (n - 1) * 256 / (m - 1);
        let (k, f) = (at / 256, (at % 256) as i32);
        let (a, b) = (samples[k], samples[(k + 1).min(n - 1)]);
        to.push_back([0, 1].map(|c| ((i32::from(a[c]) * (256 - f) + i32::from(b[c]) * f) / 256) as i16));
    }
}

/// Adds one step of a movie's sound, left and right in turn, 1.0 the loudest.
pub type Mixer = Box<dyn FnMut(&mut [f32]) + Send>;

enum Job {
    Start(Mixer),
    Mix(usize),
}

pub struct SoundThread {
    jobs: Sender<Job>,
    done: Receiver<()>,
    waiting: bool,
    /// 0 to 100.
    pub volume: Arc<AtomicU32>,
    /// How long the movie has waited for sounds to be mixed, in nanoseconds.
    pub waited: u64,
}

/// Puts the calling thread on one processor core.
pub fn pin(core: usize) {
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(core, &mut set);
        libc::sched_setaffinity(0, size_of_val(&set), &set);
    }
}

impl SoundThread {
    pub fn start(link: Arc<Link>) -> Self {
        let (jobs, inbox) = channel();
        let (finished, done) = channel();
        let volume = Arc::new(AtomicU32::new(100));
        let level = volume.clone();
        std::thread::Builder::new()
            .name("sound".into())
            .spawn(move || {
                if link.fake.is_none() {
                    pin(1);
                    // MiSTer's own program is always busy on this core, and
                    // the movie cannot go on until its sounds are mixed.
                    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, -15) };
                }
                let mut mixer: Option<Mixer> = None;
                // Mixed as f32: added up as i16, loud sounds together would
                // wrap from the highest value to the lowest, a loud crack.
                let mut mixed: Vec<f32> = Vec::new();
                let mut buffer = Vec::new();
                let mut feed = Feed::default();
                let mut limiter = Limiter { gain: 1.0 };
                loop {
                    match inbox.recv_timeout(Duration::from_millis(8)) {
                        Ok(Job::Start(m)) => mixer = Some(m),
                        Ok(Job::Mix(n)) => {
                            mixed.clear();
                            mixed.resize(n * 2, 0.0);
                            if let Some(m) = &mut mixer {
                                m(&mut mixed);
                            }
                            let _ = finished.send(());
                            let volume = level.load(Ordering::Relaxed);
                            buffer.clear();
                            buffer.extend(mixed.as_chunks::<2>().0.iter().map(|&f| limiter.finish(f, volume)));
                            feed.add(link.audio_level() as usize, &buffer);
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    let room = RING_FILL.saturating_sub(link.audio_level()) as usize;
                    let n = room.min(feed.queue.len());
                    if n > 0 {
                        link.push_audio(feed.queue.drain(..n));
                    }
                    if link.fake.is_none() {
                        link.watch();
                    }
                    link.keep_alive();
                }
            })
            .expect("start the sound thread");
        SoundThread { jobs, done, waiting: false, volume, waited: 0 }
    }

    pub fn play(&mut self, mixer: Mixer) {
        let _ = self.jobs.send(Job::Start(mixer));
    }

    /// Mixes `n` samples while the picture is drawn.
    pub fn mix(&mut self, n: usize) {
        self.wait();
        self.waiting = self.jobs.send(Job::Mix(n)).is_ok();
    }

    /// Call before the movie runs again.
    pub fn wait(&mut self) {
        if std::mem::take(&mut self.waiting) {
            let from = crate::now_ns();
            let _ = self.done.recv();
            self.waited += crate::now_ns() - from;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: usize = 535;

    /// Plays a tone through `late(step)` steps' delay; returns what was heard.
    fn run(steps: usize, late: impl Fn(usize) -> usize) -> (Vec<i16>, usize) {
        let mut feed = Feed::default();
        let (mut heard, mut made, mut dry) = (Vec::new(), 0, 0);
        let tone = |i: usize| ((i as f64 * 0.05).sin() * 12000.0) as i16;
        for step in 0..steps {
            // Steps made while a picture was slow come together after it.
            while made + late(step) <= step {
                let block: Vec<_> = (0..STEP).map(|i| [tone(made * STEP + i); 2]).collect();
                feed.add(0, &block);
                made += 1;
            }
            for _ in 0..STEP {
                match feed.queue.pop_front() {
                    Some(s) => heard.push(s[0]),
                    None => { dry += 1; heard.push(*heard.last().unwrap_or(&0)) }
                }
            }
        }
        (heard, dry)
    }

    fn worst_jump(heard: &[i16]) -> i32 {
        heard.windows(2).map(|w| (i32::from(w[1]) - i32::from(w[0])).abs()).max().unwrap()
    }

    #[test]
    fn too_loud_is_turned_down() {
        let mut limiter = Limiter { gain: 1.0 };
        assert_eq!(limiter.finish([0.5, -0.5], 100), [16383, -16383]);
        // A tone half as loud again as fits. Cut off, 53% of it would sit at
        // the top; its shape stays, so little more does than of any tone (4%).
        let tone = |i: i32| (i as f32 * 0.1).sin() * 1.5;
        let out: Vec<_> = (0..32070).map(|i| limiter.finish([tone(i), 0.0], 100)[0]).collect();
        let top = out[1000..].iter().filter(|s| s.unsigned_abs() > 32700).count();
        assert!(top < 31070 / 10, "{top}");
        assert!(out.iter().any(|&s| s > 32000) && out.windows(2).all(|w| (i32::from(w[1]) - i32::from(w[0])).abs() < 6000));
        // And back to normal.
        for _ in 0..4000 {
            limiter.finish([0.0; 2], 100);
        }
        assert_eq!(limiter.finish([0.5, -0.5], 50), [8191, -8191]);
    }

    #[test]
    fn steady_sound_is_smooth() {
        let (heard, dry) = run(3000, |_| 0);
        assert_eq!(dry, 0);
        assert!(worst_jump(&heard) < 700, "{}", worst_jump(&heard));
    }

    #[test]
    fn one_slow_picture_costs_one_gap_at_most() {
        // Every second one picture takes six steps.
        let (heard, dry) = run(6000, |s| (s % 60).saturating_sub(54));
        assert!(dry < 4 * STEP, "{dry}");
        // The end of the run, long after the first gap, has none.
        assert!(worst_jump(&heard) < 700, "{}", worst_jump(&heard));
    }

    #[test]
    fn delay_goes_away_again() {
        // One very slow moment, then a minute without.
        let mut feed = Feed::default();
        feed.queue.extend([[0i16; 2]; 6000]);
        for _ in 0..12000 {
            feed.add(0, &[[100; 2]; STEP]);
            feed.queue.drain(..STEP);
        }
        assert!(feed.queue.len() < LOW * 2, "{}", feed.queue.len());
        assert!(feed.queue.len() > LOW / 2, "{}", feed.queue.len());
    }

    #[test]
    fn stretching_keeps_the_ends() {
        let samples: Vec<_> = (0..STEP as i16).map(|i| [i * 10, -i]).collect();
        for by in [-2, 2] {
            let mut to = VecDeque::new();
            stretch(&samples, by, &mut to);
            assert_eq!(to.len() as i32, STEP as i32 - by);
            assert_eq!((to[0], *to.back().unwrap()), (samples[0], samples[STEP - 1]));
        }
    }
}
