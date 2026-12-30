//! Sound without a browser: the handful of Web Audio calls `sound_channel.rs` makes, on a small
//! mixer of our own. `mix` fills the output (stereo, 48 kHz unless told otherwise) from whatever thread plays it, and its
//! position is the clock. `pump` runs the "ended" callbacks on the player's own thread.
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock};
use symphonia_bundle_mp3::MpaDecoder;
use symphonia_core::{audio::SampleBuffer, codecs::*, formats::Packet};
use wasm_bindgen::JsValue;

static RATE: AtomicU32 = AtomicU32::new(48000);
/// Samples a second of what `mix` makes. Set it before anything else.
pub fn set_rate(rate: u32) { RATE.store(rate, Relaxed) }
pub fn rate() -> u32 { RATE.load(Relaxed) }
type R<T> = Result<T, JsValue>;

static CLOCK: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicU64 = AtomicU64::new(0);
static SUSPENDED: AtomicBool = AtomicBool::new(false);
static VOICES: Mutex<Vec<Arc<Voice>>> = Mutex::new(Vec::new());
thread_local!(static LISTEN: RefCell<Vec<(Arc<Voice>, Box<dyn FnMut()>)>> = const { RefCell::new(Vec::new()) });

// ---------------------------------------------------------------- nodes
#[derive(PartialEq)]
enum Kind { Source, Gain, Pan, Out }

pub struct Node { kind: Kind, value: AtomicU32, next: Mutex<Option<Arc<Node>>> }
impl Node {
    fn new(kind: Kind, value: f32) -> Arc<Node> {
        Arc::new(Node { kind, value: AtomicU32::new(value.to_bits()), next: Mutex::new(None) })
    }
    pub fn set_value(&self, v: f32) { self.value.store(v.to_bits(), Relaxed) }
    /// Left and right level at the end of the chain, or None when it leads nowhere.
    fn level(&self) -> Option<(f32, f32)> {
        let v = f32::from_bits(self.value.load(Relaxed));
        let (l, r) = match self.kind {
            Kind::Out => return Some((1.0, 1.0)),
            Kind::Source => (1.0, 1.0),
            Kind::Gain => (v, v),
            // The far side goes down, the near side stays: what Director does, and no change in the middle.
            Kind::Pan => { let v = v.clamp(-1.0, 1.0); (1.0 - v.max(0.0), 1.0 + v.min(0.0)) }
        };
        let (a, b) = self.next.lock().unwrap().as_ref()?.level()?;
        Some((l * a, r * b))
    }
}
pub trait AsNode { fn node(&self) -> &Arc<Node>; }
macro_rules! node { ($($t:ident)*) => { $(
    impl AsNode for $t { fn node(&self) -> &Arc<Node> { &self.node } }
    impl $t {
        pub fn connect_with_audio_node<N: AsNode>(&self, to: &N) -> R<()> { *self.node.next.lock().unwrap() = Some(to.node().clone()); Ok(()) }
        pub fn disconnect(&self) -> R<()> { *self.node.next.lock().unwrap() = None; Ok(()) }
    } )* } }
node!(GainNode StereoPannerNode AudioBufferSourceNode AudioDestinationNode);
#[derive(Clone)] pub struct GainNode { node: Arc<Node> }
impl GainNode { pub fn gain(&self) -> &Node { &self.node } }
#[derive(Clone)] pub struct StereoPannerNode { node: Arc<Node> }
impl StereoPannerNode { pub fn pan(&self) -> &Node { &self.node } }
pub struct AudioDestinationNode { node: Arc<Node> }

// ---------------------------------------------------------------- context
#[derive(PartialEq, Debug, Clone, Copy)]
pub enum AudioContextState { Suspended, Running }
pub struct AudioContext { out: Arc<Node> }
impl AudioContext {
    pub fn new() -> Self { AudioContext { out: Node::new(Kind::Out, 1.0) } }
    pub fn state(&self) -> AudioContextState { if SUSPENDED.load(Relaxed) { AudioContextState::Suspended } else { AudioContextState::Running } }
    pub fn resume(&self) -> R<()> { SUSPENDED.store(false, Relaxed); Ok(()) }
    pub fn suspend(&self) -> R<()> { SUSPENDED.store(true, Relaxed); Ok(()) }
    pub fn current_time(&self) -> f64 { CLOCK.load(Relaxed) as f64 / rate() as f64 }
    pub fn sample_rate(&self) -> f32 { rate() as f32 }
    pub fn destination(&self) -> AudioDestinationNode { AudioDestinationNode { node: self.out.clone() } }
    pub fn create_gain(&self) -> R<GainNode> { Ok(GainNode { node: Node::new(Kind::Gain, 1.0) }) }
    pub fn create_stereo_panner(&self) -> R<StereoPannerNode> { Ok(StereoPannerNode { node: Node::new(Kind::Pan, 0.0) }) }
    pub fn create_buffer_source(&self) -> R<AudioBufferSourceNode> {
        let node = Node::new(Kind::Source, 1.0);
        Ok(AudioBufferSourceNode { voice: Arc::new(Voice { node: node.clone(), done: AtomicBool::new(false), play: Mutex::new(Play::default()) }), node })
    }
    pub fn create_buffer(&self, channels: u32, frames: u32, rate: f32) -> R<AudioBuffer> {
        if channels == 0 || channels > 32 || frames == 0 || !(1000.0..=768000.0).contains(&rate) {
            return Err(JsValue::UNDEFINED);
        }
        Ok(AudioBuffer(Arc::new(Buffer { rate, frames: frames as usize, pcm: RwLock::new(vec![Arc::new(Vec::new()); channels as usize]), mp3: None })))
    }
    /// MP3 is decoded while it plays, so a long tune starts at once.
    pub fn decode_audio_data(&self, data: &[u8]) -> R<AudioBuffer> {
        let mp3 = Mp3::scan(data).ok_or(JsValue::UNDEFINED)?;
        Ok(AudioBuffer(Arc::new(Buffer { rate: mp3.rate as f32, frames: mp3.frames.len() * mp3.per, pcm: RwLock::new(vec![Arc::new(Vec::new()); mp3.channels]), mp3: Some(Arc::new(mp3)) })))
    }
}

// ---------------------------------------------------------------- buffers
struct Buffer { rate: f32, frames: usize, pcm: RwLock<Vec<Arc<Vec<i16>>>>, mp3: Option<Arc<Mp3>> }
#[derive(Clone)] pub struct AudioBuffer(Arc<Buffer>);
impl AudioBuffer {
    pub fn sample_rate(&self) -> f32 { self.0.rate }
    pub fn length(&self) -> u32 { self.0.frames as u32 }
    pub fn duration(&self) -> f64 { self.0.frames as f64 / self.0.rate as f64 }
    pub fn number_of_channels(&self) -> u32 { self.0.pcm.read().unwrap().len() as u32 }
    pub fn get_channel_data(&self, _ch: u32) -> R<Vec<f32>> { Ok(vec![0.0; self.0.frames]) }
    pub fn copy_to_channel(&self, data: &[f32], ch: i32) -> R<()> {
        let v = data.iter().map(|s| (s * 32768.0) as i16).collect();
        *self.0.pcm.write().unwrap().get_mut(ch as usize).ok_or(JsValue::UNDEFINED)? = Arc::new(v);
        Ok(())
    }
}

struct Mp3 { data: Vec<u8>, frames: Vec<(usize, usize)>, per: usize, rate: u32, channels: usize }
/// (bytes, samples, rate, channels) of the layer 3 frame starting here.
fn header(b: &[u8]) -> Option<(usize, usize, u32, usize)> {
    if b.len() < 4 || b[0] != 0xFF || b[1] & 0xE0 != 0xE0 || b[1] & 6 != 2 { return None; }
    let (ver, br, sr) = (b[1] >> 3 & 3, (b[2] >> 4) as usize, (b[2] >> 2 & 3) as usize);
    if ver == 1 || br == 0 || br == 15 || sr == 3 { return None; }
    let one = ver == 3;
    let kbps = if one { [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][br] }
               else { [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][br] };
    let rate = [44100, 48000, 32000][sr] >> (match ver { 3 => 0, 2 => 1, _ => 2 });
    let per = if one { 1152 } else { 576 };
    Some((per / 8 * kbps * 1000 / rate as usize + (b[2] >> 1 & 1) as usize, per, rate, if b[3] >> 6 == 3 { 1 } else { 2 }))
}
impl Mp3 {
    fn scan(data: &[u8]) -> Option<Mp3> {
        let (mut m, mut i) = (Mp3 { data: data.to_vec(), frames: Vec::new(), per: 0, rate: 0, channels: 0 }, 0);
        while i + 4 <= data.len() {
            match header(&data[i..]) {
                Some((n, per, rate, ch)) if m.per == 0 || (per, rate) == (m.per, m.rate) => {
                    if i + n > data.len() { break; }
                    (m.per, m.rate) = (per, rate);
                    m.channels = m.channels.max(ch);
                    m.frames.push((i, n));
                    i += n;
                }
                _ => i += 1,
            }
        }
        (!m.frames.is_empty()).then_some(m)
    }
}

/// A place in an MP3: the decoded frames around the playhead.
struct Stream { mp3: Arc<Mp3>, dec: MpaDecoder, next: usize, base: usize, pcm: Vec<[i16; 2]> }
impl Stream {
    fn new(mp3: Arc<Mp3>) -> Option<Stream> {
        let mut p = CodecParameters::new();
        p.for_codec(CODEC_TYPE_MP3).with_sample_rate(mp3.rate);
        Some(Stream { dec: MpaDecoder::try_new(&p, &DecoderOptions::default()).ok()?, mp3, next: 0, base: 0, pcm: Vec::new() })
    }
    fn at(&mut self, i: usize) -> [i16; 2] {
        if i < self.base { self.dec.reset(); (self.next, self.base) = (0, 0); self.pcm.clear(); }
        while i >= self.base + self.pcm.len() {
            let Some(&(a, n)) = self.mp3.frames.get(self.next) else { return [0; 2] };
            let last = self.pcm.len().saturating_sub(1); // one sample stays, for the step between two frames
            self.pcm.drain(..last);
            self.base += last;
            let had = self.pcm.len();
            if let Ok(b) = self.dec.decode(&Packet::new_from_slice(0, 0, 0, &self.mp3.data[a..a + n])) {
                let mut s = SampleBuffer::<i16>::new(b.capacity() as u64, *b.spec());
                let c = b.spec().channels.count();
                s.copy_interleaved_ref(b);
                self.pcm.extend(s.samples().chunks_exact(c).map(|f| [f[0], f[c - 1]]));
            }
            self.pcm.resize(had + self.mp3.per, [0; 2]); // a damaged frame is silent, not missing
            self.next += 1;
        }
        self.pcm[i - self.base]
    }
}

// ---------------------------------------------------------------- playing
#[derive(Default)]
struct Play { buffer: Option<AudioBuffer>, pcm: Vec<Arc<Vec<i16>>>, stream: Option<Stream>, looped: bool, loop_end: f64, pos: u64, step: u64, end: u64 }
struct Voice { node: Arc<Node>, done: AtomicBool, play: Mutex<Play> }

#[derive(Clone)] pub struct AudioBufferSourceNode { node: Arc<Node>, voice: Arc<Voice> }
impl AudioBufferSourceNode {
    pub fn set_buffer(&self, b: Option<&AudioBuffer>) { self.voice.play.lock().unwrap().buffer = b.cloned() }
    pub fn buffer(&self) -> Option<AudioBuffer> { self.voice.play.lock().unwrap().buffer.clone() }
    pub fn set_loop(&self, l: bool) { self.voice.play.lock().unwrap().looped = l }
    pub fn set_loop_end(&self, s: f64) { self.voice.play.lock().unwrap().loop_end = s }
    pub fn start(&self) -> R<()> { self.start_with_when_and_grain_offset_and_grain_duration(0.0, 0.0, 0.0) }
    pub fn start_with_when_and_grain_offset_and_grain_duration(&self, _when: f64, from: f64, secs: f64) -> R<()> {
        {
            let mut p = self.voice.play.lock().unwrap();
            let b = p.buffer.clone().ok_or(JsValue::UNDEFINED)?;
            let fp = |s: f64| (s * b.0.rate as f64 * 4294967296.0) as u64;
            p.pcm = b.0.pcm.read().unwrap().clone();
            p.stream = b.0.mp3.clone().and_then(Stream::new);
            p.step = fp(1.0 / rate() as f64);
            p.pos = fp(from);
            let limit = if p.looped { p.loop_end } else if secs > 0.0 { from + secs } else { 0.0 };
            p.end = (b.0.frames as u64) << 32;
            if limit > 0.0 { p.end = p.end.min(fp(limit)); }
        }
        STARTED.fetch_add(1, Relaxed);
        VOICES.lock().unwrap().push(self.voice.clone());
        Ok(())
    }
    /// A sound stopped on purpose has no "ended": the engine throws those away anyway, except where
    /// it forgets to and skips the next sound.
    pub fn stop_with_when(&self, _when: f64) -> R<()> {
        self.voice.done.store(true, Relaxed);
        VOICES.lock().unwrap().retain(|v| !Arc::ptr_eq(v, &self.voice));
        LISTEN.with(|l| if let Ok(mut l) = l.try_borrow_mut() { l.retain(|(v, _)| !Arc::ptr_eq(v, &self.voice)) });
        Ok(())
    }
    pub fn on_ended(&self, f: Box<dyn FnMut()>) -> R<()> {
        LISTEN.with(|l| l.borrow_mut().push((self.voice.clone(), f)));
        Ok(())
    }
}
pub fn ended(f: impl FnMut() + 'static) -> Box<dyn FnMut()> { Box::new(f) }

impl Play {
    /// Adds this sound to `out`; false when it is over.
    fn add(&mut self, out: &mut [i32], (gl, gr): (f32, f32)) -> bool {
        let (gl, gr) = ((gl * 256.0) as i32, (gr * 256.0) as i32);
        let none = Arc::new(Vec::new());
        let (l, r) = (self.pcm.first().unwrap_or(&none).clone(), self.pcm.get(1).or(self.pcm.first()).unwrap_or(&none).clone());
        let last = (self.end >> 32).saturating_sub(1) as usize;
        for o in out.chunks_exact_mut(2) {
            if self.pos >= self.end {
                if !self.looped || self.end == 0 { return false; }
                self.pos %= self.end;
            }
            let i = (self.pos >> 32) as usize;
            let f = (self.pos as u32 >> 17) as i32;
            let j = if i < last { i + 1 } else if self.looped && self.stream.is_none() { 0 } else { i };
            let (a, b) = match &mut self.stream {
                Some(s) => { let b = s.at(j.max(i)); (if i >= s.base { s.pcm[i - s.base] } else { b }, b) }
                None => {
                    let g = |v: &[i16], i: usize| v.get(i).copied().unwrap_or(0);
                    ([g(&l, i), g(&r, i)], [g(&l, j), g(&r, j)])
                }
            };
            let m = |a: i16, b: i16| a as i32 + ((b as i32 - a as i32) * f >> 15);
            o[0] += m(a[0], b[0]) * gl >> 8;
            o[1] += m(a[1], b[1]) * gr >> 8;
            self.pos += self.step;
        }
        true
    }
}

/// Fills `out` (left, right, left, …) and moves the clock on. For the thread that feeds the sound output.
pub fn mix(out: &mut [i16]) {
    if SUSPENDED.load(Relaxed) { out.fill(0); return; }
    let voices = VOICES.lock().unwrap().clone();
    let mut sum = vec![0i32; out.len()];
    for v in &voices {
        // A chain that is not connected plays on unheard, as in a browser.
        let level = v.node.level().unwrap_or((0.0, 0.0));
        if !v.play.lock().unwrap().add(&mut sum, level) { v.done.store(true, Relaxed); }
    }
    if voices.iter().any(|v| v.done.load(Relaxed)) { VOICES.lock().unwrap().retain(|v| !v.done.load(Relaxed)); }
    let clips = CLIPS.lock().unwrap();
    if !clips.is_empty() {
        let mut one = vec![0i16; out.len()];
        for c in clips.values() { c.mix(&mut one); for (s, o) in sum.iter_mut().zip(&one) { *s += *o as i32; } }
    }
    for (o, s) in out.iter_mut().zip(sum) { *o = s.clamp(-32768, 32767) as i16; }
    CLOCK.fetch_add(out.len() as u64 / 2, Relaxed);
}

static CLIPS: Mutex<std::collections::BTreeMap<i32, ruffle_core::backend::audio::AudioMixerProxy>> = Mutex::new(std::collections::BTreeMap::new());
/// The sound of a Flash clip; none when it is gone.
pub fn flash(sprite: i32, sound: Option<ruffle_core::backend::audio::AudioMixerProxy>) {
    let mut c = CLIPS.lock().unwrap();
    match sound { Some(s) => { c.insert(sprite, s); } None => { c.remove(&sprite); } }
}

/// Tells the engine which sounds are over. Call from the player's thread, between frames.
pub fn pump() {
    let over: Vec<_> = LISTEN.with(|l| {
        let mut l = l.borrow_mut();
        let (over, on) = std::mem::take(&mut *l).into_iter().partition(|(v, _): &(Arc<Voice>, _)| v.done.load(Relaxed));
        *l = on;
        over
    });
    for (_, mut f) in over { f(); }
}

/// How many sounds have been started so far.
pub fn started() -> u64 { STARTED.load(Relaxed) }

/// For tests: plays into a WAV file at real speed and reports how busy that was.
pub fn record(path: String) {
    std::thread::spawn(move || {
        use std::io::{Seek, Write};
        let mut f = std::fs::File::create(path).unwrap();
        let (t, mut done, mut busy) = (std::time::Instant::now(), 0u64, 0.0);
        let mut buf = [0i16; 960];
        loop {
            std::thread::sleep(std::time::Duration::from_millis(5));
            while done + 480 <= (t.elapsed().as_secs_f64() * rate() as f64) as u64 {
                let s = std::time::Instant::now();
                mix(&mut buf);
                busy += s.elapsed().as_secs_f64();
                done += 480;
                let n = done as u32 * 4;
                let mut h = b"RIFF".to_vec();
                for x in [&(n + 36).to_le_bytes()[..], b"WAVEfmt ", &[16, 0, 0, 0, 1, 0, 2, 0], &rate().to_le_bytes(), &(rate() * 4).to_le_bytes(), &[4, 0, 16, 0], b"data", &n.to_le_bytes()] { h.extend_from_slice(x); }
                f.rewind().unwrap();
                f.write_all(&h).unwrap();
                f.seek(std::io::SeekFrom::End(0)).unwrap();
                f.write_all(&buf.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>()).unwrap();
            }
            BUSY.store((busy / t.elapsed().as_secs_f64() * 10000.0) as u64, Relaxed);
        }
    });
}
static BUSY: AtomicU64 = AtomicU64::new(0);
/// Share of one CPU the mixer took, in percent (only with `record`).
pub fn busy() -> f64 { BUSY.load(Relaxed) as f64 / 100.0 }
