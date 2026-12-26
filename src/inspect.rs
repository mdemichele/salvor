//! Work out what one recovered file is, whether it is intact, and what to call it.
use crate::formats::{self, Health};
use serde::Serialize;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

/// Files larger than this are judged from their headers, never loaded whole.
const WHOLE_FILE_LIMIT: u64 = 256 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Photos,
    Videos,
    Music,
    Documents,
    Archives,
    Other,
}

#[derive(Clone, Debug)]
pub struct Info {
    pub category: Category,
    pub ext: String,
    pub health: Health,
    pub note: Option<&'static str>,
    pub width: u32,
    pub height: u32,
    pub date: Option<String>,
    pub camera: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub seconds: Option<f64>,
}

const RAW: &[&str] = &["cr2", "cr3", "nef", "arw", "dng", "orf", "rw2", "raf", "pef", "srw", "nrw", "raw"];

fn category(ext: &str) -> Category {
    use Category::*;
    match ext {
        "jpg" | "png" | "gif" | "bmp" | "webp" | "tif" | "heic" | "avif" | "psd" | "svg" | "xcf" | "ico" => Photos,
        e if RAW.contains(&e) => Photos,
        "mp4" | "mov" | "m4v" | "3gp" | "avi" | "mkv" | "webm" | "mpg" | "mts" | "wmv" | "flv" => Videos,
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aif" | "wma" | "aac" | "mid" => Music,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "rtf" | "txt" | "csv"
        | "md" | "epub" | "pages" | "numbers" | "key" | "tex" => Documents,
        "zip" | "gz" | "7z" | "rar" | "tar" | "bz2" | "xz" => Archives,
        _ => Other,
    }
}

/// Identify by content first. PhotoRec's extension is the fallback.
fn sniff(h: &[u8], ext: &str) -> String {
    let at = |i: usize, s: &[u8]| h.get(i..i + s.len()) == Some(s);
    let e = match () {
        _ if at(0, &[0xFF, 0xD8, 0xFF]) => "jpg",
        _ if at(0, b"\x89PNG\r\n\x1a\n") => "png",
        _ if at(0, b"GIF8") => "gif",
        _ if at(0, b"RIFF") && at(8, b"WEBP") => "webp",
        _ if at(0, b"RIFF") && at(8, b"WAVE") => "wav",
        _ if at(0, b"RIFF") && at(8, b"AVI ") => "avi",
        _ if (at(0, b"II*\0") || at(0, b"MM\0*")) && !RAW.contains(&ext) => "tif",
        _ if at(0, b"%PDF") => "pdf",
        _ if at(0, b"fLaC") => "flac",
        _ if at(0, b"ID3") && ext != "aac" => "mp3",
        _ if at(0, b"OggS") && ext != "opus" => "ogg",
        _ if at(4, b"ftyp") => match h.get(8..12).unwrap_or(b"") {
            b"heic" | b"heix" | b"mif1" | b"msf1" | b"heim" | b"heis" => "heic",
            b"avif" | b"avis" => "avif",
            b"qt  " => "mov",
            b"M4A " | b"M4B " => "m4a",
            b"crx " => "cr3",
            [b'3', b'g', ..] => "3gp",
            _ => "mp4",
        },
        _ => match ext {
            "jpeg" | "jpe" => "jpg",
            "tiff" => "tif",
            "htm" => "html",
            "mpeg" => "mpg",
            "m2ts" => "mts",
            e => e,
        },
    };
    e.to_string()
}

fn good_date(s: &str) -> Option<String> {
    // Accepts "2019:07:14 15:22:03", "2019-07-14T15:22:03Z" and "20190714152203".
    let d: Vec<u8> = s.bytes().filter(u8::is_ascii_digit).take(14).collect();
    let n = |a: usize, b: usize| d.get(a..b).and_then(|x| std::str::from_utf8(x).ok()?.parse::<u32>().ok());
    let (y, m, day) = (n(0, 4)?, n(4, 6)?, n(6, 8)?);
    let (h, mi, se) = (n(8, 10).unwrap_or(0), n(10, 12).unwrap_or(0), n(12, 14).unwrap_or(0));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    // Cameras with a flat battery report 1970, 1980 or 2000-01-01; none of those help anyone.
    let reset = m == 1 && day == 1 && h == 0 && matches!(y, 1970 | 1980 | 2000);
    let limit = &formats::civil(now + 2 * 86_400)[..10];
    let out = format!("{y:04}-{m:02}-{day:02} {h:02}:{mi:02}:{se:02}");
    let ok = y >= 1985 && (1..=12).contains(&m) && (1..=31).contains(&day) && h < 24 && mi < 60 && se < 61;
    (ok && !reset && &out[..10] <= limit).then_some(out)
}

fn tidy(s: &str) -> Option<String> {
    let s: String = s.chars().map(|c| if c.is_control() || c == '\u{FFFD}' { ' ' } else { c }).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut t = s.trim_matches(|c: char| c == '\u{FEFF}' || c.is_whitespace());
    for p in ["Microsoft Word - ", "Microsoft PowerPoint - ", "Microsoft Excel - "] {
        t = t.strip_prefix(p).unwrap_or(t);
    }
    for e in [".docx", ".doc", ".pdf", ".xlsx", ".xls", ".pptx", ".ppt", ".indd", ".tex", ".odt"] {
        if t.len() > e.len() && t.is_char_boundary(t.len() - e.len()) && t[t.len() - e.len()..].eq_ignore_ascii_case(e) {
            t = &t[..t.len() - e.len()];
        }
    }
    let junk = ["untitled", "document", "document1", "powerpoint presentation", "slide 1", "title", "none", "null"];
    if t.chars().filter(|c| c.is_alphanumeric()).count() < 3 || junk.contains(&t.to_lowercase().as_str()) {
        return None;
    }
    if t.chars().count() <= 80 {
        return Some(t.to_string());
    }
    let cut: String = t.chars().take(80).collect();
    Some(cut.rsplit_once(' ').map_or(cut.as_str(), |x| x.0).to_string())
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

/// Text of the first `<tag ...>text</tag>`.
fn xml_text<'a>(x: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let mut from = 0;
    loop {
        let p = from + x[from..].find(&open)? + open.len();
        from = p;
        if !x[p..].starts_with(['>', ' ']) {
            continue;
        }
        let g = p + x[p..].find('>')?;
        if x[..g].ends_with('/') {
            continue;
        }
        let e = g + 1 + x[g + 1..].find("</")?;
        return Some(&x[g + 1..e]);
    }
}

fn find(b: &[u8], n: &[u8]) -> Option<usize> {
    b.windows(n.len()).position(|w| w == n)
}
fn rfind(b: &[u8], n: &[u8]) -> Option<usize> {
    b.windows(n.len()).rposition(|w| w == n)
}

/// A PDF `(string)` or `<hex>` starting at the front of `b`, after optional spaces.
fn pdf_string(b: &[u8]) -> Option<String> {
    let b = &b[b.iter().position(|c| !c.is_ascii_whitespace())?..];
    let mut out = Vec::new();
    match b[0] {
        b'(' => {
            let (mut i, mut depth) = (1, 1);
            while out.len() < 1024 {
                let c = *b.get(i)?;
                i += 1;
                match c {
                    b'\\' => {
                        let e = *b.get(i)?;
                        i += 1;
                        if (b'0'..=b'7').contains(&e) {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match b.get(i) {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + (d - b'0') as u32;
                                        i += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        } else if e != b'\n' && e != b'\r' {
                            out.push(if matches!(e, b'n' | b'r' | b't') { b' ' } else { e });
                        }
                    }
                    b'(' => {
                        depth += 1;
                        out.push(c)
                    }
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        out.push(c)
                    }
                    _ => out.push(c),
                }
            }
        }
        b'<' if b.get(1) != Some(&b'<') => {
            let hex: Vec<u8> = b[1..].iter().take(2048).take_while(|c| **c != b'>').copied().filter(u8::is_ascii_hexdigit).collect();
            for p in hex.chunks(2) {
                out.push(u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok()?);
            }
        }
        _ => return None,
    }
    Some(if out.starts_with(&[0xFE, 0xFF]) {
        String::from_utf16_lossy(&out[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>())
    } else {
        String::from_utf8(out).unwrap_or_else(|e| e.into_bytes().iter().map(|c| *c as char).collect())
    })
}

fn pdf(b: &[u8], i: &mut Info) {
    let tail = &b[b.len().saturating_sub(2048)..];
    if rfind(tail, b"%%EOF").is_none() {
        i.health = Health::Damaged;
        i.note = Some("Cut off before the end");
    }
    // Follow /Info so that chapter titles are never mistaken for the document title.
    let info = rfind(b, b"/Info ").and_then(|p| {
        let s = String::from_utf8_lossy(&b[p + 6..(p + 40).min(b.len())]).into_owned();
        let mut w = s.split_whitespace();
        let (n, g) = (w.next()?.parse::<u32>().ok()?, w.next()?.parse::<u32>().ok()?);
        let key = format!("{n} {g} obj");
        let mut from = 0;
        loop {
            let p = from + find(&b[from..], key.as_bytes())?;
            if p == 0 || !b[p - 1].is_ascii_digit() {
                let e = (p + 8192).min(b.len());
                return Some(&b[p..find(&b[p..e], b"endobj").map_or(e, |x| p + x)]);
            }
            from = p + 1;
        }
    });
    if let Some(d) = info {
        i.title = find(d, b"/Title").and_then(|p| pdf_string(&d[p + 6..])).and_then(|s| tidy(&s));
        i.date = find(d, b"/CreationDate").and_then(|p| pdf_string(&d[p + 13..])).and_then(|s| good_date(&s));
    }
    if i.title.is_none() {
        if let Some(p) = find(b, b"<dc:title>") {
            let x = String::from_utf8_lossy(&b[p..(p + 2048).min(b.len())]);
            i.title = xml_text(&x, "rdf:li").and_then(|s| tidy(&unescape_xml(s)));
        }
    }
}

fn office_zip<R: Read + Seek>(f: R, i: &mut Info) {
    let Ok(mut z) = zip::ZipArchive::new(f) else {
        i.health = Health::Unreadable;
        i.note = Some("The file index is missing");
        return;
    };
    let mut read = |n: &str, max: u64| {
        let mut s = Vec::new();
        z.by_name(n).ok()?.take(max).read_to_end(&mut s).ok()?;
        Some(String::from_utf8_lossy(&s).into_owned())
    };
    // PhotoRec sometimes labels Office files as plain zip.
    if i.ext == "zip" {
        let mime = read("mimetype", 100).unwrap_or_default();
        let e = if read("word/document.xml", 1).is_some() {
            "docx"
        } else if read("xl/workbook.xml", 1).is_some() {
            "xlsx"
        } else if read("ppt/presentation.xml", 1).is_some() {
            "pptx"
        } else if mime.contains("epub") {
            "epub"
        } else if mime.contains("opendocument.text") {
            "odt"
        } else if mime.contains("opendocument.spreadsheet") {
            "ods"
        } else {
            "zip"
        };
        i.ext = e.into();
    }
    let meta = read("docProps/core.xml", 1 << 20).or_else(|| read("meta.xml", 1 << 20)).or_else(|| read("OEBPS/content.opf", 1 << 20));
    if let Some(m) = &meta {
        i.title = xml_text(m, "dc:title").and_then(|s| tidy(&unescape_xml(s)));
        i.date = ["dcterms:modified", "dcterms:created", "dc:date"].iter().find_map(|t| good_date(xml_text(m, t)?));
    }
    // Most people never set a title, so use the first line of the document.
    if i.title.is_none() && i.ext == "docx" {
        if let Some(d) = read("word/document.xml", 1 << 20) {
            for p in d.split("</w:p>").take(40) {
                let mut line = String::new();
                for t in p.split("<w:t").skip(1).filter(|t| t.starts_with(['>', ' '])) {
                    if let Some(g) = t.find('>') {
                        line.push_str(&t[g + 1..t.find("</w:t>").unwrap_or(t.len()).max(g + 1)]);
                    }
                }
                i.title = tidy(&unescape_xml(&line));
                if i.title.is_some() {
                    break;
                }
            }
        }
    }
}

fn exif<R: std::io::BufRead + Seek>(r: &mut R, i: &mut Info) {
    use exif::{In, Tag};
    let e = match exif::Reader::new().continue_on_error(true).read_from_container(r) {
        Ok(e) => e,
        Err(e) => match e.distill_partial_result(|_| {}) {
            Ok(e) => e,
            Err(_) => return,
        },
    };
    let text = |t| {
        let f = e.get_field(t, In::PRIMARY)?;
        match &f.value {
            exif::Value::Ascii(v) => tidy_short(&String::from_utf8_lossy(v.first()?)),
            _ => None,
        }
    };
    i.date = [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime].iter().find_map(|t| good_date(&text(*t)?));
    i.camera = match (text(Tag::Make), text(Tag::Model)) {
        (Some(a), Some(b)) => {
            let first = a.split(' ').next().unwrap_or("").to_lowercase();
            Some(if b.to_lowercase().starts_with(&first) { b } else { format!("{a} {b}") })
        }
        (a, b) => b.or(a),
    };
    if i.width == 0 {
        let n = |t| e.get_field(t, In::PRIMARY).and_then(|f| f.value.get_uint(0)).unwrap_or(0);
        i.width = n(Tag::PixelXDimension).max(n(Tag::ImageWidth));
        i.height = n(Tag::PixelYDimension).max(n(Tag::ImageLength));
    }
}
fn tidy_short(s: &str) -> Option<String> {
    let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!s.is_empty()).then(|| s.chars().filter(|c| !c.is_control()).take(60).collect())
}

fn audio(p: &Path, i: &mut Info) {
    use lofty::prelude::*;
    let read = || lofty::probe::Probe::open(p).ok()?.guess_file_type().ok()?.read().ok();
    let Some(t) = read() else {
        i.health = Health::Damaged;
        i.note = Some("The audio header can't be read");
        return;
    };
    i.seconds = Some(t.properties().duration().as_secs_f64()).filter(|s| *s > 0.0);
    if let Some(g) = t.primary_tag().or_else(|| t.first_tag()) {
        i.title = g.title().as_deref().and_then(tidy_short);
        i.artist = g.artist().as_deref().and_then(tidy_short);
        i.album = g.album().as_deref().and_then(tidy_short);
    }
}

/// `photorec_name` is the file's own name; PhotoRec appends a title to it when it knows one.
pub fn inspect(path: &Path, size: u64, deep: bool) -> Info {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
    let mut i = Info {
        category: Category::Other, ext, health: Health::Ok, note: None, width: 0, height: 0, date: None,
        camera: None, title: None, artist: None, album: None, seconds: None,
    };
    if size == 0 {
        i.health = Health::Unreadable;
        i.note = Some("Empty file");
        i.category = category(&i.ext);
        return i;
    }
    if read_into(path, size, deep, &mut i).is_err() {
        i.health = Health::Unreadable;
        i.note = Some("Could not be read from disk");
    }
    i.category = category(&i.ext);
    if i.title.is_none() {
        // f0123456_Quarterly_report.doc
        if let Some((n, t)) = stem.split_once('_') {
            if n.len() > 5 && n[1..].bytes().all(|c| c.is_ascii_digit()) {
                i.title = tidy(&t.replace('_', " "));
            }
        }
    }
    // PhotoRec's own "keep corrupted files" option marks them with a leading b.
    if i.health == Health::Ok && stem.len() > 5 && stem.starts_with('b') && stem[1..].bytes().all(|c| c.is_ascii_digit()) {
        i.health = Health::Damaged;
        i.note = Some("PhotoRec marked it as corrupt");
    }
    i
}

fn read_into(path: &Path, size: u64, deep: bool, i: &mut Info) -> std::io::Result<()> {
    let mut f = File::open(path)?;
    let mut head = Vec::with_capacity(64);
    f.by_ref().take(64).read_to_end(&mut head)?;
    i.ext = sniff(&head, &i.ext);
    f.seek(SeekFrom::Start(0))?;
    let whole = |f: &mut File| {
        let mut b = Vec::with_capacity(size as usize);
        f.read_to_end(&mut b).map(|_| b)
    };
    let small = size <= WHOLE_FILE_LIMIT;
    match i.ext.as_str() {
        "jpg" | "png" if small => {
            let b = whole(&mut f)?;
            let jpg = i.ext == "jpg";
            let c = if jpg { formats::check_jpeg(&b) } else { formats::check_png(&b) };
            (i.health, i.note, i.width, i.height) = (c.health, c.note, c.width, c.height);
            if i.health != Health::Unreadable {
                exif(&mut Cursor::new(&b), i);
                if jpg && deep && i.health == Health::Ok && !formats::jpeg_decodes_cleanly(&b) {
                    i.health = Health::Damaged;
                    i.note = Some("Part of the picture is scrambled");
                }
            }
        }
        "gif" | "bmp" | "webp" => {
            match image::ImageReader::open(path)?.with_guessed_format()?.into_dimensions() {
                Ok(d) => (i.width, i.height) = d,
                Err(_) => {
                    i.health = Health::Unreadable;
                    i.note = Some("No picture data");
                }
            }
            if i.ext == "webp" || i.ext == "bmp" {
                let at = if i.ext == "webp" { 4 } else { 2 };
                let want = head.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()) as u64);
                if i.health == Health::Ok && want + if at == 4 { 8 } else { 0 } > size {
                    i.health = Health::Damaged;
                    i.note = Some("Cut off before the end");
                }
            }
        }
        "tif" | "heic" | "avif" => exif(&mut BufReader::new(f), i),
        e if RAW.contains(&e) => exif(&mut BufReader::new(f), i),
        "mp4" | "mov" | "3gp" | "m4v" => {
            let m = formats::check_mp4(&mut BufReader::new(f), size)?;
            (i.health, i.note, i.seconds) = (m.health, m.note, m.seconds);
            i.date = m.created.and_then(|t| good_date(&formats::civil(t)));
        }
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aif" => audio(path, i),
        "pdf" if small => pdf(&whole(&mut f)?, i),
        "zip" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "epub" => office_zip(BufReader::new(f), i),
        "txt" | "md" | "csv" | "rtf" => {
            let mut b = Vec::new();
            f.take(4096).read_to_end(&mut b)?;
            if i.ext == "txt" || i.ext == "md" {
                let s = String::from_utf8_lossy(&b);
                i.title = s.lines().take(20).find_map(|l| tidy(l.trim_start_matches(['#', ' ', '-', '*', '=']))) ;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates() {
        assert_eq!(good_date("2019:07:14 15:22:03").as_deref(), Some("2019-07-14 15:22:03"));
        assert_eq!(good_date("2019-07-14T15:22:03Z").as_deref(), Some("2019-07-14 15:22:03"));
        assert_eq!(good_date("D:20190714152203-07'00'").as_deref(), Some("2019-07-14 15:22:03"));
        for bad in ["0000:00:00 00:00:00", "2000:01:01 00:00:00", "2019:13:01 00:00:00", "9999:01:01 00:00:00", "", "2019"] {
            assert_eq!(good_date(bad), None, "{bad}");
        }
        assert_eq!(formats::civil(951_782_400), "2000-02-29 00:00:00");
    }
    #[test]
    fn titles() {
        assert_eq!(tidy("Microsoft Word - Budget 2020.doc").as_deref(), Some("Budget 2020"));
        assert_eq!(tidy("Untitled"), None);
        assert_eq!(tidy("\u{1}\u{2}"), None);
        assert_eq!(pdf_string(b" (a\\(b\\) \\101)").as_deref(), Some("a(b) A"));
        assert_eq!(pdf_string(b"<FEFF00480069>").as_deref(), Some("Hi"));
        assert_eq!(pdf_string(b"(never closed"), None);
    }
    #[test]
    fn never_panics_on_garbage() {
        // Cheap fuzz: valid-looking starts followed by pseudo-random bytes.
        let mut x = 0x2545F491u32;
        let starts: [&[u8]; 5] = [b"\xFF\xD8\xFF\xE0", b"\x89PNG\r\n\x1a\n", b"\0\0\0\x18ftypisom", b"%PDF-1.4 /Info 1 0 R 1 0 obj /Title", b"\xFF\xD8\xFF\xC0\0\x11"];
        for n in 0..3000 {
            let mut b = starts[n % 5].to_vec();
            for _ in 0..n % 300 {
                x ^= x << 13; x ^= x >> 17; x ^= x << 5;
                b.push(if x & 3 == 0 { 0xFF } else { (x >> 8) as u8 });
            }
            formats::check_jpeg(&b);
            formats::check_png(&b);
            let _ = formats::check_mp4(&mut Cursor::new(&b), b.len() as u64);
            let mut i = inspect(Path::new("/nope/f.pdf"), 0, false);
            pdf(&b, &mut i);
        }
    }
}
