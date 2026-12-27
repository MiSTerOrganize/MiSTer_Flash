//! Games that get their own pad controls instead of the usual keys or a pointer.
//!
//! A game made for a mouse can be played properly on a pad when we know what is
//! on its screen: a stick can move a slider's handle, and a button can press
//! what would have been clicked. What the movie sees is a handle that moved and
//! a mouse that clicked, so its own code does the rest.

use ruffle_core::Player;
use ruffle_core::display_object::{DisplayObject, TDisplayObject, TDisplayObjectContainer};
use ruffle_core::events::{MouseButton, PlayerEvent};
use ruffle_core::string::AvmString;
use swf::Twips;

use crate::input::{Action, Controls, Raw, STAGE, pad};

#[derive(Debug, PartialEq)]
pub struct Game {
    /// How the file's name starts, without spaces and signs.
    pub name: &'static str,
    /// Changes to the usual controls, as in controls.txt.
    pub controls: &'static str,
    pub presses: &'static [Press],
    pub rows: &'static [Row],
}

/// One of several things that up and down pick between; left and right change
/// the one that is picked. It has a frame around it.
#[derive(Debug, PartialEq)]
pub struct Row {
    /// The handle it moves; none for a button.
    pub clip: Option<&'static str>,
    pub ends: (f64, f64),
    /// Pixels at a time, or 0 to slide.
    pub by: f64,
    /// Left, top, width and height in the movie's pixels.
    pub frame: [f64; 4],
}

/// A click somewhere in the movie, in its own pixels.
#[derive(Debug, PartialEq)]
pub struct Press {
    pub button: u32,
    pub at: (f64, f64),
    /// Only while this clip shows this frame. The first that fits is used.
    pub when: Option<(&'static str, u16)>,
}

impl Press {
    /// It is for one screen of the movie, where the button's key does nothing.
    fn on_a_screen(&self) -> bool {
        self.when.is_some_and(|(path, _)| path.is_empty())
    }
}

const HANDLE: (f64, f64) = (5.0, 105.0);

/// A game that only needs other keys than the usual ones.
const fn keys(name: &'static str, controls: &'static str) -> Game {
    Game { name, controls, presses: &[], rows: &[] }
}

/// The first whose name a file's name starts with, so longer ones come first.
/// Buttons are named as on a Super Nintendo pad: B is Xbox A, Y is Xbox X.
/// Most of the keys are from https://www.newgrounds.com/bbs/topic/1545436
pub const GAMES: [Game; 13] = [
    // Its two "Go!" buttons, before the game and after Game Over, only take a click.
    Game {
        name: "alienhominid",
        controls: "1 B = S\n1 Y = A",
        presses: &[
            Press { button: pad::B, at: (487.0, 346.0), when: Some(("", 10)) },
            Press { button: pad::B, at: (138.0, 315.0), when: Some(("", 24)) },
        ],
        rows: &[],
    },
    keys("ballrevamped", "1 A = G"),
    keys("fancypantsadventuresworld2", "1 B = S\n1 A = Up"),
    keys("fancypantsadventureworld2", "1 B = S\n1 A = Up"),
    keys("fancypantsadventuresworld3", "1 B = S\n1 A = Up\n1 Y = A"),
    keys("fancypantsadventureworld3", "1 B = S\n1 A = Up\n1 Y = A"),
    keys("goinup", "1 R = R"),
    keys("ivandrago", "1 B = A\n1 A = S\n1 X = S\n1 Y = S\n1 L = D\n1 R = D"),
    keys("kittydream", "1 B = S\n1 Y = D"),
    keys("killkarii", "1 A = Space\n1 L = D\n1 R = W"),
    keys("killkar", "1 A = Space"),
    keys("mariocombat", "1 B = Up\n1 Y = A\n1 X = Space"),
    // The Halo 3 bonus disc is said to work like this: up and down pick a slider or the button,
    // left and right change it, Xbox A launches. A also takes the launch back
    // and goes on when the level is done.
    Game {
        name: "warthoglaunch",
        controls: "1 Right = None\n1 Left = None\n1 Down = None\n1 Up = None\n1 B = Game",
        presses: &[
            Press { button: pad::B, at: (475.0, 610.0), when: Some(("next_level", 2)) },
            Press { button: pad::B, at: (410.0, 610.0), when: None },
        ],
        // One grenade is five pixels.
        rows: &[
            Row { clip: Some("hog_placement.marker"), ends: HANDLE, by: 0.0, frame: [12.0, 594.0, 218.0, 36.0] },
            Row { clip: Some("pile_placement.marker"), ends: HANDLE, by: 0.0, frame: [240.0, 592.0, 116.0, 20.0] },
            Row { clip: Some("n_grenades.marker"), ends: HANDLE, by: 5.0, frame: [240.0, 613.0, 116.0, 20.0] },
            Row { clip: None, ends: HANDLE, by: 0.0, frame: [358.0, 592.0, 104.0, 40.0] },
        ],
    },
];

pub fn by_name(name: &str) -> Option<&'static Game> {
    let plain: String = name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    let plain = ["the", "a"].iter().find_map(|the| {
        name.to_lowercase().starts_with(&format!("{the} ")).then(|| &plain[the.len()..])
    }).unwrap_or(&plain);
    GAMES.iter().find(|g| plain.starts_with(g.name))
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
        let Some(game) = controls.game else { return };
        let ours = |bit: u32| controls.keys[0][bit.trailing_zeros() as usize] == Action::Game;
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
            let row = &game.rows[self.row];
            let on = |bit: u32| f64::from(u8::from(now & bit != 0));
            let side = on(pad::RIGHT) - on(pad::LEFT);
            if let Some(clip) = row.clip.filter(|_| across && side != 0.0) {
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
            there = game.rows.first().and_then(|r| r.clip).is_some_and(|c| clip(root, c, context).is_some());
            for (path, ends, by) in moves {
                if let Some(handle) = clip(root, path, context) {
                    let x = (handle.x().to_pixels() + by).clamp(ends.0, ends.1);
                    handle.set_x(Twips::from_pixels(x));
                }
            }
            game.presses.iter().find(|p| {
                pressed & p.button != 0 && (ours(p.button) || p.on_a_screen()) && p.when.is_none_or(|(path, frame)| {
                    clip(root, path, context).and_then(|c| c.as_movie_clip()).is_some_and(|c| c.current_frame() == frame)
                })
            })
        });

        let (w, h) = (f64::from(player.movie_width()), f64::from(player.movie_height()));
        let (sw, sh) = (f64::from(STAGE.0), f64::from(STAGE.1));
        // The movie is as big as fits, in the middle.
        let scale = (sw / w).min(sh / h);
        let place = |x: f64, y: f64| ((sw - w * scale) / 2.0 + x * scale, (sh - h * scale) / 2.0 + y * scale);
        self.frame = there.then(|| {
            let [x, y, w, h] = game.rows[self.row].frame;
            let (x, y) = place(x, y);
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
            let (x, y) = place(press.at.0, press.at.1);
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
        for name in ["Warthog Launch", "warthog_launch", "Warthog-Launch (2004)"] {
            assert_eq!(by_name(name).map(|g| g.name), Some("warthoglaunch"));
        }
        assert!(by_name("Warthog").is_none());
        let of = |name| by_name(name).map(|g| g.name);
        assert_eq!(of("The Fancy Pants Adventure - World 2 Demo"), Some("fancypantsadventureworld2"));
        assert_eq!(of("The Kill Kar II - Revenge"), Some("killkarii"));
        assert_eq!(of("the Kill Kar"), Some("killkar"));
        assert_eq!(of("A Kitty Dream"), Some("kittydream"));
        // Every line in the table means something.
        for game in &GAMES {
            let text = Controls::for_movie(game.name).to_text();
            assert!(game.controls.lines().all(|l| text.lines().any(|t| t == l)), "{}", game.name);
        }
    }

    #[test]
    fn a_stick_starts_slowly() {
        assert_eq!((push(20), push(-20), push(127), push(-128)), (0.0, -0.0, 1.0, -1.0));
        assert!(push(60) < 0.15);
    }
}
