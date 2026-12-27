//! Ruffle's view of the outside world: files, saves, sound and the pointer.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use indexmap::IndexMap;
use ruffle_core::backend::audio::{
    AudioBackend, AudioMixer, AudioMixerProxy, DecodeError, RegisterError, SoundHandle,
    SoundInstanceHandle, SoundStreamInfo, SoundTransform,
};
use ruffle_core::backend::navigator::{
    ErrorResponse, NavigationMethod, NavigatorBackend, NullSpawner, OwnedFuture, Request,
    SuccessResponse, async_return, create_specific_fetch_error,
};
use ruffle_core::backend::storage::StorageBackend;
use ruffle_core::backend::ui::{
    DialogResultFuture, FileFilter, FontDefinition, FullscreenError, LanguageIdentifier,
    MouseCursor, MultiDialogResultFuture, NullUiBackend, UiBackend,
};
use ruffle_core::font::FontQuery;
use ruffle_core::impl_audio_mixer_backend;
use ruffle_core::loader::Error;
use ruffle_core::socket::{ConnectionState, SocketAction, SocketHandle};
use url::{ParseError, Url};

use crate::movie::Site;

//---------------------------------------------------------------------- files

pub struct Files {
    pub site: Arc<Site>,
    pub base: Url,
    pub spawner: NullSpawner,
    /// Web pages that the movie wanted to open.
    pub pages: Rc<Cell<u32>>,
}

struct Response {
    url: String,
    data: Option<Vec<u8>>,
    length: u64,
}

impl SuccessResponse for Response {
    fn url(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.url)
    }
    fn set_url(&mut self, url: String) {
        self.url = url;
    }
    fn body(mut self: Box<Self>) -> OwnedFuture<Vec<u8>, Error> {
        async_return(Ok(self.data.take().unwrap_or_default()))
    }
    fn text_encoding(&self) -> Option<&'static encoding_rs::Encoding> {
        None
    }
    fn status(&self) -> u16 {
        200
    }
    fn redirected(&self) -> bool {
        false
    }
    fn next_chunk(&mut self) -> OwnedFuture<Option<Vec<u8>>, Error> {
        async_return(Ok(self.data.take().filter(|d| !d.is_empty())))
    }
    fn expected_length(&self) -> Result<Option<u64>, Error> {
        Ok(Some(self.length))
    }
}

impl NavigatorBackend for Files {
    fn navigate_to_url(&self, url: &str, _: &str, _: Option<(NavigationMethod, IndexMap<String, String>)>) {
        self.pages.set(self.pages.get() + 1);
        tracing::info!("link not followed: {url}");
    }

    fn fetch(&self, request: Request) -> OwnedFuture<Box<dyn SuccessResponse>, ErrorResponse> {
        let found = self.resolve_url(request.url()).ok().and_then(|url| Some((self.site.read(&url)?, url)));
        async_return(match found {
            Some((data, url)) => {
                let length = data.len() as u64;
                Ok(Box::new(Response { url: url.into(), data: Some(data), length }) as Box<dyn SuccessResponse>)
            }
            None => {
                tracing::warn!("not found: {}", request.url());
                Err(create_specific_fetch_error("Not found:", request.url(), ""))
            }
        })
    }

    fn resolve_url(&self, url: &str) -> Result<Url, ParseError> {
        self.base.join(url)
    }

    fn spawn_future(&mut self, future: OwnedFuture<(), Error>) {
        self.spawner.spawn_local(future);
    }

    fn pre_process_url(&self, url: Url) -> Url {
        url
    }

    fn connect_socket(&mut self, _: String, _: u16, _: Duration, handle: SocketHandle,
        _: Receiver<Vec<u8>>, sender: Sender<SocketAction>) {
        let _ = sender.try_send(SocketAction::Connect(handle, ConnectionState::Failed));
    }
}

//---------------------------------------------------------------------- saves

pub type Saved = BTreeMap<String, Vec<u8>>;

/// Shared objects, kept in memory and, unless a recording or replay is going,
/// written to one file per object.
#[derive(Clone)]
pub struct Saves {
    map: Rc<RefCell<Saved>>,
    /// Where they go on the card; none while a take must not touch them.
    dir: Option<PathBuf>,
}

/// Names come from the movie, so everything unusual is written as %XX.
fn file_name(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' => out.push(b as char),
            _ => out += &format!("%{b:02X}"),
        }
    }
    // Longer than a file name can be: shorten it, with a checksum to keep it apart.
    if out.len() > 200 {
        let mut crc = flate2::Crc::new();
        crc.update(name.as_bytes());
        out.truncate(190);
        out += &format!("~{:08x}", crc.sum());
    }
    out + ".sol"
}

/// A saves file starts with its name, since a shortened file name loses it.
fn pack(name: &str, value: &[u8]) -> Vec<u8> {
    let mut data = (name.len() as u32).to_le_bytes().to_vec();
    data.extend(name.as_bytes());
    data.extend(value);
    data
}

fn unpack(data: &[u8]) -> Option<(String, Vec<u8>)> {
    let (n, rest) = data.split_first_chunk::<4>()?;
    let (name, value) = rest.split_at_checked(u32::from_le_bytes(*n) as usize)?;
    Some((String::from_utf8(name.to_vec()).ok()?, value.to_vec()))
}

impl Saves {
    pub fn on_card(dir: PathBuf) -> Self {
        let mut map = Saved::new();
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.path().extension().is_some_and(|e| e == "sol")
                && let Some((name, value)) = std::fs::read(entry.path()).ok().and_then(|d| unpack(&d))
            {
                map.insert(name, value);
            }
        }
        Self { map: Rc::new(RefCell::new(map)), dir: Some(dir) }
    }

    pub fn in_memory(map: Saved) -> Self {
        Self { map: Rc::new(RefCell::new(map)), dir: None }
    }

    pub fn copy(&self) -> Saved {
        self.map.borrow().clone()
    }
}

impl StorageBackend for Saves {
    fn get(&self, name: &str) -> Option<Vec<u8>> {
        self.map.borrow().get(name).cloned()
    }

    fn put(&mut self, name: &str, value: &[u8]) -> bool {
        // Movies save again and again without a change; spare the card.
        if self.map.borrow().get(name).is_some_and(|v| v == value) {
            return true;
        }
        self.map.borrow_mut().insert(name.into(), value.into());
        let Some(dir) = &self.dir else { return true };
        let path = dir.join(file_name(name));
        let new = path.with_extension("new");
        let (dir, data) = (dir.clone(), pack(name, value));
        crate::card::later(move || {
            let written = std::fs::create_dir_all(dir)
                .and_then(|()| std::fs::write(&new, data))
                .and_then(|()| std::fs::rename(&new, &path));
            if let Err(e) = written {
                tracing::error!("could not save {}: {e}", path.display());
            }
        });
        true
    }

    fn remove_key(&mut self, name: &str) {
        self.map.borrow_mut().remove(name);
        if let Some(dir) = &self.dir {
            let file = dir.join(file_name(name));
            crate::card::later(move || drop(std::fs::remove_file(file)));
        }
    }
}

//---------------------------------------------------------------------- sound

pub struct Sound {
    mixer: AudioMixer,
}

impl Sound {
    pub fn new(rate: u32) -> (Self, AudioMixerProxy) {
        let mixer = AudioMixer::new(2, rate);
        let proxy = mixer.proxy();
        (Sound { mixer }, proxy)
    }
}

impl AudioBackend for Sound {
    impl_audio_mixer_backend!(mixer);
    fn play(&mut self) {}
    fn pause(&mut self) {}
}

//-------------------------------------------------------------------- pointer

#[derive(Clone)]
pub struct Pointer {
    pub visible: Rc<Cell<bool>>,
    pub hand: Rc<Cell<bool>>,
}

/// Only the pointer matters here; the rest does what Ruffle's own empty one does.
pub struct Ui {
    pub pointer: Pointer,
    pub clipboard: String,
    pub rest: NullUiBackend,
}

impl UiBackend for Ui {
    fn mouse_visible(&self) -> bool {
        self.pointer.visible.get()
    }
    fn set_mouse_visible(&mut self, visible: bool) {
        self.pointer.visible.set(visible);
    }
    fn set_mouse_cursor(&mut self, cursor: MouseCursor) {
        self.pointer.hand.set(matches!(cursor, MouseCursor::Hand | MouseCursor::Grab));
    }
    fn clipboard_content(&mut self) -> String {
        self.clipboard.clone()
    }
    fn set_clipboard_content(&mut self, content: String) {
        self.clipboard = content;
    }
    fn set_fullscreen(&mut self, _: bool) -> Result<(), FullscreenError> {
        Ok(())
    }
    fn display_root_movie_download_failed_message(&self, _: bool, _: String) {}
    fn message(&self, message: &str) {
        tracing::info!("movie says: {message}");
    }
    fn open_virtual_keyboard(&self) {}
    fn close_virtual_keyboard(&self) {}
    fn language(&self) -> LanguageIdentifier {
        self.rest.language()
    }
    fn display_unsupported_video(&self, _: Url) {}
    fn load_device_font(&self, _: &FontQuery, _: &mut dyn FnMut(FontDefinition)) {}
    fn sort_device_fonts(&self, _: &FontQuery, _: &mut dyn FnMut(FontDefinition)) -> Vec<FontQuery> {
        Vec::new()
    }
    fn display_file_open_dialog(&mut self, f: Vec<FileFilter>) -> Option<DialogResultFuture> {
        self.rest.display_file_open_dialog(f)
    }
    fn display_file_open_dialog_multiple(&mut self, f: Vec<FileFilter>) -> Option<MultiDialogResultFuture> {
        self.rest.display_file_open_dialog_multiple(f)
    }
    fn display_file_save_dialog(&mut self, _: String, _: String) -> Option<DialogResultFuture> {
        None
    }
    fn close_file_dialog(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_come_back() {
        let dir = std::env::temp_dir().join(format!("flash_{}_saves", std::process::id()));
        let long = "x/".repeat(300);
        let mut s = Saves::on_card(dir.clone());
        assert!(s.put("a.com/../../etc/x", b"one"));
        assert!(s.put(&long, b"two"));
        s.put("gone", b"3");
        s.remove_key("gone");
        crate::card::finish();
        // Nothing outside the folder, whatever the name.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let mut back = Saves::on_card(dir.clone());
        assert_eq!(back.copy(), s.copy());
        assert_eq!(back.get(&long).unwrap(), b"two");
        let mut take = Saves::in_memory(back.copy());
        take.put("gone", b"4");
        crate::card::finish();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        back.remove_key(&long);
        crate::card::finish();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
