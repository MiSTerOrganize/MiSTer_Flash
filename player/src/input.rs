//! Pads, mouse and keyboard, and how they reach the movie.

use ruffle_core::events::{MouseButton, MouseWheelDelta, PlayerEvent};

use crate::games::{self, Layout, Press, Row};
use crate::keys;

/// Pad bits, in the order the core's CONF_STR lists its buttons. The names are
/// that list's, by the place on a Super Nintendo pad: B is Xbox A, Y is Xbox X.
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
    /// It clicks a place, which is in the layout.
    Game,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::None => "None",
            Action::Click => "Click",
            Action::RightClick => "Right Click",
            Action::Game => "Game",
            Action::Key(k) => keys::KEYS[usize::from(k)].name,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let is = |n: &str| n.eq_ignore_ascii_case(name);
        [Action::None, Action::Click, Action::RightClick].into_iter().find(|a| is(a.name()))
            .or_else(|| keys::KEYS.iter().position(|k| is(k.name)).map(|i| Action::Key(i as u8)))
    }

    /// The next one (or the one before) in the controls page.
    pub fn step(self, by: i32) -> Self {
        let n = keys::KEYS.len() as i32 + 3;
        let at = match self {
            Action::None | Action::Game => 0,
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

/// Buttons that can be set, in the order of their pad bits, by their Xbox names.
pub const BUTTONS: [&str; 11] =
    ["Right", "Left", "Down", "Up", "B", "A", "Y", "X", "LB", "RB", "Select"];

/// A button by its name; Select was View for a while.
pub fn button_called(name: &str) -> Option<usize> {
    let name = if name.eq_ignore_ascii_case("View") { "Select" } else { name };
    BUTTONS.iter().position(|b| b.eq_ignore_ascii_case(name))
}

/// Its place in BUTTONS.
const RB: usize = 9;

pub const SPEEDS: [&str; 4] = ["Off", "Slow", "Normal", "Fast"];

#[derive(Clone, Debug, PartialEq)]
pub struct Controls {
    pub keys: [[Action; 11]; 2],
    /// How fast the right stick moves the pointer: one of SPEEDS. Off
    /// means that a pad does not point or click at all.
    pub speed: u8,
    /// Xbox A presses the movie's own buttons.
    pub buttons: bool,
    pub layout: Layout,
}

impl Default for Controls {
    fn default() -> Self {
        let set = |names: [&str; 11]| names.map(|n| Action::from_name(n).expect("a known key"));
        let keys = [
            set(["Right", "Left", "Down", "Up", "Ctrl", "Space", "X", "Z", "Shift", "Click", "Enter"]),
            set(["D", "A", "S", "W", "G", "F", "T", "R", "Q", "E", "Tab"]),
        ];
        Controls { keys, speed: 2, buttons: true, layout: Layout::default() }
    }
}

impl Controls {
    /// What a movie starts with, before the player's own changes.
    #[cfg(test)]
    pub fn for_movie(layouts: &str, name: &str) -> Self {
        Self::default().changed(&games::for_movie(layouts, name))
    }

    /// Everything, which is what a recording holds.
    pub fn to_text(&self) -> String {
        // The keys come last: a click's button can have been given a key since.
        self.layout.to_text() + &self.differences(None)
    }

    /// The buttons that are not as in `usual`, one per line: `A = Space`.
    fn differences(&self, usual: Option<&Self>) -> String {
        let mut text = String::new();
        for p in 0..2 {
            for (b, name) in BUTTONS.iter().enumerate() {
                let action = self.keys[p][b];
                if action != Action::Game && usual.is_none_or(|u| u.keys[p][b] != action) {
                    text += &format!("{}{name} = {}\n", ["", "Pad 2 "][p], action.name());
                }
            }
        }
        if usual.is_none_or(|u| u.speed != self.speed) {
            text += &format!("Stick pointer = {}\n", SPEEDS[usize::from(self.speed)]);
        }
        if usual.is_none_or(|u| u.buttons != self.buttons) {
            text += &format!("Buttons = {}\n", ["Off", "On"][usize::from(self.buttons)]);
        }
        text
    }

    /// The player's own file for a movie: what differs from `usual`, and from
    /// the file as it was (`old`) what the menu cannot set. Empty if there is
    /// nothing to keep.
    pub fn own_text(&self, usual: &Self, old: &str) -> String {
        if self == usual {
            return String::new();
        }
        let kept = |line: &&str| {
            if line.trim_start().starts_with('#') {
                return true;
            }
            let Some((name, value)) = line.split_once('=').map(|(n, v)| (n.trim(), v.trim())) else { return true };
            if let Some(press) = Press::from_line(name, value) {
                return self.layout != usual.layout
                    && (press.when.is_some() || self.keys[0][press.button] == Action::Game);
            }
            if Row::from_line(name, value).is_some() || name.eq_ignore_ascii_case("Menu") && games::click(value).is_some() {
                return self.layout != usual.layout;
            }
            // Lines with a mistake stay, to be put right.
            !Self::default().line(line)
        };
        let old = old.trim_start_matches('\u{feff}');
        let mut text: String = old.lines().filter(kept).map(|l| format!("{l}\n")).collect();
        if text.is_empty() {
            text = "# Your own pad controls for this movie; updates leave them alone.\n\
                    # layouts.txt says what can be written here.\n".into();
        }
        text + &self.differences(Some(usual))
    }

    /// With what the text sets.
    pub fn changed(mut self, text: &str) -> Self {
        let before = std::mem::take(&mut self.layout);
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.trim();
            if !line.is_empty() && !line.starts_with('#') && !self.line(line) {
                tracing::warn!("controls: not understood: {line}");
            }
        }
        // The first press that fits counts, so the new ones go first.
        self.layout.presses.extend(before.presses);
        if self.layout.rows.is_empty() {
            self.layout.rows = before.rows;
        }
        self.layout.menu = self.layout.menu.or(before.menu);
        self
    }

    /// Does what one line says; false if it makes no sense.
    pub fn line(&mut self, line: &str) -> bool {
        let Some((name, value)) = line.split_once('=').map(|(n, v)| (n.trim(), v.trim())) else { return false };
        if name.eq_ignore_ascii_case("Stick pointer") {
            let speed = SPEEDS.iter().position(|s| s.eq_ignore_ascii_case(value));
            self.speed = speed.map_or(self.speed, |s| s as u8);
            return speed.is_some();
        }
        if name.eq_ignore_ascii_case("Buttons") {
            let on = ["Off", "On"].iter().position(|s| s.eq_ignore_ascii_case(value));
            self.buttons = on.map_or(self.buttons, |on| on == 1);
            return on.is_some();
        }
        if name.eq_ignore_ascii_case("Menu") {
            let at = games::click(value);
            self.layout.menu = at.or(self.layout.menu);
            return at.is_some();
        }
        if let Some(press) = Press::from_line(name, value) {
            if press.when.is_none() {
                self.keys[0][press.button] = Action::Game;
            }
            self.layout.presses.push(press);
            return true;
        }
        if let Some(row) = Row::from_line(name, value) {
            self.layout.rows.push(row);
            return true;
        }
        let (player, button) = match name.split_whitespace().collect::<Vec<_>>()[..] {
            [button] => (0, button),
            [pad, n @ ("1" | "2"), button] if pad.eq_ignore_ascii_case("Pad") => (usize::from(n == "2"), button),
            _ => return false,
        };
        let button = button_called(button);
        let (Some(b), Some(action)) = (button, Action::from_name(value)) else { return false };
        self.keys[player][b] = action;
        true
    }
}

/// The lines of a controls.txt, which older versions kept beside a movie's
/// saves, as they are written now.
pub fn from_old(text: &str) -> String {
    const OLD: [&str; 11] = ["Right", "Left", "Down", "Up", "A", "B", "X", "Y", "L", "R", "Select"];
    text.lines().filter_map(|line| {
        if line.starts_with("Stick pointer = ") {
            return Some(format!("{line}\n"));
        }
        let (name, action) = line.split_once(" = ").filter(|(_, a)| *a != "Game")?;
        let (player, button) = name.split_once(' ')?;
        let b = OLD.iter().position(|o| *o == button)?;
        Some(format!("Pad {player} {} = {action}\n", BUTTONS[b]))
    }).collect()
}

/// Turns raw input into Flash events.
pub struct Translator {
    /// How many buttons and keys hold each key down.
    held: Vec<u8>,
    clicks: [u8; 3],
    actions: Vec<Action>,
    keyboard: Vec<bool>,
    old_buttons: u8,
    /// Xbox A went down on something that can be clicked.
    on_button: bool,
    a_down: bool,
    pub pointer: (f64, f64),
    /// The pointer has been used, so it is worth drawing.
    pub pointer_used: bool,
    /// A pad used it last, not a mouse.
    by_pad: bool,
    /// The right stick has moved it, so the pad needs a button that clicks.
    stick: bool,
    /// The first pad has been used.
    first_pad: bool,
}

impl Translator {
    pub fn new() -> Self {
        Self {
            held: vec![0; keys::KEYS.len()],
            clicks: [0; 3],
            actions: Vec::new(),
            keyboard: vec![false; keys::KEYS.len()],
            old_buttons: 0,
            on_button: false,
            a_down: false,
            pointer: (f64::from(STAGE.0) / 2.0, f64::from(STAGE.1) / 2.0),
            pointer_used: false,
            by_pad: false,
            stick: false,
            first_pad: false,
        }
    }

    fn on(&self, names: [&str; 2]) -> bool {
        names.iter().any(|n| self.held[usize::from(keys::by_name(n).unwrap())] > 0)
    }

    /// What a pressed key types. A movie's `on (keyPress "a")` listens for it.
    fn types(&self, key: u8, events: &mut Vec<PlayerEvent>) {
        let ctrl = self.on(["Ctrl", "Right Ctrl"]);
        let shift = self.on(["Shift", "Right Shift"]);
        if let Some(code) = keys::control(key, shift, ctrl) {
            events.push(PlayerEvent::TextControl { code });
        } else if let Some(codepoint) = keys::typed(key, shift).filter(|_| !ctrl) {
            events.push(PlayerEvent::TextInput { codepoint });
        }
    }

    /// Whether it was not held down yet.
    fn key(&mut self, key: u8, down: bool, events: &mut Vec<PlayerEvent>) -> bool {
        let shift = self.on(["Shift", "Right Shift"]);
        let held = &mut self.held[usize::from(key)];
        let (was, now) = (*held > 0, if down { *held + 1 } else { held.saturating_sub(1) });
        *held = now;
        let descriptor = keys::descriptor(key, shift);
        if down && !was {
            events.push(PlayerEvent::KeyDown { key: descriptor });
        } else if was && now == 0 {
            events.push(PlayerEvent::KeyUp { key: descriptor });
        }
        down && !was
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

    /// `hand` says that the player is pointing at something that can be clicked.
    pub fn step(&mut self, raw: &Raw, controls: &Controls, hand: bool) -> Vec<PlayerEvent> {
        let mut events = Vec::new();

        // Pointer first, so a click lands where the pointer has got to.
        // Pixels a step at the edge; the stage is 293 wide. Slower on something
        // that can be clicked, so that it is easy to stop there.
        let points = controls.speed != 0;
        let edge = [0.0, 2.0, 3.2, 5.0][usize::from(controls.speed)] * if hand { 0.5 } else { 1.0 };
        let [rx, ry] = [raw.sticks[2], raw.sticks[3]].map(|v| games::push(v) * edge);
        if raw.mouse != [0, 0] || raw.buttons != 0 {
            self.by_pad = false;
        } else if rx != 0.0 || ry != 0.0 {
            (self.by_pad, self.stick) = (true, true);
        }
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
        // The MiSTer may call the only pad the second one. Until the first is
        // used, the second one plays for player 1.
        self.first_pad |= raw.pads[0] != 0;
        let pads = if self.first_pad { raw.pads } else { [raw.pads[1], 0] };
        // RB clicks once the right stick is used, also where the game has a key
        // on it, unless another button does.
        let mut sets = controls.keys;
        if points && self.stick && !sets[0].contains(&Action::Click) {
            sets[0][RB] = Action::Click;
        }
        for (set, pad) in sets.iter().zip(pads) {
            for (b, action) in set.iter().enumerate() {
                let clicks = matches!(action, Action::Click | Action::RightClick);
                if pad >> b & 1 != 0 && *action != Action::None && (points || !clicks) {
                    actions.push(*action);
                }
            }
        }
        // Xbox A also clicks what the pointer is on.
        let a = pads[0] & pad::B != 0;
        self.on_button = a && if self.a_down { self.on_button } else { points && hand && self.pointer_used };
        self.a_down = a;
        if self.on_button && !actions.contains(&Action::Click) {
            actions.push(Action::Click);
        }
        self.by_pad |= actions.contains(&Action::Click);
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
                    Action::Key(k) => if self.key(k, down, &mut events) { self.types(k, &mut events) },
                    Action::Click => self.click(0, down, &mut events),
                    Action::RightClick => self.click(1, down, &mut events),
                    Action::None | Action::Game => {}
                }
            }
        }

        // Switched off in the menu: it goes away.
        if !points && self.by_pad {
            self.pointer_used = false;
        }

        // Keyboard. A repeated press types again but does not press again.
        for k in &raw.keys {
            let Some(key) = keys::by_code(k & 0x1FF) else { continue };
            let down = k & 0x200 != 0;
            let seen = &mut self.keyboard[usize::from(key)];
            let types = if down != *seen {
                *seen = down;
                self.key(key, down, &mut events)
            } else {
                if down {
                    events.push(PlayerEvent::KeyDown { key: keys::descriptor(key, false) });
                }
                down
            };
            if types {
                self.types(key, &mut events);
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_text(text: &str) -> Controls {
        Controls::default().changed(text)
    }

    #[test]
    fn controls_survive_text() {
        let mut c = Controls::default();
        c.keys[1][5] = Action::RightClick;
        c.keys[0][2] = Action::None;
        c.speed = 2;
        assert_eq!(from_text(&c.to_text()), c);
        assert_eq!(from_text("Pad 9 A = Space\nA = Nothing\njunk\n# A = Q"), Controls::default());
        assert_eq!(from_text("\u{feff}a=q\r\n").keys[0][5].name(), "Q");
        // With clicks and sliders, also when a click's button has a key by now.
        let mut c = Controls::for_movie(games::LAYOUTS, "Warthog Launch");
        assert_eq!((c.layout.presses.len(), c.layout.rows.len(), c.keys[0][5]), (2, 4, Action::Game));
        assert_eq!(from_text(&c.to_text()), c);
        c.keys[0][5] = Action::None;
        assert_eq!(from_text(&c.to_text()), c);
    }

    #[test]
    fn known_games_start_with_their_own_keys() {
        for name in ["alien_hominid", "Alien Hominid", "Alien Hominid (v2)"] {
            let c = Controls::for_movie(games::LAYOUTS, name);
            assert_eq!((c.keys[0][5].name(), c.keys[0][7].name()), ("S", "A"), "{name}");
            assert_eq!(c.changed("A = Space").keys[0][5].name(), "Space");
        }
        assert_eq!(Controls::for_movie(games::LAYOUTS, "Alien"), Controls::default());
    }

    #[test]
    fn the_menu_keeps_what_was_written_by_hand() {
        let usual = Controls::for_movie(games::LAYOUTS, "Alien Hominid");
        let own = "# mine\nA = Q\nB on frame 3 = Click 1 2\nY = Click 3 4\nLB = Typo\n";
        let mut c = usual.clone().changed(own);
        // The player's click comes before ours.
        assert_eq!(c.layout.presses[0].at, (1.0, 2.0));
        c.keys[0][8] = Action::from_name("Tab").unwrap();
        let text = c.own_text(&usual, own);
        assert_eq!(text, "# mine\nB on frame 3 = Click 1 2\nY = Click 3 4\nLB = Typo\nA = Q\nLB = Tab\n");
        assert_eq!(usual.clone().changed(&text), c);
        // Another key for the button takes its click away.
        c.keys[0][6] = Action::None;
        let text = c.own_text(&usual, &text);
        assert!(!text.contains("Click 3 4") && text.contains("Y = None"));
        // Nothing of one's own: no file.
        assert_eq!(usual.own_text(&usual, own), "");
    }

    #[test]
    fn older_files_are_understood() {
        let usual = Controls::for_movie(games::LAYOUTS, "Alien Hominid");
        let old = "1 A = Ctrl\n1 B = Space\n1 Y = A\n2 Select = Q\nStick pointer = Fast\n1 L = Game\n";
        let c = usual.clone().changed(&from_old(old));
        assert_eq!((c.keys[0][5].name(), c.keys[1][10].name(), c.speed), ("Space", "Q", 3));
        assert_eq!(usual.clone().changed("Pad 2 View = Q").keys[1][10].name(), "Q");
        assert!(c.own_text(&usual, "").ends_with("\nA = Space\nPad 2 Select = Q\nStick pointer = Fast\n"));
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
        let on = Controls { speed: 2, ..Controls::default() };
        t.step(&Raw { sticks: [127, 127, 0, 0], ..Raw::default() }, &on, false);
        assert_eq!(t.pointer, at);
        t.step(&Raw { sticks: [0, 0, 127, 0], ..Raw::default() }, &on, false);
        assert!(t.pointer.0 > at.0 && t.pointer_used);
        // Off: it goes away, and the click button lets go.
        let bumper = Raw { pads: [1 << 9, 0], ..Raw::default() };
        assert_eq!(t.step(&bumper, &on, false).len(), 1);
        assert_eq!(t.step(&bumper, &Controls { speed: 0, ..Controls::default() }, false).len(), 1);
        assert!(!t.pointer_used);
    }

    #[test]
    fn switched_off_a_pad_does_not_point_or_click() {
        let (mut t, c) = (Translator::new(), Controls { speed: 0, ..Controls::default() });
        let at = t.pointer;
        for pads in [[1 << 9, 0], [0, 0]] {
            assert!(t.step(&Raw { pads, sticks: [0, 0, 127, 127], ..Raw::default() }, &c, true).is_empty());
        }
        assert!(t.pointer == at && !t.pointer_used);
        // A mouse still does, and what an older version wrote changes nothing.
        assert_eq!(t.step(&Raw { mouse: [9, 0], buttons: 1, ..Raw::default() }, &c, false).len(), 2);
        assert!(t.pointer_used);
        assert_eq!(from_text("Pointer = Fast\n"), Controls::default());
        assert_eq!(from_text("Stick pointer = Fast\n").speed, 3);
    }

    #[test]
    fn rb_clicks_once_the_stick_is_used() {
        let clicks = |text: &str, moved: bool| {
            let (mut t, c) = (Translator::new(), from_text(text));
            if moved {
                t.step(&Raw { sticks: [0, 0, 127, 0], ..Raw::default() }, &c, false);
            }
            let events = t.step(&Raw { pads: [1 << RB, 0], ..Raw::default() }, &c, false);
            matches!(events[0], PlayerEvent::MouseDown { .. })
        };
        assert!(clicks("", false) && clicks("", true));
        assert!(!clicks("RB = C\n", false) && clicks("RB = C\n", true));
        // Another button clicks, so RB keeps its key.
        assert!(!clicks("RB = C\nLB = Click\n", true));
    }

    #[test]
    fn xbox_a_clicks_what_the_pointer_is_on() {
        let clicks = |hand: bool, moved: bool| {
            let mut t = Translator::new();
            let c = Controls { speed: 2, ..Controls::default() };
            if moved {
                t.step(&Raw { sticks: [0, 0, 127, 0], ..Raw::default() }, &c, false);
            }
            let events = t.step(&Raw { pads: [pad::B, 0], ..Raw::default() }, &c, hand);
            // Moving off it does not let go.
            t.step(&Raw { pads: [pad::B, 0], ..Raw::default() }, &c, false);
            let up = t.step(&Raw::default(), &c, false);
            let n = |e: &[PlayerEvent], f: fn(&PlayerEvent) -> bool| e.iter().filter(|e| f(e)).count();
            assert_eq!(n(&events, |e| matches!(e, PlayerEvent::KeyDown { .. })), 1);
            (n(&events, |e| matches!(e, PlayerEvent::MouseDown { .. })), n(&up, |e| matches!(e, PlayerEvent::MouseUp { .. })))
        };
        assert_eq!([clicks(true, true), clicks(false, true), clicks(true, false)], [(1, 1), (0, 0), (0, 0)]);
    }

    #[test]
    fn a_lone_second_pad_is_player_one() {
        let (mut t, c) = (Translator::new(), Controls::default());
        let mut step = |pads| t.step(&Raw { pads, ..Raw::default() }, &c, false);
        let key = |name| keys::descriptor(keys::by_name(name).unwrap(), false);
        let down = |e: &PlayerEvent, k| matches!(e, PlayerEvent::KeyDown { key } if *key == k);
        assert!(down(&step([0, pad::RIGHT])[0], key("Right")));
        // The first pad turns up: the second one is player 2 from then on.
        let events = step([pad::LEFT, pad::RIGHT]);
        assert!(events.iter().any(|e| down(e, key("Left"))) && events.iter().any(|e| down(e, key("D"))));
        assert!(events.iter().any(|e| matches!(e, PlayerEvent::KeyUp { key: k } if *k == key("Right"))));
        step([0, 0]);
        assert!(down(&step([0, pad::RIGHT])[0], key("D")));
    }

    #[test]
    fn a_pad_types_as_a_keyboard_does() {
        let (mut t, c) = (Translator::new(), from_text("A = S\nX = Space\n"));
        let typed = |e: Vec<PlayerEvent>| e.iter().filter_map(|e| match e {
            PlayerEvent::TextInput { codepoint } => Some(*codepoint),
            _ => None,
        }).collect::<String>();
        let held = Raw { pads: [pad::B, 0], ..Raw::default() };
        assert_eq!(typed(t.step(&held, &c, false)), "s");
        // Once a press, and not again for a key that is down already.
        assert_eq!(typed(t.step(&Raw { keys: vec![0x1B | 0x200], ..held.clone() }, &c, false)), "");
        assert_eq!(typed(t.step(&Raw::default(), &c, false)), "");
        // A keyboard repeats.
        assert_eq!(typed(t.step(&Raw { keys: vec![0x1B | 0x200], ..Raw::default() }, &c, false)), "s");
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
        assert_eq!(count(t.step(&raw, &controls, false)), (1, 0));
        raw.keys = vec![0x29 | 0x200];
        assert_eq!(count(t.step(&raw, &controls, false)), (0, 0));
        raw.pads[0] = 0;
        raw.keys.clear();
        assert_eq!(count(t.step(&raw, &controls, false)), (0, 0));
        raw.keys = vec![0x29];
        assert_eq!(count(t.step(&raw, &controls, false)), (0, 1));
    }
}
