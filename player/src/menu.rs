//! The pause menu. The movie stands still while it is open, so nothing done in
//! it can reach a recording.

use crate::input::{Action, BUTTONS, Controls, Raw, SPEEDS, pad};
use crate::osd::{BLACK, CELL, Canvas, GREY, WHITE, YELLOW};
use crate::take::SLOTS;

/// F11 on a keyboard does what Pause does on a pad.
const F11: u16 = 0x78;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Idle,
    Recording,
    Playing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Screen {
    Main,
    Options,
    Controls,
    Recording,
    Confirm,
}

/// What the menu shows and changes.
pub struct State {
    pub mode: Mode,
    pub volume: u32,
    pub fps: bool,
    pub quality: u8,
    pub slot: u32,
    pub used: [bool; SLOTS as usize],
    pub controls: Controls,
    /// What they are until changed.
    pub usual: Controls,
}

/// The controls page's rows, as places in BUTTONS: Up Down Left Right A B X Y ...
const SHOWN: [usize; 11] = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10];

pub const QUALITIES: [&str; 2] = ["Low", "High"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    None,
    Close,
    /// Show the list of games.
    Load,
    Record,
    StopRecording,
    Play,
    Reset,
    Quit,
    /// A setting that a recording depends on was about to change.
    Refused,
    SlotChanged,
}

/// What is newly pressed on the pads and the keyboard, for moving in a list.
pub struct Buttons {
    old: u32,
    held: u32,
}

impl Buttons {
    /// What is down now does not count until it is let go of.
    pub fn new(raw: &Raw) -> Self {
        Buttons { old: raw.pads[0] | raw.pads[1], held: 0 }
    }

    pub fn step(&mut self, raw: &Raw) -> u32 {
        const REPEATS: u32 = pad::UP | pad::DOWN | pad::LEFT | pad::RIGHT;
        let now = raw.pads[0] | raw.pads[1];
        let mut pressed = now & !self.old;
        // Held directions repeat: after 24 pictures, then every 6.
        self.held = if now & REPEATS != 0 && now == self.old { self.held + 1 } else { 0 };
        if self.held >= 24 && self.held % 6 == 0 {
            pressed |= now & REPEATS;
        }
        self.old = now;
        for key in raw.keys.iter().filter(|k| **k & 0x200 != 0) {
            pressed |= match key & 0x1FF {
                0x175 => pad::UP,
                0x172 => pad::DOWN,
                0x16B => pad::LEFT,
                0x174 => pad::RIGHT,
                0x5A | 0x15A | 0x29 => pad::A,
                0x76 | 0x66 => pad::Y,
                F11 => pad::PAUSE,
                _ => 0,
            };
        }
        pressed
    }
}

pub struct Menu {
    screen: Screen,
    row: usize,
    /// Which pad the controls page shows.
    player: usize,
    buttons: Buttons,
    /// Where the row was on the screen before.
    back: usize,
}

/// Buttons newly pressed on a pad or keyboard, as pad bits; also tracks what
/// the keyboard holds. PAUSE includes F11.
pub fn pause_pressed(raw: &Raw, old: &Raw) -> bool {
    (0..2).any(|i| raw.pads[i] & !old.pads[i] & pad::PAUSE != 0) || raw.keys.contains(&(F11 | 0x200))
}

impl Menu {
    pub fn open(raw: &Raw) -> Self {
        Menu { screen: Screen::Main, row: 0, player: 0, buttons: Buttons::new(raw), back: 0 }
    }

    fn rows(&self, s: &State) -> Vec<String> {
        let mut rows: Vec<String> = Vec::new();
        match self.screen {
            Screen::Main => {
                rows.extend(["Continue", "Load Game", "Options", "Recording", "Reset", "Quit"].map(String::from));
            }
            Screen::Options => rows.extend([
                format!("Volume       {}%", s.volume),
                format!("Quality      {}", QUALITIES[usize::from(s.quality)]),
                format!("FPS Display  {}", if s.fps { "On" } else { "Off" }),
                "Controls".into(),
                "Back".into(),
            ]),
            Screen::Controls => {
                rows.push(format!("Pad     {}", self.player + 1));
                for b in SHOWN {
                    let (name, action) = (BUTTONS[b], s.controls.keys[self.player][b]);
                    let off = s.controls.speed == 0 && matches!(action, Action::Click | Action::RightClick);
                    rows.push(format!("{name:<7} {}{}", action.name(), if off { " (off)" } else { "" }));
                }
                rows.push(format!("Stick pointer {}", SPEEDS[usize::from(s.controls.speed)]));
                rows.push(format!("Menu buttons  {}", if s.controls.buttons { "On" } else { "Off" }));
                rows.extend(["Reset to Default".into(), "Back".into()]);
            }
            Screen::Recording => match s.mode {
                Mode::Idle => rows.extend([
                    format!("Slot {} of {SLOTS}  {}", s.slot, if s.used[s.slot as usize - 1] { "used" } else { "empty" }),
                    "Record".into(),
                    "Play Recording".into(),
                    "Back".into(),
                ]),
                Mode::Recording => rows.extend(["Stop Recording".into(), "Back".into()]),
                Mode::Playing => rows.push("Back".into()),
            },
            Screen::Confirm => rows.extend(["Back".into(), "Quit".into()]),
        }
        rows
    }

    pub fn draw(&self, s: &State, canvas: &mut Canvas, status: &str) {
        let title = match (self.screen, s.mode) {
            (Screen::Main, _) => "PAUSED",
            (Screen::Options, _) => "OPTIONS",
            (Screen::Controls, _) => "CONTROLS",
            (Screen::Recording, Mode::Idle) => "RECORDING",
            (Screen::Recording, Mode::Recording) => "Recording...",
            (Screen::Recording, Mode::Playing) => "Replaying...",
            (Screen::Confirm, Mode::Recording) => "LOSE RECORDING",
            (Screen::Confirm, _) => "QUIT",
        };
        canvas.dim();
        let rows = self.rows(s);
        let step = if rows.len() > 8 { CELL.1 + 1 } else { CELL.1 + 4 };
        let top = (224 - 10 - (rows.len() + 2) * step) / 2;
        let bottom = (top + (rows.len() + 2) * step).min(224 - 26);
        canvas.fill(112, top - 8, 288, bottom - top + 12, BLACK);
        canvas.text((512 - title.len() * CELL.0) / 2, top, title, YELLOW);
        for (i, row) in rows.iter().enumerate() {
            let y = top + (i + 2) * step;
            if i == self.row {
                canvas.text(134, y, ">", YELLOW);
            }
            canvas.text(154, y, row, if i == self.row { WHITE } else { GREY });
        }
        let name: String = status.chars().take(36).collect();
        canvas.text(24, 224 - 20, &name, GREY);
    }

    fn go(&mut self, screen: Screen, row: usize) {
        self.screen = screen;
        self.row = row;
    }

    fn up_a_screen(&mut self) -> Outcome {
        match self.screen {
            Screen::Main => return Outcome::Close,
            Screen::Options => self.go(Screen::Main, 2),
            Screen::Recording => self.go(Screen::Main, 3),
            Screen::Confirm => self.go(Screen::Main, 5),
            Screen::Controls => self.go(Screen::Options, self.back),
        }
        Outcome::None
    }

    /// One picture's worth of input. The second value is whether to draw again.
    pub fn step(&mut self, raw: &Raw, s: &mut State) -> (Outcome, bool) {
        let pressed = self.buttons.step(raw);
        if pressed == 0 {
            return (Outcome::None, false);
        }
        let count = self.rows(s).len();
        let outcome = if pressed & pad::PAUSE != 0 {
            Outcome::Close
        } else if pressed & (pad::X | pad::Y) != 0 {
            self.up_a_screen()
        } else if pressed & pad::UP != 0 {
            self.row = (self.row + count - 1) % count;
            Outcome::None
        } else if pressed & pad::DOWN != 0 {
            self.row = (self.row + 1) % count;
            Outcome::None
        } else if pressed & (pad::LEFT | pad::RIGHT) != 0 {
            self.change(if pressed & pad::RIGHT != 0 { 1 } else { -1 }, s)
        } else if pressed & (pad::A | pad::B) != 0 {
            self.choose(s)
        } else {
            Outcome::None
        };
        (outcome, true)
    }

    /// Left or right on a row.
    fn change(&mut self, by: i32, s: &mut State) -> Outcome {
        let locked = s.mode != Mode::Idle;
        match (self.screen, self.row) {
            (Screen::Options, 0) => s.volume = (s.volume as i32 + by * 10).clamp(0, 100) as u32,
            (Screen::Options, 1) if locked => return Outcome::Refused,
            (Screen::Options, 1) => s.quality = (i32::from(s.quality) + by).clamp(0, 1) as u8,
            (Screen::Options, 2) => s.fps = !s.fps,
            (Screen::Controls, 0) => self.player ^= 1,
            (Screen::Controls, 1..=13) if locked => return Outcome::Refused,
            (Screen::Controls, row @ 1..=11) => {
                let action: &mut Action = &mut s.controls.keys[self.player][SHOWN[row - 1]];
                *action = action.step(by);
            }
            (Screen::Controls, 12) => {
                s.controls.speed = (i32::from(s.controls.speed) + by).rem_euclid(SPEEDS.len() as i32) as u8;
            }
            (Screen::Controls, 13) => s.controls.buttons = !s.controls.buttons,
            (Screen::Recording, 0) if s.mode == Mode::Idle => {
                s.slot = (s.slot as i32 - 1 + by).rem_euclid(SLOTS as i32) as u32 + 1;
                return Outcome::SlotChanged;
            }
            _ => {}
        }
        Outcome::None
    }

    fn choose(&mut self, s: &mut State) -> Outcome {
        match (self.screen, self.row) {
            (Screen::Main, 0) => return Outcome::Close,
            (Screen::Main, 1) if s.mode == Mode::Recording => return Outcome::Refused,
            (Screen::Main, 1) => return Outcome::Load,
            (Screen::Main, 2) => self.go(Screen::Options, 0),
            (Screen::Main, 3) => self.go(Screen::Recording, 0),
            (Screen::Main, 4) => return Outcome::Reset,
            (Screen::Main, _) if s.mode != Mode::Idle => self.go(Screen::Confirm, 0),
            (Screen::Main, _) => return Outcome::Quit,
            (Screen::Options, 3) => {
                self.back = 3;
                self.go(Screen::Controls, 0);
            }
            (Screen::Options, 4) => return self.up_a_screen(),
            (Screen::Options, 0) => {}
            (Screen::Options, 1) if s.mode == Mode::Idle && s.quality == 1 => s.quality = 0,
            (Screen::Options, _) => return self.change(1, s),
            (Screen::Controls, 14) if s.mode != Mode::Idle => return Outcome::Refused,
            (Screen::Controls, 14) => {
                s.controls.keys[self.player] = s.usual.keys[self.player];
                s.controls.speed = s.usual.speed;
                s.controls.buttons = s.usual.buttons;
                s.controls.layout = s.usual.layout.clone();
            }
            (Screen::Controls, 15) => return self.up_a_screen(),
            (Screen::Controls, _) => return self.change(1, s),
            (Screen::Recording, row) => match (s.mode, row) {
                (Mode::Idle, 0) => {}
                (Mode::Idle, 1) => return Outcome::Record,
                (Mode::Idle, 2) => return Outcome::Play,
                (Mode::Recording, 0) => return Outcome::StopRecording,
                _ => return self.up_a_screen(),
            },
            (Screen::Confirm, 0) => return self.up_a_screen(),
            (Screen::Confirm, _) => return Outcome::Quit,
        }
        Outcome::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(mode: Mode) -> State {
        State { mode, volume: 100, fps: false, quality: 1, slot: 1, used: [false; 8], controls: Controls::default(), usual: Controls::default() }
    }

    /// Presses buttons one after another; returns the last outcome.
    fn press(menu: &mut Menu, s: &mut State, buttons: &[u32]) -> Outcome {
        let mut last = Outcome::None;
        for b in buttons {
            last = menu.step(&Raw { pads: [*b, 0], ..Raw::default() }, s).0;
            menu.step(&Raw::default(), s);
        }
        last
    }

    #[test]
    fn quit_asks_only_when_something_is_lost() {
        use pad::{A, UP, DOWN};
        for (mode, asks) in [(Mode::Idle, false), (Mode::Recording, true), (Mode::Playing, true)] {
            let (mut m, mut s) = (Menu::open(&Raw::default()), state(mode));
            let first = press(&mut m, &mut s, &[UP, A]);
            assert_eq!(first == Outcome::Quit, !asks);
            if asks {
                // Back is first, and returns with Quit still chosen.
                assert_eq!(press(&mut m, &mut s, &[A]), Outcome::None);
                assert_eq!((m.screen, m.row), (Screen::Main, 5));
                assert_eq!(press(&mut m, &mut s, &[A, DOWN, A]), Outcome::Quit);
            }
        }
    }

    #[test]
    fn rows_of_the_recording_page() {
        let count = |mode| {
            let mut m = Menu::open(&Raw::default());
            m.go(Screen::Recording, 0);
            m.rows(&state(mode)).len()
        };
        assert_eq!([count(Mode::Idle), count(Mode::Recording), count(Mode::Playing)], [4, 2, 1]);
    }

    #[test]
    fn slots_go_round_and_settings_lock() {
        use pad::{A, DOWN, LEFT, RIGHT};
        let (mut m, mut s) = (Menu::open(&Raw::default()), state(Mode::Idle));
        assert_eq!(press(&mut m, &mut s, &[DOWN, DOWN, DOWN, A, LEFT]), Outcome::SlotChanged);
        assert_eq!(s.slot, 8);
        press(&mut m, &mut s, &[RIGHT]);
        assert_eq!(s.slot, 1);
        assert_eq!(press(&mut m, &mut s, &[DOWN, A]), Outcome::Record);

        let (mut m, mut s) = (Menu::open(&Raw::default()), state(Mode::Recording));
        assert_eq!(press(&mut m, &mut s, &[DOWN, A]), Outcome::Refused);
        assert_eq!(press(&mut m, &mut s, &[DOWN, A, DOWN, LEFT]), Outcome::Refused);
        assert_eq!(press(&mut m, &mut s, &[DOWN, DOWN, A, DOWN, RIGHT]), Outcome::Refused);
        assert_eq!((s.quality, &s.controls), (1, &Controls::default()));
    }

    #[test]
    fn a_row_changes_the_button_it_names() {
        for row in 1..=11 {
            let (mut m, mut s) = (Menu::open(&Raw::default()), state(Mode::Idle));
            m.go(Screen::Controls, row);
            let before = m.rows(&s);
            m.change(1, &mut s);
            let after = m.rows(&s);
            let differ: Vec<usize> = (0..after.len()).filter(|i| before[*i] != after[*i]).collect();
            assert_eq!(differ, [row]);
            let text = s.controls.own_text(&s.usual, "");
            assert!(text.contains(&format!("\n{} = ", after[row].split(' ').next().unwrap())));
        }
    }

    #[test]
    fn every_page_fits() {
        let mut p = vec![0; 512 * 224 * 4];
        let mut m = Menu::open(&Raw::default());
        for screen in [Screen::Main, Screen::Options, Screen::Controls, Screen::Recording, Screen::Confirm] {
            m.screen = screen;
            assert!(m.rows(&state(Mode::Idle)).iter().all(|r| 154 + r.len() * CELL.0 <= 400));
            m.draw(&state(Mode::Idle), &mut Canvas(&mut p), "name");
        }
    }
}
