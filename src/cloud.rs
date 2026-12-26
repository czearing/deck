//! Keeps in-game saves on the user's own server, so a game goes on from where it was left on any device. A save
//! only moves when it changed: here, it's sent; there, it's fetched; in both, the player picks.
use crate::emu;
pub use crate::server::Fail;
use crate::server::{self, Server};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use sha1::{Digest, Sha1};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BIGGEST: u64 = 16 << 20;
/// How many replaced saves are kept for each game.
const SPARE: usize = 5;

/// One at a time, as leaving a game and starting it again could overlap.
static TURN: Mutex<()> = Mutex::new(());
/// When the server last didn't answer.
static AWAY: Mutex<Option<Instant>> = Mutex::new(None);
/// There may be saves the server hasn't got.
static LATE: AtomicBool = AtomicBool::new(true);

#[derive(Clone, Copy, PartialEq)]
pub enum Pick {
    Ask,
    Mine,
    Theirs,
    /// Only sends, for when nobody is about to play.
    Send,
}

pub enum Done {
    Fine,
    /// Saved both here and there since they were last the same, at these times.
    Clash(i64, i64),
}

/// What was the same here and on the server.
struct Row {
    rev: String,
    hash: String,
    path: PathBuf,
    /// The file's time and size, to tell it hasn't changed without reading it.
    stamp: String,
}

fn now() -> SystemTime {
    SystemTime::now()
}

fn secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn hex(b: &[u8]) -> String {
    Sha1::digest(b).iter().map(|b| format!("{b:02X}")).collect()
}

/// Asks the server about a save, and remembers whether it's there at all.
fn ask(server: &Server, method: &str, id: &str, head: Option<(&str, &str)>, body: Option<&[u8]>) -> Result<(ureq::Response, String), Fail> {
    let heads: Vec<_> = head.into_iter().collect();
    let wait = if method == "HEAD" { 5 } else { 25 };
    let how = server.call(method, &format!("/saves/{id}"), &heads, body, wait);
    if let Err(Fail::Away) = how {
        return Err(away());
    }
    *AWAY.lock().unwrap() = None;
    let res = how?;
    // Something in between may have marked it weak.
    let rev = res.header("etag").map(|e| e.trim_start_matches("W/").to_string()).context("the save has no ETag")?;
    Ok((res, rev))
}

fn away() -> Fail {
    *AWAY.lock().unwrap() = Some(Instant::now());
    LATE.store(true, Relaxed);
    Fail::Away
}

fn peek(server: &Server, id: &str) -> Result<String, Fail> {
    match ask(server, "HEAD", id, None, None) {
        Err(Fail::Never) => Ok("new".into()),
        how => Ok(how?.1),
    }
}

/// The save there, its revision and when it was made. The server may have something only it can use.
fn fetch(server: &Server, id: &str) -> Result<(String, Option<Vec<u8>>, i64), Fail> {
    let (res, rev) = ask(server, "GET", id, None, None)?;
    let at = res.header("last-modified").and_then(|t| chrono::DateTime::parse_from_rfc2822(t).ok()).map_or(0, |t| t.timestamp());
    let mut save = Vec::new();
    res.into_reader().take(BIGGEST + 1).read_to_end(&mut save).map_err(|_| away())?;
    if save.len() as u64 > BIGGEST {
        return Err(Fail::Other("the server's save is too big".into()));
    }
    Ok((rev, Some(save).filter(|s| !blank(s)), at))
}

fn send(server: &Server, id: &str, rev: &str, save: &[u8]) -> Result<String, Fail> {
    let only = if rev == "new" { ("if-none-match", "*") } else { ("if-match", rev) };
    Ok(ask(server, "PUT", id, Some(only), Some(save))?.1)
}

/// Whether it answers and takes the sign-in.
pub fn check(server: &Server) -> Result<(), Fail> {
    peek(server, &format!("GB-{}", "0".repeat(40))).map(drop)
}

/// Emulators make the file before there's anything in it.
fn blank(save: &[u8]) -> bool {
    save.iter().all(|b| *b == save[0])
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.len() > BIGGEST => bail!("{} is too big for a save", path.display()),
        _ => {}
    }
    Ok(Some(std::fs::read(path)?).filter(|s| !blank(s)))
}

fn time(path: &Path) -> Option<SystemTime> {
    path.metadata().ok()?.modified().ok()
}

fn stamp(path: &Path) -> String {
    let Ok(m) = path.metadata() else { return String::new() };
    let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    format!("{} {}", t.map_or(0, |t| t.as_millis()), m.len())
}

pub fn kept(db: &Connection, name: &str) -> Option<String> {
    db.query_row("SELECT value FROM kept WHERE name=?", [name], |r| r.get(0)).optional().ok().flatten()
}

pub fn keep(db: &Connection, name: &str, value: &str) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO kept VALUES(?,?)", params![name, value])?;
    Ok(())
}

fn row(db: &Connection, rom: &str) -> Option<Row> {
    let v: serde_json::Value = serde_json::from_str(&kept(db, &format!("save:{rom}"))?).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Some(Row { rev: s("rev"), hash: s("hash"), path: s("path").into(), stamp: s("stamp") })
}

fn note(db: &Connection, rom: &str, rev: &str, hash: &str, path: &Path) -> Result<()> {
    let v = serde_json::json!({ "rev": rev, "hash": hash, "path": path.to_string_lossy(), "stamp": stamp(path) });
    keep(db, &format!("save:{rom}"), &v.to_string())
}

/// What a game is called on every device, whatever its file is called: its system and the hash of what's in it.
fn id(db: &Connection, system: &str, rom: &str) -> Result<String> {
    // The server knows best what it calls its own games.
    let from: Option<String> = db.query_row("SELECT origin FROM game WHERE path=?", [rom], |r| r.get(0)).optional()?.flatten();
    if let Some(id) = from.as_deref().and_then(server::id_in) {
        return Ok(id.into());
    }
    if let Some(id) = kept(db, &format!("twin:{rom}")) {
        return Ok(id);
    }
    let (name, stamp) = (format!("rom:{rom}"), stamp(Path::new(rom)));
    if let Some(id) = kept(db, &name).and_then(|v| Some(v.strip_prefix(&stamp)?.trim().to_string())) {
        return Ok(id);
    }
    let id = format!("{system}-{}", sum(system, Path::new(rom), 0)?);
    keep(db, &name, &format!("{stamp} {id}"))?;
    Ok(id)
}

fn sum(system: &str, rom: &Path, deep: u32) -> Result<String> {
    const WHOLE: u64 = 64 << 20;
    let size = rom.metadata()?.len();
    let kind = rom.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    // A header someone's copier or emulator added isn't part of the game.
    let bare = |data: &[u8]| match system {
        "NES" if data.starts_with(b"NES\x1a") => hex(&data[16..]),
        "SNES" if data.len() % 1024 == 512 => hex(&data[512..]),
        _ => hex(data),
    };
    // Reading all of a disc would hold up its start.
    let quick = |from: &mut dyn Read, size: u64| -> Result<String> {
        let mut start = size.to_le_bytes().to_vec();
        from.take(1 << 20).read_to_end(&mut start)?;
        Ok(hex(&start))
    };
    let beside = |name: &str| rom.parent().unwrap_or(rom).join(name);
    match kind.as_str() {
        "m3u" if deep < 2 => {
            let text = std::fs::read_to_string(rom)?;
            let first = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).context("an empty list")?;
            sum(system, &beside(first), deep + 1)
        }
        "cue" => {
            let text = String::from_utf8_lossy(&std::fs::read(rom)?).into_owned();
            let first = text.lines().find_map(|l| l.trim().strip_prefix("FILE ")).context("a cue without a file")?;
            let first = first.split('"').nth(1).or(first.split_whitespace().next()).unwrap_or("");
            let mut all = Sha1::new();
            std::io::copy(&mut std::fs::File::open(beside(first))?, &mut all)?;
            Ok(all.finalize().iter().map(|b| format!("{b:02X}")).collect())
        }
        "chd" => {
            let mut head = [0; 124];
            std::fs::File::open(rom)?.read_exact(&mut head)?;
            if &head[..8] != b"MComprHD" || head[15] != 5 {
                return quick(&mut std::fs::File::open(rom)?, size);
            }
            Ok(head[84..104].iter().map(|b| format!("{b:02X}")).collect())
        }
        "zip" => {
            let mut zip = zip::ZipArchive::new(std::fs::File::open(rom)?)?;
            let mut big = (0, 0);
            for i in 0..zip.len() {
                big = big.max((zip.by_index_raw(i)?.size(), i));
            }
            let mut game = zip.by_index(big.1)?;
            if big.0 > WHOLE {
                return quick(&mut game, big.0);
            }
            let mut data = Vec::new();
            game.read_to_end(&mut data)?;
            Ok(bare(&data))
        }
        _ if size > WHOLE => quick(&mut std::fs::File::open(rom)?, size),
        _ => Ok(bare(&std::fs::read(rom)?)),
    }
}

/// Keeps a copy of a save that's about to be replaced.
fn spare(data: &Path, id: &str, save: &[u8]) -> Result<()> {
    let dir = data.join("saves").join(id);
    std::fs::create_dir_all(&dir)?;
    let mut all: Vec<PathBuf> = std::fs::read_dir(&dir)?.flatten().map(|e| e.path()).collect();
    all.sort();
    if all.last().is_some_and(|p| std::fs::read(p).is_ok_and(|b| b == save)) {
        return Ok(());
    }
    std::fs::write(dir.join(format!("{:013}.sav", now().duration_since(UNIX_EPOCH)?.as_millis())), save)?;
    for old in all.iter().take((all.len() + 1).saturating_sub(SPARE)) {
        let _ = std::fs::remove_file(old);
    }
    Ok(())
}

/// Puts a save in place, whole or not at all.
fn put(data: &Path, id: &str, at: &Path, save: &[u8]) -> Result<()> {
    if let Some(old) = read(at)?.filter(|old| old != save) {
        spare(data, id, &old)?;
    }
    std::fs::create_dir_all(at.parent().context("no folder")?)?;
    let part = at.with_extension("deck-part");
    std::fs::write(&part, save)?;
    std::fs::rename(&part, at)?;
    Ok(())
}

/// Brings a game's save here and the one on the server together.
pub fn sync(data: &Path, db: &Connection, system: &str, rom: &str, at: &Path, pick: Pick) -> Result<Done, Fail> {
    let Some(server) = server::get(data) else { return Ok(Done::Fine) };
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let game = Game { data, db, rom, id: id(db, system, rom)?, server };
    match game.step(at, pick) {
        Err(Fail::Stale) => game.step(at, if pick == Pick::Send { pick } else { Pick::Ask }),
        done => done,
    }
}

struct Game<'a> {
    data: &'a Path,
    db: &'a Connection,
    rom: &'a str,
    id: String,
    server: Server,
}

impl Game<'_> {
    fn step(&self, at: &Path, mut pick: Pick) -> Result<Done, Fail> {
        let mut row = row(self.db, self.rom);
        // Another emulator plays it now, and keeps its saves elsewhere.
        if let Some(r) = row.as_ref().filter(|r| r.path != at && r.path.is_file()) {
            if pick == Pick::Send {
                return Ok(Done::Fine);
            }
            let was = r.path.clone();
            if let Ok(clash @ Done::Clash(..)) = self.step(&was, pick) {
                return Ok(clash);
            }
            if pick == Pick::Theirs {
                pick = Pick::Ask;
            }
            row = self::row(self.db, self.rom);
            if let (Some(old), Some(r)) = (read(&was)?, &row) {
                let here = read(at)?;
                if here.is_none() || here.as_ref() == Some(&old) || time(&was) > time(at) {
                    put(self.data, &self.id, at, &old)?;
                    note(self.db, self.rom, &r.rev, &r.hash, at)?;
                    row = self::row(self.db, self.rom);
                } else {
                    // Played there more recently, but not from this save.
                    row = None;
                }
            }
        }
        let here = read(at)?;
        let mine = here.as_deref().map(hex).unwrap_or_default();
        let changed = here.is_some() && row.as_ref().is_none_or(|r| r.hash != mine);
        if pick == Pick::Send && !changed {
            return Ok(Done::Fine);
        }
        if AWAY.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            LATE.store(true, Relaxed);
            return Err(Fail::Away);
        }
        let rev = peek(&self.server, &self.id)?;
        let send = |save: &[u8]| -> Result<Done, Fail> {
            let rev = self::send(&self.server, &self.id, &rev, save)?;
            note(self.db, self.rom, &rev, &mine, at)?;
            Ok(Done::Fine)
        };
        let same = row.as_ref().is_some_and(|r| r.rev == rev);
        match &here {
            None if rev == "new" => return Ok(Done::Fine),
            Some(save) if rev == "new" => return send(save),
            Some(_) if same && !changed => return Ok(Done::Fine),
            Some(save) if same => return send(save),
            _ => {}
        }
        let (rev, there, when) = fetch(&self.server, &self.id)?;
        let Some(there) = there else {
            // Nothing an emulator can use. Playing here sends a save that anything can.
            note(self.db, self.rom, &rev, &mine, at)?;
            return Ok(Done::Fine);
        };
        let theirs = hex(&there);
        if theirs == mine {
            note(self.db, self.rom, &rev, &mine, at)?;
        } else if let (Some(save), Pick::Mine) = (&here, pick) {
            spare(self.data, &self.id, &there)?;
            return send(save);
        } else if !changed || pick == Pick::Theirs {
            put(self.data, &self.id, at, &there)?;
            note(self.db, self.rom, &rev, &theirs, at)?;
        } else {
            return Ok(Done::Clash(time(at).map_or(0, secs), when));
        }
        Ok(Done::Fine)
    }
}

/// Sends what the server missed while it was away, or before Deck knew it. Costs next to nothing when that's nothing.
pub fn catch_up(data: &Path, db: &Connection) -> Result<(), Fail> {
    let resting = AWAY.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(300));
    if resting || !LATE.load(Relaxed) || server::get(data).is_none() {
        return Ok(());
    }
    LATE.store(false, Relaxed);
    let all: Vec<(String, String)> = db
        .prepare("SELECT system,path FROM game WHERE played>0 AND local=1 AND system NOT IN ('STEAM','PC') ORDER BY played DESC LIMIT 300")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let fresh = |rom: &str| row(db, rom).is_some_and(|r| !r.stamp.is_empty() && r.stamp == stamp(&r.path));
    let due: Vec<_> = all.into_iter().filter(|g| !fresh(&g.1)).collect();
    for ((system, rom), at) in due.iter().zip(emu::saves(data, db, &due)) {
        let Some(at) = at else { continue };
        match sync(data, db, system, rom, &at, Pick::Send) {
            Err(e @ (Fail::Away | Fail::Key | Fail::Barred)) => {
                LATE.store(true, Relaxed);
                return Err(e);
            }
            Err(Fail::Other(e)) => eprintln!("save of {rom}: {e}"),
            _ => {}
        }
    }
    Ok(())
}

/// Forgets that the server was away and that all was sent, as the player asked to try now.
pub fn retry() {
    *AWAY.lock().unwrap() = None;
    LATE.store(true, Relaxed);
}

pub fn ago(at: i64) -> String {
    let many = |n: i64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
    match (secs(now()) - at) / 60 {
        m if m < 1 => "just now".into(),
        m if m < 60 => many(m, "minute"),
        m if m < 1440 => many(m / 60, "hour"),
        m => many(m / 1440, "day"),
    }
}
