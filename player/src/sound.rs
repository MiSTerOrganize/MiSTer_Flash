//! The sound thread. It mixes exactly the samples each step asks for, so where
//! a sound has got to depends only on the steps, never on how fast the machine
//! is. That is what lets a recording replay exactly.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::Arc;
use std::time::Duration;

use ruffle_core::backend::audio::AudioMixerProxy;

use crate::link::Link;

/// Keep about a thirtieth of a second in hand. A movie that runs dry gets more,
/// up to a twelfth: its slow pictures take that long to draw.
const PRIME: u32 = 1066;
const PRIME_MOST: u32 = 2666;

enum Job {
    Start(AudioMixerProxy),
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
                let mut mixer: Option<AudioMixerProxy> = None;
                let mut buffer = Vec::new();
                let mut hold = PRIME / 2; // the first fill makes it PRIME
                loop {
                    match inbox.recv_timeout(Duration::from_millis(30)) {
                        Ok(Job::Start(m)) => mixer = Some(m),
                        Ok(Job::Mix(n)) => {
                            buffer.clear();
                            buffer.resize(n * 2, 0i16);
                            if let Some(m) = &mixer {
                                m.mix(&mut buffer);
                            }
                            let _ = finished.send(());
                            play(&link, &buffer, level.load(Ordering::Relaxed), &mut hold);
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    link.keep_alive();
                }
            })
            .expect("start the sound thread");
        SoundThread { jobs, done, waiting: false, volume, waited: 0 }
    }

    pub fn play(&mut self, mixer: AudioMixerProxy) {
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

fn play(link: &Link, samples: &[i16], volume: u32, hold: &mut u32) {
    let level = link.audio_level();
    if level == 0 {
        *hold = (*hold + PRIME / 2).min(PRIME_MOST);
        link.push_audio(std::iter::repeat_n([0, 0], *hold as usize));
    }
    // The movie's clock and the sound chip's are not quite the same: leave out
    // or repeat a sample now and then.
    let frames = samples.as_chunks::<2>().0;
    let scaled = frames.iter().map(|f| f.map(|s| (i32::from(s) * volume as i32 / 100) as i16));
    if level > *hold * 3 / 2 {
        link.push_audio(scaled.skip(2));
    } else if level != 0 && level < *hold / 2 {
        let again = frames.first().map(|f| f.map(|s| (i32::from(s) * volume as i32 / 100) as i16));
        link.push_audio(again.into_iter().chain(scaled));
    } else {
        link.push_audio(scaled);
    }
}
