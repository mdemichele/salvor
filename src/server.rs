//! A small web server for the interface. Listens on this computer only.
use crate::export::{self, Outcome};
use crate::inspect::Category;
use crate::scan::{self, Item, Progress};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PAGE: &str = include_str!("../ui/index.html");

#[derive(Default, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    #[default]
    Idle,
    Scanning,
    Ready,
    Exporting,
}

#[derive(Default)]
struct State {
    phase: Phase,
    root: PathBuf,
    items: Arc<Vec<Item>>,
    progress: Arc<Progress>,
    outcome: Option<Outcome>,
    error: Option<String>,
}

struct App {
    state: Mutex<State>,
    /// Changes with every scan so that cached thumbnails can't be mixed up.
    run: AtomicU64,
    token: String,
    hosts: [String; 2],
}

struct Reply {
    code: u16,
    headers: Vec<(&'static str, String)>,
    body: Box<dyn Read + Send>,
    len: u64,
}
struct Request {
    post: bool,
    url: String,
    host: String,
    token: Option<String>,
    range: Option<String>,
    body: Vec<u8>,
}

fn reply(code: u16, kind: &str, body: Vec<u8>) -> Reply {
    Reply { code, headers: vec![("Content-Type", kind.into())], len: body.len() as u64, body: Box::new(Cursor::new(body)) }
}
fn json(v: &impl Serialize) -> Reply {
    reply(200, "application/json", serde_json::to_vec(v).unwrap_or_default())
}
fn fail(code: u16, msg: &str) -> Reply {
    Reply { code, ..json(&serde_json::json!({ "error": msg })) }
}

fn thumbnail(p: &Path, side: u32) -> Option<Vec<u8>> {
    if std::fs::metadata(p).ok()?.len() > 512 << 20 {
        return None;
    }
    let mut b = std::fs::read(p).ok()?;
    if let Some(t) = shrink(&b, side) {
        return Some(t);
    }
    // The decoder gives up on badly damaged JPEGs, so show the part before the damage.
    if !b.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    b.truncate(crate::formats::check_jpeg(&b).sound);
    b.extend([0xFF, 0xD9]);
    shrink(&b, side)
}

fn shrink(b: &[u8], side: u32) -> Option<Vec<u8>> {
    use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
    let mut r = ImageReader::new(Cursor::new(b)).with_guessed_format().ok()?;
    let mut l = Limits::default();
    l.max_image_width = Some(40_000);
    l.max_image_height = Some(40_000);
    l.max_alloc = Some(1 << 30);
    r.limits(l);
    let mut d = r.into_decoder().ok()?;
    let turn = d.orientation().ok();
    let mut img = DynamicImage::from_decoder(d).ok()?;
    if img.width().max(img.height()) > side {
        img = img.thumbnail(side, side);
    }
    if let Some(t) = turn {
        img.apply_orientation(t);
    }
    let mut out = Cursor::new(Vec::new());
    if img.color().has_alpha() {
        img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    } else {
        img.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82)).ok()?;
    }
    Some(out.into_inner())
}

/// Recovered files are untrusted, so only passive types are ever shown inline.
fn mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "mp4" | "m4v" | "mov" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "ogg" | "opus" => "audio/ogg",
        "txt" | "md" | "csv" | "html" | "xml" | "json" | "log" | "c" | "h" | "py" | "java" | "tex" => "text/plain; charset=utf-8",
        _ => return None,
    })
}

fn raw(p: &Path, i: &Item, range: Option<&str>) -> io::Result<Reply> {
    let Some(kind) = mime(&i.ext) else { return Ok(fail(415, "No preview for this type")) };
    let mut f = File::open(p)?;
    let size = f.metadata()?.len();
    let text = kind.starts_with("text/");
    let (mut a, mut b, mut code) = (0, if text { size.min(64 << 10) } else { size }, 200);
    if let Some((x, y)) = range.and_then(|r| r.strip_prefix("bytes=")?.split_once('-')).filter(|_| !text) {
        a = x.parse().unwrap_or(0);
        b = y.parse::<u64>().map_or(size, |y| y.saturating_add(1).min(size));
        if a >= b {
            return Ok(fail(416, "Bad range"));
        }
        code = 206;
    }
    f.seek(SeekFrom::Start(a))?;
    let mut headers = vec![("Content-Type", kind.to_string()), ("Accept-Ranges", "bytes".into())];
    if code == 206 {
        headers.push(("Content-Range", format!("bytes {a}-{}/{size}", b - 1)));
    }
    Ok(Reply { code, headers, body: Box::new(f.take(b - a)), len: b - a })
}

#[derive(Deserialize)]
struct ScanAsk {
    path: String,
    #[serde(default)]
    deep: bool,
}
#[derive(Deserialize)]
struct ExportAsk {
    dest: String,
    ids: Vec<usize>,
}
#[derive(Deserialize)]
struct ListAsk {
    path: Option<String>,
}

/// Windows gives resolved paths a `\\\\?\\` prefix that nobody wants to read.
fn plain(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").filter(|r| !r.starts_with("UNC")).unwrap_or(&s).to_string()
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map_or(PathBuf::from("/"), PathBuf::from)
}
fn expand(s: &str) -> PathBuf {
    let s = s.trim().trim_matches('"');
    match s.strip_prefix('~') {
        Some(r) if r.is_empty() || r.starts_with(['/', '\\']) => home().join(r.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(s),
    }
}

impl App {
    fn start_scan(self: &Arc<Self>, path: PathBuf, deep: bool) -> Result<(), String> {
        let path = path.canonicalize().ok().filter(|p| p.is_dir()).ok_or("That folder doesn't exist")?;
        let progress = Arc::new(Progress::default());
        {
            let mut s = self.state.lock().unwrap();
            if matches!(s.phase, Phase::Scanning | Phase::Exporting) {
                return Err("Still busy with the last job".into());
            }
            *s = State { phase: Phase::Scanning, root: path.clone(), progress: progress.clone(), ..Default::default() };
        }
        let app = self.clone();
        std::thread::spawn(move || {
            let r = scan::scan(&path, deep, &progress);
            let mut s = app.state.lock().unwrap();
            app.run.fetch_add(1, Relaxed);
            match r {
                Ok(items) if items.is_empty() => {
                    s.phase = Phase::Idle;
                    s.error = Some("There are no files in that folder".into());
                }
                Ok(items) => {
                    s.items = Arc::new(items);
                    s.phase = Phase::Ready;
                }
                Err(e) => {
                    s.phase = Phase::Idle;
                    s.error = Some(e.to_string());
                }
            }
        });
        Ok(())
    }

    fn start_export(self: &Arc<Self>, ask: ExportAsk) -> Result<(), String> {
        let dest = expand(&ask.dest);
        let mut s = self.state.lock().unwrap();
        if s.phase != Phase::Ready {
            return Err("Still busy with the last job".into());
        }
        let (root, items) = (s.root.clone(), s.items.clone());
        let mut ids = ask.ids;
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() || ids.last().is_some_and(|i| *i >= items.len()) {
            return Err("Nothing is selected".into());
        }
        export::check_destination(&root, &dest, ids.iter().map(|i| items[*i].size).sum()).map_err(|e| e.to_string())?;
        let progress = Arc::new(Progress::default());
        (s.phase, s.progress, s.outcome, s.error) = (Phase::Exporting, progress.clone(), None, None);
        let app = self.clone();
        std::thread::spawn(move || {
            let chosen: Vec<&Item> = ids.iter().map(|i| &items[*i]).collect();
            let r = export::export(&root, &dest, &chosen, &progress);
            let mut s = app.state.lock().unwrap();
            s.phase = Phase::Ready;
            match r {
                Ok(o) => s.outcome = Some(o),
                Err(e) => s.error = Some(e.to_string()),
            }
        });
        Ok(())
    }

    fn handle(self: &Arc<Self>, rq: &Request) -> Reply {
        // Other websites must not be able to reach this server through the user's browser.
        if !self.hosts.contains(&rq.host) {
            return fail(403, "Wrong address");
        }
        let (path, query) = rq.url.split_once('?').unwrap_or((&rq.url, ""));
        let given = rq.token.as_deref().or_else(|| query.split('&').find_map(|q| q.strip_prefix("t=")));
        if given != Some(&self.token) {
            return fail(403, "Open Salvor using the link it printed when it started");
        }
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let (post, range, body) = (rq.post, rq.range.as_deref(), rq.body.as_slice());
        let done = |r: Result<(), String>| r.map_or_else(|e| fail(400, &e), |_| json(&true));
        match (post, parts.as_slice()) {
            (false, [""]) => reply(200, "text/html; charset=utf-8", PAGE.into()),
            (false, ["api", "state"]) => {
                let s = self.state.lock().unwrap();
                json(&serde_json::json!({
                    "phase": s.phase, "root": plain(&s.root), "home": home(), "run": self.run.load(Relaxed),
                    "total": s.progress.total.load(Relaxed), "done": s.progress.done.load(Relaxed),
                    "bytes": s.progress.bytes.load(Relaxed), "outcome": s.outcome, "error": s.error,
                }))
            }
            (false, ["api", "files"]) => {
                let items = self.state.lock().unwrap().items.clone();
                json(&*items)
            }
            (true, ["api", "scan"]) => match serde_json::from_slice::<ScanAsk>(body) {
                Ok(a) => done(self.start_scan(expand(&a.path), a.deep)),
                Err(_) => fail(400, "Bad request"),
            },
            (true, ["api", "export"]) => match serde_json::from_slice(body) {
                Ok(a) => done(self.start_export(a)),
                Err(_) => fail(400, "Bad request"),
            },
            (true, ["api", "folders"]) => {
                let at = serde_json::from_slice::<ListAsk>(body).ok().and_then(|a| a.path).map_or_else(home, |p| expand(&p));
                let Ok(at) = at.canonicalize() else { return fail(404, "That folder doesn't exist") };
                let Ok(rd) = std::fs::read_dir(&at) else { return fail(403, "That folder can't be opened") };
                let mut names: Vec<String> = rd.flatten().filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect();
                names.sort_by_key(|n| n.to_lowercase());
                json(&serde_json::json!({ "path": plain(&at), "parent": at.parent().map(plain), "folders": names }))
            }
            (false, [what @ ("thumb" | "view" | "raw"), _run, id]) => {
                let (root, items) = {
                    let s = self.state.lock().unwrap();
                    (s.root.clone(), s.items.clone())
                };
                let Some(i) = id.parse::<usize>().ok().and_then(|n| items.get(n)) else { return fail(404, "No such file") };
                let p = root.join(&i.path);
                if *what == "raw" {
                    return raw(&p, i, range).unwrap_or_else(|_| fail(404, "Can't read that file"));
                }
                if i.category != Category::Photos {
                    return fail(415, "No preview for this type");
                }
                let side = if *what == "thumb" { 320 } else { 1800 };
                match std::panic::catch_unwind(|| thumbnail(&p, side)).ok().flatten() {
                    Some(b) => {
                        let kind = if b.starts_with(b"\x89PNG") { "image/png" } else { "image/jpeg" };
                        let mut r = reply(200, kind, b);
                        r.headers.push(("Cache-Control", "private, max-age=86400".into()));
                        r
                    }
                    None => fail(415, "No preview for this file"),
                }
            }
            _ => fail(404, "Not found"),
        }
    }
}

/// Read one request. Anything odd or oversized is dropped.
fn read_request(s: &mut TcpStream) -> Option<Request> {
    let mut b = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let n = s.read(&mut chunk).ok().filter(|n| *n > 0)?;
        b.extend_from_slice(&chunk[..n]);
        let mut slots = [httparse::EMPTY_HEADER; 64];
        let mut r = httparse::Request::new(&mut slots);
        let httparse::Status::Complete(head) = r.parse(&b).ok()? else {
            if b.len() > 64 << 10 {
                return None;
            }
            continue;
        };
        let get = |k: &str| r.headers.iter().find(|h| h.name.eq_ignore_ascii_case(k)).and_then(|h| std::str::from_utf8(h.value).ok()).map(String::from);
        let want = get("Content-Length").map_or(Some(0), |v| v.parse::<usize>().ok()).filter(|n| *n <= 32 << 20)?;
        let mut rq = Request {
            post: match r.method? {
                "GET" => false,
                "POST" => true,
                _ => return None,
            },
            url: r.path?.into(), host: get("Host")?, token: get("X-Token"), range: get("Range"), body: Vec::new(),
        };
        rq.body = b.split_off(head);
        while rq.body.len() < want {
            let n = s.read(&mut chunk).ok().filter(|n| *n > 0)?;
            rq.body.extend_from_slice(&chunk[..n]);
        }
        rq.body.truncate(want);
        return Some(rq);
    }
}

const SAFETY_HEADERS: &str = "Connection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
    Content-Security-Policy: default-src 'none'; img-src 'self' data:; media-src 'self'; style-src 'unsafe-inline'; \
    script-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n";

fn answer(app: &Arc<App>, mut s: TcpStream) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let Some(rq) = read_request(&mut s) else { return Ok(()) };
    let mut r = app.handle(&rq);
    let mut head = format!("HTTP/1.1 {} -\r\nContent-Length: {}\r\n{SAFETY_HEADERS}", r.code, r.len);
    for (k, v) in &r.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes())?;
    io::copy(&mut r.body, &mut s)?;
    s.flush()
}

pub fn serve(port: u16, start: Option<(PathBuf, bool)>, ready: impl FnOnce(&str)) -> Result<(), String> {
    let server = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("Can't start on port {port}: {e}"))?;
    let port = server.local_addr().map_err(|e| e.to_string())?.port();
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    let token: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let app = Arc::new(App {
        state: Mutex::default(), run: AtomicU64::new(0), hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
        token: token.clone(),
    });
    if let Some((p, deep)) = start {
        app.start_scan(p, deep)?;
    }
    ready(&format!("http://127.0.0.1:{port}/?t={token}"));
    // One short-lived thread per request: a connection the browser holds open can't block another.
    for s in server.incoming().flatten() {
        let app = app.clone();
        std::thread::spawn(move || answer(&app, s));
    }
    Ok(())
}
