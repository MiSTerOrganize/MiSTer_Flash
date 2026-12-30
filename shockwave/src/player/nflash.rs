//! Flash clips on the stage. Every sprite with one has a Flash player of its own.
use super::{commands::{run_player_command, PlayerVMCommand}, datum_ref::DatumRef, native, ncanvas, nsound, player_alloc_datum, reserve_player_mut, reserve_player_ref, symbols::symbol::Symbol};
use crate::director::{enums::FlashScaleMode, lingo::datum::{Datum, DatumType, FlashObjectRef}};
use ruffle_core::{
    backend::{audio::*, navigator::*, storage::MemoryStorageBackend, ui::*},
    config::Letterbox, events::{MouseButton, PlayerEvent}, external::FsCommandProvider, font::{DefaultFont, FontFileData, FontQuery},
    limits::ExecutionLimit, loader::Error, socket::{ConnectionState, SocketAction, SocketHandle}, tag_utils::SwfMovieData,
    host_calls, impl_audio_mixer_backend, FloatDuration, HostValue, Player, PlayerBuilder, StageScaleMode, ViewportDimensions,
};
use ruffle_render::quality::StageQuality;
use ruffle_render_tinyskia::TinySkiaRenderBackend;
use std::{any::Any, borrow::Cow, cell::{Cell, RefCell}, collections::BTreeMap, rc::Rc, sync::{Arc, Mutex}, time::{Duration, Instant}};
use url::{ParseError, Url};
use wasm_bindgen::JsValue;

/// A value from a clip, with the questions that the engine has for a value from the browser.
#[derive(Clone, Debug)]
pub struct Fv(pub HostValue);
impl Fv {
    pub fn is_null(&self) -> bool { matches!(self.0, HostValue::Null | HostValue::Void) }
    pub fn is_undefined(&self) -> bool { self.is_null() }
    pub fn is_string(&self) -> bool { matches!(self.0, HostValue::String(_)) }
    pub fn as_string(&self) -> Option<String> { if let HostValue::String(s) = &self.0 { Some(s.clone()) } else { None } }
    pub fn as_f64(&self) -> Option<f64> { if let HostValue::Number(n) = self.0 { Some(n) } else { None } }
    pub fn as_bool(&self) -> Option<bool> { if let HostValue::Bool(b) = self.0 { Some(b) } else { None } }
}

/// What a clip wants from the movie. Done between frames, since the movie may be busy when it is said.
#[derive(Debug)]
enum Ask { Event(String), Lingo(String) }

struct Clip {
    player: Arc<Mutex<Player>>,
    executor: RefCell<NullExecutor>,
    asked: Rc<RefCell<Vec<Ask>>>,
    member: (i32, i32),
    /// Stays on the frame that it is given.
    still: bool,
    size: Cell<(i32, i32)>,
    bytes: usize,
    /// Its picture is asked for again, changed or not.
    wanted: Cell<bool>,
    last: Cell<Instant>,
}
struct Back { sprite: i32, script: (i32, i32), handler: Symbol }

thread_local! {
    static CLIPS: RefCell<BTreeMap<i32, Rc<Clip>>> = const { RefCell::new(BTreeMap::new()) };
    static BACK: RefCell<Vec<Back>> = const { RefCell::new(Vec::new()) };
}

fn clip(sprite: i32) -> Option<Rc<Clip>> { CLIPS.with_borrow(|c| c.get(&sprite).cloned()) }
thread_local! {
    /// What scripts set before the clip was there: a variable, or a property of something in it.
    static EARLY: RefCell<Vec<(i32, String, Option<i32>, HostValue)>> = RefCell::default();
}
fn early(sprite: i32, path: &str, property: Option<i32>, value: HostValue) {
    EARLY.with_borrow_mut(|e| {
        e.retain(|(s, p, n, _)| (*s, &**p, *n) != (sprite, path, property));
        if e.len() < 1000 { e.push((sprite, path.into(), property, value)); }
    });
}
fn with<R>(sprite: i32, f: impl FnOnce(&Clip, &mut Player) -> R) -> Option<R> {
    let c = clip(sprite)?;
    let mut p = c.player.lock().unwrap();
    Some(f(&c, &mut p))
}

//---------------------------------------------------------------- the clip's world

struct Files { base: Url, spawner: NullSpawner, asked: Rc<RefCell<Vec<Ask>>> }
struct Got { url: String, data: Option<Vec<u8>>, length: u64 }
impl SuccessResponse for Got {
    fn url(&self) -> Cow<'_, str> { Cow::Borrowed(&self.url) }
    fn set_url(&mut self, url: String) { self.url = url; }
    fn body(mut self: Box<Self>) -> OwnedFuture<Vec<u8>, Error> { async_return(Ok(self.data.take().unwrap_or_default())) }
    fn text_encoding(&self) -> Option<&'static encoding_rs::Encoding> { None }
    fn status(&self) -> u16 { 200 }
    fn redirected(&self) -> bool { false }
    fn next_chunk(&mut self) -> OwnedFuture<Option<Vec<u8>>, Error> { async_return(Ok(self.data.take().filter(|d| !d.is_empty()))) }
    fn expected_length(&self) -> Result<Option<u64>, Error> { Ok(Some(self.length)) }
}
/// "event: ..." and "lingo: ..." are messages to the movie, not addresses.
fn message(url: &str) -> Option<Ask> {
    let (what, body) = url.trim_start().split_once(':')?;
    let body = percent_encoding::percent_decode_str(body.trim()).decode_utf8_lossy().into_owned();
    match what.to_ascii_lowercase().as_str() { "event" => Some(Ask::Event(body)), "lingo" => Some(Ask::Lingo(body)), _ => None }
}
impl NavigatorBackend for Files {
    fn navigate_to_url(&self, url: &str, _: &str, _: Option<(NavigationMethod, indexmap::IndexMap<String, String>)>) {
        match message(url) { Some(m) => self.asked.borrow_mut().push(m), None => note(format_args!("link not followed: {url}")) }
    }
    fn fetch(&self, request: Request) -> OwnedFuture<Box<dyn SuccessResponse>, ErrorResponse> {
        let found = self.resolve_url(request.url()).ok().and_then(|u| Some((native::fetch(&u).ok()?, u)));
        async_return(match found {
            Some((data, url)) => Ok(Box::new(Got { url: url.into(), length: data.len() as u64, data: Some(data) }) as Box<dyn SuccessResponse>),
            None => Err(create_specific_fetch_error("Not found:", request.url(), "")),
        })
    }
    fn resolve_url(&self, url: &str) -> Result<Url, ParseError> { self.base.join(url) }
    fn spawn_future(&mut self, future: OwnedFuture<(), Error>) { self.spawner.spawn_local(future); }
    fn pre_process_url(&self, url: Url) -> Url { url }
    fn connect_socket(&mut self, _: String, _: u16, _: Duration, handle: SocketHandle, _: async_channel::Receiver<Vec<u8>>, sender: async_channel::Sender<SocketAction>) {
        let _ = sender.try_send(SocketAction::Connect(handle, ConnectionState::Failed));
    }
}

struct Commands(Rc<RefCell<Vec<Ask>>>);
impl FsCommandProvider for Commands {
    fn on_fs_command(&self, command: &str, args: &str) -> bool {
        self.0.borrow_mut().push(Ask::Event(format!("{command} {args}")));
        true
    }
}

struct Sound { mixer: AudioMixer }
impl AudioBackend for Sound {
    impl_audio_mixer_backend!(mixer);
    fn play(&mut self) {}
    fn pause(&mut self) {}
}

struct Ui(NullUiBackend);
impl UiBackend for Ui {
    fn mouse_visible(&self) -> bool { true }
    fn set_mouse_visible(&mut self, _: bool) {}
    fn set_mouse_cursor(&mut self, _: MouseCursor) {}
    fn clipboard_content(&mut self) -> String { String::new() }
    fn set_clipboard_content(&mut self, _: String) {}
    fn set_fullscreen(&mut self, _: bool) -> Result<(), FullscreenError> { Ok(()) }
    fn display_root_movie_download_failed_message(&self, _: bool, _: String) {}
    fn message(&self, message: &str) { log::info!("clip says: {message}"); }
    fn open_virtual_keyboard(&self) {}
    fn close_virtual_keyboard(&self) {}
    fn language(&self) -> LanguageIdentifier { self.0.language() }
    fn display_unsupported_video(&self, _: Url) {}
    fn load_device_font(&self, q: &FontQuery, give: &mut dyn FnMut(FontDefinition)) {
        if let Some(data) = ncanvas::font_data(&q.name, q.is_bold, q.is_italic) {
            give(FontDefinition::FontFile { name: q.name.clone(), is_bold: q.is_bold, is_italic: q.is_italic, data: FontFileData::new(data), index: 0 });
        }
    }
    fn sort_device_fonts(&self, _: &FontQuery, _: &mut dyn FnMut(FontDefinition)) -> Vec<FontQuery> { Vec::new() }
    fn display_file_open_dialog(&mut self, f: Vec<FileFilter>) -> Option<DialogResultFuture> { self.0.display_file_open_dialog(f) }
    fn display_file_open_dialog_multiple(&mut self, f: Vec<FileFilter>) -> Option<MultiDialogResultFuture> { self.0.display_file_open_dialog_multiple(f) }
    fn display_file_save_dialog(&mut self, _: String, _: String) -> Option<DialogResultFuture> { None }
    fn close_file_dialog(&mut self) {}
}

//---------------------------------------------------------------- the life of a clip

fn base() -> Url {
    reserve_player_ref(|p| p.net_manager.base_path.clone()).unwrap_or_else(|| Url::parse("http://localhost/").unwrap())
}
fn settle(player: &Arc<Mutex<Player>>, executor: &mut NullExecutor) {
    while !player.lock().unwrap().preload(&mut ExecutionLimit::exhausted()) {}
    executor.run();
}

pub fn loaded(sprite: i32, cast_lib: i32, cast_member: i32, data: &[u8], w: u32, h: u32, still: bool, frame: i32) {
    // Sprites below 0 are textures of a 3D world, all on the first frame.
    if still && (frame >= 1 || sprite < 0) {
        let same = |c: &Rc<Clip>| c.still && c.member == (cast_lib, cast_member) && c.bytes == data.len() && c.size.get() == (w as i32, h as i32);
        if let Some(c) = clip(sprite).filter(same) {
            c.player.lock().unwrap().host_goto(&frame.max(1).to_string(), false);
            c.last.set(Instant::now());
            c.wanted.set(true);
            return;
        }
    }
    unloaded(sprite);
    let Some(at) = data.windows(3).position(|s| matches!(s, b"FWS" | b"CWS" | b"ZWS")) else { return };
    let base = base();
    let movie = match SwfMovieData::from_data(&data[at..], base.to_string(), None, None) {
        Ok(m) => m,
        Err(e) => { log::warn!("Flash clip of sprite {sprite}: {e}"); return; }
    };
    let info = reserve_player_ref(|p| {
        let m = p.movie.cast_manager.find_member_by_ref(&super::cast_lib::CastMemberRef { cast_lib, cast_member })?;
        if let super::cast_member::CastMemberType::Flash(f) = &m.member_type { f.flash_info.clone() } else { None }
    });
    let scale = match info.map(|i| i.scale_mode) {
        Some(FlashScaleMode::NoScale) => StageScaleMode::NoScale,
        Some(FlashScaleMode::ExactFit) => StageScaleMode::ExactFit,
        Some(FlashScaleMode::NoBorder) => StageScaleMode::NoBorder,
        _ => StageScaleMode::ShowAll,
    };
    let (w, h) = (w.clamp(1, 2048), h.clamp(1, 2048));
    let (executor, asked) = (NullExecutor::new(), Rc::new(RefCell::new(Vec::new())));
    let mixer = AudioMixer::new(2, nsound::rate());
    let heard = mixer.proxy();
    let player = PlayerBuilder::new()
        .with_renderer(TinySkiaRenderBackend::new(w, h, w, h))
        .with_viewport_dimensions(w, h, 1.0)
        .with_audio(Sound { mixer })
        .with_navigator(Files { base, spawner: executor.spawner(), asked: asked.clone() })
        .with_storage(Box::new(MemoryStorageBackend::default()))
        .with_fs_commands(Box::new(Commands(asked.clone())))
        .with_ui(Ui(NullUiBackend::new()))
        .with_video(ruffle_video_software::backend::SoftwareVideoBackend::new())
        .with_max_execution_duration(Duration::from_secs(15))
        .with_movie(movie)
        .with_quality(StageQuality::High)
        .with_autoplay(true)
        .with_scale_mode(scale, true)
        .with_letterbox(Letterbox::Off)
        .build();
    {
        let mut p = player.lock().unwrap();
        p.set_window_mode("transparent");
        for (f, n) in [(DefaultFont::Sans, "Arial"), (DefaultFont::Serif, "Times New Roman"), (DefaultFont::Typewriter, "Courier New")] { p.set_default_font(f, vec![n.into()]); }
    }
    let clip = Clip { player, executor: RefCell::new(executor), asked, member: (cast_lib, cast_member), still, size: Cell::new((w as i32, h as i32)), bytes: data.len(), wanted: Cell::new(false), last: Cell::new(Instant::now()) };
    settle(&clip.player, &mut clip.executor.borrow_mut());
    {
        let mut p = clip.player.lock().unwrap();
        p.run_frame();
        if frame >= 1 || still { p.host_goto(&frame.max(1).to_string(), !still); }
        for (_, path, property, value) in EARLY.with_borrow_mut(|e| e.extract_if(.., |e| e.0 == sprite).collect::<Vec<_>>()) {
            match property { Some(n) => p.host_set_property(&path, n.max(0) as usize, &value), None => p.host_set(&path, &value) }
        }
    }
    note(format_args!("clip for sprite {sprite}: {w}x{h}"));
    nsound::flash(sprite, Some(heard));
    CLIPS.with_borrow_mut(|c| c.insert(sprite, Rc::new(clip)));
}
/// Width and height of a Flash file, packed or not.
pub fn dimensions(data: &[u8]) -> Option<(u16, u16)> {
    let m = SwfMovieData::from_data(data, String::new(), None, None).ok()?;
    Some((m.width().to_pixels() as u16, m.height().to_pixels() as u16))
}
pub fn unloaded(sprite: i32) {
    nsound::flash(sprite, None);
    let old = CLIPS.with_borrow_mut(|c| c.remove(&sprite));
    drop(old);
}
pub fn reset_all() {
    EARLY.take();
    let all: Vec<i32> = CLIPS.with_borrow(|c| c.keys().copied().collect());
    for s in all { unloaded(s); }
}

/// Lets the time since the last call pass in every clip, and does what the clips ask for.
pub async fn run() {
    let all: Vec<_> = CLIPS.with_borrow(|c| c.iter().map(|(s, c)| (*s, c.clone())).collect());
    for (sprite, clip) in all {
        let now = Instant::now();
        let passed = (now - clip.last.replace(now)).min(Duration::from_millis(500));
        settle(&clip.player, &mut clip.executor.borrow_mut());
        clip.player.lock().unwrap().tick(FloatDuration::from_millis(passed.as_secs_f64() * 1000.0));
        clip.executor.borrow_mut().run();
        speak(sprite, &clip).await;
    }
}
async fn speak(_sprite: i32, clip: &Clip) {
    let (cast_lib, cast_member) = clip.member;
    for (n, args) in host_calls() {
        let Some((script, handler)) = BACK.with_borrow(|b| b.get(n as usize).map(|b| (b.script, b.handler))) else { continue };
        let mut all = vec![player_alloc_datum(Datum::Void)];
        all.extend(args.iter().map(|a| lingo(a, cast_lib, cast_member)));
        order(PlayerVMCommand::TriggerLingoCallbackOnScript { cast_lib: script.0, cast_member: script.1, handler_name: handler, args: all }).await;
    }
    for ask in clip.asked.take() {
        note(format_args!("asks {ask:?}"));
        match ask {
            Ask::Event(e) => if let Some(c) = crate::flash_event(cast_lib, cast_member, e) { order(c).await },
            Ask::Lingo(l) => {
                if let Err(e) = crate::player::eval::eval_lingo_command(l).await { trouble(e); }
            }
        }
    }
}
async fn order(c: PlayerVMCommand) {
    if let Err(e) = run_player_command(c).await { trouble(e); }
}
fn trouble(e: super::ScriptError) {
    if e.code != super::ScriptErrorCode::Abort { reserve_player_mut(|p| p.on_script_error(&e)); }
}

/// Gives the engine the new picture of every clip that changed.
pub fn draw() {
    let all: Vec<_> = CLIPS.with_borrow(|c| c.iter().map(|(s, c)| (*s, c.clone())).collect());
    for (sprite, clip) in all {
        let mut p = clip.player.lock().unwrap();
        if !clip.wanted.take() && !p.needs_render() { continue; }
        p.render();
        let r: &mut dyn Any = p.renderer_mut();
        let Some(r) = r.downcast_mut::<TinySkiaRenderBackend>() else { continue };
        let (w, h) = (r.frame().width(), r.frame().height());
        let mut dots = r.frame().data().to_vec();
        for d in dots.chunks_exact_mut(4) {
            let a = d[3] as u32;
            if a != 0 && a != 255 { for c in &mut d[..3] { *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8; } }
        }
        drop(p);
        crate::update_flash_frame(sprite, w, h, &dots);
    }
}

//---------------------------------------------------------------- what scripts do with a clip

fn number(n: f64) -> String { if n.fract() == 0.0 && n.abs() < 1e15 { (n as i64).to_string() } else { n.to_string() } }
/// Flash gives numbers, true and false as text here.
fn text(v: HostValue) -> Fv { Fv(match v { HostValue::Number(n) => HostValue::String(number(n)), HostValue::Bool(b) => HostValue::String(b.to_string()), v => v }) }

pub fn get_variable(sprite: i32, path: &str) -> Result<Fv, JsValue> { Ok(text(get(sprite, path))) }
pub fn get_variable_global(sprite: i32, path: &str) -> Result<Fv, JsValue> { Ok(Fv(get(sprite, path))) }
/// The value itself when it is a number, true or false.
pub fn plain(sprite: i32, path: &str) -> Option<DatumRef> {
    let v = get(sprite, path);
    matches!(v, HostValue::Number(_) | HostValue::Bool(_)).then(|| lingo(&v, 0, 0))
}
fn get(sprite: i32, path: &str) -> HostValue {
    let v = with(sprite, |_, p| p.host_get(path)).unwrap_or(HostValue::Void);
    note(format_args!("sprite {sprite} get {path} = {v:?}"));
    v
}
pub fn set_variable(sprite: i32, path: &str, value: &str) -> Result<Fv, JsValue> {
    note(format_args!("sprite {sprite} set {path} = {value}"));
    let done = with(sprite, |_, p| p.host_set(path, &HostValue::String(value.into()))).is_some();
    if !done { early(sprite, path, None, HostValue::String(value.into())); }
    Ok(Fv(HostValue::Bool(done)))
}
fn from_json(v: &serde_json::Value) -> HostValue {
    use serde_json::Value::*;
    match v {
        Null => HostValue::Void,
        Bool(b) => HostValue::Bool(*b),
        Number(n) => HostValue::Number(n.as_f64().unwrap_or(0.0)),
        String(s) => match s.strip_prefix("__ruffle_path:") { Some(p) => HostValue::Object(p.into()), None => HostValue::String(s.clone()) },
        Array(a) => HostValue::List(a.iter().map(from_json).collect()),
        Object(_) => HostValue::Void,
    }
}
pub fn call_function(sprite: i32, path: &str, args: &str) -> Result<Fv, JsValue> {
    note(format_args!("sprite {sprite} call {path} {args}"));
    let args = match serde_json::from_str::<serde_json::Value>(args) { Ok(serde_json::Value::Array(a)) => a.iter().map(from_json).collect(), _ => Vec::new() };
    Ok(Fv(with(sprite, |_, p| p.host_call(path, &args)).unwrap_or(HostValue::Void)))
}
pub fn get_flash_property(sprite: i32, target: &str, n: i32) -> Result<Fv, JsValue> {
    Ok(match with(sprite, |_, p| p.host_property(target, n.max(0) as usize)).unwrap_or(HostValue::Void) {
        HostValue::Bool(b) => Fv(HostValue::String((b as i32).to_string())),
        v => text(v),
    })
}
pub fn set_flash_property(sprite: i32, target: &str, n: i32, value: &str) {
    let value = value.trim().parse().map_or_else(|_| HostValue::String(value.into()), HostValue::Number);
    if with(sprite, |_, p| p.host_set_property(target, n.max(0) as usize, &value)).is_none() { early(sprite, target, Some(n), value); }
}
pub fn goto_frame(sprite: i32, to: &str) { note(format_args!("sprite {sprite} goto {to}")); with(sprite, |_, p| p.host_goto(to, true)); }
/// "the frame of sprite": only a clip that was made to stand still stays there.
pub fn goto_frame_and_stop(sprite: i32, to: &str) { with(sprite, |c, p| p.host_goto(to, !c.still)); }
pub fn call_frame(sprite: i32, frame: i32) { with(sprite, |_, p| p.host_goto(&frame.to_string(), false)); }
pub fn rewind(sprite: i32) { with(sprite, |_, p| p.host_goto("1", false)); }
pub fn play(sprite: i32) { with(sprite, |_, p| p.host_play(true)); }
pub fn stop(sprite: i32) { with(sprite, |_, p| p.host_play(false)); }
fn place(sprite: i32) -> (u16, u16, bool) { with(sprite, |_, p| p.host_frame()).unwrap_or_default() }
pub fn is_playing(sprite: i32) -> bool { place(sprite).2 }
pub fn get_frame_count(sprite: i32) -> i32 { place(sprite).1.into() }
pub fn get_current_frame(sprite: i32) -> i32 { place(sprite).0.into() }
pub fn hit_test(sprite: i32, x: f64, y: f64) -> i32 { with(sprite, |_, p| p.host_hit(x, y)).unwrap_or(0) }
pub fn is_ready(sprite: i32) -> bool { clip(sprite).is_some() }
pub fn set_size(sprite: i32, w: i32, h: i32) {
    let (w, h) = (w.clamp(1, 2048), h.clamp(1, 2048));
    with(sprite, |c, p| {
        let (a, b) = c.size.get();
        if (a - w).abs() < 2 && (b - h).abs() < 2 { return; }
        c.size.set((w, h));
        let r: &mut dyn Any = p.renderer_mut();
        if let Some(r) = r.downcast_mut::<TinySkiaRenderBackend>() { r.resize(w as u32, h as u32); }
        p.set_viewport_dimensions(ViewportDimensions { width: w as u32, height: h as u32, scale_factor: 1.0 });
    });
}
pub fn dispatch_mouse(sprite: i32, what: &str, x: i32, y: i32, w: i32, h: i32) -> Result<Fv, JsValue> {
    note(format_args!("sprite {sprite} mouse {what} {x},{y} of {w}x{h}"));
    let done = with(sprite, |c, p| {
        let (a, b) = c.size.get();
        let (x, y) = ((x as f64 + 0.5) * a as f64 / w.max(1) as f64, (y as f64 + 0.5) * b as f64 / h.max(1) as f64);
        p.handle_event(PlayerEvent::MouseMove { x, y });
        if what == "down" { note(format_args!("at {x},{y}: {}", p.host_hit(x, y))); }
        match what {
            "down" => { p.handle_event(PlayerEvent::MouseDown { x, y, button: MouseButton::Left, index: None }); }
            "up" => { p.handle_event(PlayerEvent::MouseUp { x, y, button: MouseButton::Left }); }
            _ => {}
        }
    });
    Ok(Fv(HostValue::Bool(done.is_some())))
}
pub fn register_callback(sprite: i32, path: &str, method: &str, script: (i32, i32), handler: Symbol) {
    note(format_args!("sprite {sprite} callback {path}.{method}"));
    let n = BACK.with_borrow_mut(|b| { b.push(Back { sprite, script, handler }); b.len() - 1 });
    let Ok(n) = u16::try_from(n) else { return };
    if with(sprite, |_, p| p.host_callback(path, method, n)) != Some(true) { log::warn!("setCallback: sprite {} has no {path}", BACK.with_borrow(|b| b[n as usize].sprite)); }
}

/// The value for a script.
pub fn lingo(v: &HostValue, cast_lib: i32, cast_member: i32) -> DatumRef {
    let d = match v {
        HostValue::Void | HostValue::Null => Datum::Void,
        HostValue::Bool(b) => Datum::Int(*b as i32),
        HostValue::Number(n) if n.fract() == 0.0 && n.abs() < i32::MAX as f64 => Datum::Int(*n as i32),
        HostValue::Number(n) => Datum::Float(*n),
        HostValue::String(s) => Datum::String(s.clone()),
        HostValue::Object(p) => Datum::FlashObjectRef(FlashObjectRef::from_path_with_member(p, cast_lib, cast_member)),
        // Arrays of Flash start at 0.
        HostValue::List(l) => Datum::List(DatumType::XmlChildNodes, l.iter().map(|v| lingo(v, cast_lib, cast_member)).collect(), false),
        HostValue::Date(ms) => return reserve_player_mut(|p| {
            let id = p.allocator.get_free_script_instance_id();
            p.date_objects.insert(id, super::handlers::datum_handlers::date::DateObject::from_timestamp(id, *ms as i64));
            p.alloc_datum(Datum::DateRef(id))
        }),
    };
    player_alloc_datum(d)
}

/// FLASH=1 tells what goes on between a clip and the movie.
fn note(text: std::fmt::Arguments) {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("FLASH").is_ok());
    if *ON { eprintln!("[flash] {text}"); }
}
