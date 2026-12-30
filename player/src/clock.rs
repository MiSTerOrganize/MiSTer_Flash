//! The clock the movie sees.
//!
//! Scripts read the time (getTimer, Date) and Ruffle seeds its random numbers
//! from it, so a recording can only replay exactly if the time is the same
//! too. While the movie runs, this thread's clock is set by the player: the
//! recorded start time plus one sixtieth of a second per step.
//!
//! It works by defining `clock_gettime` in the program itself, which is what
//! Rust's standard library calls for every clock it has.

use std::cell::Cell;

const OFF: u64 = u64::MAX;
/// A script stuck in a loop never sees the time move, so Ruffle's own time
/// limit cannot stop it. After this much real time the clock jumps ahead.
const STUCK_NS: u64 = 20_000_000_000;
const JUMP_NS: u64 = 3_600_000_000_000;

thread_local! {
    static NOW: Cell<u64> = const { Cell::new(OFF) };
    static START: Cell<u64> = const { Cell::new(0) };
    static SINCE: Cell<u64> = const { Cell::new(0) };
    static READS: Cell<u32> = const { Cell::new(0) };
    static STUCK: Cell<bool> = const { Cell::new(false) };
}

fn real(clock: libc::clockid_t) -> libc::timespec {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::syscall(libc::SYS_clock_gettime, clock, &mut ts) };
    ts
}

pub fn real_ns(clock: libc::clockid_t) -> u64 {
    let ts = real(clock);
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Runs `f` with the clock standing at `elapsed` ns after `start` (ns since 1970).
pub fn at<R>(start: u64, elapsed: u64, f: impl FnOnce() -> R) -> R {
    START.set(start);
    SINCE.set(real_ns(libc::CLOCK_MONOTONIC));
    READS.set(0);
    STUCK.set(false);
    NOW.set(elapsed);
    let result = f();
    NOW.set(OFF);
    result
}

#[unsafe(no_mangle)]
unsafe extern "C" fn clock_gettime(clock: libc::clockid_t, out: *mut libc::timespec) -> libc::c_int {
    let now = NOW.get();
    if now == OFF {
        return unsafe { libc::syscall(libc::SYS_clock_gettime, clock, out) } as libc::c_int;
    }
    // The real clock is slow to ask, so only one time in 64.
    let n = READS.get().wrapping_add(1);
    READS.set(n);
    if n % 64 == 0 && real_ns(libc::CLOCK_MONOTONIC) - SINCE.get() > STUCK_NS { STUCK.set(true); }
    let stuck = STUCK.get();
    let base = if clock == libc::CLOCK_REALTIME { START.get() } else { JUMP_NS };
    let ns = base + now + if stuck { JUMP_NS } else { 0 };
    unsafe {
        (*out).tv_sec = (ns / 1_000_000_000) as _;
        (*out).tv_nsec = (ns % 1_000_000_000) as _;
    }
    0
}

/// Rust's hash tables start from random numbers, and the order of their entries
/// follows from that. With the same numbers every time, so does what a movie
/// does that goes by such an order.
#[unsafe(no_mangle)]
unsafe extern "C" fn getrandom(out: *mut libc::c_void, len: libc::size_t, _: libc::c_uint) -> libc::ssize_t {
    unsafe { std::ptr::write_bytes(out.cast::<u8>(), 0x5A, len) };
    len as _
}

#[cfg(test)]
mod tests {
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn stands_still_only_inside() {
        let (a, b, unix) = super::at(5_000_000_000, 7, || {
            let a = Instant::now();
            std::thread::sleep(std::time::Duration::from_millis(5));
            (a, Instant::now(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap())
        });
        assert_eq!(a, b);
        assert_eq!(unix.as_nanos(), 5_000_000_007);
        let a = Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(a.elapsed().as_millis() >= 5);
    }
}
