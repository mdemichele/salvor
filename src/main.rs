use salvor::scan::{Item, Progress, Skip};
use salvor::{export, formats::Health, scan, server};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const HELP: &str = "\
Salvor turns a pile of PhotoRec results into tidy, named folders.
Your recovered files are only read, never moved, changed or deleted.

  salvor [FOLDER]              open the app in your browser
  salvor report FOLDER         print a summary
  salvor export FOLDER DEST    copy everything worth keeping into DEST

Options
  --thorough    fully decode every JPEG to find hidden damage (slower)
  --json        with report: print every file as JSON
  --port N      use a fixed port
  --no-open     don't open the browser
  --version, --help";

fn open_browser(url: &str) {
    use std::process::{Command, Stdio};
    let mut c = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        Command::new("xdg-open")
    };
    let _ = c.arg(url).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

fn summary(items: &[Item]) {
    let n = |f: &dyn Fn(&&Item) -> bool| items.iter().filter(f).count();
    println!("{:>8}  files found", items.len());
    println!("{:>8}  exact duplicates", n(&|i| i.skip == Some(Skip::Duplicate)));
    println!("{:>8}  icons, thumbnails and system files", n(&|i| i.skip == Some(Skip::Clutter)));
    println!("{:>8}  unreadable", n(&|i| i.skip.is_none() && i.health == Health::Unreadable));
    println!("{:>8}  worth keeping, {} of them damaged", n(&|i| i.keep()), n(&|i| i.keep() && i.health == Health::Damaged));
}

fn run() -> Result<(), String> {
    let (mut free, mut deep, mut json, mut port, mut open) = (Vec::new(), false, false, 0, true);
    let mut args = std::env::args_os().skip(1);
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--help" | "-h") => return Ok(println!("{HELP}")),
            Some("--version" | "-V") => return Ok(println!("salvor {}", env!("CARGO_PKG_VERSION"))),
            Some("--thorough") => deep = true,
            Some("--json") => json = true,
            Some("--no-open") => open = false,
            Some("--port") => {
                port = args.next().and_then(|p| p.to_str()?.parse().ok()).ok_or("--port needs a number")?;
            }
            Some(s) if s.starts_with("--") => return Err(format!("Unknown option {s}\n\n{HELP}")),
            _ => free.push(PathBuf::from(a)),
        }
    }
    let go = |p: &Path| scan::scan(p, deep, &Progress::default()).map_err(|e| e.to_string());
    match free.first().and_then(|p| p.to_str()) {
        Some("report") if free.len() == 2 => {
            let items = go(&free[1])?;
            if json { println!("{}", serde_json::to_string(&items).map_err(|e| e.to_string())?) } else { summary(&items) }
        }
        Some("export") if free.len() == 3 => {
            let items = go(&free[1])?;
            summary(&items);
            let keep: Vec<&Item> = items.iter().filter(|i| i.keep()).collect();
            let dest = std::path::absolute(&free[2]).map_err(|e| e.to_string())?;
            let o = export::export(&free[1], &dest, &keep, &Progress::default()).map_err(|e| e.to_string())?;
            println!("\nCopied {} files to {}. {} were already there.", o.copied, dest.display(), o.already_there);
            if !o.failed.is_empty() {
                return Err(format!("{} files could not be copied:\n{}", o.failed.len(), o.failed.join("\n")));
            }
        }
        Some("report" | "export") => return Err(HELP.into()),
        _ if free.len() <= 1 => server::serve(port, free.pop().map(|p| (p, deep)), |url| {
            println!("Salvor is running. Press Ctrl+C to stop.\n{url}");
            if open {
                open_browser(url);
            }
        })?,
        _ => return Err(HELP.into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
