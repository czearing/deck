//! `deck add`: puts a game's folder on the player's server, just as it is. The server takes them from admins only.
use crate::server::{self, Fail, Server};
use crate::{db, pc, saves, tag, whole};
use anyhow::{bail, ensure, Context, Result};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

const USE: &str = "deck add <the game's folder> --to <folder on the server> --run <file that starts it> [--saves <folder>]

  deck add \"Mario Odyssey\" --to Switch --run recomp/game.exe
  deck add Celeste --to PC --run Celeste.exe";
/// How many pieces to send at once.
const LINES: usize = 6;

macro_rules! say {
    ($($t:tt)*) => {{
        let mut out = std::io::stdout();
        let _ = write!(out, $($t)*).and_then(|_| out.flush());
    }};
}

pub fn main(data: &Path, args: &[String]) {
    let own = window();
    let how = add(data, args);
    match &how {
        Ok(()) => {}
        Err(e) => say!("\n{e:#}\n"),
    }
    if own {
        say!("\nPress Enter to close this.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    if how.is_err() {
        std::process::exit(1);
    }
}

fn add(data: &Path, args: &[String]) -> Result<()> {
    let (mut dir, mut to, mut run, mut keep) = (None, None, None, None);
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        let spot = match a.as_str() {
            "--to" => &mut to,
            "--run" => &mut run,
            "--saves" => &mut keep,
            _ if a.starts_with("--") => bail!("There's no {a}.\n\n{USE}"),
            _ => &mut dir,
        };
        let value = if a.starts_with("--") { rest.next().with_context(|| format!("{a} needs something after it"))? } else { a };
        ensure!(spot.replace(value.clone()).is_none(), "Put names with spaces in quotes.\n\n{USE}");
    }
    let (Some(dir), Some(to)) = (dir, to) else { bail!("{USE}") };
    let dir = std::path::absolute(&dir)?.components().collect::<PathBuf>();
    let real = dir.canonicalize().ok().filter(|d| d.is_dir()).with_context(|| format!("There's no folder at {}", dir.display()))?;
    let within = |p: PathBuf| p.canonicalize().is_ok_and(|p| p.starts_with(&real));
    ensure!(!dirs::home_dir().is_some_and(within) && !tag::roots(data).into_iter().any(within), "Pick one game's folder, not all of them");
    let name = real.file_name().and_then(|n| n.to_str()).context("That folder has no name")?;
    ensure!(whole::shelf(name), "A game can't be called \"{name}\" on every device. Rename its folder first.");
    ensure!(whole::shelf(&to), "--to is the name of one folder on the server, such as Switch");

    let (files, stamp, links) = walk(&dir)?;
    ensure!(!files.is_empty(), "That folder is empty");
    whole::check(&files)?;
    let was = whole::run(&dir).and_then(|r| Some(r.strip_prefix(&dir).ok()?.to_str()?.replace('\\', "/")));
    let Some(run) = run.or(was.clone()) else {
        let able = |p: &&(String, u64)| tag::system_in(Path::new(&p.0)).is_some() || p.0.to_lowercase().ends_with(".exe");
        let some: Vec<String> = files.iter().filter(able).take(20).map(|f| format!("  --run \"{}\"", f.0)).collect();
        bail!("Which file starts it?\n{}", some.join("\n"));
    };
    let run = Path::new(&run).strip_prefix(&dir).map_or(run.clone(), |r| r.to_string_lossy().into_owned()).replace('\\', "/");
    let run = run.trim_start_matches("./").to_lowercase();
    let run = files.iter().find(|f| f.0.to_lowercase() == run).map(|f| f.0.clone()).with_context(|| format!("There's no {run} in that folder"))?;
    let size: u64 = files.iter().map(|f| f.1).sum();
    ensure!(size > 0, "Its files are empty");
    let game = whole::join(&dir, &run).to_string_lossy().into_owned();
    let system = tag::system_in(&Path::new(&to).join(&run)).unwrap_or(pc::ID);
    let keep = keep.map(|k| saves::chosen(data, system, &game, &std::path::absolute(k)?)).transpose()?;

    let server = server::get(data).context("Sign in first: open Deck and choose Power → Your server")?;
    let links = if links > 0 { format!(", leaving out {links} links") } else { String::new() };
    say!("{name} → {to} on {}, as {}\n{} files, {}{links}. Play opens {run}.\n", server.door.name, server.user, files.len(), human(size));
    send(&server, &dir, name, &to, &run, &files, &stamp, size)?;

    // This device goes by the same name for it, and starts the same file.
    let db = db::open(data)?;
    if was.as_ref() != Some(&run) {
        whole::write(&dir, &run, &[])?;
        db.execute("DELETE FROM kept WHERE name=?", [format!("save:{game}")])?;
    }
    if let Some(place) = keep {
        saves::settle(data, &db, system, &game, &saves::Pick::Use(place))?;
    }
    say!("\r{:<70}\nAdded. It's in Deck on every device after Power → Look for new games.\n", "100%");
    Ok(())
}

type Files = Vec<(String, u64)>;

/// Everything in a folder, something that's different once any of it changes, and how many links were passed over.
fn walk(dir: &Path) -> Result<(Files, String, usize)> {
    let (mut out, mut links, mut stamp) = (Vec::new(), 0, String::new());
    for e in walkdir::WalkDir::new(dir).min_depth(1).sort_by_file_name() {
        let e = e.context("Part of that folder can't be read")?;
        links += usize::from(e.path_is_symlink());
        let name = e.file_name().to_string_lossy().to_lowercase();
        let ours = e.depth() == 1 && name == whole::MARK;
        if !e.file_type().is_file() || ours || [".ds_store", "thumbs.db", "desktop.ini"].contains(&name.as_str()) {
            continue;
        }
        let rel: Option<Vec<&str>> = e.path().strip_prefix(dir)?.iter().map(|p| p.to_str()).collect();
        let meta = e.metadata()?;
        out.push((rel.context("One of its files has a name that can't be read")?.join("/"), meta.len()));
        let at = meta.modified()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        stamp = saves::hex(format!("{stamp}{at}").as_bytes());
    }
    Ok((out, stamp, links))
}

fn why(e: Fail) -> anyhow::Error {
    anyhow::anyhow!(match e {
        Fail::Away => "Your server is away. Run this again to go on where it stopped.".into(),
        Fail::Key => server::AGAIN.into(),
        Fail::Barred => "Only an admin of your server can add games".into(),
        Fail::Never => "Your server doesn't take games, or needs an update".into(),
        Fail::Stale => "Your server already has a game with that name there".into(),
        Fail::Other(e) => e,
    })
}

/// Tries again while the server is out of reach. Says whether it had to.
fn keep_at<T>(mut ask: impl FnMut() -> Result<T, Fail>) -> (Result<T, Fail>, bool) {
    let mut tries = 0;
    loop {
        match ask() {
            Err(Fail::Away) if tries < 6 => std::thread::sleep(Duration::from_secs(1 << tries)),
            how => return (how, tries > 0),
        }
        tries += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn send(server: &Server, dir: &Path, name: &str, to: &str, run: &str, files: &Files, stamp: &str, size: u64) -> Result<()> {
    let line = server::up();
    let begin = || server.begin(&line, to, name, run, files, stamp);
    let (id, piece, have) = keep_at(begin).0.map_err(why)?;
    let count = size.div_ceil(piece);
    let left: Vec<u64> = (0..count).filter(|n| !have.contains(n)).collect();
    let bytes = |n: u64| piece.min(size - n * piece);
    let had: u64 = size - left.iter().map(|n| bytes(*n)).sum::<u64>();
    let (next, done, quit) = (AtomicUsize::new(0), AtomicU64::new(had), AtomicBool::new(false));
    let work = || -> Result<()> {
        while let Some(&n) = left.get(next.fetch_add(1, Relaxed)).filter(|_| !quit.load(Relaxed)) {
            let body = read(dir, files, n * piece, bytes(n))?;
            keep_at(|| if quit.load(Relaxed) { Ok(()) } else { server.put(&line, &id, n, &body) }).0.map_err(why)?;
            done.fetch_add(body.len() as u64, Relaxed);
        }
        Ok(())
    };
    let began = Instant::now();
    std::thread::scope(|s| -> Result<()> {
        let run = || work().inspect_err(|_| quit.store(true, Relaxed));
        let all: Vec<_> = (0..LINES.min(left.len())).map(|_| s.spawn(run)).collect();
        while all.iter().any(|t| !t.is_finished()) {
            let now = done.load(Relaxed);
            let speed = (now - had) as f64 / began.elapsed().as_secs_f64().max(0.1);
            let line = format!("{}%  {} of {}  {}/s", now * 100 / size, human(now), human(size), human(speed as u64));
            say!("\r{line:<70}");
            std::thread::sleep(Duration::from_millis(250));
        }
        all.into_iter().try_for_each(|t| t.join().unwrap_or_else(|_| bail!("Something went wrong while sending it")))
    })?;
    match keep_at(|| server.finish(&line, &id)) {
        // The first answer got lost on its way.
        (Err(Fail::Never), true) if matches!(begin(), Err(Fail::Stale)) => Ok(()),
        (how, _) => how.map_err(why),
    }
}

/// Part of a folder's files, as if they were one after another.
fn read(dir: &Path, files: &Files, from: u64, size: u64) -> Result<Vec<u8>> {
    let (mut out, mut at) = (Vec::with_capacity(size as usize), 0);
    for (name, len) in files {
        let (a, b) = (from.max(at), (from + size).min(at + len));
        if a < b {
            let mut f = std::fs::File::open(whole::join(dir, name)).with_context(|| format!("{name} can't be read"))?;
            f.seek(SeekFrom::Start(a - at))?;
            let n = f.take(b - a).read_to_end(&mut out).with_context(|| format!("{name} can't be read"))?;
            ensure!(n as u64 == b - a, "{name} changed in the meantime. Run this again.");
        }
        at += len;
    }
    Ok(out)
}

fn human(n: u64) -> String {
    let n = n as f64;
    if n >= 1e9 { format!("{:.1} GB", n / 1e9) } else { format!("{:.1} MB", n / 1e6) }
}

/// Deck has no console on Windows, so this opens one, unless its output goes to another program or a file.
#[cfg(windows)]
fn window() -> bool {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK, FILE_TYPE_PIPE};
    use windows_sys::Win32::System::Console::*;
    unsafe {
        if [FILE_TYPE_DISK, FILE_TYPE_PIPE].contains(&GetFileType(GetStdHandle(STD_OUTPUT_HANDLE))) || AllocConsole() == 0 {
            return false;
        }
        for (name, which) in [("CONOUT$", STD_OUTPUT_HANDLE), ("CONIN$", STD_INPUT_HANDLE)] {
            if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(name) {
                SetStdHandle(which, f.into_raw_handle());
            }
        }
    }
    true
}

#[cfg(not(windows))]
fn window() -> bool {
    false
}
