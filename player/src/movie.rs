//! What is being played: a plain SWF, or a ZIP holding a movie's web site the
//! way Flashpoint Archive packs it (`content/<host>/<path>`).
//!
//! A SWF can also carry the rest of its web site. The movie comes first, as in
//! any SWF, then a ZIP with the other files. The ZIP's comment has the address
//! and then `movie <bytes> <name>`: where the movie ends and what it was called.
//! `Flash --swf <folder> <zips>` makes them.

use ruffle_core::tag_utils::SwfMovieData;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use percent_encoding::percent_decode_str;
use url::Url;

/// A movie: its address, the file, where the others are, and for Shockwave the
/// line it is started with.
type Found = (Url, Vec<u8>, Site, Option<String>);
type Archive = zip::ZipArchive<BufReader<File>>;

pub enum Site {
    /// The folder a plain SWF sits in; its neighbours can be loaded.
    Folder(PathBuf),
    Zip { archive: Mutex<Archive>, names: HashMap<String, usize>, front: Option<Front> },
}

/// The movie at the front of a SWF that carries more.
pub struct Front {
    file: PathBuf,
    size: u64,
    /// As in `names`.
    name: String,
}

impl Front {
    fn read(&self) -> Option<Vec<u8>> {
        let mut data = Vec::new();
        File::open(&self.file).ok()?.take(self.size).read_to_end(&mut data).ok()?;
        (data.len() as u64 == self.size).then_some(data)
    }
}

pub struct Movie {
    /// File name without its extension.
    pub name: String,
    /// The address the movie believes it is at.
    pub url: Url,
    pub swf: Vec<u8>,
    /// A Shockwave movie, and how it is started: its address, then what the old
    /// player was told, `--setExternalParam a b` and so on.
    pub shockwave: Option<String>,
    /// Tells one game from another: a checksum of the movie and the file size.
    pub id: String,
    pub site: Arc<Site>,
}

/// An address the way a file is looked up: no scheme, query or case.
fn key(url: &Url) -> String {
    let path = percent_decode_str(url.path()).decode_utf8_lossy().to_lowercase();
    format!("content/{}{path}", url.host_str().unwrap_or(""))
}

fn is_swf(data: &[u8]) -> bool {
    matches!(data.get(..3), Some(b"FWS" | b"CWS" | b"ZWS"))
}

fn is_director(data: &[u8]) -> bool {
    matches!(data.get(..4), Some(b"RIFX" | b"XFIR"))
}

/// What Shockwave movies are called.
pub const DIRECTOR: [&str; 3] = [".dcr", ".dir", ".dxr"];

fn named_director(name: &str) -> bool {
    let name = name.split(['?', '#']).next().unwrap_or("").to_lowercase();
    DIRECTOR.iter().any(|e| name.ends_with(e))
}

/// The address in the line a Shockwave movie is started with.
fn address(line: &str) -> Option<Url> {
    Url::parse(&vm_rust::player::native::launch(line).address).ok().filter(|u| u.has_host())
}

impl Site {
    pub fn read(&self, url: &Url) -> Option<Vec<u8>> {
        match self {
            Site::Folder(dir) => {
                // Only the movie's own folder, whatever the address says.
                let name = percent_decode_str(url.path_segments()?.next_back()?).decode_utf8_lossy().into_owned();
                if url.scheme() != "file" || name.is_empty() || name.contains(['/', '\\']) || name == ".." {
                    return None;
                }
                std::fs::read(dir.join(name)).ok()
            }
            Site::Zip { archive, front, .. } => {
                let index = match self.find(url)? {
                    Some(index) => index,
                    None => return front.as_ref()?.read(),
                };
                let mut data = Vec::new();
                archive.lock().unwrap().by_index(index).ok()?.read_to_end(&mut data).ok()?;
                Some(data)
            }
        }
    }

    /// A file as the Shockwave engine asks for it: `www.site.com/folder/name`.
    pub fn file(&self, name: &str) -> Option<Vec<u8>> {
        match self {
            Site::Folder(dir) => {
                // Only the movie's own folder, whatever the name says.
                let name = name.strip_prefix("localhost/").filter(|n| !n.is_empty() && !n.contains(['/', '\\']) && *n != "..")?;
                std::fs::read(dir.join(name)).ok().or_else(|| {
                    let same = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().eq_ignore_ascii_case(name);
                    std::fs::read(std::fs::read_dir(dir).ok()?.flatten().find(same)?.path()).ok()
                })
            }
            Site::Zip { archive, names, .. } => {
                let mut data = Vec::new();
                let index = *names.get(&format!("content/{}", name.to_lowercase()))?;
                archive.lock().unwrap().by_index(index).ok()?.read_to_end(&mut data).ok()?;
                Some(data)
            }
        }
    }

    /// The files of a ZIP that end in one of these, in that same form.
    pub fn names(&self, ends: &[&str]) -> Vec<String> {
        let Site::Zip { names, .. } = self else { return Vec::new() };
        let mut found: Vec<String> = names.keys().filter(|n| ends.iter().any(|e| n.ends_with(e)))
            .filter_map(|n| n.strip_prefix("content/")).map(String::from).collect();
        found.sort();
        found
    }

    /// Which file of the ZIP an address means; `Some(None)` is the movie in front.
    fn find(&self, url: &Url) -> Option<Option<usize>> {
        let Site::Zip { names, front, .. } = self else { return None };
        let get = |name: &str| {
            if front.as_ref().is_some_and(|f| f.name == name) { Some(None) } else { names.get(name).map(|i| Some(*i)) }
        };
                let key = key(url);
                // The address may say www. where the archive does not.
                let www = key.strip_prefix("content/www.").map(|k| format!("content/{k}"));
                std::iter::once(&key).chain(&www).find_map(|key| {
                    // A folder means the page in it.
                    let folder = key.trim_end_matches('/');
                    get(key).or_else(|| {
                        ["index.html", "index.htm", "index.php", "default.htm", "default.html"]
                            .iter()
                            .find_map(|page| get(&format!("{folder}/{page}")))
                    })
                })
    }
}

/// The movie on a web page, with the variables the page hands it.
///
/// About one Flashpoint entry in 23 starts from a page. This is not a browser:
/// it takes the first address in quotes that ends in .swf and is in the ZIP.
fn movie_on_page(page: &str, at: &Url, site: &Site, depth: u32) -> Option<(Url, Vec<u8>)> {
    let page = page.replace("&amp;", "&").replace("\\/", "/");
    let quoted = |text: &str| -> Vec<String> { text.split(['"', '\'']).map(|t| t.trim().to_owned()).collect() };
    let words = quoted(&page);
    let ends = |w: &str, end: &str| w.split(['?', '#']).next().unwrap_or("").to_lowercase().ends_with(end);
    let vars = words.windows(3).find_map(|w| {
        let before = w[0].to_lowercase();
        // flashvars="..."  or  name="flashvars" value="..."
        if before.ends_with("flashvars=") || before.ends_with("flashvars =") {
            Some(w[1].clone())
        } else if w[1].eq_ignore_ascii_case("flashvars") {
            page.split(w[1].as_str()).nth(1).and_then(|rest| quoted(rest).get(2).cloned())
        } else {
            None
        }
    });
    let vars = vars.filter(|v| v.contains('=') && v.len() < 0x10000);
    // Installers that every page of the time carried.
    let installer = |w: &str| w.to_lowercase().contains("expressinstall") || w.to_lowercase().contains("playerproductinstall");
    let names = words.iter().filter(|w| !installer(w));
    // Old embed code gives the name without its ending: 'src','game'.
    let bare = words.windows(3).filter(|w| ["src", "movie"].contains(&w[0].to_lowercase().as_str()) && w[1] == ",")
        .map(|w| format!("{}.swf", w[2]));
    let swfs: Vec<String> = names.clone().filter(|w| ends(w, ".swf")).cloned().chain(bare).collect();
    for name in swfs {
        let Ok(mut url) = at.join(&name) else { continue };
        if let Some(swf) = site.read(&url).filter(|d| is_swf(d)) {
            if let Some(vars) = &vars {
                let query = url.query().map_or(vars.clone(), |q| format!("{q}&{vars}"));
                url.set_query(Some(&query));
            }
            return Some((url, swf));
        }
    }
    // A page of frames.
    if depth > 0 {
        for name in names.filter(|w| ends(w, ".html") || ends(w, ".htm") || ends(w, ".php")) {
            let Ok(url) = at.join(name) else { continue };
            if url == *at {
                continue;
            }
            if let Some(inner) = site.read(&url)
                && let Some(found) = movie_on_page(&String::from_utf8_lossy(&inner), &url, site, depth - 1)
            {
                return Some(found);
            }
        }
    }
    None
}

/// The MiSTer menu shows a ZIP as a folder, so what it hands over can be a file
/// inside one: `Game.zip/content/<host>/game.swf`.
fn inside(path: &Path) -> Option<(&Path, String)> {
    let zip = path.ancestors().skip(1).find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) && p.is_file())?;
    Some((zip, path.strip_prefix(zip).ok()?.to_string_lossy().replace('\\', "/")))
}

fn open_zip(path: &Path, wanted: Option<&str>) -> Result<Found, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = Archive::new(BufReader::new(file)).map_err(|_| "it is not a ZIP, or it is damaged")?;

    // The address to start is not in Flashpoint's own ZIP; our downloader adds
    // it as the first line of the ZIP's comment.
    let comment = String::from_utf8_lossy(archive.comment()).into_owned();
    let line = comment.lines().next().unwrap_or("").trim();
    let start = line;
    let front = comment.lines().nth(1).and_then(|l| l.strip_prefix("movie ")?.split_once(' '))
        .and_then(|(size, name)| Some(Front { file: path.into(), size: size.parse().ok()?, name: name.trim().into() }));
    let mut names = HashMap::new();
    let mut movies = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(|e| e.to_string())?;
        let name = entry.name().replace('\\', "/");
        if name.to_lowercase().ends_with(".swf") {
            movies.push((name.matches('/').count(), std::cmp::Reverse(entry.size()), name.clone()));
        }
        names.insert(name.to_lowercase(), i);
    }
    // Without one: the SWF nearest the top, and the biggest of those.
    movies.sort();
    let guess = movies.first().map(|(_, _, name)| match name.strip_prefix("content/") {
        Some(rest) => format!("http://{rest}"),
        None => format!("http://localhost/{name}"),
    });
    let start = Url::parse(start).ok().filter(|u| u.has_host());
    let guess = guess.and_then(|g| Url::parse(&g).ok());
    // A ZIP that is not Flashpoint's: everything is on one made-up site.
    if front.is_none() && !names.keys().any(|n| n.starts_with("content/")) {
        names = names.into_iter().map(|(n, i)| (format!("content/localhost/{n}"), i)).collect();
    }
    let site = Site::Zip { archive: Mutex::new(archive), names, front };
    if let Some(name) = wanted {
        let name = name.strip_prefix("content/").map_or_else(|| format!("localhost/{name}"), String::from);
        let url = Url::parse(&format!("http://{}", name.replace('%', "%25").replace('#', "%23").replace('?', "%3F")));
        let url = url.map_err(|e| e.to_string())?;
        // The one the ZIP starts with may come with more in its address.
        if named_director(url.path()) {
            let own = address(line).is_some_and(|a| site.find(&a).is_some_and(|i| Some(i) == site.find(&url)));
            let line = if own { line.into() } else { url.to_string() };
            return director(url, site, line);
        }
        let url = start.filter(|s| key(s) == key(&url)).unwrap_or(url);
        let swf = site.read(&url).ok_or("this file in the ZIP cannot be read")?;
        return Ok((url, swf, site, None));
    }
    // A Shockwave movie's line says more than its address.
    let told = address(line);
    if let Some(url) = &told
        && named_director(url.path())
    {
        return director(url.clone(), site, line.into());
    }
    let page = told.as_ref().is_some_and(|u| site.read(u).is_some());
    if let Some(url) = &start
        && let Some(data) = site.read(url)
    {
        if is_swf(&data) {
            return Ok((url.clone(), data, site, None));
        }
        if let Some((url, swf)) = movie_on_page(&String::from_utf8_lossy(&data), url, &site, 2) {
            return Ok((url, swf, site, None));
        }
    }
    let movies = site.names(&DIRECTOR);
    if let Some(first) = movies.iter().min_by_key(|n| n.matches('/').count())
        && (page || guess.is_none())
    {
        // The page it starts from is for the engine to read.
        if page && let Some(url) = told {
            return director(url, site, line.into());
        }
        let first = first.replace('%', "%25").replace('#', "%23").replace('?', "%3F");
        let url = Url::parse(&format!("http://{first}")).map_err(|e| e.to_string())?;
        let line = url.to_string();
        return director(url, site, line);
    }
    let url = guess.ok_or("there is no Flash or Shockwave movie in this ZIP")?;
    let swf = site.read(&url).ok_or("the movie in this ZIP cannot be read")?;
    Ok((url, swf, site, None))
}

/// `url` may be a page, or not be there: then the engine finds the movie.
fn director(url: Url, site: Site, line: String) -> Result<Found, String> {
    let movie = site.read(&url).or_else(|| site.file(site.names(&DIRECTOR).first()?));
    let movie = movie.ok_or("the Shockwave movie in this ZIP cannot be read")?;
    Ok((url, movie, site, Some(line)))
}

/// A SWF with the rest of its web site behind it.
fn carries_more(path: &Path) -> Option<Result<Found, String>> {
    let archive = Archive::new(BufReader::new(File::open(path).ok()?)).ok()?;
    let ours = String::from_utf8_lossy(archive.comment()).lines().nth(1).is_some_and(|l| l.starts_with("movie "));
    ours.then(|| open_zip(path, None))
}

impl Movie {
    /// Writes it as one SWF that carries the other files of its ZIP.
    pub fn write_swf(&self, to: &Path) -> Result<(), String> {
        let bad = |e: &dyn std::fmt::Display| e.to_string();
        if self.shockwave.is_some() {
            return Err("this is a Shockwave movie, which stays a ZIP".into());
        }
        let Site::Zip { archive, names, .. } = &*self.site else { return Err("not from a ZIP".into()) };
        let Some(Some(main)) = self.site.find(&self.url) else { return Err("no movie".into()) };
        let name = names.iter().find(|(_, i)| **i == main).map(|(n, _)| n).ok_or("no name")?;
        let comment = format!("{}\nmovie {} {name}", self.url, self.swf.len());
        if comment.len() > 0xFFFF || name.contains('\n') {
            return Err("the address is too long".into());
        }
        let mut file = File::options().read(true).write(true).create_new(true).open(to).map_err(|e| bad(&e))?;
        file.write_all(&self.swf).map_err(|e| bad(&e))?;
        let mut zip = zip::ZipWriter::new(file);
        let mut archive = archive.lock().unwrap();
        // A plain ZIP is on a made-up site; here that has to be said.
        let plain = !names.keys().any(|n| archive.index_for_name(n).is_some() || !n.starts_with("content/localhost/"));
        for i in (0..archive.len()).filter(|i| *i != main) {
            let file = archive.by_index_raw(i).map_err(|e| bad(&e))?;
            let name = format!("{}{}", if plain { "content/localhost/" } else { "" }, file.name().replace('\\', "/"));
            zip.raw_copy_file_rename(file, name).map_err(|e| bad(&e))?;
        }
        zip.set_comment(comment);
        zip.finish().map_err(|e| bad(&e))?.sync_all().map_err(|e| bad(&e))
    }

    /// The same game, file for file?
    pub fn same(&self, other: &Self) -> Result<(), String> {
        let (Site::Zip { names, .. }, Site::Zip { names: more, .. }) = (&*self.site, &*other.site) else { return Err("not ZIPs".into()) };
        if (&self.name, &self.url, &self.swf) != (&other.name, &other.url, &other.swf) {
            return Err("another movie".into());
        }
        if names.len() != more.len() + 1 || self.others() != other.others() {
            return Err("not as many files".into());
        }
        for name in names.keys() {
            let read = |m: &Self| {
                let Site::Zip { archive, names, front } = &*m.site else { return None };
                if front.as_ref().is_some_and(|f| f.name == *name) {
                    return front.as_ref()?.read();
                }
                let mut data = Vec::new();
                archive.lock().unwrap().by_index(*names.get(name)?).ok()?.read_to_end(&mut data).ok()?;
                Some(data)
            };
            if read(self).is_none_or(|a| read(other) != Some(a)) {
                return Err(format!("{name} differs"));
            }
        }
        Ok(())
    }

    /// The other movies that came with this one, the biggest first: some
    /// games are a small movie that loads the real one.
    pub fn others(&self) -> Vec<Vec<u8>> {
        // Enough for all but a few, and it does not take long.
        const MOST: u64 = 16 << 20;
        let Site::Zip { archive, names, .. } = &*self.site else { return Vec::new() };
        let mut archive = archive.lock().unwrap();
        let mut found: Vec<(u64, usize)> = names.iter().filter(|(n, _)| n.ends_with(".swf"))
            .filter_map(|(_, i)| Some((archive.by_index_raw(*i).ok()?.size(), *i))).collect();
        found.sort_by_key(|(size, i)| (std::cmp::Reverse(*size), *i));
        let mut left = MOST;
        found.retain(|(size, _)| {
            let fits = *size <= left;
            left -= if fits { *size } else { 0 };
            fits
        });
        found.into_iter().filter_map(|(_, i)| {
            let mut data = Vec::new();
            archive.by_index(i).ok()?.read_to_end(&mut data).ok()?;
            (is_swf(&data) && data != self.swf).then_some(data)
        }).collect()
    }

    pub fn unpack(&self) -> Result<SwfMovieData, String> {
        SwfMovieData::from_data(&self.swf, self.url.to_string(), None, None).map_err(|e| e.to_string())
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let stem = |p: &Path| p.file_stem().map(|n| n.to_string_lossy().into_owned()).ok_or("no file name");
        if let Some((zip, wanted)) = inside(path) {
            let usual = Self::open(zip);
            let (url, swf, site, line) = open_zip(zip, Some(&wanted))?;
            // Another version than the ZIP's own keeps its own saves.
            let name = match usual {
                Ok(m) if m.swf == swf => m.name,
                _ => format!("{} - {}", stem(zip)?, stem(path)?),
            };
            return Self::of(name, url, swf, std::fs::metadata(zip).map_err(|e| e.to_string())?.len(), site, line);
        }
        let name = stem(path)?;
        let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        let zip = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        let (url, swf, site, line) = if zip {
            open_zip(path, None)?
        } else if let Some(found) = carries_more(path) {
            found?
        } else {
            let path = path.canonicalize().map_err(|e| e.to_string())?;
            let url = Url::from_file_path(&path).map_err(|()| "bad path")?;
            let swf = std::fs::read(&path).map_err(|e| e.to_string())?;
            let site = Site::Folder(path.parent().unwrap_or(Path::new("/")).into());
            // On a made-up site, like a plain ZIP: the engine gets no files of the MiSTer's own.
            let line = is_director(&swf).then(|| format!("http://localhost/{}", url.path().rsplit('/').next().unwrap_or("")));
            (url, swf, site, line)
        };
        Self::of(name, url, swf, size, site, line)
    }

    fn of(name: String, url: Url, swf: Vec<u8>, size: u64, site: Site, shockwave: Option<String>) -> Result<Self, String> {
        if shockwave.is_none() && !is_swf(&swf) {
            return Err("this is not a Flash or Shockwave movie".into());
        }
        let mut crc = flate2::CrcWriter::new(std::io::sink());
        let _ = crc.write_all(&swf);
        let id = format!("{:08x}-{size:x}", crc.crc().sum());
        Ok(Movie { name, url, swf, id, shockwave, site: Arc::new(site) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip(files: &[(&str, &[u8])], comment: &str, name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("flash_{}_{name}.zip", std::process::id()));
        let mut z = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, data) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.set_comment(comment);
        z.finish().unwrap();
        path
    }

    #[test]
    fn plays_the_address_in_the_comment() {
        let p = zip(&[("content/a.com/x/Big Game.swf", b"FWS1"), ("content/b.com/y.swf", b"FWS2"),
            ("content/a.com/x/data.txt", b"hi")], "http://www.a.com/x/Big%20Game.swf?level=2", "start");
        let m = Movie::open(&p).unwrap();
        assert_eq!(m.swf, b"FWS1");
        assert_eq!(m.url.query(), Some("level=2"));
        assert_eq!(m.site.read(&m.url.join("DATA.txt?r=5").unwrap()).unwrap(), b"hi");
        assert!(m.site.read(&m.url.join("no.txt").unwrap()).is_none());
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn finds_the_movie_without_one() {
        let p = zip(&[("sub/loader.swf", b"FWS3"), ("game.swf", b"CWS4")], "", "plain");
        let m = Movie::open(&p).unwrap();
        assert_eq!(m.swf, b"CWS4");
        assert_eq!(m.site.read(&m.url.join("sub/loader.swf").unwrap()).unwrap(), b"FWS3");
        std::fs::remove_file(p).unwrap();
        let p = zip(&[("readme.txt", b"x")], "", "none");
        assert!(Movie::open(&p).is_err());
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn plays_a_pick_from_inside_a_zip() {
        let p = zip(&[("content/a.com/x/Big Game.swf", b"FWS1"), ("content/b.com/hack 100%.swf", b"FWS2"),
            ("content/b.com/a.txt", b"hi")], "http://a.com/x/Big%20Game.swf?level=2", "in");
        let own = Movie::open(&p).unwrap();
        let m = Movie::open(&p.join("content/a.com/x/Big Game.swf")).unwrap();
        assert_eq!((&m.name, &m.url, &m.id), (&own.name, &own.url, &own.id));
        let m = Movie::open(&p.join("content/b.com/hack 100%.swf")).unwrap();
        assert_eq!((&m.swf[..], m.name), (&b"FWS2"[..], format!("{} - hack 100%", own.name)));
        assert_eq!(m.site.read(&m.url.join("a.txt").unwrap()).unwrap(), b"hi");
        assert!(Movie::open(&p.join("content/b.com/no.swf")).is_err());
        std::fs::remove_file(p).unwrap();
        let p = zip(&[("sub/game.swf", b"FWS3")], "", "in2");
        assert_eq!(Movie::open(&p.join("sub/game.swf")).unwrap().swf, b"FWS3");
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn a_plain_movie_stays_in_its_folder() {
        let dir = std::env::temp_dir().join(format!("flash_{}_dir", std::process::id()));
        std::fs::create_dir_all(dir.join("in")).unwrap();
        std::fs::write(dir.join("secret"), "s").unwrap();
        std::fs::write(dir.join("in/a.swf"), "FWS").unwrap();
        std::fs::write(dir.join("in/b.xml"), "b").unwrap();
        let m = Movie::open(&dir.join("in/a.swf")).unwrap();
        let read = |u: &str| m.site.read(&m.url.join(u).unwrap());
        assert_eq!(read("b.xml?x").unwrap(), b"b");
        for bad in ["../secret", "..%2fsecret", "/etc/passwd", "http://x.com/b.xml"] {
            assert!(read(bad).is_none(), "{bad}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn knows_a_shockwave_movie() {
        let starts = |files: &[(&str, &[u8])], comment: &str, inside: &str| {
            let p = zip(files, comment, &format!("sw{}", comment.len() + inside.len() * 1000));
            let m = Movie::open(&if inside.is_empty() { p.clone() } else { p.join(inside) });
            std::fs::remove_file(p).unwrap();
            m.map(|m| (m.shockwave.unwrap_or_default(), m.swf))
        };
        let own = |s: &str, d: &[u8]| Ok((s.to_string(), d.to_vec()));
        let files: [(&str, &[u8]); 4] = [("content/a.com/x/Game.DCR", b"XFIR1"), ("content/a.com/b.dcr", b"RIFX2"),
            ("content/a.com/i.html", b"<embed src=x/Game.DCR>"), ("content/a.com/ad.swf", b"FWS3")];
        let line = "\"http://www.a.com/x/Game.DCR\" --setExternalParam \"a b\" c";
        assert_eq!(starts(&files, &format!("{line}\nTORRENTZIPPED-1"), ""), own(line, b"XFIR1"));
        // Its projector may be named first.
        let long = "-t 650 ..\\SPR.exe \"http://a.com/x/game.dcr\"";
        assert_eq!(starts(&files, long, ""), own(long, b"XFIR1"));
        // From a page, which the engine reads itself.
        assert_eq!(starts(&files, "http://a.com/i.html", ""), own("http://a.com/i.html", files[2].1));
        // One that is picked; the ZIP's own keeps its line.
        assert_eq!(starts(&files, line, "content/a.com/x/Game.DCR"), own(line, b"XFIR1"));
        assert_eq!(starts(&files, line, "content/a.com/b.dcr"), own("http://a.com/b.dcr", b"RIFX2"));
        // A Flash movie stays one, whatever lies beside it.
        assert_eq!(starts(&files, "http://a.com/ad.swf", ""), own("", b"FWS3"));
        // Nobody says how: the nearest to the top.
        assert_eq!(starts(&[("sub/a.dcr", b"RIFX4"), ("my game#1.dcr", b"RIFX5")], "", ""), own("http://localhost/my%20game%231.dcr", b"RIFX5"));

        let dir = std::env::temp_dir().join(format!("flash_{}_swdir", std::process::id()));
        std::fs::create_dir_all(dir.join("in")).unwrap();
        for (name, data) in [("secret", "s"), ("in/My Game.dcr", "RIFX"), ("in/Part.cct", "part")] {
            std::fs::write(dir.join(name), data).unwrap();
        }
        let m = Movie::open(&dir.join("in/My Game.dcr")).unwrap();
        assert_eq!(m.shockwave.as_deref(), Some("http://localhost/My%20Game.dcr"));
        assert_eq!((m.site.file("localhost/My Game.dcr").unwrap(), m.site.file("localhost/part.CCT").unwrap()), (b"RIFX".to_vec(), b"part".to_vec()));
        for bad in ["localhost/../secret", "localhost/..", "localhost//etc/passwd", "x.com/Part.cct", "localhost/"] {
            assert!(m.site.file(bad).is_none(), "{bad}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_swf_carries_the_rest() {
        let files: [(&str, &[u8]); 3] = [("content/a.com/x/Game.swf", b"FWS1"), ("content/a.com/x/level.swf", b"FWS22"), ("content/a.com/i.html", b"<embed src='x/Game.swf' flashvars='a=1'>")];
        let alone: [(&str, &[u8]); 2] = [files[0], ("content.json", b"{}")];
        let plain = zip(&[("game.swf", b"FWS1"), ("sub/level.swf", b"FWS22")], "", "carry_plain");
        let to = plain.with_extension("swf");
        let _ = std::fs::remove_file(&to);
        Movie::open(&plain).unwrap().write_swf(&to).unwrap();
        let s = Movie::open(&to).unwrap();
        assert_eq!(s.site.read(&s.url.join("sub/level.swf").unwrap()).unwrap(), b"FWS22");
        Movie::open(&plain).unwrap().same(&s).unwrap();
        std::fs::remove_file(plain).unwrap();
        std::fs::remove_file(to).unwrap();
        for (n, files) in [&files[..], &alone[..]].iter().enumerate() {
            let p = zip(files, ["http://a.com/i.html", "http://a.com/x/Game.swf"][n], &format!("carry{n}"));
            let to = p.with_extension("swf");
            let _ = std::fs::remove_file(&to);
            let m = Movie::open(&p).unwrap();
            m.write_swf(&to).unwrap();
            assert!(m.write_swf(&to).is_err(), "it must not write over anything");
            let s = Movie::open(&to).unwrap();
            m.same(&s).unwrap();
            assert_eq!(s.url.query(), [Some("a=1"), None][n]);
            assert_eq!(s.site.read(&s.url).unwrap(), b"FWS1");
            assert_eq!(s.site.read(&s.url.join("level.swf?x").unwrap()).is_some(), n == 0);
            std::fs::remove_file(&p).unwrap();
            std::fs::remove_file(&to).unwrap();
        }
    }

    fn starts(files: &[(&str, &[u8])], comment: &str, name: &str) -> String {
        let p = zip(files, comment, name);
        let m = Movie::open(&p).map(|m| m.url.to_string()).unwrap_or_else(|e| e);
        std::fs::remove_file(p).unwrap();
        m
    }

    #[test]
    fn finds_the_movie_on_a_page() {
        let two: [(&str, &[u8]); 2] = [("content/a.com/g/game.swf", b"FWS1"), ("content/a.com/z.swf", b"FWSbigger")];
        let with = |page: &'static str| [two[0], two[1], ("content/a.com/g/play.html", page.as_bytes())];
        let at = "http://a.com/g/play.html";
        assert_eq!(starts(&with("<embed src=\"game.swf?x=1\" flashvars=\"a=1&amp;b=2\">"), at, "p1"),
            "http://a.com/g/game.swf?x=1&a=1&b=2");
        assert_eq!(starts(&with("<param name='FlashVars' value='lang=en'><param name='movie' value='/g/game.swf'>"), at, "p2"),
            "http://a.com/g/game.swf?lang=en");
        assert_eq!(starts(&with("AC_FL_RunContent('width','5','src','game','quality','high')"), at, "p3"),
            "http://a.com/g/game.swf");
        assert_eq!(starts(&with("swfobject.embedSWF(\"game.swf\", \"x\", \"9\", \"expressInstall.swf\")"), at, "p4"),
            "http://a.com/g/game.swf");
        // A page in a page, the folder's own page, and nothing to be found.
        let frames = [two[0], two[1], ("content/a.com/index.html", b"<frame src=\"g/play.html\">" as &[u8]),
            ("content/a.com/g/play.html", b"<embed src='game.swf'>")];
        assert_eq!(starts(&frames, "http://www.a.com/", "p5"), "http://www.a.com/g/game.swf");
        assert_eq!(starts(&two, "http://a.com/g/game.swf\nTORRENTZIPPED-1234ABCD", "p7"), "http://a.com/g/game.swf");
        assert_eq!(starts(&with("<p>gone</p>"), at, "p6"), "http://a.com/z.swf");
    }
}
