//! Text and boxes drawn on top of the finished picture, at the size it goes to
//! the screen. The 5x7 letters are the ones the other cores use; every dot is
//! two pixels wide here, because the picture is 512 across.

use crate::link::{HEIGHT, WIDTH};

/// Letters across a line.
pub const COLUMNS: usize = 42;
/// From one letter to the next, and one line to the next.
pub const CELL: (usize, usize) = (12, 10);

pub const WHITE: [u8; 3] = [255, 255, 255];
pub const GREY: [u8; 3] = [170, 170, 170];
pub const YELLOW: [u8; 3] = [255, 220, 0];
pub const RED: [u8; 3] = [255, 60, 60];
pub const GREEN: [u8; 3] = [60, 255, 60];
pub const BLACK: [u8; 3] = [0, 0, 0];

const LETTERS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-.:?!()>=/%,'#&+";
const DOTS: [[u8; 7]; 52] = [
    [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E], // 0
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
    [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
    [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11], // A
    [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
    [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
    [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
    [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
    [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
    [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x01, 0x01, 0x01, 0x01, 0x01, 0x11, 0x0E],
    [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
    [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
    [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
    [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
    [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
    [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
    [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
    [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
    [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
    [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
    [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
    [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
    [0x00, 0x00, 0x00, 0x0E, 0x00, 0x00, 0x00], // -
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
    [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
    [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
    [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
    [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08], // >
    [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
    [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
    [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
    [0x00, 0x00, 0x00, 0x00, 0x0C, 0x04, 0x08],
    [0x0C, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
    [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A], // #
    [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
    [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
];

/// The letter to draw it with: names of games have more kinds than there are here.
fn plain(letter: char) -> char {
    match letter.to_lowercase().next().unwrap_or(letter) {
        'à'..='å' | 'ā' => 'A',
        'ç' | 'č' | 'ć' => 'C',
        'è'..='ë' | 'ē' => 'E',
        'ì'..='ï' => 'I',
        'ñ' | 'ń' => 'N',
        'ò'..='ö' | 'ø' | 'ō' => 'O',
        'š' | 'ś' => 'S',
        'ù'..='ü' | 'ū' => 'U',
        'ý' | 'ÿ' => 'Y',
        'ž' | 'ź' | 'ż' => 'Z',
        '[' | '{' => '(',
        ']' | '}' => ')',
        '_' | '–' | '—' | '~' => '-',
        '’' | '‘' | '`' | '´' => '\'',
        c => c.to_ascii_uppercase(),
    }
}

/// A picture being drawn on: R G B x, WIDTH across.
pub struct Canvas<'a>(pub &'a mut [u8]);

impl Canvas<'_> {
    fn dot(&mut self, x: usize, y: usize, c: [u8; 3]) {
        if x < WIDTH && y < HEIGHT {
            let at = (y * WIDTH + x) * 4;
            self.0[at..at + 3].copy_from_slice(&c);
        }
    }

    pub fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, c: [u8; 3]) {
        for y in y..y + h {
            for x in x..x + w {
                self.dot(x, y, c);
            }
        }
    }

    /// Darkens everything, behind the menu.
    pub fn dim(&mut self) {
        self.0.iter_mut().for_each(|v| *v /= 3);
    }

    /// Unknown characters leave a gap.
    pub fn text(&mut self, x: usize, y: usize, text: &str, c: [u8; 3]) {
        for (i, letter) in text.chars().enumerate() {
            let Some(n) = LETTERS.find(plain(letter)) else { continue };
            for (row, bits) in DOTS[n].iter().enumerate() {
                for column in 0..5 {
                    if bits >> (4 - column) & 1 != 0 {
                        let x = x + i * CELL.0 + column * 2;
                        self.dot(x, y + row, c);
                        self.dot(x + 1, y + row, c);
                    }
                }
            }
        }
    }

    /// The frame rate, bottom right, inside what a TV shows.
    pub fn fps(&mut self, fps: u32) {
        let text = fps.to_string();
        let c = match fps {
            0..30 => RED,
            30..60 => YELLOW,
            _ => GREEN,
        };
        let w = text.len() * CELL.0 + 2;
        let (x, y) = (WIDTH - 24 - w, HEIGHT - 22);
        self.fill(x, y, w, 11, BLACK);
        self.text(x + 2, y + 2, &text, c);
    }

    pub fn notice(&mut self, text: &str) {
        let lines = wrap(text, COLUMNS - 4);
        let h = lines.len() * CELL.1 + 6;
        self.fill(0, 12, WIDTH, h, BLACK);
        for (i, line) in lines.iter().enumerate() {
            let x = (WIDTH - line.len() * CELL.0) / 2;
            self.text(x, 16 + i * CELL.1, line, WHITE);
        }
    }

    /// Around what is picked: left, top, width and height on the stage.
    pub fn frame(&mut self, at: [f64; 4], stage: (u32, u32)) {
        let (across, down) = (WIDTH as f64 / f64::from(stage.0), HEIGHT as f64 / f64::from(stage.1));
        let [x, w] = [at[0] * across, at[2] * across].map(|v| v.round() as usize);
        let [y, h] = [at[1] * down, at[3] * down].map(|v| v.round() as usize);
        self.fill(x, y, w, 1, YELLOW);
        self.fill(x, y + h - 1, w, 1, YELLOW);
        self.fill(x, y, 2, h, YELLOW);
        self.fill(x + w - 2, y, 2, h, YELLOW);
    }

    /// The mouse pointer; `x` and `y` are on the stage.
    pub fn pointer(&mut self, x: f64, y: f64, stage: (u32, u32), hand: bool) {
        // Outline then inside, one byte per row, leftmost dot in the top bit.
        const EDGE: [u8; 12] = [0x80, 0xC0, 0xE0, 0xF0, 0xF8, 0xFC, 0xFE, 0xFF, 0xFC, 0xFC, 0xCE, 0x0E];
        const FILL: [u8; 12] = [0x00, 0x00, 0x40, 0x60, 0x70, 0x78, 0x7C, 0x70, 0x58, 0x08, 0x04, 0x00];
        let left = (x * WIDTH as f64 / f64::from(stage.0)) as usize;
        let top = (y * HEIGHT as f64 / f64::from(stage.1)) as usize;
        for row in 0..12 {
            for column in 0..8 {
                let bit = 0x80 >> column;
                if EDGE[row] & bit != 0 {
                    let c = if FILL[row] & bit == 0 { BLACK } else if hand { YELLOW } else { WHITE };
                    // Square on the screen: 1.75 pixels a dot.
                    for x in column * 7 / 4..(column + 1) * 7 / 4 {
                        self.dot(left + x, top + row, c);
                    }
                }
            }
        }
    }
}

pub fn wrap(text: &str, columns: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().unwrap();
        if line.is_empty() {
            line.extend(word.chars().take(columns));
        } else if line.chars().count() + 1 + word.chars().count() <= columns {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(word.chars().take(columns).collect());
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_edges() {
        assert!("Pokémon ÀÖ [2]_#&+".chars().all(|c| c == ' ' || LETTERS.contains(plain(c))));
        assert_eq!(LETTERS.chars().count(), DOTS.len());
        assert!(DOTS.iter().all(|d| d.iter().any(|r| *r != 0)));
        let mut p = vec![0; WIDTH * HEIGHT * 4];
        let mut c = Canvas(&mut p);
        // Nothing here may run off the picture.
        c.pointer(292.0, 223.0, (293, 224), true);
        c.text(WIDTH - 4, HEIGHT - 3, "WWW", WHITE);
        c.notice(&"word ".repeat(12));
        c.fps(1234);
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("", 7), [""]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd"]);
    }
}
