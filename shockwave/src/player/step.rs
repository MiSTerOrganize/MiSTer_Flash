//! Runs a movie in steps instead of in real time, for a program that has a clock of its own.
//!
//! Between two steps nothing happens. A wait in the engine is over at the first step for which the clock
//! (std's, as this thread sees it) has reached its end, so the same steps always play out the same.
use super::{commands::{player_dispatch, run_command_loop, PlayerVMCommand}, events::run_event_loop, native, reserve_player_mut, reserve_player_ref, score::get_sprite_at, sprite::CursorRef, xtra, DirPlayer};
use std::{cell::{Cell, RefCell}, future::Future, pin::{pin, Pin}, rc::Rc, sync::{atomic::{AtomicBool, Ordering::*}, Arc}, task::{Context, Poll, Wake, Waker}, time::{Duration, Instant}};

struct Flag(AtomicBool);
impl Wake for Flag { fn wake(self: Arc<Self>) { self.0.store(true, Release) } }
struct Task { work: Pin<Box<dyn Future<Output = ()>>>, flag: Arc<Flag>, waker: Waker }

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static NEW: RefCell<Vec<Task>> = const { RefCell::new(Vec::new()) };
    static NAPS: RefCell<Vec<(Instant, Waker)>> = const { RefCell::new(Vec::new()) };
}

pub fn on() -> bool { ON.get() }

pub fn spawn(work: impl Future<Output = ()> + 'static) {
    if !on() { async_std::task::spawn_local(work); return; }
    let flag = Arc::new(Flag(AtomicBool::new(true)));
    NEW.with_borrow_mut(|n| n.push(Task { work: Box::pin(work), waker: flag.clone().into(), flag }));
}

struct Nap(Instant);
impl Future for Nap {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if Instant::now() >= self.0 { return Poll::Ready(()); }
        NAPS.with_borrow_mut(|n| n.push((self.0, cx.waker().clone())));
        Poll::Pending
    }
}
pub async fn nap(time: Duration) {
    if on() { Nap(Instant::now() + time).await } else { async_std::task::sleep(time).await }
}
/// `work`, or an error when it is not done in `time`.
pub async fn timeout<F: Future>(time: Duration, work: F) -> Result<F::Output, ()> {
    if !on() { return async_std::future::timeout(time, work).await.map_err(|_| ()); }
    let (mut work, mut end) = (pin!(work), Nap(Instant::now() + time));
    std::future::poll_fn(move |cx| match work.as_mut().poll(cx) {
        Poll::Ready(r) => Poll::Ready(Ok(r)),
        Poll::Pending => Pin::new(&mut end).poll(cx).map(Err),
    }).await
}

/// Rounds of a loop that asks for the time, a key or a sound before it has to wait for the next step.
pub const POLLS: u32 = 1000;
thread_local!(static REDRAW: Cell<bool> = const { Cell::new(false) });
/// updateStage: the stage has to be seen as it is now.
pub fn redraw() { REDRAW.set(true) }
thread_local!(static UPDATES: Cell<(Option<Instant>, u32)> = const { Cell::new((None, 0)) });
/// The movie said updateStage: true when that was enough for this step.
pub fn stage_updated() -> bool {
    let now = Some(Instant::now());
    let n = match UPDATES.get() { (t, n) if t == now => n + 1, _ => 1 };
    UPDATES.set((now, n));
    n > 3
}

/// Frames of a very fast movie that one step may play.
const FRAMES: u32 = 3;

#[derive(Default)]
struct State { error: RefCell<Option<String>>, loaded: Cell<bool>, frames: Cell<u32> }

async fn play(launch: native::Launch, state: Rc<State>) {
    if let Err(e) = native::load(&launch).await {
        *state.error.borrow_mut() = Some(e);
        return;
    }
    super::run_movie_init_sequence().await;
    state.loaded.set(true);
    let mut due = Instant::now();
    let (mut step, mut played) = (due, 0);
    loop {
        super::fire_pending_timeouts().await;
        let on = super::native_frame().await;
        state.frames.set(state.frames.get() + 1);
        if !on { return; }
        let tempo = reserve_player_ref(|p| p.movie.get_effective_tempo());
        // More than any PC of its time could do means "as fast as it goes"; one a picture is that here.
        let tempo = match tempo { 1..=150 => tempo as f64, 151.. => 60.0, _ => 30.0 };
        due += Duration::from_secs_f64(1.0 / tempo);
        let now = Instant::now();
        // Time that was lost is not made up for: Director does not either. Up to a step is not lost, only late.
        due = due.max(now - Duration::from_millis(17));
        if now != step { (step, played) = (now, 0); }
        played += 1;
        if played >= FRAMES { due = due.max(now + Duration::from_millis(1)); }
        while Instant::now() < due {
            nap(Duration::from_millis(1)).await;
            super::fire_pending_timeouts().await;
        }
    }
}

pub struct Engine { tasks: Vec<Task>, state: Rc<State>, shown: u32 }
impl Engine {
    /// Call once in a program: the engine keeps itself in statics.
    pub fn new(launch: native::Launch) -> Engine {
        ON.set(true);
        let ((tx, rx), (event_tx, event_rx)) = (async_std::channel::unbounded(), async_std::channel::unbounded());
        unsafe {
            super::PLAYER_TX = Some(tx.clone());
            super::PLAYER_EVENT_TX = Some(event_tx);
            xtra::multiuser::MULTIUSER_XTRA_MANAGER_OPT = Some(xtra::multiuser::MultiuserXtraManager::new());
            xtra::xmlparser::XMLPARSER_XTRA_MANAGER_OPT = Some(xtra::xmlparser::XmlParserXtraManager::new());
            xtra::fileio::FILEIO_XTRA_MANAGER_OPT = Some(xtra::fileio::FileIoXtraManager::new());
            xtra::curl::CURL_XTRA_MANAGER_OPT = Some(xtra::curl::CurlXtraManager::new());
            super::PLAYER_OPT = Some(DirPlayer::new(tx));
        }
        super::spawn_player_local(run_command_loop(rx));
        super::spawn_player_local(run_event_loop(event_rx));
        let state = Rc::new(State::default());
        super::spawn_player_local(play(launch, state.clone()));
        Engine { tasks: Vec::new(), state, shown: 0 }
    }
    /// Does all there is to do at this moment of the clock.
    pub fn step(&mut self) -> Result<(), String> {
        super::nsound::pump();
        SINCE.set(seconds());
        let now = Instant::now();
        NAPS.with_borrow_mut(|n| n.retain(|(t, w)| { if *t <= now { w.wake_by_ref(); } *t > now }));
        // The limit is for a task that only ever waits for another.
        for _ in 0..10_000 {
            NEW.with_borrow_mut(|n| self.tasks.append(n));
            let mut idle = true;
            self.tasks.retain_mut(|t| {
                if !t.flag.0.swap(false, Acquire) { return true; }
                idle = false;
                t.work.as_mut().poll(&mut Context::from_waker(&t.waker)).is_pending()
            });
            if idle && NEW.with_borrow(Vec::is_empty) { break; }
        }
        self.state.error.borrow_mut().take().map_or(Ok(()), Err)
    }
    pub fn loaded(&self) -> bool { self.state.loaded.get() }
    /// How many frames were played.
    pub fn frames(&self) -> u32 { self.state.frames.get() }
    /// Whether the stage may look different since this was last asked.
    pub fn changed(&mut self) -> bool {
        let dirty = REDRAW.replace(false);
        std::mem::replace(&mut self.shown, self.state.frames.get()) != self.shown || (dirty && self.loaded())
    }
}

/// Width and height of the stage.
pub fn size() -> (usize, usize) {
    reserve_player_ref(|p| (p.movie.rect.width().max(1) as usize, p.movie.rect.height().max(1) as usize))
}
/// The pointer moves to a place on the stage, or by a distance for a movie that looks around with the mouse.
pub fn pointer(to: (i32, i32), by: (i32, i32)) {
    super::native::happened(0);
    let at = reserve_player_mut(|p| {
        p.mouse_loc = if p.wants_pointer_lock { (p.mouse_loc.0 + by.0, p.mouse_loc.1 + by.1) } else { to };
        p.mouse_loc
    });
    player_dispatch(PlayerVMCommand::MouseMove(at));
    crate::forward_mouse_to_nested(2, at.0, at.1);
}
pub fn button(down: bool) {
    if down { super::native::happened(1); }
    let at = reserve_player_mut(|p| { p.movie.mouse_down = down; p.mouse_loc });
    player_dispatch(if down { PlayerVMCommand::MouseDown(at) } else { PlayerVMCommand::MouseUp(at) });
    crate::forward_mouse_to_nested(!down as u8, at.0, at.1);
}
pub fn right_button(down: bool) {
    let at = reserve_player_mut(|p| { p.movie.right_mouse_down = down; p.mouse_loc });
    player_dispatch(if down { PlayerVMCommand::RightMouseDown(at) } else { PlayerVMCommand::RightMouseUp(at) });
}
/// `key` and `code` as a browser names them ("a", "ArrowUp" and keyCode).
pub fn key(down: bool, key: &str, code: u16) {
    if down { super::native::happened(2); }
    if down { crate::key_down(key.into(), code) } else { crate::key_up(key.into(), code) }
}
/// Whether the pointer can be seen, and whether it is a hand.
pub fn cursor() -> (bool, bool) {
    reserve_player_ref(|p| {
        let over = get_sprite_at(p, p.mouse_loc.0, p.mouse_loc.1, false).and_then(|n| p.movie.score.get_sprite(n as i16)).and_then(|s| s.cursor_ref.as_ref());
        match *over.unwrap_or(&p.cursor) { CursorRef::System(n) => (n != 200 && !p.wants_pointer_lock, n == 280), _ => (true, false) }
    })
}

/// A wait of the scripts went round once more: true when it has to wait for the next step now.
pub fn polled() -> bool {
    let n = WAITS.get() + 1;
    WAITS.set(if n >= POLLS { 0 } else { n });
    n >= POLLS
}
thread_local! {
    static WAITS: Cell<u32> = const { Cell::new(0) };
    static ROUNDS: Cell<u32> = const { Cell::new(0) };
    static SINCE: Cell<u64> = const { Cell::new(0) };
    static PATIENCE: Cell<u64> = const { Cell::new(30) };
}
/// Real seconds, which do not stand still in a step.
fn seconds() -> u64 {
    let mut t = [0 as std::os::raw::c_long; 2];
    unsafe { libc::syscall(libc::SYS_clock_gettime, libc::CLOCK_MONOTONIC, &mut t) };
    t[0] as u64
}
/// A loop went round (`cost` for a long one): true when this step has taken so long that it will never end.
/// The first time gets half a minute, as a slow machine may have a lot to prepare.
pub fn stuck(cost: u32) -> bool {
    let n = ROUNDS.get() + cost;
    ROUNDS.set(if n >= 256 { 0 } else { n });
    if !on() || n < 256 || seconds() - SINCE.get() < PATIENCE.get() { return false; }
    PATIENCE.set(5);
    SINCE.set(seconds());
    true
}
