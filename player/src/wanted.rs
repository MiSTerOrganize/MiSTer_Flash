//! Which keys a movie listens for, read from its scripts, and a pad layout made
//! from them for movies that layouts.txt does not know.
//!
//! The scripts are not run. Each way through them is followed once with just
//! enough of a stack to see what a key is compared with, and what is named
//! close by ("jump", "shoot") tells what the key is for.

use std::collections::BTreeMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

use swf::avm1::types::{Action as Act, Value};
use swf::avm2::types::{AbcFile, DefaultValue, Index, MethodBody, Multiname, Namespace, Op, TraitKind};
use swf::extensions::ReadSwfExt;
use swf::Tag;

/// The usual one takes a good part of the time on the MiSTer. This one also
/// gives the same order every time.
#[derive(Default)]
struct Quick(usize);

impl Hasher for Quick {
    fn write(&mut self, bytes: &[u8]) {
        for four in bytes.chunks(4) {
            self.write_usize(four.iter().fold(0, |n, b| n << 8 | usize::from(*b)));
        }
    }
    fn write_usize(&mut self, n: usize) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x9E37_79B9);
    }
    fn write_u32(&mut self, n: u32) { self.write_usize(n as usize) }
    fn write_i32(&mut self, n: i32) { self.write_usize(n as usize) }
    fn write_u8(&mut self, n: u8) { self.write_usize(n.into()) }
    fn write_u16(&mut self, n: u16) { self.write_usize(n.into()) }
    fn finish(&self) -> u64 {
        // The table looks at both ends of it.
        u64::from(self.0 as u32 ^ self.0 as u32 >> 15).wrapping_mul(0x0200_0000_0000_0001)
    }
}

type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<Quick>>;
type HashSet<K> = std::collections::HashSet<K, BuildHasherDefault<Quick>>;

/// What a key does. The order is that of `WORDS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Job { Jump, Attack, Second, Special, Use, Guard, Run, Switch, Other }

const WORDS: [(Job, &[&str]); 9] = [
    (Job::Other, &["pause", "mute", "quality", "menu", "restart", "reset", "quit", "music", "sound", "cheat", "debug", "fullscreen", "volume", "console", "exit", "zoom", "map", "inventory", "help"]),
    (Job::Jump, &["jump", "hop", "flap", "thrust"]),
    (Job::Attack, &["shoot", "fire", "attack", "punch", "slash", "sword", "gun", "bullet", "shot", "swing", "melee", "hit"]),
    (Job::Second, &["kick", "grenade", "bomb", "missile", "rocket", "throw", "secondary", "drop"]),
    (Job::Special, &["special", "magic", "spell", "super", "power", "nitro", "boost", "turbo", "ability"]),
    (Job::Use, &["action", "interact", "use", "talk", "open", "pickup", "grab", "enter"]),
    (Job::Guard, &["block", "shield", "guard", "duck", "crouch", "dodge", "roll", "slide", "brake", "drift"]),
    (Job::Run, &["run", "dash", "sprint"]),
    (Job::Switch, &["reload", "switch", "swap", "nextweapon", "changeweapon", "weapon", "cycle"]),
];

/// The words of a name: "isPlayerJumping" has "jumping".
fn job_of(name: &str) -> Option<Job> {
    if name.len() > 40 {
        return None;
    }
    let mut words: Vec<String> = vec![String::new()];
    let mut small = false;
    for c in name.chars() {
        if !c.is_ascii_alphabetic() || c.is_ascii_uppercase() && small {
            words.push(String::new());
        }
        small = c.is_ascii_lowercase();
        if c.is_ascii_alphabetic() {
            words.last_mut().unwrap().push(c.to_ascii_lowercase());
        }
    }
    let fits = |word: &str, w: &str| {
        // "firing", "jumps", "shooting", but not "user" or "hither".
        let stem = w.strip_suffix('e').unwrap_or(w);
        word == w || word.strip_prefix(w).or_else(|| word.strip_prefix(stem)).is_some_and(|rest| {
            let rest = rest.strip_prefix(&w[w.len() - 1..]).filter(|r| !r.is_empty()).unwrap_or(rest);
            ["ing", "s", "ed", "er", "key", "btn", "button"].contains(&rest)
        })
    };
    WORDS.iter().find(|(_, list)| words.iter().any(|word| list.iter().any(|w| fits(word, w)))).map(|(job, _)| *job)
}

/// `Key.LEFT` and `Keyboard.LEFT`, and what key libraries call them.
fn constant(name: &str) -> Option<i32> {
    let b = name.as_bytes();
    if let [c @ (b'A'..=b'Z')] = b {
        return Some(i32::from(*c));
    }
    Some(match name {
        "BACKSPACE" => 8, "TAB" => 9, "ENTER" | "RETURN" => 13, "SHIFT" => 16, "CONTROL" | "CTRL" => 17,
        "ESCAPE" | "ESC" => 27, "SPACE" | "SPACEBAR" => 32, "LEFT" => 37, "UP" => 38, "RIGHT" => 39, "DOWN" => 40,
        "DELETE" | "DELETEKEY" => 46, "INSERT" => 45, "PGUP" | "PAGE_UP" | "PAGEUP" => 33,
        "PGDN" | "PAGE_DOWN" | "PAGEDOWN" => 34, "END" => 35, "HOME" => 36,
        _ => return None,
    })
}

/// A key's name in keys.rs, by the number Flash gives it.
fn name(code: i32) -> Option<String> {
    Some(match code {
        9 => "Tab".into(), 13 => "Enter".into(), 16 => "Shift".into(), 17 => "Ctrl".into(), 32 => "Space".into(),
        37 => "Left".into(), 38 => "Up".into(), 39 => "Right".into(), 40 => "Down".into(),
        48..=57 | 65..=90 => char::from(code as u8).to_string(),
        96..=105 => format!("Pad {}", code - 96),
        188 => "Comma".into(), 190 => "Period".into(), 191 => "Slash".into(), 186 => "Semicolon".into(), 222 => "Quote".into(),
        _ => return None,
    })
}

/// A character that is typed, as the key it is on.
fn from_ascii(c: i32) -> i32 {
    if (97..=122).contains(&c) { c - 32 } else { c }
}

/// The numbers in `on (keyPress ...)`.
fn from_press(c: u8) -> i32 {
    match c {
        1 => 37, 2 => 39, 3 => 36, 4 => 35, 5 => 45, 6 => 46, 14 => 38, 15 => 40, 16 => 33, 17 => 34, 18 => 9, 19 => 27,
        c => from_ascii(i32::from(c)),
    }
}

/// Functions that are asked for a key: `isDown(37)`, `pressed("LEFT")`.
fn asks_for_key(name: &str) -> bool {
    ["isdown", "iskeydown", "keydown", "keyisdown", "pressed", "justpressed", "ispressed", "iskeypressed", "keypressed",
        "waspressed", "check", "iskey", "getkey", "keycheck", "checkkey", "key_down", "held", "ishit", "keyhit", "iskeyhit"]
        .iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// Something a script has on its stack.
#[derive(Clone, Debug, PartialEq)]
enum V {
    /// A number, and whether it came from `Key.SOMETHING`.
    Num(i32, bool),
    Str(String),
    /// The class with the names of the keys.
    Keys,
    /// The key that was pressed, by its number or by what it types.
    Code,
    Ascii,
    /// A variable or property.
    Named(String),
    /// What the function at hand was given, by its place.
    Param(usize),
    /// Where a scrambled script is, and what a comparison with that gives.
    Turn(i32),
    Known(bool),
    Other,
}

/// How close in a script two things are to be about each other.
const GROUP: usize = 14;
const NEAR: usize = 45;
/// The variable that leads through a scrambled script.
const TURN: &str = "\u{1}";
/// When to give up: a second or two on the MiSTer.
const MOST_STEPS: usize = 2_000_000;
const MOST_ABC: usize = 12_000_000;

/// A script that asks for more keys than this lists them all.
const ALL_KEYS: usize = 25;

/// How often a key is asked for, and what the names near it say.
type Asked = BTreeMap<i32, (u32, BTreeMap<Job, u32>)>;

#[derive(Default)]
pub struct Wanted {
    keys: Asked,
    /// It reads where the mouse is.
    mouse: bool,
    /// It has something to click.
    clicks: bool,
    /// It was made with a game engine or Adobe's components.
    engine: bool,
    /// Those of the script at hand.
    here: Asked,
    /// Numbers in variables like jumpKey, for when nothing better is found.
    maybe: Asked,
    /// Numbers that variables are given, and variables that hold the pressed key.
    nums: HashMap<String, HashSet<i32>>,
    codes: HashSet<String>,
    /// Tables of what is held, by key number.
    tables: HashSet<String>,
    /// Functions that are handed the pressed key: which parameter.
    handed: HashSet<(String, usize)>,
    /// Functions that look a key up: which parameter it is.
    takes: HashSet<(String, usize)>,
    /// The function at hand, and what it was given: a register or a name.
    inside: String,
    params: Vec<(u8, String, V)>,
    /// Keys from a file with the names they have there, and which names are used.
    listed: Vec<(i32, String)>,
    used: HashSet<String>,
    steps: usize,
    sums: HashMap<String, i32>,
    /// The parts of the script at hand that were gone through.
    blocks: HashSet<usize>,
    /// The second time round, when those are known.
    sure: bool,
    /// Keys asked for a moment ago, and where in the script.
    open: Vec<(i32, usize)>,
    at: usize,
}

fn add(to: &mut Asked, from: Asked) {
    for (key, (n, jobs)) in from {
        let entry = to.entry(key).or_default();
        entry.0 += n;
        for (job, n) in jobs {
            *entry.1.entry(job).or_default() += n;
        }
    }
}

impl Wanted {
    /// What the movie asks for, or else the ones that came with it.
    /// `data` is the movie unpacked, which can take seconds on the MiSTer.
    pub fn in_movie(movie: &crate::movie::Movie, data: &ruffle_core::tag_utils::SwfMovieData) -> Self {
        let first = Self::of(swf::SwfBuf { header: data.header().clone(), data: data.data().to_vec() });
        if !first.keys.is_empty() {
            return first;
        }
        movie.others().iter().filter_map(|swf| Some(Self::of(swf::decompress_swf(&swf[..]).ok()?))).find(|w| !w.keys.is_empty()).unwrap_or(first)
    }

    fn of(swf: swf::SwfBuf) -> Self {
        let mut all = Wanted::default();
        // Scrambled scripts would fill the log.
        tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), || {
            all.movie(&swf, 2);
        });
        let moves = |a: &Asked| a.contains_key(&37) && a.contains_key(&39) || a.contains_key(&65) && a.contains_key(&68);
        if !all.listed.is_empty() {
            // Those that nothing asks for are there from the start.
            all.keys.clear();
            let known = all.listed.iter().any(|(k, n)| *k > 40 && all.used.contains(n));
            for (key, name) in std::mem::take(&mut all.listed) {
                if !known || (37..=40).contains(&key) || all.used.contains(&name) {
                    let entry = all.keys.entry(key).or_default();
                    entry.0 += 1;
                    if let Some(job) = job_of(&name).filter(|_| !name.starts_with("action")) {
                        *entry.1.entry(job).or_default() += 1;
                    }
                }
            }
        } else if all.keys.is_empty() || !moves(&all.keys) && moves(&all.maybe) {
            let maybe = std::mem::take(&mut all.maybe);
            add(&mut all.keys, maybe);
        }
        all
    }

    /// A script is done.
    fn close(&mut self) {
        self.at += 1000;
        self.open.clear();
        self.blocks.clear();
        let here = std::mem::take(&mut self.here);
        if here.len() < ALL_KEYS {
            add(&mut self.keys, here);
        }
    }

    /// Stencyl keeps the keys in a file: `<key keyname="X" name="run" vk="88"/>`
    /// or `"keys": { "jump": ["Z"], ... }`.
    fn file(&mut self, data: &[u8]) {
        if data.len() > 4_000_000 {
            return;
        }
        if self.sure {
            if self.listed.is_empty() {
                return;
            }
            let names: HashSet<&[u8]> = self.listed.iter().map(|(_, n)| n.as_bytes()).collect();
            let quoted: HashSet<&[u8]> = data.split(|b| *b == b'"').filter(|w| names.contains(w)).collect();
            let used: Vec<String> = quoted.into_iter().map(|w| String::from_utf8_lossy(w).into_owned()).collect();
            // Not the list itself.
            if !used.is_empty() && !["<key ", "\"keys\""].iter().any(|w| String::from_utf8_lossy(data).contains(w)) {
                self.used.extend(used);
            }
            return;
        }
        let text = String::from_utf8_lossy(data);
        let value = |s: &str, name: &str| s.split_once(&format!(" {name}=\"")).and_then(|(_, r)| r.split_once('"')).map(|(v, _)| v.to_string());
        let mut found = Vec::new();
        if text.starts_with("<?xml") {
            for key in text.split("<key ").skip(1).map(|k| k.split('>').next().unwrap()) {
                let key = format!(" {key}");
                if let (Some(vk), Some(name)) = (value(&key, "vk").and_then(|v| v.parse().ok()), value(&key, "name")) {
                    found.push((vk, name));
                }
            }
        } else if let Some((_, keys)) = text.split_once("\"keys\": {").filter(|(before, _)| before.len() < 20_000) {
            for line in keys.split('}').next().unwrap().split("]") {
                let words: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
                if let [name, keys @ ..] = &words[..] {
                    found.extend(keys.iter().take(1).filter_map(|k| Some((constant(k)?, name.to_string()))));
                }
            }
        }
        self.listed.extend(found);
    }

    fn movie(&mut self, data: &swf::SwfBuf, depth: u32) {
        let has = |words: &[&str]| words.iter().any(|w| memchr::memmem::find(&data.data, w.as_bytes()).is_some());
        self.mouse |= has(&["_xmouse", "_ymouse", "mouseX", "mouseY", "onMouseDown", "startDrag"]);
        self.clicks |= has(&["onRelease", "onPress", "onMouse", "MouseEvent", "mouseDown"]);
        self.engine |= has(&["flixel", "flashpunk", "stencyl", "mx.core", "mx.managers", "fl.controls"]);
        let Ok(movie) = swf::parse_swf(data) else { return };
        let how = Avm1 { whole: &data.data, version: movie.header.version(), encoding: swf::SwfStr::encoding_for_version(movie.header.version()) };
        // The first time shows which variables hold keys, the second what is asked of them.
        for sure in [false, true] {
            (self.sure, self.steps) = (sure, 0);
            self.tags(&movie.tags, &how, depth);
        }
    }

    fn tags(&mut self, tags: &[Tag], how: &Avm1, depth: u32) {
        // Adobe's own components: __Packages.mx.managers.FocusManager
        let library: HashSet<u16> = tags.iter().filter_map(|t| if let Tag::ExportAssets(all) = t { Some(all) } else { None }).flatten()
            .filter(|a| a.name.to_string_lossy(how.encoding).strip_prefix("__Packages.").is_some_and(is_library)).map(|a| a.id).collect();
        for tag in tags {
            match tag {
                Tag::DoInitAction { id, .. } if library.contains(id) => {}
                Tag::DoAction(data) | Tag::DoInitAction { action_data: data, .. } => self.script1(data, how),
                Tag::DefineSprite(s) => self.tags(&s.tags, how, depth),
                Tag::PlaceObject(p) => {
                    for a in p.clip_actions.iter().flat_map(|c| &c.records) {
                        self.script1(a.action_data, how);
                        if let Some(k) = a.key_code {
                            self.press_block(from_press(k), a.action_data, how);
                        }
                    }
                }
                Tag::DefineButton(b) | Tag::DefineButton2(b) => {
                    self.clicks = true;
                    for a in &b.actions {
                        self.script1(a.action_data, how);
                        if let Some(k) = a.key_press() {
                            self.press_block(from_press(k.get()), a.action_data, how);
                        }
                    }
                }
                Tag::DoAbc(data) => self.abc(data),
                Tag::DoAbc2(abc) => self.abc(abc.data),
                // A movie packed in a movie, as preloaders do.
                Tag::DefineBinaryData(b) if depth > 0 && matches!(b.data.get(..3), Some(b"FWS" | b"CWS" | b"ZWS")) => {
                    if let Ok(data) = swf::decompress_swf(b.data) {
                        self.movie(&data, depth - 1);
                    }
                }
                Tag::DefineBinaryData(b) => self.file(b.data),
                _ => {}
            }
        }
    }

    // --- What the scripts tell ------------------------------------------

    fn want(&mut self, key: i32, hint: Option<Job>) {
        if !self.sure || !(8..=222).contains(&key) {
            return;
        }
        let at = self.at;
        // Those of one condition are for one thing; before it starts another.
        if self.open.last().is_some_and(|(_, last)| at - last > GROUP) {
            self.open.clear();
        }
        self.open.push((key, at));
        let entry = self.here.entry(key).or_default();
        entry.0 += 1;
        if let Some(job) = hint {
            *entry.1.entry(job).or_default() += 3;
            self.open.clear();
        }
    }

    /// A name that the script mentions.
    fn mention(&mut self, name: &str) {
        if self.open.is_empty() || !self.sure {
            return;
        }
        let at = self.at;
        if self.open.last().is_some_and(|(_, last)| at - last > NEAR) {
            self.open.clear();
            return;
        }
        if let Some(job) = job_of(name) {
            for (key, _) in std::mem::take(&mut self.open) {
                *self.here.entry(key).or_default().1.entry(job).or_default() += 1;
            }
        }
    }

    /// The keys a value can stand for, and what its name says.
    fn keys_in(&self, v: &V) -> (Vec<i32>, Option<Job>) {
        match v {
            V::Num(n, _) => (vec![*n], None),
            V::Named(n) => match self.nums.get(n) {
                Some(set) if set.len() <= 3 => (set.iter().copied().filter(|k| *k >= 8).collect(), job_of(n)),
                _ => (vec![], None),
            },
            V::Str(s) => (constant(s).into_iter().collect(), None),
            _ => (vec![], None),
        }
    }

    fn compare(&mut self, a: &V, b: &V) {
        if let (V::Code, V::Param(i)) | (V::Param(i), V::Code) = (a, b) {
            self.takes.insert((self.inside.clone(), *i));
        }
        let (code, other) = match (a, b) {
            (c @ (V::Code | V::Ascii), o) | (o, c @ (V::Code | V::Ascii)) => (c, o),
            _ => return,
        };
        if let V::Str(s) = other {
            // String.fromCharCode(...) == "a"
            if let [c] = s.as_bytes() {
                self.want(from_ascii(i32::from(*c)), None);
            }
            return;
        }
        let (keys, job) = self.keys_in(other);
        for k in keys {
            self.want(if *code == V::Ascii { from_ascii(k) } else { k }, job);
        }
    }

    fn assign(&mut self, name: &str, v: &V) {
        match v {
            V::Num(n, sure) => {
                if self.sure && (*sure || holds_key(name)) && self::name(*n).is_some_and(|_| *n < 48 || *n >= 65) {
                    let entry = self.maybe.entry(*n).or_default();
                    entry.0 += 1;
                    if let Some(job) = job_of(name) {
                        *entry.1.entry(job).or_default() += 1;
                    }
                }
                let set = self.nums.entry(name.into()).or_default();
                if set.len() < 5 {
                    set.insert(*n);
                }
            }
            V::Code => { self.codes.insert(name.into()); }
            // jumpKey = "SPACE"
            V::Str(s) if s.len() > 1 => if let Some(k) = constant(s) { self.assign(name, &V::Num(k, true)) },
            _ => {}
        }
    }

    fn call(&mut self, name: &str, args: &[V], out: bool) -> V {
        for (i, a) in args.iter().enumerate() {
            if *a == V::Code {
                self.handed.insert((name.into(), i));
            }
        }
        if name == "fromCharCode" && matches!(args, [V::Code | V::Ascii]) {
            return V::Ascii;
        }
        let asked = asks_for_key(name);
        let hint = || args.iter().find_map(|a| if let V::Str(s) = a { job_of(s) } else { None });
        for (i, a) in args.iter().enumerate() {
            let asked = asked || !self.takes.is_empty() && self.takes.contains(&(name.to_string(), i));
            if let (true, V::Param(p)) = (asked, a) {
                self.takes.insert((self.inside.clone(), *p));
            }
            // Input.define("jump", Key.X), and isDown(88).
            if asked || matches!(a, V::Num(_, true)) {
                let (keys, job) = self.keys_in(a);
                for k in keys {
                    self.want(k, job.or_else(hint));
                }
            }
        }
        if out { V::Other } else { V::Named(name.into()) }
    }

    fn member(&mut self, object: &V, name: &str) -> V {
        if matches!(name, "keyCode") {
            return V::Code;
        }
        if name == "charCode" {
            return V::Ascii;
        }
        match object {
            V::Keys => if let Some(k) = constant(name) { return V::Num(k, true) },
            // Flixel's FlxG.keys.LEFT
            V::Named(o) if o == "keys" => if let Some(k) = constant(name) {
                self.want(k, None);
                return V::Other;
            },
            _ => {}
        }
        if self.codes.contains(name) && self.nums.get(name).is_none_or(|s| s.len() <= 1) {
            return V::Code;
        }
        V::Named(name.into())
    }

    fn element(&mut self, object: &V, at: &V) -> V {
        if let V::Named(o) = object {
            if *at == V::Code {
                self.tables.insert(o.clone());
                return V::Other;
            }
            if self.tables.contains(o) {
                if let V::Param(i) = at {
                    self.takes.insert((self.inside.clone(), *i));
                }
                let (keys, job) = self.keys_in(at);
                for k in keys {
                    self.want(k, job);
                }
            }
        }
        V::Other
    }

    // --- ActionScript 1 and 2 -------------------------------------------

    fn press_block(&mut self, key: i32, data: &[u8], how: &Avm1) {
        self.at += 1000;
        self.want(key, None);
        self.block1(data, how, &Rc::default());
        self.close();
    }

    fn script1(&mut self, data: &[u8], how: &Avm1) {
        self.at += 1000;
        self.block1(data, how, &Rc::default());
        self.close();
    }

    fn block1(&mut self, data: &[u8], how: &Avm1, pool: &Rc<Vec<String>>) {
        // Jumps are followed: scrambled scripts have rubbish behind them. Some
        // are cut in bits that a variable named \x01 leads from one to the next;
        // that one is worked out.
        let start = data.as_ptr() as usize - how.whole.as_ptr() as usize;
        let end = start + data.len();
        // Each function once, or one that jumps to where it is made has no end.
        if !self.blocks.insert(start) {
            return;
        }
        let data = how.whole;
        let mut ways = vec![(start, pool.clone(), Vec::new(), None)];
        let mut seen = HashSet::default();
        let mut regs: HashMap<u8, V> = self.params.iter().filter(|p| p.0 > 0).map(|p| (p.0, p.2.clone())).collect();
        let text = |s: &swf::SwfStr| s.to_string_lossy(how.encoding);
        while let Some((from, mut pool, mut stack, mut turn)) = ways.pop() {
            let mut reader = swf::avm1::read::Reader::new(data, how.version);
            reader.seek_absolute(data, from);
            self.at += GROUP;
            while reader.pos(data) != end && !reader.get_ref().is_empty() && seen.insert((reader.pos(data), turn)) {
            self.steps += 1;
            if self.steps > MOST_STEPS {
                return;
            }
            let Ok(action) = reader.read_action() else { break };
            self.at += usize::from(turn.is_none() || !matches!(action, Act::Jump(_) | Act::If(_) | Act::Push(_) | Act::GetVariable | Act::SetVariable | Act::Not | Act::Equals | Act::Add | Act::Subtract));
            let mut pop = || stack.pop().unwrap_or(V::Other);
            match action {
                Act::ConstantPool(p) => pool = Rc::new(p.strings.iter().map(|s| text(s)).collect()),
                Act::Jump(j) => reader.seek(data, j.offset),
                Act::If(i) => {
                    match pop() {
                        V::Known(true) => { reader.seek(data, i.offset); continue }
                        V::Known(false) => continue,
                        _ => {}
                    }
                    let mut there = swf::avm1::read::Reader::new(reader.get_ref(), how.version);
                    std::mem::swap(&mut there, &mut reader);
                    there.seek(data, i.offset);
                    ways.push((there.pos(data), pool.clone(), stack.clone(), turn));
                }
                Act::End | Act::Return | Act::Throw | Act::Unknown(_) => break,
                Act::Push(p) => for v in p.values {
                    let v = match v {
                        Value::Int(n) => V::Num(n, false),
                        Value::Float(n) => V::Num(n as i32, false),
                        Value::Double(n) => V::Num(n as i32, false),
                        Value::Str(s) => V::Str(text(s)),
                        Value::ConstantPool(i) => pool.get(usize::from(i)).map_or(V::Other, |s| V::Str(s.clone())),
                        Value::Register(r) => regs.get(&r).cloned().unwrap_or(V::Other),
                        _ => V::Other,
                    };
                    if let V::Str(s) = &v {
                        self.mention(s);
                    }
                    stack.push(v);
                },
                Act::GetVariable => {
                    let v = match pop() {
                        V::Str(n) if n == "Key" => V::Keys,
                        V::Str(n) if n == TURN => turn.map_or(V::Other, V::Turn),
                        V::Str(n) if self.params.iter().any(|p| p.1 == n) => self.params.iter().find(|p| p.1 == n).unwrap().2.clone(),
                        V::Str(n) => self.member(&V::Other, &n),
                        _ => V::Other,
                    };
                    stack.push(v);
                }
                Act::GetMember => {
                    let (name, object) = (pop(), pop());
                    let v = match name {
                        V::Str(n) => self.member(&object, &n),
                        at => self.element(&object, &at),
                    };
                    stack.push(v);
                }
                Act::SetVariable | Act::DefineLocal => {
                    let (v, name) = (pop(), pop());
                    match (name, v) {
                        (V::Str(n), V::Turn(v) | V::Num(v, _)) if n == TURN => turn = Some(v),
                        (V::Str(n), v) => self.assign(&n, &v),
                        _ => {}
                    }
                }
                Act::SetMember => {
                    let (v, name, object) = (pop(), pop(), pop());
                    match name {
                        V::Str(n) => self.assign(&n, &v),
                        at => { self.element(&object, &at); }
                    }
                }
                Act::CallMethod | Act::CallFunction | Act::NewMethod | Act::NewObject => {
                    let name = pop();
                    let object = if matches!(action, Act::CallMethod | Act::NewMethod) { pop() } else { V::Other };
                    let n = if let V::Num(n, _) = pop() { n.clamp(0, 30) } else { 0 };
                    let args: Vec<V> = (0..n).map(|_| pop()).collect();
                    let v = match name {
                        V::Str(n) if object == V::Keys && n == "getCode" => V::Code,
                        V::Str(n) if object == V::Keys && n == "getAscii" => V::Ascii,
                        V::Str(n) if self.sums.contains_key(&n) => V::Num(self.sums[&n], false),
                        V::Str(n) => self.call(&n, &args, true),
                        _ => V::Other,
                    };
                    stack.push(v);
                }
                Act::Equals | Act::Equals2 | Act::StrictEquals | Act::StringEquals => {
                    let (a, b) = (pop(), pop());
                    self.compare(&a, &b);
                    stack.push(if let (V::Num(a, _), V::Turn(b)) = (a, b) { V::Known(a == b) } else { V::Other });
                }
                Act::StoreRegister(r) => { regs.insert(r.register, stack.last().cloned().unwrap_or(V::Other)); }
                Act::PushDuplicate => { let v = pop(); stack.extend([v.clone(), v]); }
                Act::StackSwap => { let (a, b) = (pop(), pop()); stack.extend([a, b]); }
                Act::Pop | Act::Trace | Act::DefineLocal2 => { pop(); }
                Act::Not => { let v = pop(); stack.push(if let V::Known(v) = v { V::Known(!v) } else { V::Other }); }
                Act::TypeOf | Act::Increment | Act::Decrement | Act::ToNumber | Act::ToInteger => { pop(); stack.push(V::Other); }
                Act::AsciiToChar => { let v = pop(); stack.push(if matches!(v, V::Code | V::Ascii) { V::Ascii } else { V::Other }); }
                Act::Add | Act::Add2 | Act::Subtract => {
                    let v = match (pop(), pop()) {
                        (V::Num(b, _), V::Num(a, _)) => V::Num(if matches!(action, Act::Subtract) { a.wrapping_sub(b) } else { a.wrapping_add(b) }, false),
                        (V::Num(b, _), V::Turn(a)) => V::Turn(if matches!(action, Act::Subtract) { a.wrapping_sub(b) } else { a.wrapping_add(b) }),
                        _ => V::Other,
                    };
                    stack.push(v);
                }
                Act::Multiply | Act::Divide | Act::Modulo | Act::And | Act::Or
                | Act::Less | Act::Less2 | Act::Greater | Act::BitAnd | Act::BitOr | Act::BitXor | Act::StringAdd
                | Act::StringLess | Act::StringGreater | Act::InstanceOf => { pop(); pop(); stack.push(V::Other); }
                Act::GotoLabel(l) => self.mention(&text(l.label)),
                // Where a scrambled script starts: a sum in a function without a real name.
                Act::DefineFunction(f) if f.name.as_bytes().first().is_some_and(|c| *c < 32) => {
                    if let Some(n) = sum(f.actions, how) {
                        self.sums.insert(text(f.name), n);
                    }
                }
                Act::DefineFunction(f) => {
                    self.mention(&text(f.name));
                    let params: Vec<_> = f.params.iter().map(|p| (0, text(p))).collect();
                    self.function1(f.actions, how, &pool, &mut stack, &text(f.name), params);
                }
                Act::DefineFunction2(f) => {
                    self.mention(&text(f.name));
                    let params: Vec<_> = f.params.iter().map(|p| (p.register_index.map_or(0, |r| r.get()), text(p.name))).collect();
                    self.function1(f.actions, how, &pool, &mut stack, &text(f.name), params);
                }
                Act::With(w) => { pop(); self.block1(w.actions, how, &pool); }
                Act::Try(t) => {
                    self.block1(t.try_body, how, &pool);
                    if let Some((_, c)) = t.catch_body {
                        self.block1(c, how, &pool);
                    }
                }
                _ => {}
            }
            }
        }
    }

    fn function1(&mut self, data: &[u8], how: &Avm1, pool: &Rc<Vec<String>>, stack: &mut Vec<V>, name: &str, params: Vec<(u8, String)>) {
        // A method has its name on the stack.
        let called = match stack.last() {
            Some(V::Str(s)) if name.is_empty() => s.clone(),
            _ => name.to_string(),
        };
        let given = params.into_iter().enumerate().map(|(i, (register, n))| {
            (register, n, if self.handed.contains(&(called.clone(), i)) { V::Code } else { V::Param(i) })
        }).collect();
        let was = (std::mem::replace(&mut self.inside, called), std::mem::replace(&mut self.params, given));
        self.at += 100;
        self.block1(data, how, pool);
        self.at += 100;
        (self.inside, self.params) = was;
        if name.is_empty() {
            stack.push(V::Other);
        }
    }

    // --- ActionScript 3 -------------------------------------------------

    fn abc(&mut self, data: &[u8]) {
        if data.len() > MOST_ABC {
            return;
        }
        let Ok(abc) = swf::avm2::read::Reader::new(data).read() else { return };
        let names = Names::of(&abc);
        for (_, name) in &self.listed {
            if names.strings.iter().any(|s| s == name) {
                self.used.insert(name.clone());
            }
        }
        let all = || abc.instances.iter().flat_map(|i| &i.traits)
            .chain(abc.classes.iter().flat_map(|c| &c.traits))
            .chain(abc.scripts.iter().flat_map(|s| &s.traits));
        let mut called: HashMap<u32, &str> = HashMap::default();
        for t in all() {
            let Some(n) = names.get(t.name) else { continue };
            match &t.kind {
                TraitKind::Method { method, .. } => { called.insert(method.as_u30(), n); }
                TraitKind::Slot { value: Some(v), .. } | TraitKind::Const { value: Some(v), .. } => {
                    if let Some(v) = names.default(*v) {
                        self.assign(n, &V::Num(v, false));
                    }
                }
                _ => {}
            }
        }
        let mut library = HashSet::default();
        for (i, c) in abc.instances.iter().zip(&abc.classes) {
            if names.package(i.name).is_some_and(is_library) {
                library.extend([i.init_method.as_u30(), c.init_method.as_u30()]);
                library.extend(i.traits.iter().chain(&c.traits).filter_map(|t| match &t.kind {
                    TraitKind::Method { method, .. } | TraitKind::Getter { method, .. } | TraitKind::Setter { method, .. } => Some(method.as_u30()),
                    _ => None,
                }));
            }
        }
        for body in abc.method_bodies.iter().filter(|b| !library.contains(&b.method.as_u30())) {
            self.body(body, &names, called.get(&body.method.as_u30()).copied().unwrap_or(""));
            self.close();
        }
    }

    fn body(&mut self, body: &MethodBody, names: &Names, called: &str) {
        let code = &body.code[..];
        let mut ways: Vec<(usize, Vec<V>)> = body.exceptions.iter().map(|e| (e.target_offset as usize, vec![V::Other])).chain([(0, Vec::new())]).collect();
        let mut seen = vec![false; code.len()];
        let mut locals: HashMap<u32, V> = HashMap::default();
        self.inside = called.to_string();
        for i in 0..6 {
            let v = if self.handed.contains(&(called.to_string(), i)) { V::Code } else { V::Param(i) };
            locals.insert(i as u32 + 1, v);
        }
        while let Some((from, mut stack)) = ways.pop() {
            if from >= code.len() {
                continue;
            }
            let mut reader = swf::avm2::read::Reader::new(code);
            reader.seek_absolute(code, from);
            self.at += GROUP;
            loop {
            let start = reader.pos(code);
            if start >= code.len() || std::mem::replace(&mut seen[start], true) {
                break;
            }
            self.steps += 1;
            if self.steps > MOST_STEPS {
                return;
            }
            let Ok(op) = reader.read_op() else { break };
            let after = reader.pos(code);
            let to = |offset: i32| usize::try_from(after as i64 + i64::from(offset)).unwrap_or(usize::MAX);
            self.at += 1;
            let mut pop = || stack.pop().unwrap_or(V::Other);
            match op {
                Op::PushByte { value } => stack.push(V::Num(i32::from(value as i8), false)),
                Op::PushShort { value } => stack.push(V::Num(i32::from(value), false)),
                Op::PushInt { value } => stack.push(V::Num(names.int(value), false)),
                Op::PushUint { value } => stack.push(V::Num(names.uint(value), false)),
                Op::PushDouble { value } => stack.push(V::Num(names.double(value), false)),
                Op::PushString { value } => {
                    let s = names.string(value).to_string();
                    self.mention(&s);
                    stack.push(V::Str(s));
                }
                Op::PushTrue | Op::PushFalse | Op::PushNull | Op::PushUndefined | Op::PushNaN | Op::PushNamespace { .. }
                | Op::GetGlobalScope | Op::GetScopeObject { .. } | Op::GetOuterScope { .. } | Op::NewActivation
                | Op::NewFunction { .. } | Op::NewCatch { .. } | Op::FindDef { .. } | Op::HasNext2 { .. }
                | Op::GetGlobalSlot { .. } => stack.push(V::Other),
                Op::FindProperty { index } | Op::FindPropStrict { index } => {
                    names.pops(index, &mut pop);
                    stack.push(V::Other);
                }
                Op::GetLex { index } => {
                    let v = match names.get(index) {
                        Some(n) if is_key_class(n) => V::Keys,
                        Some(n) => { self.mention(n); self.member(&V::Other, n) }
                        None => V::Other,
                    };
                    stack.push(v);
                }
                Op::GetProperty { index } => {
                    let late = names.late(index).then(&mut pop);
                    let object = pop();
                    let v = match (late, names.get(index)) {
                        (Some(at), _) => self.element(&object, &at),
                        (None, Some(n)) if is_key_class(n) => V::Keys,
                        (None, Some(n)) => { self.mention(n); self.member(&object, n) }
                        _ => V::Other,
                    };
                    stack.push(v);
                }
                Op::SetProperty { index } | Op::InitProperty { index } => {
                    let v = pop();
                    let late = names.late(index).then(&mut pop);
                    let object = pop();
                    match (late, names.get(index)) {
                        (Some(at), _) => {
                            self.element(&object, &at);
                            // binds[RIGHT] = Keyboard.RIGHT
                            if matches!(v, V::Num(_, true)) {
                                self.assign(if let V::Named(n) = &at { n } else { "" }, &v);
                            }
                        }
                        (None, Some(n)) => { self.mention(n); self.assign(n, &v); }
                        _ => {}
                    }
                }
                Op::CallProperty { index, num_args } | Op::CallPropLex { index, num_args } | Op::CallPropVoid { index, num_args }
                | Op::ConstructProp { index, num_args } | Op::CallSuper { index, num_args } | Op::CallSuperVoid { index, num_args } => {
                    let mut args: Vec<V> = (0..num_args.min(60)).map(|_| pop()).collect();
                    args.reverse();
                    names.pops(index, &mut pop);
                    pop();
                    let mut v = V::Other;
                    if let Some(n) = names.get(index) {
                        // int(e.keyCode)
                        v = if let ("int" | "uint" | "Number", [one]) = (n, &args[..]) { one.clone() } else {
                            let v = self.call(n, &args, true);
                            self.mention(n);
                            v
                        };
                    }
                    if !matches!(op, Op::CallPropVoid { .. } | Op::CallSuperVoid { .. }) {
                        stack.push(v);
                    }
                }
                Op::Call { num_args } => { for _ in 0..num_args.min(60) + 2 { pop(); } stack.push(V::Other); }
                Op::CallMethod { num_args, .. } | Op::CallStatic { num_args, .. } | Op::Construct { num_args } => {
                    for _ in 0..num_args.min(60) + 1 { pop(); }
                    stack.push(V::Other);
                }
                Op::ConstructSuper { num_args } => for _ in 0..num_args.min(60) + 1 { pop(); },
                Op::NewArray { num_args } => { for _ in 0..num_args.min(500) { if let v @ V::Num(_, true) = pop() { self.assign("", &v); } } stack.push(V::Other); }
                Op::NewObject { num_args } => { for _ in 0..num_args.min(500) * 2 { pop(); } stack.push(V::Other); }
                Op::Equals | Op::StrictEquals => {
                    let (a, b) = (pop(), pop());
                    self.compare(&a, &b);
                    stack.push(V::Other);
                }
                Op::IfEq { offset } | Op::IfNe { offset } | Op::IfStrictEq { offset } | Op::IfStrictNe { offset } => {
                    let (a, b) = (pop(), pop());
                    self.compare(&a, &b);
                    ways.push((to(offset), stack.clone()));
                }
                Op::IfGe { offset } | Op::IfGt { offset } | Op::IfLe { offset } | Op::IfLt { offset } | Op::IfNge { offset }
                | Op::IfNgt { offset } | Op::IfNle { offset } | Op::IfNlt { offset } => {
                    pop();
                    pop();
                    ways.push((to(offset), stack.clone()));
                }
                Op::IfTrue { offset } | Op::IfFalse { offset } => {
                    pop();
                    ways.push((to(offset), stack.clone()));
                }
                Op::Jump { offset } => match to(offset) {
                    there if there < code.len() => reader.seek_absolute(code, there),
                    _ => break,
                },
                Op::ReturnValue | Op::ReturnVoid | Op::Throw => break,
                Op::LookupSwitch(s) => {
                    // switch (e.keyCode), as Haxe writes it.
                    if pop() == V::Code {
                        for (i, _) in s.case_offsets.iter().enumerate().filter(|(_, to)| **to != s.default_offset) {
                            self.want(i as i32, None);
                        }
                        self.open.clear();
                    }
                    for offset in s.case_offsets.iter().rev().chain([&s.default_offset]) {
                        ways.push(((start as i64 + i64::from(*offset)).max(0) as usize, stack.clone()));
                    }
                    break;
                }
                Op::GetLocal { index } => stack.push(locals.get(&index).cloned().unwrap_or(V::Other)),
                Op::SetLocal { index } => { let v = pop(); locals.insert(index, v); }
                Op::GetSlot { index } => { pop(); stack.push(locals.get(&(1000 + index)).cloned().unwrap_or(V::Other)); }
                Op::SetSlot { index } => { let v = pop(); pop(); locals.insert(1000 + index, v); }
                Op::Kill { index } => { locals.remove(&index); }
                Op::Dup => { let v = pop(); stack.extend([v.clone(), v]); }
                Op::Swap => { let (a, b) = (pop(), pop()); stack.extend([a, b]); }
                Op::Pop | Op::PopScope | Op::PushScope | Op::PushWith
                | Op::SetGlobalSlot { .. } => if !matches!(op, Op::PopScope) { pop(); },
                Op::Add | Op::AddI | Op::Subtract | Op::SubtractI | Op::Multiply | Op::MultiplyI | Op::Divide | Op::Modulo
                | Op::BitAnd | Op::BitOr | Op::BitXor | Op::LShift | Op::RShift | Op::URShift | Op::LessThan | Op::LessEquals
                | Op::GreaterThan | Op::GreaterEquals | Op::In | Op::InstanceOf | Op::IsTypeLate | Op::AsTypeLate
                | Op::HasNext | Op::NextName | Op::NextValue => { pop(); pop(); stack.push(V::Other); }
                Op::Not | Op::TypeOf | Op::Increment | Op::IncrementI | Op::Decrement | Op::DecrementI | Op::Negate
                | Op::NegateI | Op::BitNot | Op::IsType { .. } | Op::NewClass { .. } | Op::GetSuper { .. } => { pop(); stack.push(V::Other); }
                Op::SetSuper { .. } => { pop(); pop(); }
                _ => {}
            }
            }
        }
    }

    // --- The pad ----------------------------------------------------------

    /// For the log: the keys, how often, and what for.
    /// Whether the player needs a mouse, as far as can be told: nothing moves
    /// with keys and there is something to click, or it reads where the mouse
    /// is. Engines do that in every game, so theirs does not count.
    pub fn wants_mouse(&self) -> bool {
        let moves = [[37, 39], [38, 40], [65, 68]].iter().any(|two| two.iter().all(|k| self.keys.contains_key(k)));
        self.mouse && !(moves && self.engine) || self.clicks && !moves
    }

    pub fn list(&self) -> String {
        let one = |(k, (n, jobs)): (&i32, &(u32, BTreeMap<Job, u32>))| {
            format!("{}x{n}{}", name(*k).unwrap_or(k.to_string()), jobs.iter().map(|(j, n)| format!(" {j:?}{n}")).collect::<String>())
        };
        self.keys.iter().map(one).collect::<Vec<_>>().join(", ")
    }

    /// Lines as in layouts.txt; none if the usual controls do.
    pub fn layout(&self) -> String {
        let has = |k: char| self.keys.contains_key(&(k as i32));
        let job = |k: i32| self.keys.get(&k).and_then(|(_, jobs)| jobs.iter().max_by_key(|(j, n)| (**n, **j != Job::Other)).map(|(j, _)| *j));
        let arrows = [37, 39].iter().filter(|k| self.keys.contains_key(k)).count() == 2;
        // Moving left and right is asked for equally often; actions may be more.
        let often = |k: char| self.keys.get(&(k as i32)).map_or(0, |(n, _)| *n);
        let letters = has('A') && has('D') && (has('W') || !arrows && has('S')) && (!arrows || often('A').max(often('S')) <= 3 * often('D'));
        let mut pads: Vec<(&str, String)> = Vec::new();
        if letters && !arrows {
            for (button, key) in [("Up", 'W'), ("Down", 'S'), ("Left", 'A'), ("Right", 'D')] {
                if has(key) {
                    pads.push((button, key.to_string()));
                }
            }
        }
        // Keys that do something, the likeliest first.
        const FIRST: &str = " ZXCASDVFJKLGHQEWR";
        let rank = |k: i32| match k {
            17 => 4,
            16 => 8,
            _ => FIRST.chars().position(|c| c as i32 == k).map_or(40, |p| p * 2),
        };
        let mut rest: Vec<i32> = self.keys.keys().copied().filter(|k| {
            let moves = (37..=40).contains(k) || letters && [65, 68, 83, 87].contains(k);
            let known = matches!(k, 16 | 17 | 32 | 65..=90 | 188 | 190 | 191);
            // Pause, mute and the like, by their usual letters if nothing says so.
            let aside = job(*k) == Some(Job::Other) || job(*k).is_none() && matches!(k, 77 | 80 | 79 | 72 | 81 | 82);
            known && !moves && !aside
        }).collect();
        if rest.is_empty() {
            rest = self.keys.keys().copied().filter(|k| (65..=90).contains(k) && !matches!(k, 77 | 80 | 79 | 72 | 81 | 82) && !(letters && [65, 68, 83, 87].contains(k))).collect();
        }
        rest.sort_by_key(|k| (rank(*k), *k));
        if rest.len() > 12 {
            // Typing, or a list of all keys.
            rest.retain(|k| job(*k).is_some() || matches!(k, 16 | 17 | 32));
        }
        let taken = |pads: &Vec<(&str, String)>, b: &str| pads.iter().any(|(p, _)| *p == b);
        const WANT: [(Job, &[&str]); 8] = [
            (Job::Jump, &["A"]), (Job::Attack, &["X", "B"]), (Job::Second, &["B", "Y"]), (Job::Special, &["Y", "B"]),
            (Job::Use, &["B", "Y"]), (Job::Guard, &["LB", "B"]), (Job::Run, &["RB", "LB"]), (Job::Switch, &["LB", "RB"]),
        ];
        for (what, buttons) in WANT {
            for k in rest.clone().into_iter().filter(|k| job(*k) == Some(what)) {
                let Some(b) = buttons.iter().find(|b| !taken(&pads, b)) else { break };
                pads.push((*b, name(k).unwrap()));
                rest.retain(|r| *r != k);
                // Another key for the same thing can do without a button.
                if what == Job::Jump {
                    rest.retain(|r| job(*r) != Some(what));
                }
            }
        }
        if !taken(&pads, "A") {
            // Jumping with Up, or else the first thing there is.
            let up = if letters && !arrows { 87 } else { 38 };
            let down = if letters && !arrows { 83 } else { 40 };
            // Up without Down is a jump, or what makes it go.
            if job(up) == Some(Job::Jump) || self.keys.contains_key(&up) && !self.keys.contains_key(&down) {
                pads.push(("A", name(up).unwrap()));
            } else if !rest.is_empty() {
                pads.push(("A", name(rest.remove(0)).unwrap()));
            } else if let Some((_, k)) = pads.iter().find(|(b, _)| ["X", "B", "Y"].contains(b)).cloned() {
                pads.push(("A", k));
            } else if self.keys.contains_key(&up) {
                pads.push(("A", name(up).unwrap()));
            }
        }
        for k in rest {
            let Some(b) = ["X", "B", "Y", "LB", "RB"].into_iter().find(|b| !taken(&pads, b)) else { break };
            pads.push((b, name(k).unwrap()));
        }
        // What was found may not be all. A usual key that had to go takes the
        // place of one that is there twice now.
        const USUAL: [(&str, &str); 5] = [("A", "Space"), ("B", "Ctrl"), ("X", "Z"), ("Y", "X"), ("LB", "Shift")];
        let there = |k: &str| pads.iter().any(|(_, p)| p == k);
        let twice = USUAL.iter().filter(|(b, k)| !taken(&pads, b) && there(k));
        let gone = USUAL.iter().filter(|(b, k)| taken(&pads, b) && !there(k));
        let more: Vec<_> = twice.zip(gone).map(|((b, _), (_, k))| (*b, (*k).to_owned())).collect();
        pads.extend(more);
        pads.into_iter().map(|(b, k)| format!("{b} = {k}\n")).collect()
    }
}

/// What a function gives back that only works something out.
fn sum(data: &[u8], how: &Avm1) -> Option<i32> {
    let mut reader = swf::avm1::read::Reader::new(data, how.version);
    let (mut stack, mut kept) = (Vec::new(), 0);
    loop {
        match reader.read_action().ok()? {
            Act::Push(p) => stack.extend(p.values.iter().map(|v| match v {
                Value::Int(n) => *n,
                Value::Double(n) => *n as i32,
                Value::Bool(b) => i32::from(*b),
                _ => 0,
            })),
            Act::GetVariable => { stack.pop()?; stack.push(kept); }
            Act::SetVariable => { kept = stack.pop()?; stack.pop()?; }
            Act::If(_) => { stack.pop()?; }
            Act::Jump(_) => {}
            Act::Return => return stack.pop(),
            action => {
                let (b, a) = (stack.pop()?, stack.pop()?);
                stack.push(match action {
                    Act::Add | Act::Add2 => a.wrapping_add(b),
                    Act::Subtract => a.wrapping_sub(b),
                    Act::Multiply => a.wrapping_mul(b),
                    Act::Modulo => a.checked_rem(b)?,
                    _ => return None,
                });
            }
        }
    }
}

/// Code that comes with many movies and knows keys that the movie does not use.
fn is_library(package: &str) -> bool {
    const START: [&str; 32] = ["fl", "mx", "spark", "flashx", "org.flixel", "flixel", "net.flashpunk", "com.haxepunk", "haxepunk", "starling",
        "feathers", "com.bit101", "com.adobe", "com.greensock", "gs", "mochi", "com.newgrounds", "playerio", "Box2D", "org.casalib", "away3d",
        "com.junkbyte", "com.demonsters", "nme", "lime", "openfl", "haxe", "box2D", "stencyl", "com.stencyl", "nape", "Playtomic"];
    START.iter().any(|s| package.strip_prefix(s).is_some_and(|rest| rest.is_empty() || rest.starts_with('.')))
}

/// "jumpKey", "KEYBIND_RIGHT", "upButtonVal", "k_left"
fn holds_key(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["key", "button", "btn", "control", "k_"].iter().any(|w| n.contains(w))
        && !["width", "height", "count", "num", "delay", "time", "alpha", "size", "speed", "pos", "space", "frame"].iter().any(|w| n.contains(w))
}

fn is_key_class(name: &str) -> bool {
    matches!(name, "Keyboard" | "Key" | "KeyCode" | "KeyCodes" | "Keys" | "FlxKey" | "KEY" | "KeyboardKey" | "Keycodes")
}

struct Avm1<'a> {
    /// The movie that the scripts are in: scrambled ones jump from one to another.
    whole: &'a [u8],
    version: u8,
    encoding: &'static swf::Encoding,
}

/// The names and numbers of an ABC block.
struct Names<'a> {
    abc: &'a AbcFile,
    strings: Vec<String>,
}

impl<'a> Names<'a> {
    fn of(abc: &'a AbcFile) -> Self {
        Self { abc, strings: abc.constant_pool.strings.iter().map(|s| String::from_utf8_lossy(s).into_owned()).collect() }
    }

    fn at<T>(list: &[T], i: u32) -> Option<&T> {
        list.get((i as usize).checked_sub(1)?)
    }

    fn string(&self, i: Index<String>) -> &str {
        Self::at(&self.strings, i.as_u30()).map_or("", |s| s)
    }

    fn int(&self, i: Index<i32>) -> i32 {
        Self::at(&self.abc.constant_pool.ints, i.as_u30()).copied().unwrap_or(0)
    }

    fn uint(&self, i: Index<u32>) -> i32 {
        Self::at(&self.abc.constant_pool.uints, i.as_u30()).map_or(0, |n| *n as i32)
    }

    fn double(&self, i: Index<f64>) -> i32 {
        Self::at(&self.abc.constant_pool.doubles, i.as_u30()).map_or(0, |n| *n as i32)
    }

    fn default(&self, v: DefaultValue) -> Option<i32> {
        match v {
            DefaultValue::Int(i) => Some(self.int(i)),
            DefaultValue::Uint(i) => Some(self.uint(i)),
            DefaultValue::Double(i) => Some(self.double(i)),
            _ => None,
        }
    }

    fn multiname(&self, i: Index<Multiname>) -> Option<&Multiname> {
        Self::at(&self.abc.constant_pool.multinames, i.as_u30())
    }

    fn get(&self, i: Index<Multiname>) -> Option<&str> {
        match self.multiname(i)? {
            Multiname::QName { name, .. } | Multiname::QNameA { name, .. } | Multiname::RTQName { name }
            | Multiname::RTQNameA { name } | Multiname::Multiname { name, .. } | Multiname::MultinameA { name, .. } => Some(self.string(*name)),
            _ => None,
        }
    }

    fn package(&self, i: Index<Multiname>) -> Option<&str> {
        let Multiname::QName { namespace, .. } = self.multiname(i)? else { return None };
        match Self::at(&self.abc.constant_pool.namespaces, namespace.as_u30())? {
            Namespace::Namespace(n) | Namespace::Package(n) | Namespace::PackageInternal(n) => Some(self.string(*n)),
            // Not public: "org.flixel:FlxGame"
            Namespace::Private(n) => self.string(*n).split(':').next(),
            _ => None,
        }
    }

    /// The name comes from the stack: `held[37]`.
    fn late(&self, i: Index<Multiname>) -> bool {
        matches!(self.multiname(i), Some(Multiname::MultinameL { .. } | Multiname::MultinameLA { .. }))
    }

    fn pops(&self, i: Index<Multiname>, pop: &mut impl FnMut() -> V) {
        if self.late(i) {
            pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_tell_what_a_key_is_for() {
        for (name, job) in [("jump", Job::Jump), ("isPlayerJumping", Job::Jump), ("fire_gun", Job::Attack), ("KEY_SHOOT", Job::Attack),
            ("pauseGame", Job::Other), ("grenades", Job::Second), ("firing", Job::Attack), ("hitting", Job::Attack)] {
            assert_eq!(job_of(name), Some(job), "{name}");
        }
        for name in ["user", "white", "gotoAndStop", "runtime", "because", "", "architect"] {
            assert_eq!(job_of(name), None, "{name}");
        }
    }

    fn layout(keys: &[(i32, Option<Job>)]) -> String {
        let mut w = Wanted { sure: true, ..Wanted::default() };
        for (k, job) in keys {
            w.at += 1000;
            w.want(*k, *job);
        }
        w.close();
        w.layout().replace('\n', ";")
    }

    #[test]
    fn keys_find_their_buttons() {
        let arrows = [(37, None), (39, None), (38, None), (40, None)];
        let with = |more: &[(i32, Option<Job>)]| layout(&[&arrows[..], more].concat());
        assert_eq!(with(&[]), "A = Up;");
        // Jumping goes on A, whatever its key.
        assert_eq!(with(&[(32, Some(Job::Attack)), (90, Some(Job::Jump)), (80, None)]), "A = Z;X = Space;");
        assert_eq!(with(&[(90, None), (88, None)]), "A = Z;X = X;Y = Space;");
        let mut up = arrows;
        up[2].1 = Some(Job::Jump);
        assert_eq!(layout(&[&up[..], &[(32, Some(Job::Attack))]].concat()), "X = Space;A = Up;");
        assert_eq!(layout(&[(65, None), (68, None), (87, None), (83, None), (32, None)]), "Up = W;Down = S;Left = A;Right = D;A = Space;");
        // One player on the arrows and one on the letters.
        assert_eq!(with(&[(65, None), (68, None), (87, None), (83, None), (32, None)]), "A = Space;");
    }
}
