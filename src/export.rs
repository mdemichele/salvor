//! Copy chosen files into tidy folders. Never moves, deletes or overwrites anything.
use crate::scan::{Item, Progress};
use serde::Serialize;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

#[derive(Default, Debug, Serialize)]
pub struct Outcome {
    pub copied: usize,
    pub already_there: usize,
    pub failed: Vec<String>,
    pub list: Option<PathBuf>,
}

fn err(s: impl Into<String>) -> io::Error {
    io::Error::other(s.into())
}

/// Resolve a path that may not exist yet, through its closest existing parent.
fn resolve(p: &Path) -> io::Result<PathBuf> {
    let mut rest = Vec::new();
    let mut at = p.to_path_buf();
    while !at.exists() {
        rest.push(at.file_name().ok_or_else(|| err("Choose a destination folder"))?.to_owned());
        at = at.parent().ok_or_else(|| err("Choose a destination folder"))?.to_path_buf();
    }
    let mut out = at.canonicalize()?;
    out.extend(rest.iter().rev());
    Ok(out)
}

pub fn check_destination(root: &Path, dest: &Path, need: u64) -> io::Result<PathBuf> {
    if !dest.is_absolute() {
        return Err(err("Give the full path of the destination folder"));
    }
    if dest.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(err("The destination can't contain “..”"));
    }
    let dest = resolve(dest)?;
    if dest.starts_with(root.canonicalize()?) {
        return Err(err("Choose a folder outside the recovered files"));
    }
    if dest.exists() && !dest.is_dir() {
        return Err(err("The destination is a file, not a folder"));
    }
    let near = dest.ancestors().find(|a| a.exists()).unwrap_or(Path::new("/"));
    let free = fs4::available_space(near)?;
    if free < need {
        return Err(err(format!("Not enough space: {} MB needed, {} MB free", need >> 20, free >> 20)));
    }
    Ok(dest)
}

/// Copy and confirm the copy matches what was read.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let mut src = File::open(from)?;
    let mut out = OpenOptions::new().write(true).create_new(true).open(to)?;
    let result = (|| {
        let mut h = blake3::Hasher::new();
        let mut buf = vec![0; 1 << 20];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        if let Ok(t) = src.metadata().and_then(|m| m.modified()) {
            let _ = out.set_modified(t);
        }
        out.flush()?;
        if crate::scan::hash_file(to)? != h.finalize() {
            return Err(err("the copy didn't match the original"));
        }
        Ok(())
    })();
    if result.is_err() {
        // We created this file a moment ago, so removing it can't lose anyone's data.
        let _ = fs::remove_file(to);
    }
    result
}

fn csv(s: &str) -> String {
    // A leading = + - @ would run as a formula in a spreadsheet.
    let s = if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.into() };
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub fn export(root: &Path, dest: &Path, items: &[&Item], progress: &Progress) -> io::Result<Outcome> {
    let dest = check_destination(root, dest, items.iter().map(|i| i.size).sum())?;
    fs::create_dir_all(&dest)?;
    progress.total.store(items.len(), Relaxed);
    let mut out = Outcome::default();
    let list = (1..).map(|n| dest.join(if n == 1 { "salvor-list.csv".into() } else { format!("salvor-list ({n}).csv") }))
        .find(|p| !p.exists()).unwrap();
    let mut log = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(&list)?);
    writeln!(log, "Recovered file,Saved as")?;
    // Compared in lower case because Windows and macOS ignore case.
    let mut used: HashSet<String> = HashSet::new();
    for i in items {
        let from = root.join(&i.path);
        let dir = dest.join(&i.folder);
        let (stem, dot) = match i.name.rsplit_once('.') {
            Some((s, e)) if !i.ext.is_empty() => (s, format!(".{e}")),
            _ => (i.name.as_str(), String::new()),
        };
        let r = fs::create_dir_all(&dir).and_then(|_| {
            for n in 1.. {
                let name = if n == 1 { i.name.clone() } else { format!("{stem} ({n}){dot}") };
                if !used.insert(format!("{}/{name}", i.folder).to_lowercase()) {
                    continue;
                }
                let to = dir.join(&name);
                match copy(&from, &to) {
                    Ok(()) => {
                        out.copied += 1;
                        return Ok(format!("{}/{name}", i.folder));
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        // Running the export twice shouldn't produce "(2)" of everything.
                        let same = to.metadata()?.len() == i.size && crate::scan::hash_file(&to)? == crate::scan::hash_file(&from)?;
                        if same {
                            out.already_there += 1;
                            return Ok(format!("{}/{name}", i.folder));
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            unreachable!()
        });
        match r {
            Ok(saved) => writeln!(log, "{},{}", csv(&i.path.to_string_lossy()), csv(&saved))?,
            Err(e) => out.failed.push(format!("{}: {e}", i.path.display())),
        }
        progress.done.fetch_add(1, Relaxed);
        progress.bytes.fetch_add(i.size, Relaxed);
    }
    log.flush()?;
    out.list = Some(list);
    Ok(out)
}
