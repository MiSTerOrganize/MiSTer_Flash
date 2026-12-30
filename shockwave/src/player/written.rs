//! What a movie writes itself: several lines given to `do`, and scripts whose text it sets.

use std::{cell::RefCell, collections::HashMap, future::Future, pin::Pin, rc::Rc};

use fxhash::FxHashMap;

use super::cast_lib::CastMemberRef;
use super::datum_ref::DatumRef;
use super::eval::{eval_lingo_command, eval_lingo_expr_runtime, readable};
use super::native::old_set;
use super::script::Script;
use super::symbols::symbol::Symbol;
use super::{reserve_player_mut, reserve_player_ref, ScriptError};
use crate::director::chunks::script::ScriptChunk;
use crate::director::enums::ScriptType;

#[derive(PartialEq, Clone, Copy)]
enum Flow { On, Leave, Again, End }

/// No loop of a text is meant to go on for ever.
const MOST: usize = 1_000_000;

fn is_block(low: &str) -> bool {
    low.starts_with("repeat ") || low.starts_with("case ") || low.starts_with("if ") && low.ends_with(" then")
}

/// Where the block that begins at `i` ends, and the lines at its own level that begin with "else".
fn block(low: &[String], i: usize) -> (usize, Vec<usize>) {
    let (mut deep, mut other) = (0, Vec::new());
    for (k, l) in low.iter().enumerate().skip(i) {
        if is_block(l) {
            deep += 1;
        } else if l.starts_with("end ") {
            deep -= 1;
            if deep == 0 {
                return (k, other);
            }
        } else if deep == 1 && (l == "else" || l.starts_with("else ")) {
            other.push(k);
        }
    }
    (low.len(), other)
}

async fn holds(text: &str) -> Result<bool, ScriptError> {
    let v = eval_lingo_expr_runtime(text.to_string()).await?;
    reserve_player_ref(|p| p.get_datum(&v).to_bool())
}

async fn whole(text: &str) -> Result<i32, ScriptError> {
    let v = eval_lingo_expr_runtime(text.to_string()).await?;
    reserve_player_ref(|p| p.get_datum(&v).int_value())
}

pub async fn run(lines: Vec<String>) -> Result<DatumRef, ScriptError> {
    let low: Vec<String> = lines.iter().map(|l| l.to_ascii_lowercase()).collect();
    let mut last = DatumRef::Void;
    part(&lines, &low, 0, lines.len(), &mut last).await?;
    Ok(last)
}

fn part<'a>(text: &'a [String], low: &'a [String], from: usize, to: usize, last: &'a mut DatumRef)
    -> Pin<Box<dyn Future<Output = Result<Flow, ScriptError>> + 'a>> {
    Box::pin(async move {
        let mut i = from;
        while i < to {
            let (line, l) = (text[i].as_str(), low[i].as_str());
            if l == "exit repeat" { return Ok(Flow::Leave); }
            if l == "next repeat" { return Ok(Flow::Again); }
            if l == "exit" || l == "return" { return Ok(Flow::End); }
            if !is_block(l) {
                i += 1;
                let line = old_set(line);
                if readable(&line) {
                    *last = Box::pin(eval_lingo_command(line)).await?;
                } else {
                    log::warn!("do: can't be read: {line}");
                }
                continue;
            }
            let (end, other) = block(low, i);
            let end = end.min(to);
            let mut flow = Flow::On;
            if l.starts_with("if ") {
                // if, else if, … else
                let (mut at, mut test) = (i, Some(line[3..line.len() - 5].trim()));
                for next in other.iter().copied().chain([end]) {
                    let yes = match test { Some(t) => holds(t).await?, None => true };
                    if yes {
                        flow = part(text, low, at + 1, next, last).await?;
                        break;
                    }
                    if next < end {
                        let (rest, r) = (text[next][4..].trim(), low[next][4..].trim());
                        test = (r.starts_with("if ") && r.ends_with(" then")).then(|| rest[3..rest.len() - 5].trim());
                        at = next;
                    }
                }
                if matches!(flow, Flow::Leave | Flow::Again) { return Ok(flow); }
            } else if let Some(test) = l.starts_with("repeat while ").then(|| &line[13..]) {
                let mut n = 0;
                while n < MOST && holds(test).await? {
                    flow = part(text, low, i + 1, end, last).await?;
                    if matches!(flow, Flow::Leave | Flow::End) { break; }
                    n += 1;
                }
            } else if let (true, Some(eq)) = (l.starts_with("repeat with "), l.find('=')) {
                let name = line[12..eq].trim();
                let (down, a, b) = match (l.find(" down to "), l.rfind(" to ")) {
                    (Some(d), _) => (true, &line[eq + 1..d], &line[d + 9..]),
                    (_, Some(t)) if t > eq => (false, &line[eq + 1..t], &line[t + 4..]),
                    _ => { i = end + 1; continue; }
                };
                let (mut at, b) = (whole(a.trim()).await?, whole(b.trim()).await?);
                while if down { at >= b } else { at <= b } {
                    Box::pin(eval_lingo_command(format!("{name} = {at}"))).await?;
                    flow = part(text, low, i + 1, end, last).await?;
                    if matches!(flow, Flow::Leave | Flow::End) { break; }
                    at += if down { -1 } else { 1 };
                }
            } else {
                log::warn!("do: can't be read: {line}");
            }
            if flow == Flow::End { return Ok(flow); }
            i = end + 1;
        }
        Ok(Flow::On)
    })
}

/// A script member gets a text. Of a script written by the movie only the properties work.
pub fn set_script(member: &CastMemberRef, text: &str) {
    let names = text.split(['\r', '\n']).filter_map(|l| {
        let l = l.trim();
        l.get(..9).filter(|k| k.eq_ignore_ascii_case("property ")).map(|_| &l[9..])
    }).flat_map(|l| l.split(','));
    let properties: FxHashMap<Symbol, DatumRef> = names.map(|n| (Symbol::from_str(n.trim()), DatumRef::Void)).collect();
    if text.to_ascii_lowercase().split(['\r', '\n']).any(|l| l.trim().starts_with("on ")) {
        log::warn!("scriptText: only the properties are read");
    }
    reserve_player_mut(|p| {
        let Some(cast) = p.movie.cast_manager.casts.get_mut(member.cast_lib as usize - 1) else { return };
        let number = member.cast_member as u32;
        if cast.scripts.contains_key(&number) {
            return;
        }
        let name = cast.members.get(&number).map(|m| m.name.clone()).unwrap_or_default();
        cast.scripts.insert(number, Rc::new(Script {
            member_ref: member.clone(),
            name,
            chunk: ScriptChunk { script_number: 0, literals: vec![], handlers: vec![], property_name_ids: vec![], property_defaults: HashMap::new() },
            script_type: ScriptType::Parent,
            handlers: FxHashMap::default(),
            handler_names: vec![],
            handler_names_raw: vec![],
            properties: RefCell::new(properties),
        }));
        p.movie.cast_manager.clear_movie_script_cache();
    });
}

