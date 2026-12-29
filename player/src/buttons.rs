//! A movie's own buttons on a pad: Xbox A presses the one with the yellow
//! frame, and the D-pad or left stick moves the frame when there are more.
//!
//! Ruffle says what can be clicked. The hard part is to know when a game is
//! being played, because then A has another job; see `Buttons::look`.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ruffle_core::events::{MouseButton, PlayerEvent};
use ruffle_core::{Clickable, Player};

use crate::games;
use crate::input::{Controls, Raw, STAGE, pad};

/// Steps between looks at the stage, which take a little time.
const EVERY: u64 = 12;

/// Their PS/2 codes.
const SPACE_ENTER: [u16; 2] = [0x29, 0x5A];

/// Words on buttons that a player wants first.
const GO: &[&str] = &["play", "start", "begin", "go", "continue", "next", "new game", "newgame", "resume", "again",
    "retry", "restart", "ok", "okay", "yes", "skip", "enter", "ready", "proceed", "click here", "try",
    "jugar", "jogar", "iniciar", "jouer", "spielen", "gioca", "graj", "speel", "weiter", "suivant", "siguiente"];
/// The ones that a game does not keep on the screen while it is played.
const IN: &[&str] = &["play", "start", "begin", "continue", "next", "new game", "newgame", "resume", "again", "retry", "ok"];
/// Words on buttons that a game can keep on the screen while it is played.
const ASIDE: &[&str] = &["mute", "sound", "music", "sfx", "audio", "quality", "pause", "menu", "quit", "exit", "help",
    "options", "volume", "home", "fullscreen", "walkthrough", "hint", "back", "close", "reset", "delete", "load", "how to", "howto", "instruct", "about", "control", "score", "achieve", "settings", "low", "high"];
/// Words on buttons that lead out of the game.
const AWAY: &[&str] = &["newgrounds", "more games", "moregames", "sponsor", "credits", "www", ".com", "http",
    "facebook", "twitter", "logo", "website", "site", "link", "armor", "download", "visit", "more", "mas juegos"];

fn says(label: &str, words: &[&str]) -> bool {
    let label = label.to_lowercase();
    words.iter().any(|w| {
        label.match_indices(w).any(|(at, _)| {
            // Whole words, though names run words together: playBtn, btn_play.
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphabetic());
            w.len() > 3 || edge(label[..at].chars().next_back()) && edge(label[at + w.len()..].chars().next())
        })
    })
}

fn size(b: &Clickable) -> f64 {
    (b.bounds[2] - b.bounds[0]) * (b.bounds[3] - b.bounds[1]) / (f64::from(STAGE.0) * f64::from(STAGE.1))
}

/// In the middle part of the stage, where a menu is and a game's own small buttons are not.
fn central(b: &Clickable) -> bool {
    from_middle(b) < 0.36
}

/// How far it is from the middle of the stage: 0.5 at an edge.
fn from_middle(b: &Clickable) -> f64 {
    (b.at.0 / f64::from(STAGE.0) - 0.5).abs().max((b.at.1 / f64::from(STAGE.1) - 0.5).abs())
}

/// How likely it is the one to press first.
fn first_choice(b: &Clickable) -> i32 {
    let mut score = 0;
    if says(&b.label, GO) { score += 100 }
    if says(&b.label, AWAY) { score -= 120 }
    if says(&b.label, ASIDE) { score -= 60 }
    // A row of levels starts with the first.
    if b.label == "1" || b.label.eq_ignore_ascii_case("level 1") { score += 40 }
    // The rest: big ones, but not the whole picture or at its edge, and of
    // a row or list the first.
    let size = size(b);
    score += if size > 0.6 { -20 } else { (size.sqrt() * 40.0) as i32 };
    let off = from_middle(b);
    let first = 12.0 * (b.at.0 / f64::from(STAGE.0) + b.at.1 / f64::from(STAGE.1));
    score - (((off - 0.37).max(0.0) * 250.0) + first) as i32
}

/// The same for a button that comes back later.
fn key(b: &Clickable) -> String {
    if b.label.is_empty() { format!("{:.0} {:.0} {:.0}", b.at.0 / 12.0, b.at.1 / 12.0, size(b).sqrt() * 10.0) } else { b.label.clone() }
}

/// The next one in a direction: the nearest, where sideways counts for more.
fn beside(all: &[Clickable], from: usize, side: (f64, f64)) -> Option<usize> {
    let middle = |b: &Clickable| ((b.bounds[0] + b.bounds[2]) / 2.0, (b.bounds[1] + b.bounds[3]) / 2.0);
    let (x, y) = middle(&all[from]);
    let far = |i: usize| {
        let (dx, dy) = (middle(&all[i]).0 - x, middle(&all[i]).1 - y);
        let (along, across) = (dx * side.0 + dy * side.1, (dx * side.1).abs() + (dy * side.0).abs());
        (along > 2.0).then_some(along + across * 2.0)
    };
    (0..all.len()).filter_map(|i| Some((i, far(i)?))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

/// What came of pressing a button.
#[derive(Default)]
struct Tried {
    /// Presses that did not lead on.
    vain: i32,
    /// It opened a web page.
    away: bool,
    /// The game was played next.
    good: bool,
}

#[derive(Default)]
pub struct Buttons {
    all: Vec<Clickable>,
    picked: usize,
    /// The player chose this one.
    chosen: bool,
    asked: u32,
    steps: u64,
    old: u32,
    /// Buttons whose press was ours: the movie does not see them.
    taken: u32,
    /// A mouse or the right stick is in use, so the player needs no frame.
    pub pointing: bool,
    /// It was the right stick, and until when that counts.
    aimed: u64,
    /// A click in progress, and its next part.
    click: Option<((f64, f64), u32)>,
    /// Space and Enter go with it.
    typing: bool,
    tried: HashMap<String, Tried>,
    /// The last one pressed, when, and what there was to press.
    last: Option<(String, u64, Vec<usize>)>,
    /// Some of those are still there.
    over: bool,
    /// Its result is not known yet.
    waiting: bool,
    /// Since when the game is played, and the buttons on the screen while it is.
    playing: Option<u64>,
    beside_game: HashSet<String>,
    /// Buttons that came up while it was played, as when it is over.
    late: bool,
    late_since: u64,
    /// When a direction was last held.
    moved: u64,
    /// Nothing to press and nothing that asks for keys: "click to start".
    anywhere: bool,
    /// How many web pages the movie has asked for.
    pub pages: Rc<Cell<u32>>,
    pages_then: u32,
}

impl Buttons {
    /// The frame on the stage: left, top, width, height.
    pub fn frame(&self) -> Option<[f64; 4]> {
        let [x0, y0, x1, y1] = self.all.get(self.picked)?.bounds;
        // "Click anywhere" needs none.
        (size(&self.all[self.picked]) < 0.6).then_some([x0, y0, x1 - x0, y1 - y0])
    }

    fn score(&self, b: &Clickable) -> i32 {
        let tried = self.tried.get(&key(b));
        // A box that opened over a menu goes before the menu.
        let new = self.last.as_ref().is_some_and(|(_, _, then)| self.over && !then.contains(&b.id));
        first_choice(b) + i32::from(new) * 50 + tried.map_or(0, |t| i32::from(t.good) * 60 - t.vain * 40)
    }

    /// Finds the buttons, or none while a game is played.
    fn look(&mut self, player: &mut Player) {
        let asked = player.keys_asked();
        // Asking for keys means playing, or a menu of a game that always asks.
        let keys = asked != std::mem::replace(&mut self.asked, asked) || player.waits_for_keys();
        let mut all = player.clickable();
        for b in &mut all {
            // Names that mean nothing, and text that is not a button's.
            if b.label.starts_with("instance") || b.label.split_whitespace().count() > 6 {
                b.label.clear();
            }
        }
        let labels: Vec<String> = all.iter().map(|b| b.label.clone()).collect();
        for b in &mut all {
            // One name for all of them tells nothing either.
            if labels.iter().filter(|l| **l == b.label).count() > 1 {
                b.label.clear();
            }
        }
        // Links lead nowhere here.
        all.retain(|b| !self.tried.get(&key(b)).is_some_and(|t| t.away));
        // Too small to be for pressing, unless it says so.
        let large = |b: &Clickable| size(b) > 0.002 || says(&b.label, GO) && !says(&b.label, ASIDE);
        // With nothing else there a small one will do, though not an icon at the edge.
        let any = all.iter().any(large);
        all.retain(|b| if any { large(b) } else { from_middle(b) < 0.42 });
        self.over = self.last.as_ref().is_some_and(|(_, _, then)| all.iter().any(|b| then.contains(&b.id)));
        let seen = std::env::var_os("FLASH_BUTTONS").is_some();
        if seen {
            eprintln!("buttons at {}: keys {keys}", self.steps);
            for b in &all {
                eprintln!("  {:?} {:.0?} {:.3} {}", b.label, b.bounds, size(b), self.score(b));
            }
        }
        let small_enough = |b: &Clickable| size(b) < 0.6;
        let small = |b: &&Clickable| small_enough(b);
        let menu = |b: &&Clickable| central(b) && !says(&b.label, ASIDE) && !says(&b.label, AWAY);
        if keys && !all.iter().filter(small).any(|b| size(b) > 0.002 && says(&b.label, IN) && !says(&b.label, AWAY))
            && all.iter().filter(small).filter(menu).count() < 2 {
            let from = *self.playing.get_or_insert(self.steps);
            all.retain(small_enough);
            if self.steps - from < 180 {
                self.beside_game.extend(all.drain(..).map(|b| key(&b)));
            }
            all.retain(|b| !self.beside_game.contains(&key(b)));
            if all.is_empty() || self.steps - self.moved < 40 {
                self.late_since = self.steps;
            }
            self.late = self.steps - self.late_since >= 36;
            if !self.late {
                all.clear();
            }
        } else {
            (self.playing, self.late) = (None, false);
            self.late_since = self.steps;
        }
        // Some draw their own buttons and always ask for keys; until the first
        // move they too may want a click.
        self.anywhere = all.is_empty() && (!keys || self.moved == 0);

        let ids: Vec<usize> = all.iter().map(|b| b.id).collect();
        if let Some((name, when, then)) = &self.last {
            let after = self.steps - when;
            if keys && all.is_empty() && after < 900 {
                // It led into the game.
                self.tried.values_mut().for_each(|t| t.vain = 0);
                self.tried.entry(name.clone()).or_default().good = true;
                self.last = None;
                self.waiting = false;
            } else if self.waiting && after > 45 {
                let same = *then == ids;
                let t = self.tried.entry(name.clone()).or_default();
                t.away |= same && self.pages.get() != self.pages_then;
                t.vain += i32::from(same || !says(name, GO));
                self.waiting = false;
                self.chosen &= !same;
            }
        }

        let was = self.all.get(self.picked).map(|b| b.id).and_then(|id| ids.iter().position(|i| *i == id));
        self.picked = match was {
            Some(i) if self.chosen => i,
            _ => {
                self.chosen = false;
                (0..all.len()).max_by_key(|i| (self.score(&all[*i]), std::cmp::Reverse(*i))).unwrap_or(0)
            }
        };
        self.all = all;
        if seen {
            eprintln!("  -> {:?}", self.all.get(self.picked).map(|b| &b.label));
        }
    }

    /// Before the movie's step. Gives back what is left for the movie.
    pub fn step(&mut self, player: &mut Player, raw: &Raw, controls: &Controls, pointer: (f64, f64)) -> Raw {
        let mut rest = raw.clone();
        self.steps += 1;
        let moves = (raw.pads[0] | raw.pads[1]) & (pad::RIGHT | pad::LEFT | pad::DOWN | pad::UP) != 0;
        if raw.mouse != [0, 0] || raw.buttons != 0 {
            (self.pointing, self.aimed) = (true, 0);
        } else if controls.speed != 0 && raw.sticks[2..].iter().any(|v| games::push(*v) != 0.0) {
            // Someone who aims and walks stops aiming for a moment now and then.
            (self.pointing, self.aimed) = (true, self.steps + 120);
        } else if self.aimed != 0 {
            self.pointing &= !moves || self.steps < self.aimed;
        } else {
            self.pointing &= raw.pads == [0, 0];
        }
        let layout = &controls.layout;
        let on = controls.buttons && !self.pointing
            && layout.presses.is_empty() && layout.rows.is_empty();
        if !on {
            self.all.clear();
            self.anywhere = false;
        } else if self.steps % EVERY == 0 && self.click.is_none() {
            self.look(player);
        }

        let now = raw.pads[0] | raw.pads[1];
        let pressed = now & !self.old;
        self.old = now;
        self.taken &= now;
        if now & (pad::RIGHT | pad::LEFT | pad::DOWN | pad::UP) != 0 {
            self.moved = self.steps;
        }
        if on && self.anywhere && self.click.is_none() && pressed & pad::B != 0 {
            // Its usual key goes to the movie as well, and the two that games
            // ask for by name: "press Space", "press Enter".
            self.typing = true;
            let middle = (f64::from(STAGE.0) / 2.0, f64::from(STAGE.1) / 2.0);
            self.click = Some((layout.menu.map_or(middle, |(x, y)| games::place(player, x, y).0), 0));
        }
        if self.click.is_none() && !self.all.is_empty() {
            if pressed & pad::B != 0 {
                self.taken |= pad::B;
                self.click = Some((self.all[self.picked].at, 0));
                self.last = Some((key(&self.all[self.picked]), self.steps, self.all.iter().map(|b| b.id).collect()));
                self.waiting = true;
                self.pages_then = self.pages.get();
            } else {
                let mut nowhere = false;
                for (bit, side) in [(pad::RIGHT, (1.0, 0.0)), (pad::LEFT, (-1.0, 0.0)), (pad::DOWN, (0.0, 1.0)), (pad::UP, (0.0, -1.0))] {
                    if pressed & bit == 0 {
                        continue;
                    }
                    match beside(&self.all, self.picked, side) {
                        Some(i) => (self.picked, self.chosen) = (i, true),
                        None => nowhere = true,
                    }
                }
                if nowhere && self.late {
                    // It is still being played after all.
                    self.beside_game.extend(self.all.drain(..).map(|b| key(&b)));
                }
            }
        }
        rest.pads = rest.pads.map(|p| p & !self.taken);

        if let Some(((x, y), part)) = self.click {
            // The movie sees the mouse arrive before it clicks, and the click
            // lasts as long as the button is held.
            match part {
                0 => player.handle_event(PlayerEvent::MouseMove { x, y }),
                2 => player.handle_event(PlayerEvent::MouseDown { x, y, button: MouseButton::Left, index: None }),
                4 if self.typing => { rest.keys.extend(SPACE_ENTER.map(|k| k | 0x200)); false }
                5 if self.typing && now & pad::B == 0 => { rest.keys.extend(SPACE_ENTER); self.typing = false; false }
                6 => player.handle_event(PlayerEvent::MouseUp { x, y, button: MouseButton::Left }),
                8 => player.handle_event(PlayerEvent::MouseMove { x: pointer.0, y: pointer.1 }),
                _ => false,
            };
            let held = part == 5 && now & pad::B != 0;
            self.click = (part < 8).then_some(((x, y), part + u32::from(!held)));
            if self.click.is_none() {
                self.look(player);
            }
        }
        rest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(label: &str, x: f64, y: f64) -> Clickable {
        Clickable { id: (x * 1000.0 + y) as usize, bounds: [x, y, x + 40.0, y + 12.0], at: (x + 20.0, y + 6.0), label: label.into() }
    }

    #[test]
    fn words() {
        for good in ["PLAY", "btn_play", "playBtn", "Start Game", "OK", "go!"] {
            assert!(says(good, GO), "{good}");
        }
        for bad in ["Google", "book", "logo", ""] {
            assert!(!says(bad, GO), "{bad}");
        }
    }

    #[test]
    fn picks_and_moves() {
        let all = [at("Newgrounds", 126.0, 60.0), at("Options", 126.0, 100.0), at("Play", 126.0, 120.0), at("Mute", 240.0, 200.0)];
        assert_eq!((0..4).max_by_key(|i| first_choice(&all[*i])), Some(2));
        let go = |from, x, y| beside(&all, from, (x, y));
        assert_eq!((go(2, 0.0, -1.0), go(1, 0.0, -1.0), go(0, 0.0, -1.0)), (Some(1), Some(0), None));
        assert_eq!((go(2, 1.0, 0.0), go(3, -1.0, 0.0)), (Some(3), Some(2)));
    }
}
