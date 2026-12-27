//! Games that get their own pad controls instead of the usual keys or a pointer.
//!
//! A game made for a mouse can be played properly on a pad when we know what is
//! on its screen: a stick can move a slider's handle, and a button can press
//! what would have been clicked. What the movie sees is a handle that moved and
//! a mouse that clicked, so its own code does the rest.
//!
//! The games are in config/Flash/layouts.txt, which says how it is written.

use ruffle_core::Player;
use ruffle_core::display_object::{DisplayObject, TDisplayObject, TDisplayObjectContainer};
use ruffle_core::events::{MouseButton, PlayerEvent};
use ruffle_core::string::AvmString;
use swf::Twips;

use crate::input::{Action, BUTTONS, Controls, Raw, STAGE, button_called, pad};

/// For when the card has no such file.
pub const LAYOUTS: &str = include_str!("../../config/Flash/layouts.txt");

/// What a game has besides keys.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub presses: Vec<Press>,
    pub rows: Vec<Row>,
    /// Where A clicks when the game draws its own menu, which Ruffle cannot see.
    pub menu: Option<(f64, f64)>,
}

/// One of several things that up and down pick between; left and right change
/// the one that is picked. It has a frame around it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The handle it moves; none for a button.
    pub clip: Option<String>,
    pub ends: (f64, f64),
    /// Pixels at a time, or 0 to slide.
    pub by: f64,
    /// Left, top, width and height in the movie's pixels.
    pub frame: [f64; 4],
}

/// A click somewhere in the movie, in its own pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Press {
    /// Its place in BUTTONS.
    pub button: usize,
    pub at: (f64, f64),
    /// Only while this clip shows this frame; no name is the movie itself. The
    /// first that fits is used.
    pub when: Option<(String, u16)>,
}

fn numbers<const N: usize>(words: &[&str]) -> Option<[f64; N]> {
    let all = words.iter().map(|w| w.parse().ok().filter(|n: &f64| n.is_finite())).collect::<Option<Vec<_>>>()?;
    all.try_into().ok()
}

/// `Click 475 610`
pub fn click(value: &str) -> Option<(f64, f64)> {
    let words: Vec<&str> = value.split_whitespace().collect();
    let (click, at) = words.split_first()?;
    let [x, y] = numbers(at).filter(|_| click.eq_ignore_ascii_case("Click"))?;
    Some((x, y))
}

/// A place in the movie's own pixels on the stage as we show it, and the
/// movie's size there: it is as big as fits, in the middle.
pub fn place(player: &mut Player, x: f64, y: f64) -> ((f64, f64), f64) {
    let (w, h) = (f64::from(player.movie_width()), f64::from(player.movie_height()));
    let (sw, sh) = (f64::from(STAGE.0), f64::from(STAGE.1));
    let scale = (sw / w).min(sh / h);
    (((sw - w * scale) / 2.0 + x * scale, (sh - h * scale) / 2.0 + y * scale), scale)
}

impl Press {
    /// `A on menu.door frame 2`, `Click 475 610`
    pub fn from_line(name: &str, value: &str) -> Option<Self> {
        let at = click(value)?;
        let words: Vec<&str> = name.split_whitespace().collect();
        let (button, when) = match words[..] {
            [button] => (button, None),
            [button, "on", "frame", n] => (button, Some((String::new(), n.parse().ok()?))),
            [button, "on", clip, "frame", n] => (button, Some((clip.to_string(), n.parse().ok()?))),
            _ => return None,
        };
        let button = button_called(button)?;
        Some(Press { button, at, when })
    }

    fn to_line(&self) -> String {
        let when = match &self.when {
            None => String::new(),
            Some((clip, n)) if clip.is_empty() => format!(" on frame {n}"),
            Some((clip, n)) => format!(" on {clip} frame {n}"),
        };
        format!("{}{when} = Click {} {}\n", BUTTONS[self.button], self.at.0, self.at.1)
    }
}

impl Row {
    /// `Slider name`, `5 to 105 by 5, frame 240 613 116 20`
    pub fn from_line(name: &str, value: &str) -> Option<Self> {
        let words: Vec<&str> = value.split([' ', '\t', ',']).filter(|w| !w.is_empty()).collect();
        let at = words.iter().position(|w| *w == "frame")?;
        let frame = numbers(&words[at + 1..])?;
        if name == "Button row" && at == 0 {
            return Some(Row { clip: None, ends: (0.0, 0.0), by: 0.0, frame });
        }
        let clip = name.strip_prefix("Slider ")?.trim();
        let ([a, b], [by]) = match words[..at] {
            [a, "to", b] => (numbers(&[a, b])?, [0.0]),
            [a, "to", b, "by", by] => (numbers(&[a, b])?, numbers(&[by])?),
            _ => return None,
        };
        (a <= b && by >= 0.0).then(|| Row { clip: Some(clip.to_string()), ends: (a, b), by, frame })
    }

    fn to_line(&self) -> String {
        let [x, y, w, h] = self.frame;
        match &self.clip {
            None => format!("Button row = frame {x} {y} {w} {h}\n"),
            Some(clip) => {
                let by = if self.by == 0.0 { String::new() } else { format!(" by {}", self.by) };
                format!("Slider {clip} = {} to {}{by}, frame {x} {y} {w} {h}\n", self.ends.0, self.ends.1)
            }
        }
    }
}

impl Layout {
    pub fn to_text(&self) -> String {
        let menu = self.menu.map(|(x, y)| format!("Menu = Click {x} {y}\n"));
        self.presses.iter().map(Press::to_line).chain(self.rows.iter().map(Row::to_line)).chain(menu).collect()
    }
}

/// A name without its article, spaces, signs and capitals.
fn plain(name: &str) -> String {
    let name = name.trim().to_lowercase();
    let name = ["the ", "a "].iter().find_map(|the| name.strip_prefix(the)).unwrap_or(&name);
    name.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The lines for a movie, by the longest name that its file's name starts with;
/// one with a = is the whole name.
pub fn for_movie(layouts: &str, name: &str) -> String {
    let name = plain(name);
    let (mut best, mut found, mut here) = (0, String::new(), false);
    for line in layouts.lines() {
        let line = line.trim();
        if let Some(names) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let fits = match names.strip_prefix('=') {
                Some(whole) => Some(plain(whole)).filter(|n| *n == name).map(|n| n.len()),
                None => names.split(',').map(plain).filter(|n| name.starts_with(n.as_str())).map(|n| n.len()).max(),
            };
            here = fits.is_some_and(|n| n > best);
            if here {
                best = fits.unwrap_or(0);
                found.clear();
            }
        } else if here {
            found += line;
            found.push('\n');
        }
    }
    found
}

/// How far a stick is pushed, -1 to 1: slow near the middle, for aiming.
pub fn push(v: i8) -> f64 {
    let v = f64::from(v);
    let past = (v.abs() - 20.0).max(0.0) / 107.0;
    v.signum() * past.min(1.0).powi(2)
}

fn clip<'gc>(root: DisplayObject<'gc>, path: &str, context: &ruffle_core::context::UpdateContext<'gc>)
    -> Option<DisplayObject<'gc>> {
    // An empty path is the movie itself.
    path.split('.').filter(|name| !name.is_empty()).try_fold(root, |at, name| {
        at.as_container()?.child_by_name(&AvmString::new_utf8(context.gc(), name), false)
    })
}

/// A held button counts once, then after half a second eight times a second.
fn repeats(held: u32) -> bool {
    held == 1 || (held > 30 && held % 8 == 0)
}

/// Takes what a movie can show, twentieths of a pixel, out of `rest`.
fn whole_twips(rest: &mut f64) -> f64 {
    let whole = (*rest * 20.0).trunc() / 20.0;
    *rest -= whole;
    whole
}

/// What is going on between steps.
#[derive(Default)]
pub struct Pad {
    old: u32,
    /// How long each button has been held.
    held: [u32; 32],
    /// The mouse button is down here, and for how many more steps.
    down: Option<((f64, f64), u32)>,
    /// The row that is picked, and what is left of its movement.
    row: usize,
    row_rest: f64,
    /// Its frame on the stage: left, top, width, height.
    pub frame: Option<[f64; 4]>,
}

impl Pad {
    /// Before the movie's step. `pointer` is where the mouse belongs.
    pub fn step(&mut self, player: &mut Player, raw: &Raw, controls: &Controls, pointer: (f64, f64)) {
        let game = &controls.layout;
        if game.presses.is_empty() && game.rows.is_empty() {
            self.frame = None;
            return;
        }
        // For one player, whichever pad the MiSTer took to be the first.
        let now = raw.pads[0] | raw.pads[1];
        let pressed = now & !self.old;
        self.old = now;
        for (b, held) in self.held.iter_mut().enumerate() {
            *held = if now >> b & 1 != 0 { *held + 1 } else { 0 };
        }

        let mut moves: Vec<(&str, (f64, f64), f64)> = Vec::new();
        if !game.rows.is_empty() {
            let [x, y] = [raw.sticks[0], raw.sticks[1]];
            // A stick pushed mostly sideways changes, mostly up or down picks.
            let stick = x.unsigned_abs().max(y.unsigned_abs()) >= 35;
            let (across, along) = (!stick || x.unsigned_abs() >= y.unsigned_abs(),
                !stick || y.unsigned_abs() > x.unsigned_abs());
            let n = game.rows.len();
            if along && pressed & (pad::UP | pad::DOWN) != 0 {
                self.row = (self.row + if pressed & pad::DOWN != 0 { 1 } else { n - 1 }) % n;
                self.row_rest = 0.0;
            }
            self.row = self.row.min(n - 1);
            let row = &game.rows[self.row];
            let on = |bit: u32| f64::from(u8::from(now & bit != 0));
            let side = on(pad::RIGHT) - on(pad::LEFT);
            if let Some(clip) = row.clip.as_deref().filter(|_| across && side != 0.0) {
                if row.by == 0.0 {
                    self.row_rest += if stick { push(x) } else { side * 0.4 };
                    let whole = whole_twips(&mut self.row_rest);
                    moves.push((clip, row.ends, whole));
                } else if repeats(self.held[if side > 0.0 { 0 } else { 1 }]) {
                    moves.push((clip, row.ends, side * row.by));
                }
            }
        }

        let mut there = false;
        let press = player.mutate_with_update_context(|context| {
            let root = context.stage.root_clip()?;
            there = game.rows.first().and_then(|r| r.clip.as_deref()).is_some_and(|c| clip(root, c, context).is_some());
            for (path, ends, by) in moves {
                if let Some(handle) = clip(root, path, context) {
                    let x = (handle.x().to_pixels() + by).clamp(ends.0, ends.1);
                    handle.set_x(Twips::from_pixels(x));
                }
            }
            game.presses.iter().find(|p| {
                pressed >> p.button & 1 != 0 && p.when.as_ref().map_or(controls.keys[0][p.button] == Action::Game, |(path, frame)| {
                    clip(root, path, context).and_then(|c| c.as_movie_clip()).is_some_and(|c| c.current_frame() == *frame)
                })
            })
        });

        self.frame = there.then(|| {
            let [x, y, w, h] = game.rows[self.row].frame;
            let ((x, y), scale) = place(player, x, y);
            [x, y, w * scale, h * scale]
        });

        if let Some((at, left)) = &mut self.down {
            *left -= 1;
            if *left == 0 {
                let (x, y) = *at;
                self.down = None;
                player.handle_event(PlayerEvent::MouseUp { x, y, button: MouseButton::Left });
                player.handle_event(PlayerEvent::MouseMove { x: pointer.0, y: pointer.1 });
            }
        } else if let Some(press) = press {
            let ((x, y), _) = place(player, press.at.0, press.at.1);
            player.handle_event(PlayerEvent::MouseMove { x, y });
            player.handle_event(PlayerEvent::MouseDown { x, y, button: MouseButton::Left, index: None });
            self.down = Some(((x, y), 4));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_game_whatever_its_file_is_called() {
        let text = "[Kill Kar]\nA = 1\n[Warthog Launch, Hog]\nA = 2\n[Kill Kar II]\nA = 3\n[]\nA = 4\n";
        let of = |name| for_movie(text, name);
        for name in ["Warthog Launch", "warthog_launch", "Warthog-Launch (2004)", "HOG"] {
            assert_eq!(of(name), "A = 2\n", "{name}");
        }
        assert_eq!(of("Warthog"), "");
        let whole = "[=Ace, Go!]\nA = 1\n";
        assert_eq!((for_movie(whole, "Ace Go").as_str(), for_movie(whole, "Ace Go 2").as_str()), ("A = 1\n", ""));
        assert_eq!(of("The Kill Kar II - Revenge"), "A = 3\n");
        assert_eq!(of("the Kill Kar"), "A = 1\n");
        let known = |name| !for_movie(LAYOUTS, name).is_empty();
        assert!(known("The Fancy Pants Adventure - World 2 Demo") && known("A Kitty Dream") && known("alien_hominid"));
    }

    #[test]
    fn every_line_of_ours_means_something() {
        for line in LAYOUTS.lines().filter(|l| !l.is_empty() && !l.starts_with(['#', '['])) {
            assert!(Controls::default().line(line), "{line}");
        }
        for line in ["A = Nothing", "Pad 3 A = S", "Pad 2 A = Click 1 2", "A on frame x = Click 1 2", "A = Click nan 2",
            "Slider a = 9 to 5, frame 1 2 3 4", "Slider a = 5 to 9, frame 1 2 3", "junk"] {
            assert!(!Controls::default().line(line), "{line}");
        }
    }

    #[test]
    fn a_stick_starts_slowly() {
        assert_eq!((push(20), push(-20), push(127), push(-128)), (0.0, -0.0, 1.0, -1.0));
        assert!(push(60) < 0.15);
    }
}
