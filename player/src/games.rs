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
    pub slides: &'static [Slide],
    pub nudges: &'static [Nudge],
}

/// A click somewhere in the movie, in its own pixels.
#[derive(Debug, PartialEq)]
pub struct Press {
    pub button: u32,
    pub at: (f64, f64),
    /// Only while this clip shows this frame. The first that fits is used.
    pub when: Option<(&'static str, u16)>,
}

/// A handle that a stick moves sideways, `speed` pixels a step at the edge.
#[derive(Debug, PartialEq)]
pub struct Slide {
    pub stick: Stick,
    pub clip: &'static str,
    pub ends: (f64, f64),
    pub speed: f64,
}

/// A handle that a button moves by a fixed amount, again and again while held.
#[derive(Debug, PartialEq)]
pub struct Nudge {
    pub button: u32,
    pub clip: &'static str,
    pub ends: (f64, f64),
    pub by: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stick {
    /// The D-pad does the same.
    Left,
    /// Then it does not move the pointer.
    Right,
}

const HANDLE: (f64, f64) = (5.0, 105.0);

pub const GAMES: [Game; 2] = [
    Game { name: "alienhominid", controls: "1 B = S\n1 Y = A", presses: &[], slides: &[], nudges: &[] },
    // Left stick: the Warthog. Right stick: the grenades. L and R: how many.
    // Xbox A launches, takes it back, and goes on when the level is done.
    Game {
        name: "warthoglaunch",
        controls: "1 Right = None\n1 Left = None\n1 B = Game\n1 Y = Game\n1 L = Game\n1 R = Game",
        presses: &[
            Press { button: pad::B, at: (475.0, 610.0), when: Some(("next_level", 2)) },
            Press { button: pad::B, at: (410.0, 610.0), when: None },
            Press { button: pad::Y, at: (410.0, 610.0), when: None },
        ],
        slides: &[
            Slide { stick: Stick::Left, clip: "hog_placement.marker", ends: HANDLE, speed: 1.0 },
            Slide { stick: Stick::Right, clip: "pile_placement.marker", ends: HANDLE, speed: 1.0 },
        ],
        // One grenade is five pixels.
        nudges: &[
            Nudge { button: pad::L, clip: "n_grenades.marker", ends: HANDLE, by: -5.0 },
            Nudge { button: pad::R, clip: "n_grenades.marker", ends: HANDLE, by: 5.0 },
        ],
    },
];

pub fn by_name(name: &str) -> Option<&'static Game> {
    let plain: String = name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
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
    path.split('.').try_fold(root, |at, name| {
        at.as_container()?.child_by_name(&AvmString::new_utf8(context.gc(), name), false)
    })
}

/// What is going on between steps.
#[derive(Default)]
pub struct Pad {
    old: u32,
    /// How long each button has been held.
    held: [u32; 32],
    /// The mouse button is down here, and for how many more steps.
    down: Option<((f64, f64), u32)>,
    /// What is left of movements smaller than a twip.
    rest: Vec<f64>,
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
        self.rest.resize(game.slides.len(), 0.0);
        for (slide, rest) in game.slides.iter().zip(&mut self.rest) {
            let mut by = push(raw.sticks[if slide.stick == Stick::Left { 0 } else { 2 }]);
            if slide.stick == Stick::Left && raw.sticks[..2].iter().all(|v| v.unsigned_abs() < 35) {
                let on = |bit| f64::from(u8::from(now & bit != 0));
                by = (on(pad::RIGHT) - on(pad::LEFT)) * 0.4;
            }
            *rest += by * slide.speed;
            let whole = (*rest * 20.0).trunc() / 20.0;
            if whole != 0.0 {
                *rest -= whole;
                moves.push((slide.clip, slide.ends, whole));
            }
        }
        for nudge in game.nudges.iter().filter(|n| ours(n.button)) {
            let held = self.held[nudge.button.trailing_zeros() as usize];
            // Once, then after half a second eight times a second.
            if held == 1 || (held > 30 && held % 8 == 0) {
                moves.push((nudge.clip, nudge.ends, nudge.by));
            }
        }

        let press = player.mutate_with_update_context(|context| {
            let root = context.stage.root_clip()?;
            for (path, ends, by) in moves {
                if let Some(handle) = clip(root, path, context) {
                    let x = (handle.x().to_pixels() + by).clamp(ends.0, ends.1);
                    handle.set_x(Twips::from_pixels(x));
                }
            }
            game.presses.iter().find(|p| {
                pressed & p.button != 0 && ours(p.button) && p.when.is_none_or(|(path, frame)| {
                    clip(root, path, context).and_then(|c| c.as_movie_clip()).is_some_and(|c| c.current_frame() == frame)
                })
            })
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
            let (w, h) = (f64::from(player.movie_width()), f64::from(player.movie_height()));
            let (sw, sh) = (f64::from(STAGE.0), f64::from(STAGE.1));
            // The movie is as big as fits, in the middle.
            let scale = (sw / w).min(sh / h);
            let (x, y) = ((sw - w * scale) / 2.0 + press.at.0 * scale, (sh - h * scale) / 2.0 + press.at.1 * scale);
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
