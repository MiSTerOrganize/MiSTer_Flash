//! A small sampling profiler for the MiSTer, which has no perf: a timer signal
//! records where the program is, and `finish` writes "count offset" lines.
//! Turn them into names with tools/swf2png/symbolize.sh and the unstripped build.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

const MAX_SAMPLES: usize = 65536;
static SAMPLES: [AtomicUsize; MAX_SAMPLES] = [const { AtomicUsize::new(0) }; MAX_SAMPLES];
static COUNT: AtomicUsize = AtomicUsize::new(0);

extern "C" fn on_tick(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: with SA_SIGINFO the kernel passes a valid ucontext_t.
    let context = unsafe { &*context.cast::<libc::ucontext_t>() };
    #[cfg(target_arch = "arm")]
    let pc = context.uc_mcontext.arm_pc as usize;
    #[cfg(target_arch = "x86_64")]
    let pc = context.uc_mcontext.gregs[libc::REG_RIP as usize] as usize;
    let i = COUNT.fetch_add(1, Ordering::Relaxed);
    if let Some(slot) = SAMPLES.get(i) {
        slot.store(pc, Ordering::Relaxed);
    }
}

fn timer(micros: libc::suseconds_t) {
    let every = libc::timeval { tv_sec: 0, tv_usec: micros };
    let timer = libc::itimerval {
        it_interval: every,
        it_value: every,
    };
    // SAFETY: plain system call with a valid struct.
    unsafe { libc::setitimer(libc::ITIMER_PROF, &timer, std::ptr::null_mut()) };
}

pub fn start() {
    // SAFETY: the handler only touches atomics.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_tick as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        libc::sigaction(libc::SIGPROF, &action, std::ptr::null_mut());
    }
    timer(1000);
}

/// How many samples there are.
pub fn count() -> usize {
    COUNT.load(Ordering::Relaxed)
}

/// Forgets all samples but the first `n`.
pub fn keep(n: usize) {
    COUNT.store(n, Ordering::Relaxed);
}

pub fn finish(path: &Path) -> std::io::Result<()> {
    timer(0);
    // The executable is the first mapping; other code (libc) is reported as 0.
    let maps = std::fs::read_to_string("/proc/self/maps")?;
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy();
    let range = |line: &str| -> Option<(usize, usize)> {
        let (a, b) = line.split_whitespace().next()?.split_once('-')?;
        Some((usize::from_str_radix(a, 16).ok()?, usize::from_str_radix(b, 16).ok()?))
    };
    let ours: Vec<_> = maps.lines().filter(|l| l.ends_with(&*exe)).filter_map(range).collect();
    let base = ours.first().map_or(0, |r| r.0);
    let end = ours.last().map_or(0, |r| r.1);

    let n = COUNT.load(Ordering::Relaxed).min(MAX_SAMPLES);
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for s in &SAMPLES[..n] {
        let pc = s.load(Ordering::Relaxed);
        let offset = if (base..end).contains(&pc) { pc - base } else { 0 };
        *counts.entry(offset).or_default() += 1;
    }
    let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
    for (offset, count) in counts {
        writeln!(out, "{count} {offset:x}")?;
    }
    out.flush()
}
