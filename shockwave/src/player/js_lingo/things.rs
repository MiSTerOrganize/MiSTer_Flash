//! The things of Director a JavaScript script can hold: the movie, the globals, script
//! instances, sound channels… with their properties and methods.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use fxhash::FxHashMap;

use super::interpreter::JsRuntime;
use super::value::{DirectorRefKind, JsArray, JsArrayRef, JsError, JsObject, JsObjectRef, JsValue, NativeFn};
use crate::director::lingo::datum::Datum;
use crate::player::datum_ref::DatumRef;
use crate::player::js_lingo_loader::{datum_ref_to_js_value, js_value_to_datum_ref};
use crate::player::script_ref::ScriptInstanceRef;
use crate::player::symbols::symbol::Symbol;
use crate::player::{reserve_player_mut, ScriptError};

thread_local! {
    /// What a script put in `_global`, beside what the Lingo side sees of it.
    static GLOBALS: RefCell<FxHashMap<Symbol, (DatumRef, JsValue)>> = RefCell::new(FxHashMap::default());
    /// The object that is `this` for a script instance.
    static OWN: RefCell<FxHashMap<u32, (DatumRef, JsObjectRef)>> = RefCell::new(FxHashMap::default());
}

pub fn clear() {
    GLOBALS.with(|g| g.borrow_mut().clear());
    OWN.with(|o| o.borrow_mut().clear());
}

/// `_movie` and its like.
pub fn named(name: &str) -> Option<JsValue> {
    let d = match name {
        "_global" => return Some(JsValue::DirectorRef(DirectorRefKind::Global)),
        "_movie" | "_system" | "_sound" => Datum::MovieRef,
        "_player" | "_key" => Datum::PlayerRef,
        "_mouse" => Datum::MouseRef,
        _ => return None,
    };
    Some(thing(reserve_player_mut(|p| p.alloc_datum(d))))
}

pub fn thing(d: DatumRef) -> JsValue {
    JsValue::DirectorRef(DirectorRefKind::Thing(d))
}

pub fn text(d: &DatumRef) -> String {
    reserve_player_mut(|p| match p.get_datum(d) {
        Datum::Symbol(s) => s.to_string(),
        _ => crate::player::datum_formatting::format_datum(d, p),
    })
}

pub fn get(d: &DatumRef, name: &str) -> JsValue {
    reserve_player_mut(|p| match crate::player::script::get_obj_prop(p, d, Symbol::from_str(name)) {
        Ok(v) => datum_ref_to_js_value(p, &v),
        Err(_) => JsValue::Undefined,
    })
}

pub fn set(d: &DatumRef, name: &str, value: &JsValue) -> Result<(), JsError> {
    let (d, name) = (d.clone(), Symbol::from_str(name));
    let value = reserve_player_mut(|p| js_value_to_datum_ref(p, value));
    now(async move { crate::player::script::player_set_obj_prop(&d, name, &value).await.map(|_| DatumRef::Void) }).map(|_| ())
}

pub fn get_global(name: &str) -> JsValue {
    let name = Symbol::from_str(name);
    let Some(d) = reserve_player_mut(|p| p.globals.get(&name).cloned()) else { return JsValue::Undefined };
    let own = GLOBALS.with(|g| g.borrow().get(&name).filter(|g| g.0 == d).map(|g| g.1.clone()));
    own.unwrap_or_else(|| reserve_player_mut(|p| datum_ref_to_js_value(p, &d)))
}

pub fn set_global(name: &str, value: JsValue) {
    let name = Symbol::from_str(name);
    let d = reserve_player_mut(|p| {
        let d = js_value_to_datum_ref(p, &value);
        p.globals.insert(name, d.clone());
        d
    });
    let whole = matches!(value, JsValue::Object(_) | JsValue::Array(_) | JsValue::Function(_));
    let old = GLOBALS.with(|g| {
        let mut g = g.borrow_mut();
        if whole { g.insert(name, (d, value)) } else { g.remove(&name) }
    });
    drop(old);
}

/// Runs what has no need to wait; the rest goes on by itself.
fn now(work: impl Future<Output = Result<DatumRef, ScriptError>> + 'static) -> Result<JsValue, JsError> {
    let mut work = Box::pin(work);
    match work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(Ok(d)) => Ok(reserve_player_mut(|p| datum_ref_to_js_value(p, &d))),
        Poll::Ready(Err(e)) => Err(JsError::new(e.message)),
        Poll::Pending => {
            crate::player::spawn_player_local(async move { let _ = work.await; });
            Ok(JsValue::Undefined)
        }
    }
}

fn given(args: &[JsValue]) -> Vec<DatumRef> {
    reserve_player_mut(|p| args.iter().map(|a| js_value_to_datum_ref(p, a)).collect())
}

/// A command or function of Director, or a handler of the movie.
pub fn call(name: &str, args: &[JsValue]) -> Result<JsValue, JsError> {
    let list = given(args);
    if name == "symbol" {
        let text = args.first().map(|a| a.to_string()).unwrap_or_default();
        return Ok(thing(reserve_player_mut(|p| p.alloc_datum(Datum::Symbol(Symbol::from_str(&text))))));
    }
    let symbol = Symbol::from_str(name);
    now(async move { crate::player::player_call_global_handler(symbol, &list).await })
        .map_err(|e| JsError::new(format!("{name}: {}", e.message)))
}

/// The method `name` of a thing of Director.
pub fn method(of: &DirectorRefKind, name: &str) -> JsValue {
    let (of, name) = (of.clone(), name.to_string());
    JsValue::Native(Rc::new(NativeFn { name: "<method>", call: Box::new(move |args| {
        if let DirectorRefKind::Global = of {
            return match get_global(&name) {
                f @ (JsValue::Function(_) | JsValue::Native(_)) => JsRuntime::new().invoke(&f, args.to_vec(), JsValue::Undefined),
                _ => call(&name, args),
            };
        }
        let d = reserve_player_mut(|p| js_value_to_datum_ref(p, &JsValue::DirectorRef(of.clone())));
        let (list, symbol) = (given(args), Symbol::from_str(&name));
        now(async move { crate::player::handlers::datum_handlers::player_call_datum_handler(&d, symbol, &list).await })
            .map_err(|e| JsError::new(format!("{name}: {}", e.message)))
    }) }))
}

/// `this` of a script instance: its own properties, then what its script defines.
pub fn own(instance: &ScriptInstanceRef, global: &JsObjectRef) -> JsObjectRef {
    let id = instance.id() as u32;
    let known = OWN.with(|o| o.borrow().get(&id).map(|o| o.1.clone()));
    let (d, object) = match known {
        Some(o) => (None, o),
        None => {
            let d = reserve_player_mut(|p| p.alloc_datum(Datum::ScriptInstanceRef(instance.clone())));
            let object = Rc::new(RefCell::new(JsObject { props: Vec::new(), proto: Some(global.clone()), class_name: "Object" }));
            let gone: Vec<_> = OWN.with(|o| {
                let mut o = o.borrow_mut();
                let gone = if o.len() % 64 == 63 { o.iter().filter(|(_, o)| Rc::strong_count(&o.1) == 1 && alone(&o.0)).map(|(k, _)| *k).collect() } else { Vec::new() };
                let gone = gone.iter().filter_map(|k| o.remove(k)).collect();
                o.insert(id, (d.clone(), object.clone()));
                gone
            });
            drop(gone);
            (Some(d), object)
        }
    };
    let number = object.borrow().get_own("spriteNum").is_some();
    if !number {
        let d = d.or_else(|| of_own(&object));
        if let Some(n @ (JsValue::Int(_) | JsValue::Number(_))) = d.map(|d| get(&d, "spriteNum")) {
            object.borrow_mut().set_own("spriteNum", n);
        }
    }
    object
}

/// The script instance an object is `this` of.
pub fn of_own(object: &JsObjectRef) -> Option<DatumRef> {
    OWN.with(|o| o.borrow().values().find(|o| Rc::ptr_eq(&o.1, object)).map(|o| o.0.clone()))
}

/// Whether nothing but our own table holds a script instance.
fn alone(d: &DatumRef) -> bool {
    reserve_player_mut(|p| matches!(p.get_datum(d), Datum::ScriptInstanceRef(i) if i.holders() <= 1))
}


fn native(name: &'static str, f: impl Fn(&[JsValue]) -> Result<JsValue, JsError> + 'static) -> JsValue {
    JsValue::Native(Rc::new(NativeFn { name, call: Box::new(f) }))
}

fn list(items: Vec<JsValue>) -> JsValue {
    JsValue::Array(Rc::new(RefCell::new(JsArray { items })))
}

fn string(s: impl Into<String>) -> JsValue {
    JsValue::String(Rc::new(s.into()))
}

/// A pattern: `/source/flags`.
pub fn pattern(source: &str, global: bool, any_case: bool, lines: bool) -> JsValue {
    let props = [("source", string(source)), ("global", JsValue::Bool(global)), ("ignoreCase", JsValue::Bool(any_case)), ("multiline", JsValue::Bool(lines)), ("lastIndex", JsValue::Int(0))];
    JsValue::Object(Rc::new(RefCell::new(JsObject { props: props.map(|(k, v)| (k.to_string(), v)).into(), proto: None, class_name: "RegExp" })))
}

fn is_pattern(o: &JsObjectRef) -> bool {
    o.borrow().class_name == "RegExp"
}

fn on(o: &JsObjectRef, name: &str) -> bool {
    matches!(o.borrow().get_own(name), Some(JsValue::Bool(true)))
}

/// Every place where a pattern fits: the groups as byte ranges, the whole first.
fn fits(o: &JsObjectRef, text: &str, from: usize, most: usize) -> Vec<Vec<Option<std::ops::Range<usize>>>> {
    let source = o.borrow().get_own("source").map(|s| s.to_string()).unwrap_or_default();
    let flags = regress::Flags { icase: on(o, "ignoreCase"), multiline: on(o, "multiline"), ..Default::default() };
    let Ok(r) = regress::Regex::with_flags(&source, flags) else { return Vec::new() };
    r.find_from(text, from.min(text.len())).take(most).map(|m| (0..=m.captures.len()).map(|g| m.group(g)).collect()).collect()
}

fn chars(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

fn groups(text: &str, m: &[Option<std::ops::Range<usize>>]) -> Vec<JsValue> {
    m.iter().map(|g| g.clone().map_or(JsValue::Undefined, |g| string(&text[g]))).collect()
}

pub fn pattern_method(o: &JsObjectRef, name: &str) -> Option<JsValue> {
    if !is_pattern(o) || !matches!(name, "test" | "exec") {
        return None;
    }
    let (o, test) = (o.clone(), name == "test");
    Some(native("<pattern>", move |args| {
        let text = args.first().map(|a| a.to_string()).unwrap_or_default();
        let from = if on(&o, "global") { o.borrow().get_own("lastIndex").map_or(0, |n| n.to_int32().max(0) as usize) } else { 0 };
        let from = text.char_indices().nth(from).map_or(text.len(), |c| c.0);
        let m = fits(&o, &text, from, 1).pop();
        let next = m.as_ref().and_then(|m| m[0].clone()).map_or(0, |g| chars(&text, g.end));
        if on(&o, "global") {
            o.borrow_mut().set_own("lastIndex", JsValue::Int(next as i32));
        }
        Ok(match m {
            Some(m) if !test => list(groups(&text, &m)),
            m if test => JsValue::Bool(m.is_some()),
            _ => JsValue::Null,
        })
    }))
}

/// match, search, split and replace of a text; `plain` does them without a pattern.
pub fn text_method(text: Rc<String>, name: &str, plain: Option<JsValue>) -> Option<JsValue> {
    if !matches!(name, "match" | "search" | "split" | "replace") {
        return plain;
    }
    let name = name.to_string();
    Some(native("<text>", move |args| {
        let o = match (args.first(), &plain) {
            (Some(JsValue::Object(o)), _) if is_pattern(o) => o.clone(),
            (_, Some(JsValue::Native(p))) => return (p.call)(args),
            (a, _) => match pattern(&a.map(|a| a.to_string()).unwrap_or_default(), false, false, false) {
                JsValue::Object(o) => o,
                _ => return Ok(JsValue::Undefined),
            },
        };
        let all = on(&o, "global") || name == "split";
        let found = fits(&o, &text, 0, if all { usize::MAX } else { 1 });
        let whole: Vec<_> = found.iter().filter_map(|m| m[0].clone()).collect();
        Ok(match name.as_str() {
            "search" => JsValue::Int(whole.first().map_or(-1, |g| chars(&text, g.start) as i32)),
            "match" if found.is_empty() => JsValue::Null,
            "match" if all => list(whole.into_iter().map(|g| string(&text[g])).collect()),
            "match" => list(groups(&text, &found[0])),
            "split" => {
                let (mut at, mut out) = (0, Vec::new());
                for g in whole.into_iter().filter(|g| g.end > 0 && g.start < text.len()) {
                    out.push(string(&text[at..g.start]));
                    at = g.end;
                }
                out.push(string(&text[at..]));
                list(out)
            }
            _ => {
                let (mut at, mut out) = (0, String::new());
                for (m, g) in found.iter().zip(whole) {
                    out.push_str(&text[at..g.start]);
                    at = g.end;
                    match args.get(1) {
                        Some(f @ JsValue::Function(_)) => {
                            let mut given = groups(&text, m);
                            given.extend([JsValue::Int(chars(&text, g.start) as i32), JsValue::String(text.clone())]);
                            out.push_str(&JsRuntime::new().invoke(f, given, JsValue::Undefined)?.to_string());
                        }
                        with => {
                            let mut with = with.map(|w| w.to_string()).unwrap_or_default();
                            if with.contains(char::from(36)) {
                                for (n, v) in groups(&text, m).iter().enumerate().rev() {
                                    let v = if let JsValue::Undefined = v { String::new() } else { v.to_string() };
                                    let mark = if n == 0 { "$&".to_string() } else { format!("${n}") };
                                    with = with.replace(&mark, &v);
                                }
                            }
                            out.push_str(&with);
                        }
                    }
                }
                out.push_str(&text[at..]);
                string(out)
            }
        })
    }))
}

/// sort with a rule of the script, splice.
pub fn list_method(a: &JsArrayRef, name: &str) -> Option<JsValue> {
    let a = a.clone();
    Some(match name {
        "sort" => native("sort", move |args| {
            let mut items = a.borrow().items.clone();
            let rule = args.first().filter(|f| matches!(f, JsValue::Function(_) | JsValue::Native(_)));
            let mut rt = JsRuntime::new();
            // Put in one by one: a rule may contradict itself.
            for i in 1..items.len() {
                let mut k = i;
                while k > 0 {
                    let after = match rule {
                        Some(f) => rt.invoke(f, vec![items[k - 1].clone(), items[k].clone()], JsValue::Undefined)?.to_number() > 0.0,
                        None => items[k - 1].to_string() > items[k].to_string(),
                    };
                    if !after { break; }
                    items.swap(k - 1, k);
                    k -= 1;
                }
            }
            a.borrow_mut().items = items;
            Ok(JsValue::Array(a.clone()))
        }),
        "splice" => native("splice", move |args| {
            let mut b = a.borrow_mut();
            let len = b.items.len() as i32;
            let at = args.first().map_or(0, |n| n.to_int32());
            let at = if at < 0 { (len + at).max(0) } else { at.min(len) };
            let n = args.get(1).map_or(len - at, |n| n.to_int32()).clamp(0, len - at);
            Ok(list(b.items.splice(at as usize..(at + n) as usize, args.iter().skip(2).cloned()).collect()))
        }),
        _ => return None,
    })
}

/// `new Date()`: only the time that passes.
pub fn date() -> JsValue {
    let now = match named("_movie") {
        Some(JsValue::DirectorRef(DirectorRefKind::Thing(m))) => get(&m, "milliSeconds").to_number(),
        _ => 0.0,
    };
    let at = 1_100_000_000_000.0 + now;
    let mut o = JsObject::new();
    let day = |by: f64, of: f64| (at / by).floor() % of;
    for (name, v) in [("getTime", at), ("valueOf", at), ("getMilliseconds", at % 1000.0), ("getSeconds", day(1000.0, 60.0)), ("getMinutes", day(60000.0, 60.0)), ("getHours", day(3600000.0, 24.0))] {
        o.set_own(name, native("<date>", move |_| Ok(JsValue::Number(v))));
    }
    JsValue::Object(Rc::new(RefCell::new(o)))
}
