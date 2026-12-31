//! Keeps in-game saves on the user's own server, so a game goes on from where it was left on any device. A save
//! only moves when it changed: here, it's sent; there, it's fetched; in both, the newest wins and the other is kept
//! as a backup.
use crate::pc;
use crate::saves::{self, blank, hex, sum, At, Files, Save, Slot, BIGGEST, SLOTS};
pub use crate::server::Fail;
use crate::server::{self, Server};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How many replaced saves are kept for each game.
const SPARE: usize = 5;

/// One at a time, as leaving a game and starting it again could overlap.
static TURN: Mutex<()> = Mutex::new(());
/// When the server last didn't answer.
static AWAY: Mutex<Option<Instant>> = Mutex::new(None);
/// There may be saves the server hasn't got.
static LATE: AtomicBool = AtomicBool::new(true);
/// How far the server's clock is ahead of this device's, in milliseconds.
static AHEAD: AtomicI64 = AtomicI64::new(0);

#[derive(Clone, Copy, PartialEq)]
pub enum Pick {
    /// The newest is put in place, as someone is about to play.
    Play,
    /// Only sends, and changes nothing here, for when nobody is.
    Send,
}

#[derive(Debug, PartialEq)]
pub enum Done {
    Fine,
    /// The server has a newer one, which the next start puts in place.
    Newer,
}

/// What was the same here and on the server.
struct Row {
    /// What the server knew it by, unless that's from before this was kept.
    id: String,
    rev: String,
    hash: String,
    at: At,
    /// Changes when the save does, to tell without reading it.
    stamp: String,
    /// The parts of a save games share.
    parts: BTreeMap<String, String>,
}

fn now() -> SystemTime {
    SystemTime::now()
}

/// In milliseconds, by the server's clock.
fn millis(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) + AHEAD.load(Relaxed)
}

fn dated(res: &ureq::Response, name: &str) -> Option<i64> {
    res.header(name).and_then(|t| chrono::DateTime::parse_from_rfc2822(t).ok()).map(|t| t.timestamp_millis())
}

/// Asks the server about a save, and remembers whether it's there at all.
fn ask(server: &Server, method: &str, id: &str, heads: &[(&str, &str)], body: Option<&[u8]>) -> Result<(ureq::Response, String), Fail> {
    let wait = match method {
        // Something else can be filling the connection.
        "HEAD" => 5,
        // However big it is, as long as it keeps coming.
        "GET" => 0,
        _ => 25 + body.map_or(0, |b| b.len() as u64 >> 17),
    };
    let res = reach(server, method, id, heads, body, wait)?;
    // Something in between may have marked it weak.
    let rev = res.header("etag").map(|e| e.trim_start_matches("W/").to_string()).context("the save has no ETag")?;
    Ok((res, rev))
}

fn reach(server: &Server, method: &str, path: &str, heads: &[(&str, &str)], body: Option<&[u8]>, wait: u64) -> Result<ureq::Response, Fail> {
    let once = || server.call(method, &format!("/saves/{path}"), heads, body, wait);
    let from = Instant::now();
    let how = match once() {
        // A connection can drop where a new one goes right through. One that ran out of time would only do so again, and a
        // game can be waiting to start.
        Err(Fail::Away) if method != "HEAD" && (wait == 0 || from.elapsed() < Duration::from_secs(wait - 1)) => once(),
        how => how,
    };
    if let Err(Fail::Away) = how {
        return Err(away());
    }
    *AWAY.lock().unwrap() = None;
    if let Some(there) = how.as_ref().ok().and_then(|res| dated(res, "date")) {
        // It's to the second, and took a moment to get here.
        let ahead = there + 500 - now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        AHEAD.store(if ahead.abs() < 5000 { 0 } else { ahead }, Relaxed);
    }
    how
}

pub fn away() -> Fail {
    *AWAY.lock().unwrap() = Some(Instant::now());
    LATE.store(true, Relaxed);
    Fail::Away
}

fn peek(server: &Server, id: &str) -> Result<String, Fail> {
    match ask(server, "HEAD", id, &[], None) {
        Err(Fail::Never) => Ok("new".into()),
        how => Ok(how?.1),
    }
}

struct There {
    rev: String,
    save: Vec<u8>,
    /// How much of it, at the end, is where the game was left.
    state: usize,
    disc: u32,
    at: i64,
}

/// The save there. The server may have something only it can use.
fn fetch(server: &Server, id: &str, at: Option<&At>) -> Result<There, Fail> {
    let core = if let Some(At::Own(_, core)) = at { vec![("x-core", core.as_str())] } else { vec![] };
    let (res, rev) = ask(server, "GET", id, &core, None)?;
    let state = res.header("x-state-size").filter(|_| !core.is_empty()).and_then(|n| n.parse().ok()).unwrap_or(0);
    let disc = res.header("x-disc").and_then(|n| n.parse().ok()).unwrap_or(0);
    // The date alone is only to the second.
    let at = res.header("x-saved-at").and_then(|t| t.parse().ok()).or_else(|| dated(&res, "last-modified")).unwrap_or(0);
    let mut save = Vec::new();
    res.into_reader().take(BIGGEST + 1).read_to_end(&mut save).map_err(|_| away())?;
    if save.len() as u64 > BIGGEST {
        return Err(Fail::Other("the server's save is too big".into()));
    }
    Ok(There { rev, save, state, disc, at })
}

fn send(server: &Server, id: &str, rev: &str, at: &At, save: &Files, places: &Value, other: bool) -> Result<String, Fail> {
    let (body, state) = at.pack(save, places)?;
    let time = millis(at.time().unwrap_or_else(now));
    let made = chrono::DateTime::from_timestamp_millis(time).unwrap_or_default().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
    let time = time.to_string();
    let (size, disc) = state.map_or_else(Default::default, |s| (s.1.to_string(), s.2.to_string()));
    let mut heads = vec![if rev == "new" { ("if-none-match", "*") } else { ("if-match", rev) }, ("last-modified", &made), ("x-saved-at", &time)];
    if other {
        heads.push(("x-save-replaces", "other"));
    }
    if let Some((core, ..)) = state {
        heads.extend([("x-core", core), ("x-state-size", &size), ("x-disc", &disc)]);
    }
    Ok(ask(server, "PUT", id, &heads, Some(&body))?.1)
}

/// Whether it answers and takes the sign-in.
pub fn check(server: &Server) -> Result<(), Fail> {
    peek(server, &format!("GB-{}", "0".repeat(40))).map(drop)
}

pub fn kept(db: &Connection, name: &str) -> Option<String> {
    db.query_row("SELECT value FROM kept WHERE name=?", [name], |r| r.get(0)).optional().ok().flatten()
}

pub fn keep(db: &Connection, name: &str, value: &str) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO kept VALUES(?,?)", params![name, value])?;
    Ok(())
}

fn row(db: &Connection, key: &str) -> Option<Row> {
    noted(db, &format!("save:{key}"))
}

/// What's noted of one copy of a Switch game's save, as each emulator has its own.
fn copy(at: &At) -> String {
    format!("copy:{}", at.path().display())
}

fn noted(db: &Connection, name: &str) -> Option<Row> {
    let v: Value = serde_json::from_str(&kept(db, name)?).ok()?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let path = PathBuf::from(s("path"));
    let at = match v["core"].as_str() {
        Some(core) => At::Own(path, core.into()),
        None if v["folder"] == true => At::Folder(path, v["only"].as_str().map(Into::into)),
        None => At::File(path),
    };
    let parts = v["parts"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").into())).collect();
    Some(Row { id: s("id"), rev: s("rev"), hash: s("hash"), at, stamp: s("stamp"), parts })
}

/// What a game is called on every device, whatever its file is called: its system and the hash of what's in it.
pub fn id(db: &Connection, system: &str, rom: &str) -> Result<String> {
    // The server knows best what it calls its own games.
    let from: Option<String> = db.query_row("SELECT origin FROM game WHERE path=?", [rom], |r| r.get(0)).optional()?.flatten();
    if let Some(id) = from.as_deref().and_then(server::id_in) {
        return Ok(id.into());
    }
    if let Some(id) = kept(db, &format!("twin:{rom}")) {
        return Ok(id);
    }
    let (name, stamp) = (format!("rom:{rom}"), At::File(rom.into()).stamp());
    if let Some(id) = kept(db, &name).and_then(|v| Some(v.strip_prefix(&stamp)?.trim().to_string())) {
        return Ok(id);
    }
    let id = format!("{system}-{}", rom_sum(system, Path::new(rom), 0)?);
    keep(db, &name, &format!("{stamp} {id}"))?;
    Ok(id)
}

fn rom_sum(system: &str, rom: &Path, deep: u32) -> Result<String> {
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
            rom_sum(system, &beside(first), deep + 1)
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
fn spare(data: &Path, id: &str, save: &[u8], kind: &str) -> Result<()> {
    let dir = data.join("saves").join(id);
    std::fs::create_dir_all(&dir)?;
    let mut all: Vec<PathBuf> = std::fs::read_dir(&dir)?.flatten().map(|e| e.path()).collect();
    all.sort();
    if all.last().is_some_and(|p| std::fs::read(p).is_ok_and(|b| b == save)) {
        return Ok(());
    }
    std::fs::write(dir.join(format!("{:013}.{kind}", now().duration_since(UNIX_EPOCH)?.as_millis())), save)?;
    for old in all.iter().take((all.len() + 1).saturating_sub(SPARE)) {
        let _ = std::fs::remove_file(old);
    }
    Ok(())
}

/// Brings a game's save here and the one on the server together.
pub fn sync(data: &Path, db: &Connection, system: &str, rom: &str, save: &Save, pick: Pick) -> Result<Done, Fail> {
    let Some(server) = server::get(data) else { return Ok(Done::Fine) };
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let id = match &save.id {
        Some(id) => id.clone(),
        None => id(db, system, rom)?,
    };
    let game = Game { data, db, key: &save.key, shared: save.shared, id, server };
    // Slots first: a browser only looks for new ones once the save itself is new.
    let (slots, rev) = std::thread::scope(|s| {
        // Someone is waiting, so the save is asked about meanwhile.
        let rev = (pick == Pick::Play && !hushed()).then(|| {
            let (server, id) = (&game.server, &game.id);
            s.spawn(move || peek(server, id))
        });
        (game.slots(&save.at, pick), rev.and_then(|r| r.join().ok()?.ok()))
    });
    let done = match game.step(&save.at, pick, rev) {
        Err(Fail::Stale) => game.step(&save.at, pick, None),
        done => done,
    };
    if matches!(done, Ok(Done::Fine)) { slots } else { done }
}

/// When each slot was saved the last time it was the same here and there.
fn slots_known(db: &Connection, key: &str) -> [i64; SLOTS] {
    kept(db, &format!("slots:{key}")).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Whether a slot was saved since it was last sent.
fn slots_due(db: &Connection, key: &str, at: &At) -> bool {
    let At::Own(srm, _) = at else { return false };
    let mine = saves::slots(srm);
    mine != [0; SLOTS] && kept(db, "slots").is_some() && mine.iter().zip(slots_known(db, key)).any(|(m, k)| *m > 0 && *m != k)
}

/// Finds out from the server where a PC game that hasn't been played here keeps its saves.
pub fn place(data: &Path, db: &Connection, rom: &str) -> Result<bool, Fail> {
    let Some(server) = server::get(data) else { return Ok(false) };
    let id = saves::id_of(data, rom);
    if peek(&server, &id)? == "new" {
        return Ok(false);
    }
    Ok(saves::adopt(data, db, rom, &fetch(&server, &id, None)?.save)?)
}

struct Game<'a> {
    data: &'a Path,
    db: &'a Connection,
    key: &'a str,
    /// Its save is every game's of its system.
    shared: bool,
    id: String,
    server: Server,
}

impl Game<'_> {
    /// Whether there can be several of its save on this device.
    fn copies(&self) -> bool {
        self.id.starts_with("SWITCH-") && !self.shared
    }

    fn note(&self, rev: &str, at: &At, stamp: &str, save: Option<&Files>) -> Result<()> {
        let mut v = at.text();
        v["id"] = self.id.as_str().into();
        (v["rev"], v["hash"], v["stamp"]) = (rev.into(), save.map(sum).unwrap_or_default().into(), stamp.into());
        if let Some(save) = save.filter(|_| self.shared) {
            v["parts"] = serde_json::to_value(saves::parts(save))?;
        }
        if self.copies() {
            keep(self.db, &copy(at), &v.to_string())?;
        }
        keep(self.db, &format!("save:{}", self.key), &v.to_string())
    }

    fn spare(&self, at: &At, save: &Files) -> Result<()> {
        match save.get("").filter(|_| save.len() == 1) {
            Some(one) => spare(self.data, &self.id, &one.0, "sav"),
            None => spare(self.data, &self.id, &at.zip(save, &Value::Null)?, "zip"),
        }
    }

    /// Brings the slots here and there together, each by itself.
    fn slots(&self, at: &At, pick: Pick) -> Result<Done, Fail> {
        let At::Own(srm, core) = at else { return Ok(Done::Fine) };
        if kept(self.db, "slots").is_none() || pick == Pick::Send && !slots_due(self.db, self.key, at) {
            return Ok(Done::Fine);
        }
        if hushed() {
            LATE.store(true, Relaxed);
            return Err(Fail::Away);
        }
        let res = match reach(&self.server, "GET", &format!("{}/slots", self.id), &[("x-core", core)], None, 5) {
            Err(Fail::Never) => return Ok(Done::Fine),
            res => res?,
        };
        let mut text = Vec::new();
        res.into_reader().take(1 << 16).read_to_end(&mut text).map_err(|_| away())?;
        let list: Value = serde_json::from_slice(&text)?;
        let (mine, mut known) = (saves::slots(srm), slots_known(self.db, self.key));
        let mut done = Done::Fine;
        for i in 0..SLOTS {
            let (n, here, there) = (i + 1, mine[i], list["slots"][(i + 1).to_string()].as_i64().unwrap_or(0));
            let new = here > 0 && here != known[i];
            if here != there {
                if new && (there == 0 || there == known[i]) {
                    self.send_slot(srm, core, n, here, there)?;
                } else if new && here + AHEAD.load(Relaxed) >= there {
                    let (theirs, _) = self.fetch_slot(core, n)?;
                    self.spare_slot(&theirs)?;
                    self.send_slot(srm, core, n, here, there)?;
                } else if there > 0 && (new || here == 0 || there != known[i]) {
                    if pick == Pick::Send {
                        done = Done::Newer;
                        continue;
                    }
                    let (theirs, at) = self.fetch_slot(core, n)?;
                    if here > 0 {
                        self.spare_slot(&Slot::read(srm, core, n)?)?;
                    }
                    theirs.write(srm, n, at)?;
                    known[i] = at;
                    keep(self.db, &format!("slots:{}", self.key), &serde_json::to_string(&known)?)?;
                    continue;
                } else {
                    continue;
                }
            }
            if known[i] != here {
                known[i] = here;
                keep(self.db, &format!("slots:{}", self.key), &serde_json::to_string(&known)?)?;
            }
        }
        Ok(done)
    }

    fn spare_slot(&self, slot: &Slot) -> Result<()> {
        spare(self.data, &format!("{}-slots", self.id), &slot.state, "state.gz")
    }

    fn send_slot(&self, srm: &Path, core: &str, n: usize, at: i64, there: i64) -> Result<(), Fail> {
        let slot = Slot::read(srm, core, n)?;
        let mut body = slot.picture.clone();
        body.extend(std::fs::read(srm).unwrap_or_default());
        body.extend(&slot.state);
        let text = |n: usize| n.to_string();
        let (picture, state, disc, time) = (text(slot.picture.len()), text(slot.state.len()), slot.disc.to_string(), at.to_string());
        let was = format!("\"{there}\"");
        let heads = [
            if there == 0 { ("if-none-match", "*") } else { ("if-match", &*was) },
            ("x-core", &slot.core),
            ("x-picture-size", &picture),
            ("x-state-size", &state),
            ("x-disc", &disc),
            ("x-saved-at", &time),
        ];
        let wait = 25 + (body.len() as u64 >> 17);
        match reach(&self.server, "PUT", &format!("{}/slots/{n}", self.id), &heads, Some(&body), wait) {
            // Another device was just ahead. The next time sees what it saved.
            Err(Fail::Stale) => {
                LATE.store(true, Relaxed);
                Err(Fail::Other(format!("slot {n} was just saved on another device")))
            }
            res => res.map(drop),
        }
    }

    fn fetch_slot(&self, core: &str, n: usize) -> Result<(Slot, i64), Fail> {
        let res = reach(&self.server, "GET", &format!("{}/slots/{n}", self.id), &[("x-core", core)], None, 0)?;
        let number = |name: &str| res.header(name).and_then(|v| v.trim_start_matches("W/").trim_matches('"').parse::<i64>().ok());
        let at = number("etag").context("the slot has no ETag")?;
        let size = |name: &str| number(name).unwrap_or(0) as usize;
        let (picture, state, disc) = (size("x-picture-size"), size("x-state-size"), size("x-disc") as u32);
        let mut all = Vec::new();
        res.into_reader().take(BIGGEST).read_to_end(&mut all).map_err(|_| away())?;
        let from = all.len().checked_sub(state).filter(|f| *f >= picture).context("the server's slot is cut short")?;
        Ok((Slot { core: core.into(), disc, state: all[from..].to_vec(), picture: all[..picture].to_vec() }, at))
    }

    /// Puts a save in place, and keeps a copy of the one there.
    fn put(&self, at: &At, save: &Files) -> Result<()> {
        if let Some(old) = at.read()?.filter(|old| sum(old) != sum(save)) {
            self.spare(at, &old)?;
        }
        if self.copies() {
            crate::switch::enlist(at.path(), Path::new(self.key))?;
        }
        at.write(save)
    }

    /// `rev` is what the server has, if that's just been asked.
    fn step(&self, at: &At, pick: Pick, mut rev: Option<String>) -> Result<Done, Fail> {
        let mut row = row(self.db, self.key);
        if self.copies() {
            let this = |r: &Row| r.id == self.id && r.at == *at;
            row = row.filter(this).or_else(|| noted(self.db, &copy(at)).filter(this));
        }
        // Another emulator plays it now, and keeps its saves elsewhere.
        let moved = |r: &&Row| {
            let single = !matches!(r.at, At::Folder(..)) && !matches!(at, At::Folder(..));
            single && r.at.path() != at.path() && !r.at.stamp().is_empty()
        };
        if let Some(r) = row.as_ref().filter(moved) {
            if pick == Pick::Send {
                return Ok(Done::Fine);
            }
            let was = r.at.clone();
            let _ = self.step(&was, pick, rev.take());
            row = self::row(self.db, self.key);
            if let (Some(mut old), Some(r)) = (was.read()?, &row) {
                let same = r.hash == sum(&old);
                // Only Deck's own player can use its states.
                if matches!(at, At::File(_)) {
                    saves::without_place(&mut old);
                }
                let here = at.read()?;
                if !old.is_empty() && (here.as_ref().is_none_or(|h| sum(h) == sum(&old)) || was.time() > at.time()) {
                    self.put(at, &old)?;
                    // The other emulator couldn't tell whether the server also has the place the game was left at.
                    let rev = if matches!(at, At::Own(..)) && placeless(&old) { "" } else { &r.rev };
                    self.note(rev, at, &at.stamp(), Some(&old).filter(|_| same))?;
                    row = self::row(self.db, self.key);
                } else {
                    // Played there more recently, but not from this save.
                    row = None;
                }
            }
        }
        let stamp = at.stamp();
        // A folder that's as it was needn't be read, unless the server has something else.
        let still = matches!(at, At::Folder(..)) && !stamp.is_empty() && row.as_ref().is_some_and(|r| r.at == *at && r.stamp == stamp);
        if still && pick == Pick::Send {
            return Ok(Done::Fine);
        }
        let mut here = if still { None } else { at.read()? };
        let mut changed = here.as_ref().is_some_and(|h| row.as_ref().is_none_or(|r| r.hash != sum(h)));
        if pick == Pick::Send && !changed {
            return Ok(Done::Fine);
        }
        if hushed() {
            LATE.store(true, Relaxed);
            return Err(Fail::Away);
        }
        let rev = rev.map_or_else(|| peek(&self.server, &self.id), Ok)?;
        let same = row.as_ref().is_some_and(|r| r.rev == rev);
        if still {
            if same {
                return Ok(Done::Fine);
            }
            here = at.read()?;
            changed = here.as_ref().is_some_and(|h| row.as_ref().is_none_or(|r| r.hash != sum(h)));
        }
        let send = |rev: &str, save: &Files, places: &Value, other: bool| -> Result<String, Fail> {
            self::send(&self.server, &self.id, rev, at, save, places, other)
        };
        let places = |note: &Value| saves::places(self.db, self.key, note);
        match &here {
            None if rev == "new" => return Ok(Done::Fine),
            Some(_) if same && !changed => {
                self.note(&rev, at, &stamp, here.as_ref())?;
                return Ok(Done::Fine);
            }
            // One without a place would take the server's away, so that's looked at first.
            Some(save) if rev == "new" || same && !(matches!(at, At::Own(..)) && placeless(save)) => {
                let rev = send(&rev, save, &places(&Value::Null), false)?;
                self.note(&rev, at, &stamp, Some(save))?;
                return Ok(Done::Fine);
            }
            _ => {}
        }
        let There { rev, save: there, state, disc, at: when } = fetch(&self.server, &self.id, Some(at))?;
        let (mut there, note) = if there.is_empty() { Default::default() } else { at.open(there, state, disc)? };
        if !matches!(at, At::Folder(..)) {
            there.values_mut().for_each(|f| f.1 = when - AHEAD.load(Relaxed));
        }
        let places = places(&note);
        if blank(&there) {
            // Nothing this device can use. What was played here goes up beside it.
            let only = |h: &&Files| changed && (pick == Pick::Send || saves::only_place(h));
            let rev = match here.as_ref().filter(only) {
                Some(save) => send(&rev, save, &places, false)?,
                None => rev,
            };
            self.note(&rev, at, &stamp, here.as_ref())?;
            return Ok(Done::Fine);
        }
        let Some(save) = here else {
            self.put(at, &there)?;
            self.note(&rev, at, &at.stamp(), Some(&there))?;
            return Ok(Done::Fine);
        };
        let theirs = sum(&there);
        if matches!(at, At::Own(..)) && further(&there, &save) {
            // Such as one brought over from another emulator. While it's being played there's nothing to put in place.
            if pick != Pick::Send {
                self.put(at, &there)?;
                self.note(&rev, at, &at.stamp(), Some(&there))?;
            }
            return Ok(Done::Fine);
        }
        if saves::same(&there, &save) {
            self.note(&rev, at, &stamp, Some(&save))?;
            return Ok(Done::Fine);
        }
        let mine = at.time().map_or(0, millis) >= when;
        let had = row.as_ref().map(|r| r.hash.clone());
        // Otherwise only something this device can't use changed there.
        let both = changed && !same && had.as_ref() != Some(&theirs);
        let new = match self.shared {
            true => saves::merge(&row.map(|r| r.parts).unwrap_or_default(), &save, &there, mine),
            false if !changed || both && !mine => there.clone(),
            false => save.clone(),
        };
        if pick == Pick::Send && !self.shared && both && !mine {
            return Ok(Done::Newer);
        }
        let mut rev = rev;
        if sum(&new) != theirs {
            self.spare(at, &there)?;
            rev = send(&rev, &new, &places, both && !self.shared)?;
        }
        if sum(&new) == sum(&save) {
            self.note(&rev, at, &stamp, Some(&save))?;
        } else if pick == Pick::Send {
            // What came from elsewhere is put in place before the next game starts.
            self.note("", at, &stamp, Some(&save))?;
        } else {
            if at.stamp() != stamp {
                return Err(Fail::Other("the save changed while it was being synced".into()));
            }
            self.put(at, &new)?;
            self.note(&rev, at, &at.stamp(), Some(&new))?;
        }
        Ok(Done::Fine)
    }
}

/// A game's save without the place it was left at.
fn placeless(save: &Files) -> bool {
    save.contains_key("") && !save.contains_key(saves::STATE)
}

/// Whether the server's is the very save that's here, and also has the place the game was left at.
fn further(there: &Files, here: &Files) -> bool {
    let bytes = |f: &Files| f.get("").map(|s| hex(&s.0));
    placeless(here) && there.contains_key(saves::STATE) && bytes(there) == bytes(here)
}

/// Whether a save has changed since it was last on the server, and the game has stopped writing it.
pub fn due(db: &Connection, save: &Save) -> bool {
    // Deck's player notes the place every minute, which can wait for the game's own save or its end.
    let own = |s: &str| s.split('|').next().unwrap_or("").to_string();
    let stamp = own(&save.at.stamp());
    let time = if let At::Own(p, _) = &save.at { At::File(p.clone()).time() } else { save.at.time() };
    let quiet = time.and_then(|t| t.elapsed().ok()).is_some_and(|t| t > Duration::from_secs(5));
    !stamp.is_empty() && quiet && row(db, &save.key).is_none_or(|r| own(&r.stamp) != stamp) || slots_due(db, &save.key, &save.at)
}

/// It didn't answer just now, so it isn't waited for again.
fn hushed() -> bool {
    AWAY.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(60))
}

/// Whether the server didn't answer a moment ago, so the background needn't ask it again yet.
pub fn resting() -> bool {
    AWAY.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(300))
}

/// Sends what the server missed while it was away, or before Deck knew it. Costs next to nothing when there's nothing to send.
pub fn catch_up(data: &Path, db: &Connection) -> Result<(), Fail> {
    if resting() || !LATE.load(Relaxed) || server::get(data).is_none() {
        return Ok(());
    }
    LATE.store(false, Relaxed);
    let all: Vec<(String, String)> = db
        .prepare("SELECT system,path FROM game WHERE played>0 AND local=1 AND system<>'STEAM' ORDER BY played DESC LIMIT 300")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    // From before the server took places.
    let states = kept(db, "states").is_some();
    let placeless = |at: &At| states && matches!(at, At::File(p) if p.with_extension("auto").exists());
    // Emulators are only looked for when some game's save changed, or never was on the server.
    let fresh = |g: &(String, String)| {
        let own = row(db, &g.1).or_else(|| row(db, &format!("@{}", g.0)));
        let still = |r: Row| !r.stamp.is_empty() && r.stamp == r.at.stamp() && !placeless(&r.at) && !slots_due(db, &g.1, &r.at);
        own.map_or(g.0 == pc::ID && !saves::known(db, &g.1), still)
    };
    let due: Vec<_> = all.into_iter().filter(|g| !fresh(g)).collect();
    let (mut met, mut bad) = (HashSet::new(), None);
    for ((system, rom), save) in due.iter().zip(saves::of(data, db, &due)) {
        let Some(save) = save.filter(|s| met.insert(s.key.clone())) else { continue };
        match sync(data, db, system, rom, &save, Pick::Send) {
            Err(e @ (Fail::Away | Fail::Key | Fail::Barred)) => {
                LATE.store(true, Relaxed);
                return Err(e);
            }
            Err(Fail::Other(e)) => bad = Some(format!("{}: {e}", Path::new(rom).file_stem().unwrap_or_default().to_string_lossy())),
            _ => {}
        }
    }
    bad.map_or(Ok(()), |e| Err(Fail::Other(e)))
}

/// Does what the player is waiting for, and up to `more` times over while the server doesn't answer. That it didn't a
/// moment ago, maybe to something else, doesn't count.
pub fn again<T>(more: usize, mut what: impl FnMut() -> Result<T, Fail>) -> Result<T, Fail> {
    let mut how = what();
    for _ in 0..more {
        if !matches!(how, Err(Fail::Away)) {
            break;
        }
        retry();
        how = what();
    }
    how
}

/// Forgets that the server was away and that all was sent, as the player asked to try now.
pub fn retry() {
    *AWAY.lock().unwrap() = None;
    LATE.store(true, Relaxed);
}

pub fn ago(at: i64) -> String {
    let many = |n: i64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
    match (now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64) - at) / 60 {
        m if m < 1 => "just now".into(),
        m if m < 60 => many(m, "minute"),
        m if m < 1440 => many(m / 60, "hour"),
        m => many(m / 1440, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_from_another_emulator_does_not_cost_the_place_on_the_server() {
        let save = |bytes: &[u8], state: Option<&[u8]>| -> Files {
            let place = state.map(|s| (saves::STATE.to_string(), (s.to_vec(), 2)));
            [(String::new(), (bytes.to_vec(), 1))].into_iter().chain(place).collect()
        };
        let there = save(b"world 2", Some(b"the map"));
        assert!(further(&there, &save(b"world 2", None)));
        assert!(!further(&there, &save(b"world 3", None)));
        assert!(!further(&there, &save(b"world 2", Some(b"a level"))));
        assert!(!further(&save(b"world 2", None), &save(b"world 2", None)));
    }

    /// What's known of the server is shared by all of Deck, so tests that ask one go in turn.
    static ALONE: Mutex<()> = Mutex::new(());

    /// A server with room for one save: its number, time and bytes, and whether the last one took another's place.
    type Shelf = std::sync::Arc<Mutex<(u32, i64, Vec<u8>, bool)>>;

    fn serve(shelf: Shelf) -> String {
        use std::io::{BufRead, BufReader, Write};
        let door = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", door.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut line in door.incoming().flatten() {
                let mut from = BufReader::new(line.try_clone().unwrap());
                let mut heads: Vec<String> = Vec::new();
                loop {
                    let mut l = String::new();
                    if from.read_line(&mut l).unwrap_or(0) == 0 || l.trim().is_empty() {
                        break;
                    }
                    heads.push(l.trim().to_string());
                }
                let head = |n: &str| heads.iter().find_map(|h| h.split_once(": ").filter(|h| h.0.eq_ignore_ascii_case(n)).map(|h| h.1.to_string()));
                let mut body = vec![0; head("content-length").and_then(|n| n.parse().ok()).unwrap_or(0)];
                from.read_exact(&mut body).unwrap();
                let mut has = shelf.lock().unwrap();
                let method = heads.first().map_or("", |h| h.split(' ').next().unwrap()).to_string();
                let mut how = if has.0 == 0 { "404 Not Found" } else { "200 OK" };
                if method == "PUT" {
                    let on = head("if-match").unwrap_or("\"0\"".into());
                    if on == format!("\"{}\"", has.0) {
                        let other = head("x-save-replaces").is_some();
                        *has = (has.0 + 1, head("x-saved-at").unwrap().parse().unwrap(), std::mem::take(&mut body), other);
                        how = "204 No Content";
                    } else {
                        how = "412 Precondition Failed";
                    }
                }
                let out = if method == "GET" { &has.2[..] } else { &[] };
                let size = if method == "HEAD" { has.2.len() } else { out.len() };
                let _ = write!(line, "HTTP/1.1 {how}\r\nETag: \"{}\"\r\nX-Saved-At: {}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n", has.0, has.1);
                let _ = line.write_all(out);
            }
        });
        address
    }

    struct Device {
        top: PathBuf,
        db: Connection,
        save: Save,
    }

    impl Device {
        fn new(name: &str, address: &str) -> Self {
            let top = std::env::temp_dir().join(format!("deck-sync-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&top);
            let db = crate::db::open(&top).unwrap();
            let server = serde_json::json!({ "address": address, "api": "/api", "name": "Test", "user": "me", "token": "none" });
            std::fs::write(top.join("server.json"), server.to_string()).unwrap();
            let id = Some(format!("NDS-{}", "A".repeat(40)));
            Device { save: Save { at: At::File(top.join("game.sav")), key: "game.nds".into(), id, shared: false }, top, db }
        }

        /// Saves in the game, so many minutes ago.
        fn play(&self, what: &str, ago: u64) {
            std::fs::write(self.save.at.path(), what).unwrap();
            let f = std::fs::File::options().write(true).open(self.save.at.path()).unwrap();
            f.set_modified(now() - Duration::from_secs(ago * 60)).unwrap();
        }

        fn sync(&self, pick: Pick) -> Done {
            sync(&self.top, &self.db, "NDS", "game.nds", &self.save, pick).unwrap()
        }

        fn has(&self) -> String {
            std::fs::read_to_string(self.save.at.path()).unwrap_or_default()
        }

        fn spares(&self) -> Vec<String> {
            let dir = self.top.join("saves").join(self.save.id.as_ref().unwrap());
            std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| std::fs::read_to_string(e.path()).unwrap()).collect()
        }
    }

    impl Drop for Device {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.top);
        }
    }

    #[test]
    fn the_newest_save_wins_on_every_device_and_the_other_is_kept() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        retry();
        let shelf = Shelf::default();
        let address = serve(shelf.clone());
        let (one, two) = (Device::new("one", &address), Device::new("two", &address));
        let there = || String::from_utf8(shelf.lock().unwrap().2.clone()).unwrap();

        // A device that never played it goes on from the server's.
        one.play("town", 60);
        assert_eq!(one.sync(Pick::Send), Done::Fine);
        assert_eq!(two.sync(Pick::Play), Done::Fine);
        assert_eq!(two.has(), "town");
        // It's as old as it was, wherever it's put.
        assert!(two.save.at.time().unwrap().elapsed().unwrap() > Duration::from_secs(3500));

        // Both play on without the server. The older is sent first, and gives way to the newer.
        one.play("cave", 30);
        two.play("castle", 10);
        assert_eq!(one.sync(Pick::Send), Done::Fine);
        assert!(!shelf.lock().unwrap().3);
        assert_eq!(two.sync(Pick::Play), Done::Fine);
        assert_eq!((two.has(), there()), ("castle".into(), "castle".into()));
        assert!(shelf.lock().unwrap().3 && two.spares() == ["cave"]);

        // The older is sent last: nothing changes until the next start, which goes on from the newer.
        one.play("bridge", 20);
        assert_eq!(one.sync(Pick::Send), Done::Newer);
        assert_eq!((one.has(), there()), ("bridge".into(), "castle".into()));
        assert_eq!(one.sync(Pick::Play), Done::Fine);
        assert_eq!((one.has(), there()), ("castle".into(), "castle".into()));
        assert_eq!(one.spares(), ["bridge"]);

        // One that wasn't played since takes whatever is there.
        two.play("end", 0);
        assert_eq!(two.sync(Pick::Send), Done::Fine);
        assert_eq!(one.sync(Pick::Play), Done::Fine);
        assert_eq!(one.has(), "end");
    }

    #[test]
    fn a_failure_of_something_else_does_not_hold_up_the_player() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // Refused at once for a minute after any failure, as `step` does.
        let resting = || AWAY.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(60));
        away();
        let mut asked = 0;
        let how = again(3, || {
            if resting() {
                return Err(Fail::Away);
            }
            asked += 1;
            if asked < 2 { Err(away()) } else { Ok(()) }
        });
        assert!(how.is_ok() && asked == 2);
        assert!(matches!(again(3, || Err::<(), _>(away())), Err(Fail::Away)));
        retry();
    }
}
