//! What is being played: a plain SWF, or a ZIP holding a movie's web site the
//! way Flashpoint Archive packs it (`content/<host>/<path>`).

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use percent_encoding::percent_decode_str;
use url::Url;

type Archive = zip::ZipArchive<BufReader<File>>;

pub enum Site {
    /// The folder a plain SWF sits in; its neighbours can be loaded.
    Folder(PathBuf),
    Zip { archive: Mutex<Archive>, names: HashMap<String, usize> },
}

pub struct Movie {
    /// File name without its extension.
    pub name: String,
    /// The address the movie believes it is at.
    pub url: Url,
    pub swf: Vec<u8>,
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
            Site::Zip { archive, names } => {
                let key = key(url);
                let www = key.strip_prefix("content/www.").map(|k| format!("content/{k}"));
                let index = names.get(&key).or_else(|| names.get(&www?))?;
                let mut data = Vec::new();
                archive.lock().unwrap().by_index(*index).ok()?.read_to_end(&mut data).ok()?;
                Some(data)
            }
        }
    }
}

fn open_zip(path: &Path) -> Result<(Url, Vec<u8>, Site), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut archive = Archive::new(BufReader::new(file)).map_err(|_| "it is not a ZIP, or it is damaged")?;

    // The address to start is not in Flashpoint's own ZIP; our downloader adds
    // it as the ZIP's comment.
    let start = String::from_utf8_lossy(archive.comment()).trim().to_owned();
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
    let url = Url::parse(&start).ok().filter(|u| u.has_host()).or_else(|| Url::parse(&guess?).ok());
    let url = url.ok_or("there is no Flash movie in this ZIP")?;
    // A ZIP that is not Flashpoint's: everything is on one made-up site.
    if !names.keys().any(|n| n.starts_with("content/")) {
        names = names.into_iter().map(|(n, i)| (format!("content/localhost/{n}"), i)).collect();
    }
    let site = Site::Zip { archive: Mutex::new(archive), names };
    let swf = site.read(&url).ok_or_else(|| format!("{url} is not in this ZIP"))?;
    Ok((url, swf, site))
}

impl Movie {
    pub fn open(path: &Path) -> Result<Self, String> {
        let name = path.file_stem().ok_or("no file name")?.to_string_lossy().into_owned();
        let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        let zip = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        let (url, swf, site) = if zip {
            open_zip(path)?
        } else {
            let path = path.canonicalize().map_err(|e| e.to_string())?;
            let url = Url::from_file_path(&path).map_err(|()| "bad path")?;
            let swf = std::fs::read(&path).map_err(|e| e.to_string())?;
            (url, swf, Site::Folder(path.parent().unwrap_or(Path::new("/")).into()))
        };
        if !is_swf(&swf) {
            return Err("this is not a Flash movie".into());
        }
        let mut crc = flate2::CrcWriter::new(std::io::sink());
        let _ = crc.write_all(&swf);
        let id = format!("{:08x}-{size:x}", crc.crc().sum());
        Ok(Movie { name, url, swf, id, site: Arc::new(site) })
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
}
