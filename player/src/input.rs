//! Pads, mouse and keyboard, and how they reach the movie.

use ruffle_core::events::{MouseButton, MouseWheelDelta, PlayerEvent};

use crate::keys;

/// Pad bits, in the order the core's CONF_STR lists its buttons.
pub mod pad {
    pub const RIGHT: u32 = 1 << 0;
    pub const LEFT: u32 = 1 << 1;
    pub const DOWN: u32 = 1 << 2;
    pub const UP: u32 = 1 << 3;
    pub const A: u32 = 1 << 4;
    pub const B: u32 = 1 << 5;
    pub const X: u32 = 1 << 6;
    pub const Y: u32 = 1 << 7;
    pub const PAUSE: u32 = 1 << 11;
}

/// The stage as the movie sees it: square pixels, 4:3 less the overscan.
pub const STAGE: (u32, u32) = (293, 224);

/// The left stick as D-pad bits. `held` is what it gave last time: a direction
/// is let go of nearer the middle than it is taken, so it does not flicker.
pub fn stick_as_pad(x: i8, y: i8, held: u32) -> u32 {
    let on = |v: i8, bit: u32| {
        let v = i32::from(v);
        if v > if held & bit != 0 { 35 } else { 50 } { bit } else { 0 }
    };
    let back = |v: i8| v.saturating_neg();
    on(x, pad::RIGHT) | on(back(x), pad::LEFT) | on(y, pad::DOWN) | on(back(y), pad::UP)
}

/// One step's worth of input, as it comes from the FPGA. This is what a
/// recording holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Raw {
    pub pads: [u32; 2],
    /// Pad 1's left stick x, y, which is in `pads` as directions already, then
    /// its right stick, which moves the pointer.
    pub sticks: [i8; 4],
    pub mouse: [i16; 2],
    pub wheel: i8,
    /// Mouse buttons: left, right, middle.
    pub buttons: u8,
    /// The 32,000 Hz sound clock is chosen in the MiSTer menu.
    pub slow_audio: bool,
    /// PS/2 codes, 0x200 added for a press.
    pub keys: Vec<u16>,
}

impl Raw {
    /// Whether something is newly pressed or moved compared with `old`.
    pub fn pressed_since(&self, old: &Raw) -> bool {
        (0..2).any(|i| self.pads[i] & !old.pads[i] != 0)
            || self.buttons & !old.buttons != 0
            || self.keys.iter().any(|k| k & 0x200 != 0)
    }
}

/// Buttons let go of and pressed again within one slow picture, which were down
/// before it too: up for the first half of its steps, so that they count.
pub fn pressed_again(taps: [u32; 3], before: &Raw) -> [u32; 3] {
    [taps[0] & before.pads[0], taps[1] & before.pads[1], taps[2] & u32::from(before.buttons)]
}

/// What a pad button does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    None,
    Key(u8),
    Click,
    RightClick,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::None => "None",
            Action::Click => "Click",
            Action::RightClick => "Right Click",
            Action::Key(k) => keys::KEYS[usize::from(k)].name,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "None" => Action::None,
            "Click" => Action::Click,
            "Right Click" => Action::RightClick,
            _ => Action::Key(keys::by_name(name)?),
        })
    }

    /// The next one (or the one before) in the controls page.
    pub fn step(self, by: i32) -> Self {
        let n = keys::KEYS.len() as i32 + 3;
        let at = match self {
            Action::None => 0,
            Action::Click => 1,
            Action::RightClick => 2,
            Action::Key(k) => i32::from(k) + 3,
        };
        match (at + by).rem_euclid(n) {
            0 => Action::None,
            1 => Action::Click,
            2 => Action::RightClick,
            k => Action::Key((k - 3) as u8),
        }
    }
}

/// Buttons that can be set, with their pad bit.
pub const BUTTONS: [&str; 11] =
    ["Right", "Left", "Down", "Up", "A", "B", "X", "Y", "L", "R", "Select"];

#[derive(Clone, Debug, PartialEq)]
pub struct Controls(pub [[Action; 11]; 2]);

impl Default for Controls {
    fn default() -> Self {
        let set = |names: [&str; 11]| names.map(|n| Action::from_name(n).expect("a known key"));
        Controls([
            set(["Right", "Left", "Down", "Up", "Ctrl", "Space", "X", "Z", "Shift", "Click", "Enter"]),
            set(["D", "A", "S", "W", "G", "F", "T", "R", "Q", "E", "Tab"]),
        ])
    }
}

impl Controls {
    /// One line per button: `1 A = Space`.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for (p, set) in self.0.iter().enumerate() {
            for (name, action) in BUTTONS.iter().zip(set) {
                text += &format!("{} {name} = {}\n", p + 1, action.name());
            }
        }
        text
    }

    pub fn from_text(text: &str) -> Self {
        let mut controls = Self::default();
        for line in text.lines() {
            let Some((button, action)) = line.split_once(" = ") else { continue };
            let Some((player, button)) = button.split_once(' ') else { continue };
            let player = match player {
                "1" => 0,
                "2" => 1,
                _ => continue,
            };
            if let (Some(b), Some(action)) =
                (BUTTONS.iter().position(|n| *n == button), Action::from_name(action.trim()))
            {
                controls.0[player][b] = action;
            }
        }
        controls
    }
}

/// Turns raw input into Flash events.
pub struct Translator {
    /// How many buttons and keys hold each key down.
    held: Vec<u8>,
    clicks: [u8; 3],
    actions: Vec<Action>,
    keyboard: Vec<bool>,
    old_buttons: u8,
    pub pointer: (f64, f64),
    /// The pointer has been used, so it is worth drawing.
    pub pointer_used: bool,
}

impl Translator {
    pub fn new() -> Self {
        Self {
            held: vec![0; keys::KEYS.len()],
            clicks: [0; 3],
            actions: Vec::new(),
            keyboard: vec![false; keys::KEYS.len()],
            old_buttons: 0,
            pointer: (f64::from(STAGE.0) / 2.0, f64::from(STAGE.1) / 2.0),
            pointer_used: false,
        }
    }

    fn key(&mut self, key: u8, down: bool, events: &mut Vec<PlayerEvent>) {
        let shift = ["Shift", "Right Shift"].iter().any(|n| self.held[usize::from(keys::by_name(n).unwrap())] > 0);
        let held = &mut self.held[usize::from(key)];
        let (was, now) = (*held > 0, if down { *held + 1 } else { held.saturating_sub(1) });
        *held = now;
        let descriptor = keys::descriptor(key, shift);
        if down && !was {
            events.push(PlayerEvent::KeyDown { key: descriptor });
        } else if was && now == 0 {
            events.push(PlayerEvent::KeyUp { key: descriptor });
        }
    }

    fn click(&mut self, button: usize, down: bool, events: &mut Vec<PlayerEvent>) {
        let held = &mut self.clicks[button];
        let was = *held > 0;
        *held = if down { *held + 1 } else { held.saturating_sub(1) };
        let now = *held > 0;
        self.pointer_used = true;
        let (x, y) = self.pointer;
        let button = [MouseButton::Left, MouseButton::Right, MouseButton::Middle][button];
        if now && !was {
            events.push(PlayerEvent::MouseDown { x, y, button, index: None });
        } else if was && !now {
            events.push(PlayerEvent::MouseUp { x, y, button });
        }
    }

    pub fn step(&mut self, raw: &Raw, controls: &Controls) -> Vec<PlayerEvent> {
        let mut events = Vec::new();

        // Pointer first, so a click lands where the pointer has got to.
        let stick = |v: i8| {
            let v = f64::from(v);
            let past = (v.abs() - 20.0).max(0.0) / 107.0;
            // Slow near the middle for aiming, 6 pixels a step at the edge.
            v.signum() * past * past * 6.0
        };
        let [_, _, rx, ry] = raw.sticks.map(stick);
        let dx = rx + f64::from(raw.mouse[0]) * 0.5;
        let dy = ry + f64::from(raw.mouse[1]) * 0.5;
        if dx != 0.0 || dy != 0.0 {
            self.pointer.0 = (self.pointer.0 + dx).clamp(0.0, f64::from(STAGE.0 - 1));
            self.pointer.1 = (self.pointer.1 + dy).clamp(0.0, f64::from(STAGE.1 - 1));
            self.pointer_used = true;
            events.push(PlayerEvent::MouseMove { x: self.pointer.0, y: self.pointer.1 });
        }
        if raw.wheel != 0 {
            events.push(PlayerEvent::MouseWheel { delta: MouseWheelDelta::Lines(-f64::from(raw.wheel)) });
        }
        for b in 0..3 {
            let bit = 1 << b;
            if (raw.buttons ^ self.old_buttons) & bit != 0 {
                self.click(b, raw.buttons & bit != 0, &mut events);
            }
        }
        self.old_buttons = raw.buttons;

        // Pads. The list of what is held is compared as a whole, so a button
        // whose job changes while it is down is still let go of.
        let mut actions = Vec::new();
        for (set, pad) in controls.0.iter().zip(raw.pads) {
            for (b, action) in set.iter().enumerate() {
                if pad >> b & 1 != 0 && *action != Action::None {
                    actions.push(*action);
                }
            }
        }
        let old = std::mem::replace(&mut self.actions, actions.clone());
        let missing = |from: &[Action], other: &[Action]| {
            let mut other = other.to_vec();
            from.iter()
                .filter(|a| match other.iter().position(|o| o == *a) {
                    Some(i) => { other.swap_remove(i); false }
                    None => true,
                })
                .copied()
                .collect::<Vec<_>>()
        };
        for (list, down) in [(missing(&old, &actions), false), (missing(&actions, &old), true)] {
            for action in list {
                match action {
                    Action::Key(k) => self.key(k, down, &mut events),
                    Action::Click => self.click(0, down, &mut events),
                    Action::RightClick => self.click(1, down, &mut events),
                    Action::None => {}
                }
            }
        }

        // Keyboard. A repeated press types again but does not press again.
        for k in &raw.keys {
            let Some(key) = keys::by_code(k & 0x1FF) else { continue };
            let down = k & 0x200 != 0;
            let seen = &mut self.keyboard[usize::from(key)];
            if down != *seen {
                *seen = down;
                self.key(key, down, &mut events);
            } else if down {
                events.push(PlayerEvent::KeyDown { key: keys::descriptor(key, false) });
            }
            if down {
                let on = |n: &str| self.held[usize::from(keys::by_name(n).unwrap())] > 0;
                let (shift, ctrl) = (on("Shift") || on("Right Shift"), on("Ctrl") || on("Right Ctrl"));
                if let Some(code) = keys::control(key, shift, ctrl) {
                    events.push(PlayerEvent::TextControl { code });
                } else if let Some(codepoint) = keys::typed(key, shift).filter(|_| !ctrl) {
                    events.push(PlayerEvent::TextInput { codepoint });
                }
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_survive_text() {
        let mut c = Controls::default();
        c.0[1][5] = Action::RightClick;
        c.0[0][2] = Action::None;
        assert_eq!(Controls::from_text(&c.to_text()), c);
        assert_eq!(Controls::from_text("9 A = Space\n1 A = Nothing\njunk"), Controls::default());
    }

    #[test]
    fn left_stick_is_a_dpad() {
        assert_eq!(stick_as_pad(20, -30, 0), 0);
        assert_eq!(stick_as_pad(127, 0, 0), pad::RIGHT);
        assert_eq!(stick_as_pad(-128, -128, 0), pad::LEFT | pad::UP);
        assert_eq!(stick_as_pad(0, 90, 0), pad::DOWN);
        // Between the two limits it stays as it was.
        assert_eq!(stick_as_pad(42, 0, 0), 0);
        assert_eq!(stick_as_pad(42, 0, pad::RIGHT), pad::RIGHT);
        assert_eq!(stick_as_pad(-42, 0, pad::RIGHT), 0);
    }

    #[test]
    fn only_the_right_stick_moves_the_pointer() {
        let mut t = Translator::new();
        let at = t.pointer;
        t.step(&Raw { sticks: [127, 127, 0, 0], ..Raw::default() }, &Controls::default());
        assert_eq!(t.pointer, at);
        t.step(&Raw { sticks: [0, 0, 127, 0], ..Raw::default() }, &Controls::default());
        assert!(t.pointer.0 > at.0);
    }

    #[test]
    fn stepping_goes_round() {
        let mut a = Action::None;
        for _ in 0..keys::KEYS.len() + 3 {
            assert_eq!(a.step(1).step(-1), a);
            a = a.step(1);
        }
        assert_eq!(a, Action::None);
    }

    #[test]
    fn a_key_held_twice_is_let_go_once() {
        let mut t = Translator::new();
        let controls = Controls::default();
        let count = |e: Vec<PlayerEvent>| {
            let down = e.iter().filter(|e| matches!(e, PlayerEvent::KeyDown { .. })).count();
            (down, e.iter().filter(|e| matches!(e, PlayerEvent::KeyUp { .. })).count())
        };
        let mut raw = Raw { pads: [pad::B, 0], ..Raw::default() };
        assert_eq!(count(t.step(&raw, &controls)), (1, 0));
        raw.keys = vec![0x29 | 0x200];
        assert_eq!(count(t.step(&raw, &controls)), (0, 0));
        raw.pads[0] = 0;
        raw.keys.clear();
        assert_eq!(count(t.step(&raw, &controls)), (0, 0));
        raw.keys = vec![0x29];
        assert_eq!(count(t.step(&raw, &controls)), (0, 1));
    }
}
