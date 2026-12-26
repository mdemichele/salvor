//! Walk a results folder, inspect every file in parallel, and decide what is worth keeping.
use crate::formats::Health;
use crate::inspect::{Category, Info, inspect};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Skip {
    Duplicate,
    Clutter,
}

#[derive(Clone, Debug, Serialize)]
pub struct Item {
    pub id: usize,
    /// Path relative to the scanned folder.
    pub path: PathBuf,
    pub size: u64,
    pub category: Category,
    pub ext: String,
    pub health: Health,
    pub note: Option<&'static str>,
    pub width: u32,
    pub height: u32,
    pub date: Option<String>,
    pub camera: Option<String>,
    pub seconds: Option<f64>,
    pub skip: Option<Skip>,
    pub same_as: Option<usize>,
    /// Suggested destination, using `/` separators.
    pub folder: String,
    pub name: String,
}

#[derive(Default)]
pub struct Progress {
    pub total: AtomicUsize,
    pub done: AtomicUsize,
    pub bytes: AtomicU64,
}

pub fn hash_file(p: &Path) -> io::Result<blake3::Hash> {
    let mut h = blake3::Hasher::new();
    h.update_reader(File::open(p)?)?;
    Ok(h.finalize())
}

const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2",
    "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Make text safe as one path component on Windows, macOS and Linux.
pub fn safe_name(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c })
        .collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut n = 0;
    let t: String = t.chars().take_while(|c| { n += c.len_utf8(); n <= 160 }).collect();
    let t = t.trim_matches(|c| c == '.' || c == ' ').to_string();
    if t.is_empty() {
        return "Unnamed".into();
    }
    let base = t.split('.').next().unwrap_or("").to_lowercase();
    if RESERVED.contains(&base.as_str()) { format!("_{t}") } else { t }
}

fn suggest(i: &Info, stem: &str) -> (String, String) {
    let year = i.date.as_ref().map(|d| &d[..4]);
    let month = i.date.as_ref().map(|d| &d[..7]);
    let stamp = i.date.as_ref().map(|d| d.replace(':', "-"));
    let (folder, base) = match i.category {
        Category::Photos => {
            let folder = match (year, month) {
                (Some(y), Some(m)) => format!("Photos/{y}/{m}"),
                _ => "Photos/No date".into(),
            };
            (folder, stamp.or(i.title.clone()).unwrap_or(stem.into()))
        }
        Category::Videos => (format!("Videos/{}", year.unwrap_or("No date")), stamp.unwrap_or(stem.into())),
        Category::Music => {
            let base = match (&i.artist, &i.title) {
                (Some(a), Some(t)) => format!("{a} - {t}"),
                (_, Some(t)) => t.clone(),
                _ => stem.into(),
            };
            let folder = match (&i.artist, &i.album) {
                (Some(a), Some(b)) => format!("Music/{}/{}", safe_name(a), safe_name(b)),
                (Some(a), None) => format!("Music/{}", safe_name(a)),
                _ => "Music/No artist".into(),
            };
            (folder, base)
        }
        Category::Documents => {
            let kind = match i.ext.as_str() {
                "pdf" => "PDF",
                "doc" | "docx" | "odt" | "rtf" | "pages" => "Word",
                "xls" | "xlsx" | "ods" | "csv" | "numbers" => "Spreadsheets",
                "ppt" | "pptx" | "odp" | "key" => "Presentations",
                "epub" => "Books",
                _ => "Text",
            };
            (format!("Documents/{kind}"), i.title.clone().unwrap_or(stem.into()))
        }
        Category::Archives => ("Archives".into(), i.title.clone().unwrap_or(stem.into())),
        Category::Other => {
            let e = if i.ext.is_empty() { "Unknown".into() } else { safe_name(&i.ext) };
            (format!("Other/{e}"), i.title.clone().unwrap_or(stem.into()))
        }
    };
    let mark = if i.health == Health::Ok { "" } else { " (damaged)" };
    let dot = if i.ext.is_empty() { String::new() } else { format!(".{}", i.ext) };
    (folder, format!("{}{mark}{dot}", safe_name(&base)))
}

/// Leftovers of the system or a browser that nobody is looking for.
fn is_clutter(i: &Info, stem: &str, dir: &Path, stems: &HashSet<(PathBuf, String)>) -> Option<&'static str> {
    let digits = |s: &str| s.len() >= 5 && s.bytes().all(|c| c.is_ascii_digit());
    if let Some(n) = stem.strip_prefix('t').filter(|n| digits(n)) {
        // Only when the full photo was recovered too. Otherwise the thumbnail is all that is left.
        let whole = ["f", "b"].iter().any(|p| stems.contains(&(dir.to_path_buf(), format!("{p}{n}"))));
        if whole {
            return Some("Thumbnail of another photo");
        }
        return None;
    }
    if i.ext == "ico" {
        return Some("Icon");
    }
    if i.category == Category::Photos && i.camera.is_none() && i.width > 0 && i.height > 0 {
        let (a, b) = (i.width.max(i.height), i.width.min(i.height));
        if a <= 160 || b <= 32 || (a as u64) * (b as u64) < 40_000 {
            return Some("Icon or web graphic");
        }
    }
    let system = ["dll", "sys", "so", "class", "pyc", "lnk", "o", "a", "elf", "reg", "plist", "cat", "mui", "ani", "cur"];
    system.contains(&i.ext.as_str()).then_some("System file")
}

pub fn scan(root: &Path, deep: bool, progress: &Progress) -> io::Result<Vec<Item>> {
    if !root.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "That folder doesn't exist"));
    }
    let mut files: Vec<(PathBuf, u64)> = walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter(|e| {
            let n = e.file_name().to_string_lossy();
            !(n.starts_with('.') || n == "report.xml" || n == "photorec.log" || n == "photorec.se2")
        })
        .filter_map(|e| Some((e.path().strip_prefix(root).ok()?.to_path_buf(), e.metadata().ok()?.len())))
        .collect();
    files.sort();
    let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = |p: &Path| p.parent().unwrap_or(Path::new("")).to_path_buf();
    let stems: HashSet<_> = files.iter().filter(|f| f.1 > 0).map(|(p, _)| (dir(p), stem(p))).collect();

    // Files of a unique size can't have a twin, so they are never hashed.
    let mut sizes: HashMap<u64, u32> = HashMap::new();
    for (_, s) in &files {
        *sizes.entry(*s).or_default() += 1;
    }
    progress.total.store(files.len(), Relaxed);

    let found: Vec<(Info, Option<blake3::Hash>)> = files
        .par_iter()
        .map(|(p, size)| {
            let full = root.join(p);
            // A malformed file must never take the whole scan down with it.
            let info = std::panic::catch_unwind(|| inspect(&full, *size, deep)).unwrap_or_else(|_| {
                let mut i = inspect(p, 0, false);
                i.note = Some("Could not be understood");
                i
            });
            let hash = (*size > 0 && sizes[size] > 1).then(|| hash_file(&full).ok()).flatten();
            progress.done.fetch_add(1, Relaxed);
            progress.bytes.fetch_add(*size, Relaxed);
            (info, hash)
        })
        .collect();

    // Of identical files, keep one that isn't clutter, then one PhotoRec could name, then the first.
    let mut best: HashMap<blake3::Hash, usize> = HashMap::new();
    for (id, (_, h)) in found.iter().enumerate() {
        let Some(h) = h else { continue };
        // Never let a copy that counts as clutter stand in for one that doesn't.
        let rank = |i: usize| {
            let s = stem(&files[i].0);
            (is_clutter(&found[i].0, &s, &dir(&files[i].0), &stems).is_none(), s.contains('_'))
        };
        let b = best.entry(*h).or_insert(id);
        if rank(id) > rank(*b) {
            *b = id;
        }
    }
    Ok(files
        .into_iter()
        .zip(found)
        .enumerate()
        .map(|(id, ((path, size), (i, hash)))| {
            let s = stem(&path);
            let same_as = hash.and_then(|h| best.get(&h).copied()).filter(|b| *b != id);
            let clutter = is_clutter(&i, &s, &dir(&path), &stems);
            let (folder, name) = suggest(&i, &s);
            let skip = if same_as.is_some() { Some(Skip::Duplicate) } else { clutter.map(|_| Skip::Clutter) };
            Item {
                id, path, size, category: i.category, ext: i.ext, health: i.health, note: i.note.or(clutter),
                width: i.width, height: i.height, date: i.date, camera: i.camera, seconds: i.seconds,
                skip, same_as, folder, name,
            }
        })
        .collect())
}

impl Item {
    /// What gets exported unless the user says otherwise.
    pub fn keep(&self) -> bool {
        self.skip.is_none() && self.health != Health::Unreadable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_safe_everywhere() {
        assert_eq!(safe_name("AC/DC: Live?"), "AC DC Live");
        assert_eq!(safe_name("../../etc/passwd"), "etc passwd");
        assert_eq!(safe_name("..."), "Unnamed");
        assert_eq!(safe_name("CON"), "_CON");
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert!(safe_name(&"é".repeat(500)).len() <= 160);
    }
}
