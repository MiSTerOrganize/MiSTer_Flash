//! The list of games. The MiSTer menu shows a ZIP as a folder, and only a few
//! cores it knows by name can change that. Here a ZIP is one item that starts
//! with one press, the way the Neo Geo core has it.

use std::path::{Path, PathBuf};

use crate::input::{Raw, pad};
use crate::menu::Buttons;
use crate::osd::{BLACK, CELL, Canvas, GREY, WHITE, YELLOW};

/// Names on a page, and letters across.
const ROWS: usize = 16;
const ACROSS: usize = 36;
const TOP: usize = 34;

#[derive(Debug, PartialEq)]
struct Item {
    /// As it is on the card.
    name: String,
    folder: bool,
}

impl Item {
    fn title(&self) -> &str {
        if self.folder { &self.name } else { self.name.rsplit_once('.').map_or(&self.name, |(n, _)| n) }
    }
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    None,
    Close,
    Start(PathBuf),
}

pub struct List {
    home: PathBuf,
    dir: PathBuf,
    items: Vec<Item>,
    row: usize,
    /// The first one on the page.
    top: usize,
    /// Pictures since the row changed, for a name that is too long to fit.
    shown: usize,
    buttons: Buttons,
}

/// What can be played, and folders; folders first, each by name.
fn read(dir: &Path) -> Vec<Item> {
    let mut items: Vec<Item> = std::fs::read_dir(dir)
        .inspect_err(|e| tracing::error!("{}: {e}", dir.display()))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let kind = e.file_type().ok()?;
            let folder = if kind.is_symlink() { e.path().is_dir() } else { kind.is_dir() };
            let end = name.rsplit_once('.').map_or(String::new(), |(_, end)| end.to_lowercase());
            // The text lists that come with a sorted collection have no games in them.
            let fits = if folder { !name.starts_with("Lists by ") } else { end == "swf" || end == "zip" };
            (fits && !name.starts_with(['.', '_'])).then_some(Item { name, folder })
        })
        .collect();
    items.sort_by_cached_key(|i| (!i.folder, i.name.to_lowercase()));
    items
}

impl List {
    /// Opens at `last`, the game played before, if it is still there.
    pub fn open(home: PathBuf, last: Option<&Path>, raw: &Raw) -> Self {
        let mut list = List { dir: home.clone(), home, items: Vec::new(), row: 0, top: 0, shown: 0, buttons: Buttons::new(raw) };
        let at = last.filter(|l| l.starts_with(&list.home)).and_then(|l| {
            // It can be a file inside a ZIP.
            l.ancestors().find(|p| p.parent().is_some_and(Path::is_dir) && p.starts_with(&list.home) && *p != list.home)
        });
        let (dir, name) = at.map_or((list.home.clone(), None), |p| {
            (p.parent().unwrap().to_owned(), p.file_name().map(|n| n.to_string_lossy().into_owned()))
        });
        list.go(dir, name.as_deref());
        list
    }

    fn go(&mut self, dir: PathBuf, name: Option<&str>) {
        self.items = read(&dir);
        self.dir = dir;
        self.top = 0;
        self.select(name.and_then(|n| self.items.iter().position(|i| i.name == n)).unwrap_or(0));
    }

    fn select(&mut self, row: usize) {
        self.row = row.min(self.items.len().saturating_sub(1));
        self.shown = 0;
        if self.row < self.top {
            self.top = self.row;
        } else if self.row >= self.top + ROWS {
            self.top = self.row + 1 - ROWS;
        }
    }

    /// To the first name with another letter.
    fn letter(&mut self, on: bool) {
        let of = |i: &Item| (i.folder, i.name.chars().next().map(|c| c.to_ascii_lowercase()));
        let Some(now) = self.items.get(self.row).map(of) else { return };
        let row = if on {
            self.items[self.row..].iter().position(|i| of(i) != now).map_or(self.items.len(), |n| self.row + n)
        } else {
            // To the start of this letter, or of the one before.
            let start = self.items.iter().position(|i| of(i) == now).unwrap_or(0);
            if start < self.row || start == 0 {
                start
            } else {
                let before = of(&self.items[start - 1]);
                self.items.iter().position(|i| of(i) == before).unwrap_or(0)
            }
        };
        self.select(row);
    }

    /// One picture's worth of input. The second value is whether to draw again.
    pub fn step(&mut self, raw: &Raw) -> (Outcome, bool) {
        let before = self.slid();
        self.shown += 1;
        let pressed = self.buttons.step(raw);
        if pressed == 0 {
            return (Outcome::None, self.slid() != before);
        }
        let count = self.items.len();
        if pressed & pad::PAUSE != 0 {
            return (Outcome::Close, true);
        } else if pressed & (pad::X | pad::Y) != 0 {
            if self.dir == self.home {
                return (Outcome::Close, true);
            }
            let name = self.dir.file_name().map(|n| n.to_string_lossy().into_owned());
            let up = self.dir.parent().unwrap_or(&self.home).to_owned();
            self.go(up, name.as_deref());
        } else if count == 0 {
        } else if pressed & pad::UP != 0 {
            self.select((self.row + count - 1) % count);
        } else if pressed & pad::DOWN != 0 {
            self.select((self.row + 1) % count);
        } else if pressed & pad::LEFT != 0 {
            self.select(self.row.saturating_sub(ROWS));
        } else if pressed & pad::RIGHT != 0 {
            self.select(self.row + ROWS);
        } else if pressed & (pad::L | pad::R) != 0 {
            self.letter(pressed & pad::R != 0);
        } else if pressed & (pad::A | pad::B) != 0 {
            let path = self.dir.join(&self.items[self.row].name);
            if !self.items[self.row].folder {
                return (Outcome::Start(path), true);
            }
            self.go(path, None);
        }
        (Outcome::None, true)
    }

    /// How many letters a name too long to fit has moved along.
    fn slid(&self) -> usize {
        let long = self.items.get(self.row).map_or(0, |i| i.title().chars().count()).saturating_sub(ACROSS - 2);
        if long == 0 { 0 } else { (self.shown.saturating_sub(60) / 8 % (long + 16)).min(long) }
    }

    pub fn draw(&self, canvas: &mut Canvas) {
        canvas.0.fill(0);
        let cut = |text: &str, from: usize| text.chars().skip(from).take(ACROSS - 2).collect::<String>();
        let title = if self.dir == self.home { "Flash".into() } else { self.dir.file_name().unwrap_or_default().to_string_lossy() };
        canvas.text(34, 18, &cut(&title, 0), YELLOW);
        if self.items.is_empty() {
            let empty = if self.dir == self.home { "Put games in games/Flash" } else { "No games here" };
            canvas.text(58, TOP + 40, empty, WHITE);
        }
        for (i, item) in self.items.iter().enumerate().skip(self.top).take(ROWS) {
            let (y, on) = (TOP + (i - self.top) * CELL.1, i == self.row);
            if on {
                canvas.text(34, y, ">", YELLOW);
            }
            canvas.text(58, y, &cut(item.title(), if on { self.slid() } else { 0 }), if on { WHITE } else { GREY });
            if item.folder {
                canvas.fill(466, y, 14, CELL.1, BLACK);
                canvas.text(468, y, "/", GREY);
            }
        }
        let place = if self.items.is_empty() { String::new() } else { format!("{} of {}", self.row + 1, self.items.len()) };
        canvas.text(34, 202, "A open  X back  LB RB letter", GREY);
        canvas.text(480 - place.len() * CELL.0, 212, &place, GREY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, files: &[&str]) -> PathBuf {
        let home = std::env::temp_dir().join(format!("flash_{}_{name}", std::process::id()));
        for f in files {
            std::fs::create_dir_all(home.join(f).parent().unwrap()).unwrap();
            std::fs::write(home.join(f), "x").unwrap();
        }
        home
    }

    fn press(list: &mut List, buttons: &[u32]) -> Outcome {
        let mut last = Outcome::None;
        for b in buttons {
            last = list.step(&Raw { pads: [*b, 0], ..Raw::default() }).0;
            list.step(&Raw::default());
        }
        last
    }

    fn names(list: &List) -> Vec<&str> {
        list.items.iter().map(Item::title).collect()
    }

    #[test]
    fn a_zip_is_one_item() {
        use pad::{A, DOWN, X};
        let home = card("list", &["b.SWF", "A game. Part 2.zip", "1 Flash/#/9.zip", "1 Flash/Lists by Label/x.txt", "readme.txt", ".hid.swf"]);
        let mut l = List::open(home.clone(), None, &Raw::default());
        assert_eq!(names(&l), ["1 Flash", "A game. Part 2", "b"]);
        assert_eq!(press(&mut l, &[DOWN, A]), Outcome::Start(home.join("A game. Part 2.zip")));
        press(&mut l, &[DOWN, DOWN, A]);
        assert_eq!(names(&l), ["#"]);
        assert_eq!(press(&mut l, &[A, A]), Outcome::Start(home.join("1 Flash/#/9.zip")));
        // Back up, on the folder it came out of, and out at the top.
        assert_eq!(press(&mut l, &[X, X]), Outcome::None);
        assert_eq!((l.row, press(&mut l, &[X])), (0, Outcome::Close));
        // At the last game, also when it was a file inside its ZIP.
        for last in ["A game. Part 2.zip", "A game. Part 2.zip/content/a.com/b.swf"] {
            assert_eq!(List::open(home.clone(), Some(&home.join(last)), &Raw::default()).row, 1);
        }
        let l = List::open(home.clone(), Some(&home.join("1 Flash/gone.zip")), &Raw::default());
        assert_eq!(names(&l), ["#"]);
        for last in ["/etc/passwd".into(), home.clone(), home.join("no/such/file.swf")] {
            assert_eq!(List::open(home.clone(), Some(&last), &Raw::default()).dir, home);
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn pages_and_letters() {
        use pad::{DOWN, L, LEFT, R, RIGHT, UP};
        let files: Vec<String> = ["a", "b", "c"].iter().flat_map(|l| (0..20).map(move |n| format!("{l}{n:02}.swf"))).collect();
        let home = card("pages", &files.iter().map(String::as_str).collect::<Vec<_>>());
        let mut l = List::open(home.clone(), None, &Raw::default());
        for (buttons, row) in [(&[UP][..], 59), (&[DOWN], 0), (&[RIGHT], 16), (&[R], 20), (&[R], 40), (&[R], 59), (&[L], 40),
            (&[L], 20), (&[DOWN, L], 20), (&[L, L], 0), (&[RIGHT, RIGHT, RIGHT, RIGHT], 59), (&[LEFT], 43)] {
            press(&mut l, buttons);
            assert_eq!(l.row, row);
            assert!((l.top..l.top + ROWS).contains(&l.row));
        }
        std::fs::remove_dir_all(&home).unwrap();
        // The folder is gone, a card pulled out for instance.
        let mut l = List::open(home, None, &Raw::default());
        assert_eq!(press(&mut l, &[UP, DOWN, LEFT, RIGHT, L, R, pad::A]), Outcome::None);
        l.draw(&mut Canvas(&mut vec![0; 512 * 224 * 4]));
    }

    #[test]
    fn a_long_name_moves_to_its_end() {
        let long = "The Extremely Long Name of a Flash Game: Pokémon Edition";
        let home = card("long", &[&format!("{}.zip", long.replace(':', "_"))]);
        let mut l = List::open(home.clone(), None, &Raw::default());
        let most = (0..2000).map(|_| { l.step(&Raw::default()); l.slid() }).max().unwrap();
        assert_eq!(most, long.chars().count() - (ACROSS - 2));
        l.draw(&mut Canvas(&mut vec![0; 512 * 224 * 4]));
        std::fs::remove_dir_all(home).unwrap();
    }
}
