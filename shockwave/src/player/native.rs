//! What the web page does for the engine in a browser: the launch line, the files, the built-in font.
use super::{bitmap::bitmap::{get_system_default_palette, Bitmap, PaletteRef}, font::BitmapFont, reserve_player_mut};
use std::{cell::RefCell, path::{Path, PathBuf}, rc::Rc};
use url::Url;

type Files = Box<dyn Fn(&str) -> Option<Vec<u8>>>;
thread_local! {
    static FILES: RefCell<Option<Files>> = RefCell::new(None);
    static MOVIES: RefCell<Vec<String>> = RefCell::new(Vec::new());
}

/// Where files come from: called with "www.site.com/folder/file.dcr". `movies`: every movie of the game, named the same way.
pub fn set_files(f: Files, movies: Vec<String>) {
    FILES.with(|s| *s.borrow_mut() = Some(f));
    MOVIES.with(|s| *s.borrow_mut() = movies);
}
fn is_movie(p: &str) -> bool { let p = p.to_lowercase(); [".dcr", ".dir", ".dxr"].iter().any(|e| p.split(['?', '#']).next().unwrap().ends_with(e)) }
/// Every movie under `root`, for `set_files`.
pub fn movies(root: &Path) -> Vec<String> {
    let (mut out, mut todo) = (Vec::new(), vec![root.to_path_buf()]);
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { todo.push(p) } else if is_movie(&p.to_string_lossy()) { out.push(p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")) }
        }
    }
    out.sort();
    out
}

/// `rel` under `root`, whatever the case of its letters.
pub fn find(root: &Path, rel: &str) -> Option<PathBuf> {
    let p = root.join(rel);
    if p.is_file() { return Some(p); }
    let mut at = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." { return None; }
        at = if at.join(part).exists() { at.join(part) } else {
            std::fs::read_dir(&at).ok()?.flatten().find(|e| e.file_name().to_string_lossy().to_lowercase() == part.to_lowercase())?.path()
        };
    }
    at.is_file().then_some(at)
}
/// A file a movie asks for. Error 4 is what a browser gives for a file that is not there.
pub fn fetch(url: &Url) -> super::net_task::NetResult {
    // A movie gets the files of its game, never those of the machine.
    if url.scheme() == "file" { return Err(4); }
    let path = percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy().replace("/@/", "/");
    let host = url.host_str().unwrap_or("");
    let bare = host.strip_prefix("www.").unwrap_or(host);
    let got = FILES.with(|f| {
        let f = f.borrow();
        let f = f.as_ref()?;
        let hosts = [host.to_string(), bare.to_string(), format!("www.{bare}")];
        let all = |path: &str| hosts.iter().find_map(|h| f(&format!("{h}{path}")));
        all(&path).or_else(|| all(path.strip_suffix(".dcr")?)).or_else(|| {
            let dot = path.rfind('.')?;
            let ext = path[dot + 1..].to_ascii_lowercase();
            if !matches!(ext.as_str(), "cct" | "cxt" | "cst") { return None; }
            ["cct", "cxt", "cst"].iter().filter(|e| **e != ext)
                .find_map(|e| all(&format!("{}.{e}", &path[..dot])))
        })
    });
    if got.is_none() { log::warn!("not in the game's files: {url}"); }
    let script = {
        let p = path.to_ascii_lowercase();
        p.contains("/cgi-bin/")
            || [".pl", ".php", ".php3", ".php4", ".phtml", ".cgi", ".asp", ".aspx", ".jsp", ".cfm", ".dll"]
                .iter().any(|e| p.ends_with(e))
    };
    if got.is_none() && script { return Ok(Vec::new()); }
    got.ok_or(4)
}

#[derive(Default, Debug, PartialEq)]
pub struct Launch { pub address: String, pub params: Vec<(String, String)>, pub code: String, pub before: String, pub go: Option<u32> }
/// The words of a launch line; "quoted words" may hold spaces and \".
fn words(s: &str) -> Vec<String> {
    let (mut out, c, mut i) = (Vec::new(), s.chars().collect::<Vec<_>>(), 0);
    while i < c.len() {
        if c[i].is_whitespace() { i += 1; continue; }
        let mut w = String::new();
        if c[i] == '"' {
            i += 1;
            while i < c.len() && c[i] != '"' {
                if c[i] == '\\' && c.get(i + 1) == Some(&'"') { i += 1; }
                w.push(c[i]); i += 1;
            }
            i += 1;
        } else {
            while i < c.len() && !c[i].is_whitespace() { w.push(c[i]); i += 1; }
        }
        out.push(w);
    }
    out
}
/// "http://site/movie.dcr --setExternalParam a b --do code ...": what the old Shockwave projector was started with.
pub fn launch(line: &str) -> Launch {
    let (mut l, w) = (Launch::default(), words(line));
    let (mut set, mut code, mut before, at) = (Vec::new(), Vec::new(), Vec::new(), std::cell::Cell::new(0));
    let quote = |c: &str| if c.contains('"') { c.to_string() } else { c.replace('\'', "\"") };
    while at.get() < w.len() {
        let i = at.get();
        let next = || { at.set(at.get() + 1); w.get(at.get()).cloned().unwrap_or_default() };
        let Some(flag) = w[i].strip_prefix("--").map(|f| f.to_lowercase()) else {
            if l.address.is_empty() && w[i].contains("://") { l.address = w[i].clone(); }
            at.set(i + 1); continue;
        };
        match flag.as_str() {
            "do" => code.push(quote(&next())),
            "dobefore" => before.push(quote(&next())),
            "go" => l.go = next().parse().ok(),
            "setexternalparam" => { let k = next(); let v = next(); l.params.push((k, v)); }
            "setthemoviepath" | "setthemoviename" | "settheenvironment_shockmachineversion" | "settheplatform" | "settherunmode"
            | "settheenvironment_productbuildversion" | "settheproductversion" | "settheenvironment_osversion" => set.push(format!("{flag}(\"{}\")", next().replace('"', ""))),
            "settheenvironment_shockmachine" | "setthemachinetype" | "forcetheexitlock" | "forcethesafeplayer" => set.push(format!("{flag}({})", next().parse::<i32>().unwrap_or(0))),
            "disablegotonetmovie" | "disablegotonetpage" => set.push(format!("{flag}()")),
            _ => if w.get(i + 1).is_some_and(|n| !n.starts_with("--")) { next(); },
        }
        at.set(at.get() + 1);
    }
    let host = l.address.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("").to_lowercase();
    crate::io::encoding::JAPANESE.store(host.ends_with(".jp"), std::sync::atomic::Ordering::Relaxed);
    // Lines that need the projector's own extra script (it only keeps a movie going) can't run here.
    code.retain(|c| !c.contains("newScriptMember") && !c.starts_with("global _"));
    set.append(&mut code);
    l.code = set.join("\n");
    l.before = before.join("\n");
    l
}
/// How long the movie's own file is.
pub fn movie_size() -> i32 { (SIZE.load(std::sync::atomic::Ordering::Relaxed) as i32).max(1) }
/// Loads the movie of a launch line. `run_movie_init` comes next.
pub async fn load(l: &Launch) -> Result<(), String> {
    let mut more = Vec::new();
    let (url, data) = movie(&l.address, &mut more)?;
    let name = percent_encoding::percent_decode_str(url.path().rsplit('/').next().unwrap_or("")).decode_utf8_lossy().to_string();
    let base = url.join(".").map_err(|e| e.to_string())?.to_string();
    let dir = crate::director::file::read_director_file_bytes(&data, &name, &base).map_err(|e| format!("{name}: {e:?}"))?;
    SIZE.store(data.len(), std::sync::atomic::Ordering::Relaxed);
    drop(data);
    system_font();
    let text = |s: &String| (!s.is_empty()).then(|| s.clone());
    reserve_player_mut(|p| {
        p.external_params = l.params.iter().cloned().collect();
        for (k, v) in more { p.external_params.entry(k).or_insert(v); }
        // The address of a movie may carry parameters too.
        for (k, v) in url.query_pairs() { p.external_params.entry(k.to_string()).or_insert(v.to_string()); }
        // A movie whose web page gave it settings runs as the browser plug-in did: some
        // read those settings only then (w3dpatch samples). Without them it runs as a
        // projector, because site-locked games refuse to start as a plug-in with no
        // page settings (Candystand's Life Savers). A launch line can say otherwise
        // with --setTheRunMode.
        if p.env_overrides.run_mode.is_none() && !p.external_params.is_empty() { p.env_overrides.run_mode = Some("Plugin".to_string()); }
        (p.startup_do, p.startup_do_before, p.startup_go) = (text(&l.code), text(&l.before), l.go);
        p.is_playing = true;
        p.is_script_paused = false;
    });
    super::run_startup_do_before().await;
    unsafe { crate::player::player_mut().load_movie_from_dir(dir).await };
    Ok(())
}
/// The engine's own small font, for text whose font is nowhere to be found.
pub fn system_font() {
    let data = include_bytes!("../../../public/charmap-system.png");
    let Ok(i) = image::load_from_memory(data) else { return };
    let i = i.to_rgba8();
    let bitmap = Bitmap {
        width: i.width() as u16, height: i.height() as u16, data: i.into_raw(), bit_depth: 32, original_bit_depth: 32,
        palette_ref: PaletteRef::BuiltIn(get_system_default_palette()), matte: None, use_alpha: false, trim_white_space: false, was_trimmed: false, version: 0,
    };
    reserve_player_mut(|p| {
        if p.font_manager.system_font.is_some() { return; }
        let (w, h) = (bitmap.width / 18, bitmap.height / 7);
        let font = BitmapFont {
            bitmap_ref: p.bitmap_manager.add_bitmap(bitmap), char_width: 5, char_height: 7, grid_columns: 18, grid_rows: 7,
            grid_cell_width: w, grid_cell_height: h, first_char_num: 32, char_offset_x: 1, char_offset_y: 1,
            font_name: "System".to_string(), font_size: 12, font_style: 0, char_widths: None, pfr_native_size: 0,
        };
        let f = Rc::new(font);
        let n = p.font_manager.font_counter;
        p.font_manager.font_counter += 1;
        p.font_manager.fonts.insert(n, f.clone());
        p.font_manager.font_cache.insert("system".to_string(), f.clone());
        p.font_manager.system_font = Some(f);
    });
}

/// The movie a starter movie has put in a window, and whether it has opened it.
static WINDOW: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static OPENED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What `go` really has to do: after a window was opened, its movie is shown instead.
pub fn go_args(args: &Vec<super::DatumRef>) -> Vec<super::DatumRef> {
    use crate::director::lingo::datum::Datum;
    if OPENED.swap(false, std::sync::atomic::Ordering::Relaxed) {
        if let Some(name) = WINDOW.lock().unwrap().take() {
            return reserve_player_mut(|p| vec![p.alloc_datum(Datum::Int(1)), p.alloc_datum(Datum::String(name))]);
        }
    }
    args.clone()
}

/// Commands the engine does not know. None: really unknown.
pub fn missing(name: super::symbols::symbol::Symbol, args: &Vec<super::DatumRef>) -> Option<Result<super::DatumRef, super::ScriptError>> {
    use crate::director::lingo::datum::Datum;
    let int = |n: i32| Some(Ok(reserve_player_mut(|p| p.alloc_datum(Datum::Int(n)))));
    match name.to_string().to_lowercase().as_str() {
        "startdropfile" | "closedropfile" => int(0),
        "quit" | "shutdown" | "restart" => Some(super::handlers::movie::MovieHandlers::halt(args)),
        "windowpresent" => int(WINDOW.lock().unwrap().is_some() as i32),
        "open" if args.len() == 1 && WINDOW.lock().unwrap().is_some() => { OPENED.store(true, std::sync::atomic::Ordering::Relaxed); Some(Ok(super::DatumRef::Void)) }
        "window" if args.len() == 1 && super::reserve_player_ref(|p| p.movie.file_name.to_lowercase().contains("wrapper")) => {
            let name = super::reserve_player_ref(|p| p.get_datum(&args[0]).string_value().ok()).filter(|n| !n.is_empty());
            if name.is_some() { *WINDOW.lock().unwrap() = name; }
            Some(Ok(super::DatumRef::Void))
        }
        "move_cursor" if args.len() == 2 => Some(reserve_player_mut(|p| {
            p.mouse_loc = (p.get_datum(&args[0]).int_value()?, p.get_datum(&args[1]).int_value()?);
            if p.cursor_is_hidden { p.wants_pointer_lock = true; }
            Ok(super::DatumRef::Void)
        })),
        "clickon" => int(CLICK_ON.load(std::sync::atomic::Ordering::Relaxed)),
        "channel" if args.len() == 1 => Some(reserve_player_mut(|p| p.get_datum(&args[0]).int_value().map(|n| p.alloc_datum(Datum::SpriteRef(n as i16))))),
        // No other windows, and no files of the PC's own.
        "window" => Some(Ok(super::DatumRef::Void)),
        "getnthfilenameinfolder" => Some(Ok(reserve_player_mut(|p| p.alloc_datum(Datum::String(String::new()))))),
        "getosdirectory" => Some(Ok(reserve_player_mut(|p| p.alloc_datum(Datum::String("C:\\WINDOWS".into()))))),
        "getlatestnetid" => int(reserve_player_mut(|p| p.net_manager.get_last_task_id().unwrap_or(0)) as i32),
        n @ ("markerlist" | "keycode") => Some(reserve_player_mut(|p| p.get_movie_prop(super::symbols::symbol::Symbol::from_str(n)))),
        "fontlist" => Some(Ok(fonts())),
        "joygetnumattacheddevs" => int(0),
        "paletteindex" if args.len() == 1 => Some(super::handlers::types::TypeHandlers::color(args)),
        "pointtoword" | "pointtoline" | "pointtoitem" | "pointtoparagraph" if args.len() == 2 => Some(point_to(&name.to_string(), &args[0], &args[1])),
        "erase" if args.len() == 1 => Some(super::handlers::datum_handlers::cast_member_ref::CastMemberRefHandlers::call(&args[0], name, &Vec::new())),
        "intersects" if args.len() == 2 => Some(super::handlers::datum_handlers::sprite::SpriteDatumHandlers::call(&args[0], "intersects", &vec![args[1].clone()])),
        "close" | "minimize" | "maximize" | "movetoback" | "movetofront" if args.len() < 2 => Some(Ok(super::DatumRef::Void)),
        "proplist" if args.is_empty() => Some(Ok(reserve_player_mut(|p| p.alloc_datum(Datum::PropList(Default::default(), false))))),
        "movie" if args.is_empty() => Some(Ok(reserve_player_mut(|p| p.alloc_datum(Datum::MovieRef)))),
        "puppetpalette" | "installmenu" | "trace" | "cachedocverify" | "cachesize" | "clearcache" | "switchcolordepth" | "netstatus" | "browsername" | "proxyserver" => Some(Ok(super::DatumRef::Void)),
        // Nothing here can speak.
        "voiceinitialize" | "voicecount" | "voicespeak" | "voicestate" | "voicewordpos" | "voicegetvolume" | "voicegetrate" | "voicegetpitch" => int(0),
        "voicestop" | "voicepause" | "voiceresume" | "voiceset" | "voicesetvolume" | "voicesetrate" | "voicesetpitch" => Some(Ok(super::DatumRef::Void)),
        _ if !args.is_empty() => {
            use super::handlers::datum_handlers::{transform3d::*, vector::*};
            match reserve_player_mut(|p| p.get_datum(&args[0]).clone()) {
                Datum::Vector(_) => Some(VectorDatumHandlers::call(&args[0], name, &args[1..].to_vec())),
                Datum::Transform3d(_) => Some(Transform3dDatumHandlers::call(&args[0], name, &args[1..])),
                _ => None,
            }
        }
        "ticks" => Some(reserve_player_mut(|p| p.get_movie_prop(super::symbols::symbol::Symbol::from_str("ticks")))),
        _ => None,
    }
}
static SIZE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Movie properties the engine doesn't know.
pub fn movie_prop(name: &str) -> i32 {
    if name.eq_ignore_ascii_case("movieFileSize") { return SIZE.load(std::sync::atomic::Ordering::Relaxed) as i32; }
    log::warn!("unknown movie property: the {name}");
    0
}
/// "set the P of sprite N=V" (or "to V") written as "sprite(N).P = V".
pub fn old_set(code: &str) -> String {
    let code = &dotted(code);
    let low = code.to_ascii_lowercase();
    // "set x = 5": the word may be left away. (Not with "to", which is read elsewhere.)
    let first = low.lines().next().unwrap_or("");
    if low.starts_with("set ") && !low.contains(" of sprite ") && first.contains('=') && !first.split('=').next().unwrap().contains(" to ") {
        return code[4..].trim_start().to_string();
    }
    let Some(rest) = low.strip_prefix("set the ") else { return code.to_string() };
    let Some(at) = rest.find(" of sprite ") else { return code.to_string() };
    let (prop, n) = (&code[8..8 + at], &code[8 + at + 11..]);
    let cut = n.find('=').map(|i| (i, i + 1)).into_iter().chain(n.to_ascii_lowercase().find(" to ").map(|i| (i, i + 4))).min();
    match cut {
        Some((a, b)) if !code.contains('\n') && !code.contains('\r') => format!("sprite({}).{} = {}", n[..a].trim(), prop.trim(), n[b..].trim()),
        _ => code.to_string(),
    }
}
/// Commands that may be written as `_player.command()` as well.
pub fn player_has(name: super::symbols::symbol::Symbol) -> bool {
    matches!(name.to_string().to_lowercase().as_str(), "externalparamname" | "externalparamvalue" | "externalparamcount" | "quit" | "halt" | "alert" | "windowpresent")
}

/// name="value" pairs of an HTML tag.
fn attributes(tag: &str) -> Vec<(String, String)> {
    let (c, mut i, mut out) = (tag.chars().collect::<Vec<_>>(), 0, Vec::new());
    while i < c.len() {
        if !(c[i].is_alphanumeric() || c[i] == '_') { i += 1; continue; }
        let mut k = String::new();
        while i < c.len() && (c[i].is_alphanumeric() || "_-:".contains(c[i])) { k.push(c[i]); i += 1; }
        while i < c.len() && c[i].is_whitespace() { i += 1; }
        if c.get(i) != Some(&'=') { continue; }
        i += 1;
        while i < c.len() && c[i].is_whitespace() { i += 1; }
        // \" : the tag is written out by a script.
        if c.get(i) == Some(&'\\') { i += 1; }
        let q = c.get(i).copied().filter(|q| *q == '"' || *q == '\'');
        if q.is_some() { i += 1; }
        let mut v = String::new();
        while i < c.len() && match q { Some(q) => c[i] != q, None => !c[i].is_whitespace() && c[i] != '>' } { v.push(c[i]); i += 1; }
        i += 1;
        if q.is_some() && v.ends_with('\\') { v.pop(); }
        out.push((k, v.replace("&amp;", "&").replace("&quot;", "\"")));
    }
    out
}
/// Tags called `name` in a page.
fn tags(page: &str, low: &str, name: &str) -> Vec<Vec<(String, String)>> {
    let mut out = Vec::new();
    for (i, _) in low.match_indices(&format!("<{name}")) {
        let s = &page[i + 1 + name.len()..];
        if !s.starts_with(|c: char| c.is_whitespace()) { continue; }
        let mut quote = None;
        let end = s.char_indices().find(|(_, c)| {
            if quote == Some(*c) { quote = None } else if quote.is_none() && (*c == '"' || *c == '\'') { quote = Some(*c) }
            quote.is_none() && *c == '>'
        }).map_or(s.find('>').unwrap_or(s.len()), |e| e.0);
        out.push(attributes(&s[..end]));
    }
    out
}
fn has<'a>(t: &'a [(String, String)], k: &str) -> Option<&'a str> { t.iter().find(|a| a.0.eq_ignore_ascii_case(k)).map(|a| a.1.as_str()) }
/// The movie at an address, or the one inside the web page there. `more`: what the page tells the movie.
fn movie(address: &str, more: &mut Vec<(String, String)>) -> Result<(Url, Vec<u8>), String> {
    let first = Url::parse(address).ok();
    let (mut todo, mut seen) = (Vec::from_iter(first.clone()), Vec::new());
    while let Some(u) = todo.pop() {
        if seen.contains(&u) || seen.len() > 8 { continue; }
        seen.push(u.clone());
        let mut got = fetch(&u);
        for name in ["index.html", "index.htm", "default.htm"] {
            if got.is_err() && u.path().ends_with('/') { got = u.join(name).map_err(|_| 4).and_then(|u| fetch(&u)); }
        }
        let Ok(d) = got else { continue };
        if d.starts_with(b"RIFX") || d.starts_with(b"XFIR") { return Ok((u, d)); }
        let page: String = d.iter().map(|b| *b as char).collect();
        let low = page.to_ascii_lowercase();
        for t in tags(&page, &low, "embed") {
            let Some(s) = has(&t, "src").and_then(|s| u.join(s).ok()) else { continue };
            if !(is_movie(s.path()) || has(&t, "type").is_some_and(|t| t.contains("director"))) { continue; }
            if let Ok(d) = fetch(&s) { more.extend(t.into_iter().filter(|a| !a.0.eq_ignore_ascii_case("type"))); return Ok((s, d)); }
        }
        let params: Vec<(String, String)> = tags(&page, &low, "param").iter().filter_map(|t| Some((has(t, "name")?.to_string(), has(t, "value")?.to_string()))).collect();
        if let Some((s, d)) = params.iter().filter(|p| is_movie(&p.1)).find_map(|p| { let s = u.join(&p.1).ok()?; Some((s.clone(), fetch(&s).ok()?)) }) {
            more.extend(params);
            return Ok((s, d));
        }
        for f in ["frame", "iframe"] { for t in tags(&page, &low, f) { todo.extend(has(&t, "src").and_then(|s| u.join(s).ok())); } }
        // A movie named somewhere in a script.
        for w in page.split(|c: char| "\"'()<>=\\ \t\r\n".contains(c)).filter(|w| is_movie(w)) {
            let Ok(s) = u.join(w) else { continue };
            if let Ok(d) = fetch(&s) { more.extend(params); return Ok((s, d)); }
        }
    }
    // Nothing says which: the game's own movie, the one nearest to the page.
    let want = first.map(|u| format!("{}{}", u.host_str().unwrap_or(""), u.path()).to_lowercase()).unwrap_or_default();
    let near = |m: &String| m.to_lowercase().chars().zip(want.chars()).take_while(|(a, b)| a == b).count();
    let all = MOVIES.with(|m| m.borrow().clone());
    let best = all.iter().map(near).max().ok_or(format!("{address}: no movie among the game's files"))?;
    let m = all.iter().find(|m| near(m) == best).unwrap();
    let u = Url::parse(&format!("http://{m}")).map_err(|e| format!("{m}: {e}"))?;
    fetch(&u).map(|d| (u, d)).map_err(|_| format!("{m} can't be read"))
}

/// What is on the stage now, for finding out why a game shows nothing.
pub fn stage() -> String {
    crate::player::reserve_player_ref(|p| {
        let mut o = format!("playhead {}\n", p.movie.current_frame);
        if std::env::var("SCORE").is_ok() {
            let sc = &p.movie.score;
            for l in &sc.frame_labels { o += &format!("  label {} '{}'\n", l.frame_num, l.label); }
            for (f, t) in &sc.tempo_channel_data { o += &format!("  tempo at {} mode {} value {} wait {} flags {}\n", f + 1, t.tempo, t.tempo_cue_point, t.wait_flags, t.channel_flags); }
            for (f, c, d) in &sc.sound_channel_data { o += &format!("  sound at {} channel {} member {}\n", f + 1, c, d.cast_member); }
            let mut last = String::new();
            for f in 1..=200 {
                let s = sc.get_script_in_frame(f).map(|r| format!("{}:{}", r.cast_lib, r.cast_member)).unwrap_or_default();
                if s != last { o += &format!("  frame {f} script {s}\n"); last = s; }
            }
        }
        for c in &p.movie.score.channels {
            let s = &c.sprite;
            let Some(m) = &s.member else { continue };
            if m.cast_member <= 0 { continue; }
            let kind = p.movie.cast_manager.find_member_by_ref(m).map(|x| format!("{:?} '{}'", x.member_type.member_type_id(), x.name)).unwrap_or("no such member".into());
            o += &format!("  {} {}:{} {kind} at {},{} size {}x{} ink {} blend {}{}\n", c.number, m.cast_lib, m.cast_member, s.loc_h, s.loc_v, s.width, s.height, s.ink, s.blend, if s.visible { "" } else { " HIDDEN" });
            if let (Ok(names), Some(w)) = (std::env::var("PLACES"), p.movie.cast_manager.find_member_by_ref(m).and_then(|x| x.member_type.as_shockwave3d())) {
                for (n, t) in w.runtime_state.node_transforms.iter() {
                    if names.split(',').any(|x| x == "*" || n.to_string().eq_ignore_ascii_case(x)) { o += &format!("      place {n} {:.2?}\n", t); }
                }
            }
            if let Some(scene) = p.movie.cast_manager.find_member_by_ref(m).and_then(|x| x.member_type.as_shockwave3d()).and_then(|w| w.parsed_scene.clone()) {
                for mo in scene.motions.iter().filter(|x| x.tracks.len() == 1 && !x.tracks[0].keyframes.is_empty()) {
                    let t = &mo.tracks[0];
                    let (a, b) = (&t.keyframes[0], t.keyframes.last().unwrap());
                    let n = scene.nodes.iter().find(|n| n.name == t.bone_name);
                    o += &format!("      motion {} for {} {:?} node {:.1?} keys {} first {:.1?} q {:.2?} last {:.1?} {:.2}s\n", mo.name, t.bone_name, n.map(|n| (n.node_type.clone(), n.parent_name.to_string())), n.map(|n| n.transform), t.keyframes.len(),
                        [a.pos_x, a.pos_y, a.pos_z], [a.rot_x, a.rot_y, a.rot_z, a.rot_w], [b.pos_x, b.pos_y, b.pos_z], b.time);
                }
            }
            if let Some(t) = p.movie.cast_manager.find_member_by_ref(m).and_then(|x| x.member_type.as_text()) {
                o += &format!("      text {}x{} wrap {} box {:?} font {} {} line {} above {} below {} tabs {} parts {:?} paragraphs {:?}\n", t.width, t.height, t.word_wrap, t.box_type, t.font, t.font_size, t.fixed_line_space, t.top_spacing, t.bottom_spacing, t.tab_stops.len(),
                    t.html_styled_spans.iter().take(12).map(|s| (s.text.chars().take(24).collect::<String>(), s.style.font_face.clone(), s.style.font_size, s.style.bold)).collect::<Vec<_>>(), t.par_infos.iter().take(3).collect::<Vec<_>>());
                o += &format!("      runs {:?} spacing {:?} sizes {:?}\n", t.par_runs.iter().map(|r| (r.position, r.par_info_index)).collect::<Vec<_>>(), t.par_infos.iter().map(|i| i.line_spacing).collect::<Vec<_>>(),
                    t.html_styled_spans.iter().map(|s| (s.text.clone(), s.style.font_size)).collect::<Vec<_>>());
            }
        }
        o
    })
}

/// The stage as it is now, on a picture that is used again and again.
pub fn draw_stage(b: &mut Option<crate::player::bitmap::bitmap::Bitmap>) {
    use crate::player::bitmap::bitmap::{get_system_default_palette, Bitmap, PaletteRef};
    crate::player::reserve_player_mut(|p| {
        let (w, h) = (p.movie.rect.width() as u16, p.movie.rect.height() as u16);
        // The stage window is the movie's own size here (a web page gave the
        // player its size; left at its start value, "stretch to fit" movies
        // shrank into a corner -- Harry Potter Catch the Pixies).
        if w > 1 && h > 1 { p.stage_size = (w as u32, h as u32); }
        if b.as_ref().is_none_or(|b| (b.width, b.height) != (w, h)) {
            *b = Some(Bitmap::new(w, h, 32, 32, 0, PaletteRef::BuiltIn(get_system_default_palette())));
        }
        crate::rendering::stage_picture(p, b.as_mut().unwrap());
    })
}

type Get = Box<dyn Fn(&str) -> Option<String>>;
type Set = Box<dyn Fn(&str, &str)>;
thread_local!(static PREFS: RefCell<Option<(Get, Set)>> = const { RefCell::new(None) });
/// Where getPref and setPref keep what a movie saves.
pub fn set_prefs(get: Get, set: Set) { PREFS.set(Some((get, set))) }
pub fn pref(name: &str) -> Option<String> { PREFS.with_borrow(|p| p.as_ref().and_then(|p| (p.0)(name))) }
pub fn set_pref(name: &str, value: &str) { PREFS.with_borrow(|p| if let Some(p) = p { (p.1)(name, value) }) }

/// Runs a line of Lingo inside the running movie, for finding faults.
pub fn say(code: String) {
    crate::player::spawn_player_local(async move { if let Err(e) = crate::player::eval::eval_lingo_command(code).await { log::warn!("say: {}", e.message); } });
}

/// The sprite "the clickOn" speaks of: the topmost one with a script where the button went down.
pub static CLICK_ON: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// A physics property under the spelling the handlers know: Lingo doesn't tell Active from active.
pub fn body_prop(name: &str) -> std::borrow::Cow<'_, str> {
    const MIXED: [&str; 22] = [
        "angularDamping", "angularMomentum", "angularVelocity", "axisAffinity", "axisMotion", "centerOfMass", "halfExtents", "halfHeight",
        "isPinned", "isSleeping", "linearDamping", "linearLimit", "linearMomentum", "linearVelocity", "maxDistance", "normalMotion",
        "pointA", "pointB", "restLength", "sleepMode", "sleepThreshold", "userData",
    ];
    if !name.bytes().any(|b| b.is_ascii_uppercase()) && !MIXED.iter().any(|m| m.eq_ignore_ascii_case(name)) { return name.into(); }
    if let Some(m) = MIXED.iter().find(|m| m.eq_ignore_ascii_case(name)) { return (*m).into(); }
    const PLAIN: [&str; 16] = ["active", "pinned", "position", "rotation", "mass", "restitution", "friction", "force", "torque", "corrector", "name", "shape", "type", "radius", "orientation", "damping"];
    match PLAIN.iter().find(|m| m.eq_ignore_ascii_case(name)) { Some(m) => (*m).into(), None => name.into() }
}

/// crop(member, rect): the member's picture becomes that part of it; its registration point stays where it is in the picture.
pub fn crop(member: &super::DatumRef, rect: &super::DatumRef) -> Result<super::DatumRef, super::ScriptError> {
    use crate::director::lingo::datum::Datum;
    use super::{cast_member::CastMemberType, ScriptError};
    let image = reserve_player_mut(|p| {
        let Datum::CastMember(r) = p.get_datum(member).clone() else { return Ok(None) };
        let m = p.movie.cast_manager.find_member_by_ref(&r).ok_or_else(|| ScriptError::new("crop: member not found".to_string()))?;
        let CastMemberType::Bitmap(b) = &m.member_type else { return Err(ScriptError::new("crop needs a bitmap member".to_string())) };
        let image = b.image_ref;
        Ok(Some((r, image, p.alloc_datum(Datum::BitmapRef(image)))))
    })?;
    use super::handlers::datum_handlers::bitmap::BitmapDatumHandlers;
    let Some((r, old, image)) = image else { return BitmapDatumHandlers::crop(member, &vec![rect.clone()]) };
    let part = BitmapDatumHandlers::crop(&image, &vec![rect.clone()])?;
    reserve_player_mut(|p| {
        let new = *p.get_datum(&part).to_bitmap_ref()?;
        let (at, _) = p.get_datum(rect).to_rect_inline()?;
        let Some(bitmap) = p.bitmap_manager.get_bitmap(new).cloned() else { return Ok(super::DatumRef::Void) };
        let (w, h) = (bitmap.width, bitmap.height);
        p.bitmap_manager.replace_bitmap(old, bitmap);
        if let Some(m) = p.movie.cast_manager.find_mut_member_by_ref(&r) {
            if let CastMemberType::Bitmap(b) = &mut m.member_type {
                b.info.width = w;
                b.info.height = h;
                b.reg_point = (b.reg_point.0 - at[0] as i16, b.reg_point.1 - at[1] as i16);
                m.reg_point = (b.reg_point.0 as i32, b.reg_point.1 as i32);
            }
        }
        Ok(super::DatumRef::Void)
    })
}

/// A model and a group may share a name, and most of the 3D code looks a name up in one list: the models have to come first.
pub fn models_first(nodes: &mut Vec<crate::director::chunks::w3d::types::W3dNode>) {
    use crate::director::chunks::w3d::types::W3dNodeType::Model;
    let models: std::collections::HashSet<_> = nodes.iter().filter(|n| n.node_type == Model).map(|n| n.name).collect();
    let mut last_model = std::collections::HashMap::new();
    for (i, n) in nodes.iter().enumerate() { if n.node_type == Model { last_model.insert(n.name, i); } }
    if !nodes.iter().enumerate().any(|(i, n)| n.node_type != Model && last_model.get(&n.name).is_some_and(|m| *m > i)) { return; }
    let (after, mut first): (Vec<_>, Vec<_>) = std::mem::take(nodes).into_iter().partition(|n| n.node_type != Model && models.contains(&n.name));
    first.extend(after);
    *nodes = first;
}

type Corners = [Vec<[i32; 4]>; 3];
#[derive(Clone)]
struct Face { id: usize, member: crate::player::cast_lib::CastMemberRef, key: super::symbols::symbol::Symbol, mesh: usize, face: usize }
thread_local! {
    static LAST_FACE: RefCell<Option<Face>> = const { RefCell::new(None) };
    static TOUCHING: RefCell<Vec<((i32, i32, super::symbols::symbol::Symbol, usize, usize), Rc<Vec<Vec<Corners>>>)>> = const { RefCell::new(Vec::new()) };
}

/// Remembers which face of a mesh this list of three corners is, for "face[i].neighbor".
pub fn face_served(list: super::DatumRef, member: &crate::player::cast_lib::CastMemberRef, key: super::symbols::symbol::Symbol, mesh: usize, face: usize) -> super::DatumRef {
    if let super::DatumRef::Ref(id, ..) = &list {
        let id = *id as usize;
        LAST_FACE.with(|l| *l.borrow_mut() = Some(Face { id, member: member.clone(), key, mesh, face }));
    }
    list
}

/// face[i].neighbor: for each corner, the faces across the edge opposite of it as [mesh, face, its corner, flipped].
pub fn neighbors(player: &mut super::DirPlayer, list: &super::DatumRef) -> Option<super::DatumRef> {
    use crate::director::lingo::datum::{Datum, DatumType};
    let super::DatumRef::Ref(id, ..) = list else { return None };
    let f = LAST_FACE.with(|l| l.borrow().clone()).filter(|f| f.id == *id as usize)?;
    let scene = player.movie.cast_manager.find_member_by_ref(&f.member)?.member_type.as_shockwave3d()?.parsed_scene.clone()?;
    let meshes: Vec<(&[[f32; 3]], &[[u32; 3]])> = match scene.clod_meshes.get(&f.key) {
        Some(m) => m.iter().map(|m| (&m.positions[..], &m.faces[..])).collect(),
        None => {
            let mut raw: Vec<_> = scene.raw_meshes.iter().filter(|m| m.name == f.key).collect();
            raw.sort_by_key(|m| m.chain_index);
            raw.into_iter().map(|m| (&m.positions[..], &m.faces[..])).collect()
        }
    };
    let what = (f.member.cast_lib, f.member.cast_member, f.key, meshes.iter().map(|m| m.0.len()).sum(), meshes.iter().map(|m| m.1.len()).sum());
    let known = TOUCHING.with(|t| t.borrow().iter().find(|t| t.0 == what).map(|t| t.1.clone()));
    let all = known.unwrap_or_else(|| {
        let all = Rc::new(touching(&meshes));
        TOUCHING.with(|t| { let mut t = t.borrow_mut(); if t.len() >= 32 { t.remove(0); } t.push((what, all.clone())); });
        all
    });
    let corners = all.get(f.mesh)?.get(f.face)?;
    let mut out = std::collections::VecDeque::new();
    for corner in corners {
        let mut faces = std::collections::VecDeque::new();
        for n in corner {
            let four = n.iter().map(|v| player.alloc_datum(Datum::Int(*v))).collect();
            faces.push_back(player.alloc_datum(Datum::List(DatumType::List, four, false)));
        }
        out.push_back(player.alloc_datum(Datum::List(DatumType::List, faces, false)));
    }
    Some(player.alloc_datum(Datum::List(DatumType::List, out, false)))
}

/// Which faces share an edge, by where the corners are (corners are doubled where materials meet).
fn touching(meshes: &[(&[[f32; 3]], &[[u32; 3]])]) -> Vec<Vec<Corners>> {
    let spot = |m: usize, v: u32| meshes[m].0.get(v as usize).map_or([0u32; 3], |p| p.map(|c| (c + 0.0).to_bits()));
    let mut edges: std::collections::HashMap<_, Vec<(usize, usize, usize, bool)>> = std::collections::HashMap::new();
    let edge = |m: usize, f: &[u32; 3], k: usize| {
        let (a, b) = (spot(m, f[(k + 1) % 3]), spot(m, f[(k + 2) % 3]));
        if a <= b { ((a, b), true) } else { ((b, a), false) }
    };
    for (m, (_, faces)) in meshes.iter().enumerate() {
        for (i, f) in faces.iter().enumerate() {
            for k in 0..3 {
                let (e, up) = edge(m, f, k);
                if e.0 != e.1 { edges.entry(e).or_default().push((m, i, k, up)); }
            }
        }
    }
    meshes.iter().enumerate().map(|(m, (_, faces))| faces.iter().enumerate().map(|(i, f)| {
        std::array::from_fn(|k| {
            let (e, up) = edge(m, f, k);
            edges.get(&e).into_iter().flatten().filter(|n| (n.0, n.1) != (m, i))
                .map(|n| [n.0 as i32 + 1, n.1 as i32 + 1, n.2 as i32 + 1, (n.3 == up) as i32]).collect()
        })
    }).collect()).collect()
}

/// channel(n).makeScriptedSprite(member, loc) and removeScriptedSprite().
pub fn scripted_sprite(datum: &super::DatumRef, args: &Vec<super::DatumRef>, make: bool) -> Result<super::DatumRef, super::ScriptError> {
    use crate::director::lingo::datum::Datum;
    let n = reserve_player_mut(|p| p.get_datum(datum).to_sprite_ref())?;
    let flags = reserve_player_mut(|p| vec![p.alloc_datum(Datum::Int(n as i32)), p.alloc_datum(Datum::Int(make as i32))]);
    super::handlers::movie::MovieHandlers::puppet_sprite(&flags)?;
    if make {
        for (what, arg) in ["member", "loc"].into_iter().zip(args) {
            let value = reserve_player_mut(|p| p.get_datum(arg).clone());
            super::score::sprite_set_prop(n, super::symbols::symbol::Symbol::from_str(what), value)?;
        }
    }
    Ok(datum.clone())
}

/// a × b, both stored by columns.
pub fn times(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}

thread_local! { static LOOPS: std::cell::RefCell<Vec<super::cast_lib::CastMemberRef>> = const { std::cell::RefCell::new(Vec::new()) }; }
/// Film loops being entered, so that one that holds itself is entered once.
pub fn enter_loop(member: &super::cast_lib::CastMemberRef) -> bool {
    LOOPS.with_borrow_mut(|l| if l.contains(member) { false } else { l.push(member.clone()); true })
}
pub fn leave_loop() { LOOPS.with_borrow_mut(|l| { l.pop(); }); }

/// The number of a letter in the one-byte alphabet movies were written with.
pub fn letter(c: char) -> i32 {
    if (c as u32) < 128 { return c as i32; }
    let mut b = [0; 4];
    let (bytes, _, lost) = encoding_rs::WINDOWS_1252.encode(c.encode_utf8(&mut b));
    if lost || bytes.len() != 1 { c as i32 } else { bytes[0] as i32 }
}
pub fn from_letter(n: u8) -> char {
    let bytes = [n];
    let text = encoding_rs::WINDOWS_1252.decode_without_bom_handling(&bytes).0;
    text.chars().next().unwrap_or(n as char)
}
/// A file of the game, by the name or address a script gives.
pub fn read(name: &str) -> Option<Vec<u8>> {
    let url = reserve_player_mut(|p| {
        let name = name.replace('\\', "/");
        Url::parse(&name).ok().filter(|u| u.has_host()).or_else(|| p.net_manager.base_path.as_ref()?.join(&name).ok())
    })?;
    fetch(&url).ok()
}
/// sprite.pointToLine(point) and its kind: which line, word or item of the text is there; -1 for none.
pub fn point_to(what: &str, sprite: &super::DatumRef, point: &super::DatumRef) -> Result<super::DatumRef, super::ScriptError> {
    use super::cast_member::CastMemberType;
    use crate::director::lingo::datum::Datum;
    reserve_player_mut(|p| {
        let n = p.get_datum(sprite).to_sprite_ref()?;
        let (at, _) = p.get_datum(point).to_point_inline()?;
        let c = super::compute_char_at(p, n, at[0] as i32, at[1] as i32);
        let text = p.movie.score.get_sprite(n).and_then(|s| s.member.clone()).and_then(|m| p.movie.cast_manager.find_member_by_ref(&m)).map(|m| match &m.member_type {
            CastMemberType::Field(f) => f.text.clone(),
            CastMemberType::Text(t) => t.text.clone(),
            _ => String::new(),
        }).unwrap_or_default();
        let found = if c < 1 { -1 } else {
            let before: Vec<char> = text.chars().take(c as usize).collect();
            let passed = &before[..before.len().saturating_sub(1)];
            match what.to_ascii_lowercase().as_str() {
                "pointtoword" => before.iter().enumerate().filter(|(i, c)| !c.is_whitespace() && (*i == 0 || before[i - 1].is_whitespace())).count().max(1) as i32,
                "pointtoitem" => { let d = p.movie.item_delimiter; passed.iter().filter(|c| **c == d).count() as i32 + 1 }
                _ => passed.iter().enumerate().filter(|(i, c)| **c == '\r' || (**c == '\n' && (*i == 0 || passed[i - 1] != '\r'))).count() as i32 + 1,
            }
        };
        Ok(p.alloc_datum(Datum::Int(found)))
    })
}
/// "the A of the B of C" written as "C.B.A" (528).
fn dotted(code: &str) -> String {
    let mut w: Vec<String> = code.split(' ').map(str::to_string).collect();
    let mut i = 0;
    while i + 6 < w.len() {
        let is = |k: usize, s: &str| w[k].eq_ignore_ascii_case(s);
        let open = w[i].len() - w[i].trim_start_matches('(').len();
        let name = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
        let end = w[i + 6].trim_end_matches(')').to_string();
        if w[i][open..].eq_ignore_ascii_case("the") && is(i + 2, "of") && is(i + 3, "the") && is(i + 5, "of") && name(&w[i + 1]) && name(&w[i + 4]) && name(&end)
            && !["sprite", "member", "cast", "field", "window", "castlib", "sound", "script"].iter().any(|s| end.eq_ignore_ascii_case(s)) {
            let whole = format!("{}{}.{}.{}{}", "(".repeat(open), end, w[i + 4], w[i + 1], &w[i + 6][end.len()..]);
            w.splice(i..i + 7, [whole]);
        }
        i += 1;
    }
    w.join(" ")
}

/// A corner of a four-cornered picture: a point, or the first corner of a rect.
pub fn corner(d: &crate::director::lingo::datum::Datum) -> Result<[f64; 2], super::ScriptError> {
    match d {
        crate::director::lingo::datum::Datum::Rect(r, _) => Ok([r[0], r[1]]),
        d => d.to_point_inline().map(|(p, _)| p),
    }
}
/// The script up the line of ancestors, set on the script itself, that has the handler.
pub fn in_ancestor(p: &super::DirPlayer, script: &super::cast_lib::CastMemberRef, handler: super::symbols::symbol::Symbol) -> Option<super::cast_lib::CastMemberRef> {
    let mut at = script.clone();
    for _ in 0..16 {
        let up = {
            let s = p.movie.cast_manager.get_script_by_ref(&at)?;
            let props = s.properties.borrow();
            match p.get_datum(props.get(&super::symbols::symbol::Symbol::from_str("ancestor"))?) {
                crate::director::lingo::datum::Datum::ScriptRef(r) => r.clone(),
                _ => return None,
            }
        };
        if p.movie.cast_manager.get_script_by_ref(&up)?.get_own_handler(handler).is_some() { return Some(up); }
        at = up;
    }
    None
}
/// The fonts there are.
pub fn fonts() -> super::DatumRef {
    use crate::director::lingo::datum::{Datum, DatumType};
    reserve_player_mut(|p| { let l = ["Arial", "Courier New", "Times New Roman", "Verdana"].map(|n| p.alloc_datum(Datum::String(n.to_owned()))); p.alloc_datum(Datum::List(DatumType::List, l.into(), false)) })
}

/// Every Director 3D world has a camera called DefaultView, even when the file
/// stores none. A world read from a file without one gets the same camera an
/// empty world starts with, so camera(1) and camera.count answer as in Director.
pub fn ensure_default_view(scene: &mut crate::director::chunks::w3d::types::W3dScene) {
    use crate::director::chunks::w3d::types::W3dNodeType::View;
    if scene.nodes.iter().any(|n| n.node_type == View) { return; }
    if let Some(n) = super::cast_member::CastMember::create_empty_w3d_scene().nodes.into_iter().find(|n| n.node_type == View) { scene.nodes.push(n); }
}

/// A list as "put" writes it.
pub fn written(d: &crate::director::lingo::datum::Datum) -> String {
    super::reserve_player_ref(|p| super::datum_formatting::format_concrete_datum(d, p))
}
/// When the pointer last moved, a button and a key were last pressed, in ticks (60 a second).
static LAST: [std::sync::atomic::AtomicI32; 3] = [const { std::sync::atomic::AtomicI32::new(0) }; 3];
fn now() -> i32 { super::reserve_player_ref(|p| crate::utils::get_elapsed_ticks(p.start_time)) }
pub fn happened(what: usize) { LAST[what].store(now(), std::sync::atomic::Ordering::Relaxed); }
/// Ticks since then.
pub fn since(what: super::symbols::builtin::BuiltInSymbol) -> i32 {
    use super::symbols::builtin::BuiltInSymbol as B;
    let last = |i: usize| LAST[i].load(std::sync::atomic::Ordering::Relaxed);
    now() - match what {
        B::LastRoll => last(0),
        B::LastClick => last(1),
        B::LastKey => last(2),
        _ => last(0).max(last(1)).max(last(2)),
    }
}
