//! Work with the SD card that the movie must not wait for. The card can stand
//! still for seconds, for example while MiSTer writes to it, so saving and
//! logging happen on a thread of their own, in order.

use std::io::Write;
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};

type Job = Box<dyn FnOnce() + Send>;

fn worker() -> &'static Sender<Job> {
    static WORKER: OnceLock<Sender<Job>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (jobs, inbox) = channel::<Job>();
        std::thread::Builder::new()
            .name("card".into())
            .spawn(move || inbox.into_iter().for_each(|job| job()))
            .expect("start the card thread");
        jobs
    })
}

pub fn later(job: impl FnOnce() + Send + 'static) {
    let _ = worker().send(Box::new(job));
}

/// Waits until everything asked for so far is done.
pub fn finish() {
    let (done, wait) = channel::<()>();
    later(move || drop(done));
    let _ = wait.recv();
}

/// The log: each line is written by the card thread.
pub struct Log;

impl Write for Log {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        let copy = line.to_vec();
        later(move || drop(std::io::stderr().write_all(&copy)));
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
