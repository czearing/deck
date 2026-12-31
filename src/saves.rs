//! Saves that are a folder of files: a PC game's or a port's, or those an emulator keeps for a whole system. A folder is
//! sent to the server as one zip. Where a game keeps its saves is found by looking at what it wrote while it was played,
//! or picked by the player.
use crate::cloud::{keep, kept};
use crate::guide::key;
use crate::{emu, pc, supergrafx, switch, whole};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The most a save may be, as it's sent and as it is on the disk.
pub const BIGGEST: u64 = 64 << 20;
const WHOLE: u64 = 256 << 20;
const MANY: usize = 10_000;
/// What's in a zip beside the save.
const NOTE: &str = ".deck.json";
const PART: &str = "deck-part";

/// What a save is made of: each file's name, what's in it and when it was written, in milliseconds.
pub type Files = BTreeMap<String, (Vec<u8>, i64)>;

/// What's sent of a save, and of the state at its end if it has one: its core, its size and which disc was in.
type Packed<'a> = (Vec<u8>, Option<(&'a str, usize, u32)>);

/// Where a save is.
#[derive(Clone, PartialEq, Debug)]
pub enum At {
    File(PathBuf),
    /// The files in a folder, or only those right in it that fit a pattern.
    Folder(PathBuf, Option<String>),
    /// One of Deck's own player, with where the game was left on this core. Either can be missing.
    Own(PathBuf, String),
}

/// What the place a game was left at is called beside its save.
pub const STATE: &str = "state";
/// And which disc was in, unless that's the first.
const DISC: &str = "disc";
const MARK: &[u8] = b"DECK1";
const STATE_MOST: u64 = 32 << 20;

/// What's in a file of a place: the save it goes with, which disc was in, and the state as the core in use now takes it.
pub fn unfold(file: &[u8]) -> Result<([u8; 20], u32, Vec<u8>)> {
    let b = file.strip_prefix(MARK).filter(|b| b.len() > 24).context("That save is damaged")?;
    let mut state = Vec::new();
    flate2::read::DeflateDecoder::new(&b[24..]).take(STATE_MOST).read_to_end(&mut state)?;
    if let Some(now) = supergrafx::current(&state) {
        state = now;
    }
    Ok((b[..20].try_into()?, u32::from_le_bytes(b[20..24].try_into()?), state))
}

/// Where a game was left and on which disc, for the save it goes with.
fn left(srm: &Path) -> Option<(u32, Vec<u8>)> {
    let (sum, disc, state) = unfold(&std::fs::read(srm.with_extension("auto")).ok()?).ok()?;
    let own: [u8; 20] = std::fs::read(srm).map(|s| Sha1::digest(s).into()).unwrap_or_default();
    (sum == own && !state.is_empty()).then_some((disc, state))
}

/// The slots of Deck's own player.
pub const SLOTS: usize = 5;

/// A save the player made in a slot.
pub struct Slot {
    pub core: String,
    pub disc: u32,
    /// Gzipped.
    pub state: Vec<u8>,
    /// A small PNG.
    pub picture: Vec<u8>,
}

fn slot_file(srm: &Path, n: usize) -> PathBuf {
    srm.with_extension(n.to_string())
}

/// When each slot was saved, or 0 for an empty one.
pub fn slots(srm: &Path) -> [i64; SLOTS] {
    std::array::from_fn(|i| slot_file(srm, i + 1).metadata().and_then(|m| m.modified()).map_or(0, millis))
}

impl Slot {
    pub fn read(srm: &Path, core: &str, n: usize) -> Result<Self> {
        let at = slot_file(srm, n);
        let all = std::fs::read(&at)?;
        let (_, disc, raw) = unfold(&all).with_context(|| format!("slot {n}"))?;
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&raw)?;
        let mut picture = Cursor::new(Vec::new());
        if let Ok(shot) = image::open(srm.with_extension(format!("{n}.png"))) {
            let _ = shot.thumbnail(320, 240).to_rgb8().write_to(&mut picture, image::ImageFormat::Png);
        }
        Ok(Slot { core: made_on(srm, core, &raw).into(), disc, state: z.finish()?, picture: picture.into_inner() })
    }

    /// Puts it in place, saved at `at`.
    pub fn write(&self, srm: &Path, n: usize, at: i64) -> Result<()> {
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(&self.state[..]).take(STATE_MOST).read_to_end(&mut raw)?;
        ensure!(!raw.is_empty(), "the server's save in slot {n} is empty");
        let png = srm.with_extension(format!("{n}.png"));
        if self.picture.is_empty() {
            let _ = std::fs::remove_file(png);
        } else {
            std::fs::write(png, &self.picture)?;
        }
        let mut out = MARK.to_vec();
        out.extend([0; 20]);
        out.extend(self.disc.to_le_bytes());
        let mut z = flate2::write::DeflateEncoder::new(out, flate2::Compression::fast());
        z.write_all(&raw)?;
        let (to, part) = (slot_file(srm, n), srm.with_extension(PART));
        let mut f = std::fs::File::create(&part)?;
        f.write_all(&z.finish()?)?;
        f.set_modified(UNIX_EPOCH + Duration::from_millis(at as u64))?;
        f.sync_all()?;
        Ok(std::fs::rename(part, to)?)
    }
}

/// The core a state is from. Deck used to play some systems' games on others, and those go on there.
fn made_on<'a>(srm: &Path, core: &'a str, state: &[u8]) -> &'a str {
    let system = srm.parent().and_then(Path::file_name).unwrap_or_default();
    match core {
        "mgba" if (system == "GB" || system == "GBC") && !matches!(state, [_, 0, 0x40, 0, ..]) => "gambatte",
        "handy" if state.starts_with(b"MDFNSVST") => "mednafen_lynx",
        // Both start the same, up to the version.
        "parallel_n64" if matches!(state, [b'M', b'6', b'4', b'+', _, _, _, _, _, _, 1..=255, ..]) => "mupen64plus_next",
        _ => core,
    }
}

/// The core to play a game on so it goes on where it was left.
pub fn core<'a>(srm: &Path, usual: &'a str) -> &'a str {
    left(srm).map_or(usual, |s| made_on(srm, usual, &s.1))
}

/// The save of a game, or the one all games of a system share.
#[derive(Clone)]
pub struct Save {
    pub at: At,
    /// What Deck keeps it by: the game's path, or the system's name.
    pub key: String,
    /// What the server knows it by, unless that's the game's own id.
    pub id: Option<String>,
    pub shared: bool,
}

/// Where a game keeps its saves, in words that mean the same on every device.
#[derive(Clone, PartialEq, Debug)]
pub struct Place {
    at: String,
    only: Option<String>,
    /// It's known to have saves in it, or was picked by the player.
    sure: bool,
}

/// Something in the list of where saves could be.
#[derive(Clone, PartialEq)]
pub enum Pick {
    Leave,
    Use(Place),
    /// Only this game's, or every game's of its system.
    Only(Place),
    Every(Place),
    Look,
    Off,
}

pub fn hex(b: &[u8]) -> String {
    Sha1::digest(b).iter().map(|b| format!("{b:02X}")).collect()
}

fn millis(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn low(name: &str) -> (String, String, String) {
    let name = name.to_lowercase();
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    (stem.into(), ext.into(), name.clone())
}

/// Folders that hold no saves and change all the time.
fn noisy(dir: &str) -> bool {
    const DIRS: &[&str] = &[
        "log", "logs", "crashes", "crashdumps", "crashpad", "crashreports", "temp", "tmp", "webcache", "gpucache", "code cache",
        "unity", "analytics", "sentry", "backtrace", "ebwebview", "screenshots", "mods", "node_modules", "blob_storage",
    ];
    DIRS.contains(&dir) || dir.contains("cache") || dir.contains("shader") || dir.starts_with(".git")
}

/// Whether a file can be part of a save. It goes by the name alone, so every device leaves out the same ones: programs,
/// logs, and settings such as the screen's size, which are a device's own.
fn wanted(name: &str) -> bool {
    const KINDS: &[&str] = &[
        "log", "tmp", "dmp", "mdmp", "part", PART, "lock", "exe", "dll", "bat", "cmd", "com", "ps1", "vbs", "js", "msi", "scr", "lnk",
        "url", "pif", "hta", "jar", "sh", "so", "dylib", "app", "appimage", "command", "desktop", "pdb",
    ];
    const NAMES: &[&str] = &["desktop.ini", "thumbs.db", ".ds_store", "output_log.txt", "imgui.ini", ".yuzu_save_size", NOTE];
    const OWN: &[&str] = &["config", "settings", "graphics", "options", "controls", "keybinds", "input", "window", "video", "gamepad"];
    const TEXT: &[&str] = &["ini", "cfg", "json", "toml", "xml", "txt", "conf", "yaml", "yml"];
    let mut dirs: Vec<&str> = name.split('/').collect();
    let (stem, ext, file) = low(dirs.pop().unwrap_or(""));
    let own = OWN.contains(&stem.as_str()) && TEXT.contains(&ext.as_str());
    !dirs.iter().any(|d| noisy(&d.to_lowercase())) && !KINDS.contains(&ext.as_str()) && !NAMES.contains(&file.as_str()) && !own
}

/// Whether a name from a server stays inside its folder.
fn safe(name: &str) -> bool {
    let plain = Path::new(name).components().all(|c| matches!(c, Component::Normal(_)));
    let odd = |p: &str| p.is_empty() || p.ends_with(['.', ' ']) || p.contains(['\\', ':', '*', '?', '"', '<', '>', '|', '\0']);
    plain && !name.split('/').any(odd)
}

impl At {
    pub fn path(&self) -> &Path {
        match self {
            At::File(p) | At::Folder(p, _) | At::Own(p, _) => p,
        }
    }

    fn fits(&self, name: &str) -> bool {
        match self {
            At::File(_) | At::Own(..) => true,
            At::Folder(_, only) => {
                wanted(name) && only.as_ref().is_none_or(|o| !name.contains('/') && emu::fits(&o.to_lowercase(), &name.to_lowercase()))
            }
        }
    }

    /// The files a folder's save is made of, without what's in them.
    fn list(&self) -> Result<Vec<(String, PathBuf, std::fs::Metadata)>> {
        let At::Folder(dir, only) = self else { return Ok(vec![]) };
        let mut out = Vec::new();
        let mut size = 0;
        if !dir.exists() {
            return Ok(out);
        }
        let walk = walkdir::WalkDir::new(dir).max_depth(if only.is_some() { 1 } else { 12 }).sort_by_file_name().into_iter();
        for e in walk.filter_entry(|e| e.depth() == 0 || !e.file_type().is_dir() || !noisy(&e.file_name().to_string_lossy().to_lowercase())) {
            let e = e?;
            if !e.file_type().is_file() {
                continue;
            }
            let within = e.path().strip_prefix(dir)?;
            let name = within.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>().join("/");
            if !self.fits(&name) || !safe(&name) {
                continue;
            }
            let about = e.metadata()?;
            size += about.len();
            out.push((name, e.into_path(), about));
            ensure!(size <= WHOLE && out.len() <= MANY, "{} has more in it than saves", dir.display());
        }
        Ok(out)
    }

    /// Changes whenever the save does, and costs little to work out.
    pub fn stamp(&self) -> String {
        let one = |m: &std::fs::Metadata| format!("{} {}", m.modified().map_or(0, millis), m.len());
        match self {
            At::File(p) => p.metadata().map_or(String::new(), |m| one(&m)),
            At::Own(p, _) => {
                let [save, auto] = [p.clone(), p.with_extension("auto")].map(|p| p.metadata().map_or(String::new(), |m| one(&m)));
                if save.is_empty() && auto.is_empty() { save } else { format!("{save}|{auto}") }
            }
            At::Folder(..) => match self.list() {
                Ok(all) if !all.is_empty() => {
                    let all: String = all.iter().map(|(n, _, m)| format!("{n} {}\n", one(m))).collect();
                    hex(all.as_bytes())
                }
                _ => String::new(),
            },
        }
    }

    /// When it was last written.
    pub fn time(&self) -> Option<SystemTime> {
        match self {
            At::File(p) => p.metadata().ok()?.modified().ok(),
            At::Own(p, _) => [p.clone(), p.with_extension("auto")].iter().filter_map(|p| p.metadata().ok()?.modified().ok()).max(),
            At::Folder(..) => self.list().ok()?.iter().filter_map(|f| f.2.modified().ok()).max(),
        }
    }

    /// The save, if there is one. A game can be in the middle of writing it, so it has to stay the same while it's read.
    pub fn read(&self) -> Result<Option<Files>> {
        let mut tries = 0;
        loop {
            let before = self.stamp();
            let files = self.once();
            if files.is_ok() && before == self.stamp() {
                return files;
            }
            tries += 1;
            if tries == 4 {
                return files.and_then(|_| bail!("{} is still being written", self.path().display()));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn once(&self) -> Result<Option<Files>> {
        let mut files = Files::new();
        if let At::File(p) | At::Own(p, _) = self {
            match p.metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(m) => {
                    ensure!(m.len() <= BIGGEST, "{} is too big for a save", p.display());
                    files.insert(String::new(), (std::fs::read(p)?, m.modified().map_or(0, millis)));
                }
                Err(e) => return Err(e.into()),
            }
        }
        if let Some((disc, state)) = matches!(self, At::Own(..)).then(|| left(self.path())).flatten() {
            files.insert(STATE.into(), (state, 0));
            place_disc(&mut files, disc);
        }
        for (name, path, about) in self.list()? {
            let data = std::fs::read(&path).with_context(|| format!("{} couldn't be read", path.display()))?;
            files.insert(name, (data, about.modified().map_or(0, millis)));
        }
        Ok(Some(files).filter(|f| !blank(f)))
    }

    /// Puts a save in place. If it can't all be written, what was there comes back.
    pub fn write(&self, new: &Files) -> Result<()> {
        if let At::Own(srm, _) = self {
            return own(srm, new.get(""), new.get(STATE), disc_of(new));
        }
        let old = self.read()?.unwrap_or_default();
        let to = |name: &str| if name.is_empty() { self.path().to_path_buf() } else { self.path().join(name) };
        let part = |p: &Path| p.with_file_name(format!("{}.{PART}", p.file_name().unwrap_or_default().to_string_lossy()));
        let differs = |name: &String, f: &(Vec<u8>, i64)| old.get(name).is_none_or(|o| o.0 != f.0);
        let place = |files: &Files, all: bool| -> Result<()> {
            // Everything is on the disk before anything is replaced.
            let due: Vec<_> = files.iter().filter(|f| all || differs(f.0, f.1)).collect();
            for (name, (data, time)) in &due {
                let part = part(&to(name));
                std::fs::create_dir_all(part.parent().context("no folder")?)?;
                let mut f = std::fs::File::create(&part)?;
                f.write_all(data)?;
                // Some games go on from the file written last.
                if *time > 0 {
                    let _ = f.set_modified(UNIX_EPOCH + Duration::from_millis(*time as u64));
                }
                f.sync_all()?;
            }
            for (name, _) in &due {
                std::fs::rename(part(&to(name)), to(name))?;
            }
            Ok(())
        };
        let done = place(new, false).and_then(|()| {
            for name in old.keys().filter(|n| !new.contains_key(*n)) {
                std::fs::remove_file(to(name))?;
            }
            ensure!(self.read()?.is_some_and(|now| sum(&now) == sum(new)), "{} didn't take the save", self.path().display());
            Ok(())
        });
        if done.is_err() {
            for name in new.keys() {
                let _ = std::fs::remove_file(part(&to(name)));
                if !old.contains_key(name) {
                    let _ = std::fs::remove_file(to(name));
                }
            }
            let _ = place(&old, true);
        }
        done
    }

    /// Reads what a server sent, of which the last `state` bytes are where the game was left, on that disc.
    pub fn open(&self, mut bytes: Vec<u8>, state: usize, disc: u32) -> Result<(Files, Value)> {
        let At::Folder(..) = self else {
            let mut files = Files::new();
            if state > 0 {
                let packed = bytes.split_off(bytes.len().checked_sub(state).context("the server's save is cut short")?);
                let mut raw = Vec::new();
                flate2::read::GzDecoder::new(&packed[..]).take(STATE_MOST).read_to_end(&mut raw)?;
                files.insert(STATE.into(), (raw, 0));
                place_disc(&mut files, disc);
            }
            if !bytes.is_empty() {
                files.insert(String::new(), (bytes, 0));
            }
            return Ok((files, Value::Null));
        };
        let (all, note) = unpack(&bytes)?;
        let had = !all.is_empty();
        let files: Files = all.into_iter().filter(|(n, _)| self.fits(n) && safe(n)).collect();
        ensure!(!had || !files.is_empty(), "the server's save isn't kept the way this device keeps it");
        Ok((files, note))
    }

    /// What's sent to a server.
    pub fn pack(&self, files: &Files, places: &Value) -> Result<Packed<'_>> {
        let At::Folder(..) = self else {
            let mut out = files.get("").map(|f| f.0.clone()).unwrap_or_default();
            let (At::Own(srm, core), Some((state, _))) = (self, files.get(STATE)) else { return Ok((out, None)) };
            let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(state)?;
            let state_z = z.finish()?;
            out.extend(&state_z);
            return Ok((out, Some((made_on(srm, core, state), state_z.len(), disc_of(files)))));
        };
        Ok((self.zip(files, places)?, None))
    }

    /// All of a save in one file.
    pub fn zip(&self, files: &Files, places: &Value) -> Result<Vec<u8>> {
        let times: Map<String, Value> = files.iter().map(|(n, f)| (n.clone(), f.1.into())).collect();
        let note = json!({ "places": places, "times": times }).to_string();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let how = zip::write::SimpleFileOptions::default();
        for (name, data) in files.iter().map(|(n, f)| (n.as_str(), &f.0[..])).chain([(NOTE, note.as_bytes())]) {
            zip.start_file(if name.is_empty() { "save.srm" } else { name }, how)?;
            zip.write_all(data)?;
        }
        let out = zip.finish()?.into_inner();
        ensure!(out.len() as u64 <= BIGGEST, "{} is too big for a save", self.path().display());
        Ok(out)
    }

    /// Kept to find it again.
    pub fn text(&self) -> Value {
        match self {
            At::File(p) => json!({ "path": p.to_string_lossy() }),
            At::Own(p, core) => json!({ "path": p.to_string_lossy(), "core": core }),
            At::Folder(p, only) => json!({ "path": p.to_string_lossy(), "folder": true, "only": only }),
        }
    }
}

fn disc_of(files: &Files) -> u32 {
    files.get(DISC).and_then(|f| f.0[..].try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn place_disc(files: &mut Files, disc: u32) {
    if disc > 0 {
        files.insert(DISC.into(), (disc.to_le_bytes().into(), 0));
    }
}

/// Whether there's only a place in it, as the game keeps no save of its own.
pub fn only_place(files: &Files) -> bool {
    files.keys().all(|k| k == STATE || k == DISC)
}

/// Leaves out what only Deck's own player can use.
pub fn without_place(files: &mut Files) {
    files.retain(|k, _| k != STATE && k != DISC);
}

/// Puts a save of Deck's player in place. A state only counts with the save it names, so one can't outlive the other.
fn own(srm: &Path, save: Option<&(Vec<u8>, i64)>, state: Option<&(Vec<u8>, i64)>, disc: u32) -> Result<()> {
    let auto = srm.with_extension("auto");
    std::fs::create_dir_all(srm.parent().context("no folder")?)?;
    let put = |to: &Path, data: &[u8], time: i64| -> Result<()> {
        let part = to.with_extension(PART);
        let mut f = std::fs::File::create(&part)?;
        f.write_all(data)?;
        // When it was saved, wherever that was, tells it from a newer slot.
        if time > 0 {
            let _ = f.set_modified(UNIX_EPOCH + Duration::from_millis(time as u64));
        }
        f.sync_all()?;
        Ok(std::fs::rename(part, to)?)
    };
    let gone = |p: &Path| match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    match save {
        Some((data, time)) => put(srm, data, *time)?,
        None => gone(srm)?,
    }
    let Some((state, time)) = state else { return Ok(gone(&auto)?) };
    let mut out = MARK.to_vec();
    out.extend(save.map_or([0; 20], |s| -> [u8; 20] { Sha1::digest(&s.0).into() }));
    out.extend(disc.to_le_bytes());
    let mut z = flate2::write::DeflateEncoder::new(out, flate2::Compression::fast());
    z.write_all(state)?;
    put(&auto, &z.finish()?, *time)
}

fn unpack(bytes: &[u8]) -> Result<(Files, Value)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).context("the server's save isn't a folder's")?;
    ensure!(zip.len() <= MANY + 1, "the server's save has too many files");
    let (mut files, mut note, mut left) = (Files::new(), Value::Null, WHOLE);
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        if f.is_dir() {
            continue;
        }
        let (name, mut data) = (f.name().to_string(), Vec::new());
        f.by_ref().take(left + 1).read_to_end(&mut data)?;
        left = left.checked_sub(data.len() as u64).context("the server's save is too big")?;
        if name == NOTE {
            note = serde_json::from_slice(&data).unwrap_or_default();
        } else {
            files.insert(name, (data, 0));
        }
    }
    for (name, f) in &mut files {
        f.1 = note["times"][name].as_i64().unwrap_or(0);
    }
    Ok((files, note))
}

/// Emulators make the file before there's anything in it.
pub fn blank(files: &Files) -> bool {
    if !files.contains_key("") {
        return files.values().all(|f| f.0.is_empty());
    }
    files.values().all(|(b, _)| b.iter().all(|c| *c == b[0]))
}

/// The same for the same save, whenever it was written. A single file's is that of what's in it.
pub fn sum(files: &Files) -> String {
    match files.get("") {
        Some(f) if files.len() == 1 => hex(&f.0),
        _ => hex(files.iter().map(|(n, f)| format!("{n} {}\n", hex(&f.0))).collect::<String>().as_bytes()),
    }
}

/// Whether two saves are the same. A server may keep less of a state, or put another version of its format on it.
pub fn same(a: &Files, b: &Files) -> bool {
    let body = |f: &Files| f.get(STATE).map(|s| s.0[s.0.len().min(14)..].to_vec());
    let near = |a: Vec<u8>, b: Vec<u8>| !a.is_empty() && !b.is_empty() && (a.starts_with(&b) || b.starts_with(&a));
    let save = |f: &Files| f.get("").map(|s| hex(&s.0));
    sum(a) == sum(b) || save(a) == save(b) && disc_of(a) == disc_of(b) && body(a).zip(body(b)).is_some_and(|(a, b)| near(a, b))
}

/// The part of a shared save a file belongs to. A game's own folder moves as one, and a memory card by itself.
fn unit(name: &str) -> &str {
    let card = ["ps2", "mcd", "mcr", "gci", "raw", "sav", "srm"].contains(&low(name).1.as_str());
    if card { name } else { name.rsplit_once('/').map_or("", |p| p.0) }
}

pub fn parts(files: &Files) -> BTreeMap<String, String> {
    let mut all: BTreeMap<&str, Files> = BTreeMap::new();
    for (n, f) in files {
        all.entry(unit(n)).or_default().insert(n.clone(), f.clone());
    }
    all.into_iter().map(|(u, f)| (u.to_string(), sum(&f))).collect()
}

/// Brings together a shared save changed in two places since `base`: other games' parts don't get in each other's way.
/// `mine` says which to use for a part changed in both.
pub fn merge(base: &BTreeMap<String, String>, here: &Files, there: &Files, mine: bool) -> Files {
    let (a, b) = (parts(here), parts(there));
    let mut out = Files::new();
    for u in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        let (was, a, b) = (base.get(u), a.get(u), b.get(u));
        let ours = if a == b || b == was { true } else if a == was { false } else { mine };
        let from = if ours { here } else { there };
        out.extend(from.iter().filter(|(n, _)| unit(n) == u).map(|(n, f)| (n.clone(), f.clone())));
    }
    out
}

/// Folders that go by the same name on every device, likeliest first.
fn bases(data: &Path, system: &str, path: &str) -> Vec<(&'static str, PathBuf)> {
    let own = if system == pc::ID { pc::home(data, path) } else { Path::new(path).parent().map(Into::into) };
    let home = dirs::home_dir();
    let mut all = vec![("{game}", own), ("{roaming}", dirs::config_dir()), ("{local}", dirs::data_local_dir())];
    if cfg!(windows) {
        all.push(("{low}", home.as_ref().map(|h| h.join("AppData").join("LocalLow"))));
        all.push(("{saved}", home.as_ref().map(|h| h.join("Saved Games"))));
    }
    all.extend([("{documents}", dirs::document_dir()), ("{home}", home)]);
    all.into_iter().filter_map(|(n, p)| Some((n, p?))).collect()
}

impl Place {
    fn of(data: &Path, system: &str, path: &str, dir: &Path, only: Option<String>, sure: bool) -> Self {
        let within = bases(data, system, path).into_iter().find_map(|(n, p)| Some((n, dir.strip_prefix(p).ok()?.to_path_buf())));
        let at = match within {
            Some((name, rest)) => {
                std::iter::once(name.to_string()).chain(rest.iter().map(|c| c.to_string_lossy().into_owned())).collect::<Vec<_>>().join("/")
            }
            None => dir.to_string_lossy().into_owned(),
        };
        Place { at, only, sure }
    }

    fn read(v: &Value) -> Option<Self> {
        let only = v["only"].as_str().map(Into::into);
        Some(Place { at: v["at"].as_str()?.into(), only, sure: v["sure"].as_bool().unwrap_or(false) })
    }

    fn text(&self) -> Value {
        json!({ "at": self.at, "only": self.only, "sure": self.sure })
    }

    fn off(&self) -> bool {
        self.at.is_empty()
    }

    fn find(&self, data: &Path, system: &str, path: &str) -> Option<At> {
        let dir = match self.at.starts_with('{') {
            true => {
                let (name, rest) = self.at.split_once('/').unwrap_or((&self.at, ""));
                let base = bases(data, system, path).into_iter().find(|b| b.0 == name)?.1;
                rest.split('/').filter(|c| !c.is_empty()).fold(base, |p, c| p.join(c))
            }
            false => Some(PathBuf::from(&self.at)).filter(|p| p.is_absolute())?,
        };
        Some(At::Folder(dir, self.only.clone()))
    }

    /// The end of it, which tells it from others.
    fn short(&self) -> String {
        let all: Vec<&str> = self.at.split(['/', '\\']).filter(|c| !c.is_empty() && !c.starts_with('{')).collect();
        let end = all[all.len().saturating_sub(3)..].join("/");
        let end = if all.len() > 3 { format!("…/{end}") } else { end };
        match &self.only {
            Some(o) if end.is_empty() => o.clone(),
            Some(o) => format!("{end}/{o}"),
            None if end.is_empty() => "the game's folder".into(),
            None => end,
        }
    }
}

fn place(db: &Connection, key: &str) -> Option<Place> {
    let Some(set) = kept(db, &format!("place:{key}")) else { return told(key) };
    Place::read(&serde_json::from_str(&set).ok()?)
}

/// Where the folder a PC game came in says its saves go.
fn told(key: &str) -> Option<Place> {
    let path = Path::new(key);
    if !path.is_absolute() || !pc::runs(path) {
        return None;
    }
    let Some(dir) = whole::of(path) else {
        // One the player set up, in a folder of its own.
        path.parent().filter(|d| crate::longshot::is(d))?;
        return Some(Place { at: format!("{{game}}/{}", crate::longshot::SAVES), only: None, sure: true });
    };
    let saves = whole::saves(&dir)?;
    Some(Place { at: format!("{{game}}/{saves}"), only: None, sure: true })
}

/// Whether the player or Deck put this game's saves somewhere.
pub fn known(db: &Connection, key: &str) -> bool {
    place(db, key).is_some_and(|p| !p.off())
}

/// Whether nobody has said yet where this game's saves are.
pub fn unknown(db: &Connection, key: &str) -> bool {
    place(db, key).is_none()
}

fn set(db: &Connection, key: &str, place: &Place) -> Result<()> {
    // The one before was this device's too, so the save there now takes its turn on the server.
    if let Some(mut was) = kept(db, &format!("save:{key}")).and_then(|v| serde_json::from_str::<Value>(&v).ok()) {
        (was["hash"], was["stamp"]) = ("".into(), "".into());
        keep(db, &format!("save:{key}"), &was.to_string())?;
    }
    keep(db, &format!("place:{key}"), &place.text().to_string())
}

/// Every game of a system in one emulator, as Deck and as the server know them.
fn every(system: &str, by: &str) -> (String, String) {
    (format!("@{system}"), format!("{system}-{}", hex(format!("every {system} game in {}", by.to_lowercase()).as_bytes())))
}

/// Where the saves of these games are, each a system and a path, for those Deck knows that of.
pub fn of(data: &Path, db: &Connection, games: &[(String, String)]) -> Vec<Option<Save>> {
    let ask: Vec<_> = games.iter().filter(|g| g.0 != pc::ID).cloned().collect();
    let mut known = if ask.is_empty() { vec![] } else { emu::saves(data, db, &ask) }.into_iter();
    let one = |(system, path): &(String, String)| {
        let usual = if system == pc::ID { None } else { known.next().flatten() };
        pick(data, db, system, path, usual)
    };
    games.iter().map(one).collect()
}

/// Where a game's save is: where the player or Deck put it, or else where its emulator usually does.
pub fn pick(data: &Path, db: &Connection, system: &str, path: &str, usual: Option<(At, String)>) -> Option<Save> {
    let set = place(db, path);
    if set.as_ref().is_none_or(|p| !p.off()) {
        if let Some(save) = console(data, db, system, path, set.as_ref()) {
            return Some(save);
        }
    }
    if let Some(p) = set {
        if p.off() {
            return None;
        }
        let id = match system {
            pc::ID => format!("{system}-{}", hex(format!("program {}", pc::code(data, path)).as_bytes())),
            // Not the id of the game's own save, which is a single file that others can use.
            _ => format!("{system}-{}", hex(format!("folder {}", crate::cloud::id(db, system, path).ok()?).as_bytes())),
        };
        return Some(Save { at: p.find(data, system, path)?, key: path.into(), id: Some(id), shared: false });
    }
    if system == pc::ID {
        return None;
    }
    let by = usual.as_ref().map_or("", |u| &u.1);
    let (key, id) = every(system, by);
    match (place(db, &key).filter(|p| !p.off()).and_then(|p| p.find(data, system, path)), usual) {
        (Some(at), _) | (None, Some((at @ At::Folder(..), _))) => Some(Save { at, key, id: Some(id), shared: true }),
        // A server that doesn't know of states would keep one as part of the save.
        (None, Some((At::Own(p, _), _))) if kept(db, "states").is_none() => Some(Save { at: At::File(p), key: path.into(), id: None, shared: false }),
        (None, Some((at, _))) => Some(Save { at, key: path.into(), id: None, shared: false }),
        _ => None,
    }
}

/// The save of a Switch game, which is the same in every emulator and in a recompilation of it, so they share one on the
/// server. A folder the player picked that's none of theirs is left to them.
fn console(data: &Path, db: &Connection, system: &str, path: &str, set: Option<&Place>) -> Option<Save> {
    let rom = Path::new(path);
    if !rom.is_absolute() {
        return None;
    }
    let picked = set.and_then(|p| p.find(data, system, path)).map(|a| a.path().to_path_buf());
    let (game, dir) = match system {
        "SWITCH" => {
            let its = picked.as_deref().and_then(switch::game_of);
            if picked.is_some() && its.is_none() || place(db, "@SWITCH").is_some_and(|p| !p.off()) {
                return None;
            }
            let game = switch::number(rom).map(|n| n & !0x1FFF).or(its)?;
            (game, switch::saves(&emu::program(data, db, system)?, game)?)
        }
        pc::ID => {
            let game = switch::made_from(rom)?;
            if picked.is_some_and(|p| !p.starts_with(rom.parent().unwrap_or(rom).join("profile"))) {
                return None;
            }
            (game, switch::recomp_saves(rom)?)
        }
        _ => return None,
    };
    Some(Save { at: At::Folder(dir, None), key: path.into(), id: Some(switch_id(game)), shared: false })
}

fn switch_id(game: u64) -> String {
    format!("SWITCH-{}", hex(format!("switch save {game:016x}").as_bytes()))
}

/// The save in a folder that's being added to the server, as the copies downloaded from there will ask for it. It has `run`
/// in it, keeps its saves in `saves`, and is called `name` there. `of` is the Switch game it's a recompilation of.
pub fn added(data: &Path, run: &Path, saves: &Path, name: &str, of: Option<u64>) -> Option<Save> {
    let path = run.to_string_lossy().into_owned();
    let (dir, id, key) = match of.and_then(|n| Some((switch::recomp_saves(run)?, n))) {
        Some((dir, n)) => (dir, switch_id(n), path),
        None => {
            let id = format!("{}-{}", pc::ID, hex(format!("program {}", pc::code_of(data, name, run)).as_bytes()));
            // Where it is now, it can go by another name.
            (saves.to_path_buf(), id, if whole::of(run).is_some() { path } else { format!("added:{path}") })
        }
    };
    Some(Save { at: At::Folder(dir, None), key, id: Some(id), shared: false }).filter(|s| s.at.time().is_some())
}

/// What a PC game is called on the server, where one with saves still to be found here may have some.
pub fn id_of(data: &Path, path: &str) -> String {
    format!("{}-{}", pc::ID, hex(format!("program {}", pc::code(data, path)).as_bytes()))
}

/// Takes note of where this and other devices keep a save, to send along with it.
pub fn places(db: &Connection, key: &str, note: &Value) -> Value {
    let name = format!("places:{key}");
    let mut all: Value = kept(db, &name).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_else(|| json!({}));
    if let Some(more) = note["places"].as_object() {
        more.iter().for_each(|(os, p)| all[os] = p.clone());
        let _ = keep(db, &name, &all.to_string());
    }
    if let Some(p) = place(db, key) {
        all[std::env::consts::OS] = p.text();
    }
    all
}

/// Uses the place another device found for a PC game, before it's played here for the first time. Only one that's named
/// after the game will do, as a server shouldn't get to write just anywhere.
pub fn adopt(data: &Path, db: &Connection, path: &str, bytes: &[u8]) -> Result<bool> {
    let (_, note) = unpack(bytes)?;
    let Some(p) = Place::read(&note["places"][std::env::consts::OS]) else { return Ok(false) };
    let names = pc::names(data, path);
    let mut parts = p.at.split('/');
    let base = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    let named = base == "{game}" || base.starts_with('{') && rest.iter().any(|c| alike(&names, c));
    if !named || !rest.iter().all(|c| safe(c)) || p.find(data, pc::ID, path).is_none() {
        return Ok(false);
    }
    keep(db, &format!("place:{path}"), &p.text().to_string())?;
    Ok(true)
}

/// Whether a folder is named like the game.
fn alike(names: &[String], folder: &str) -> bool {
    let f = key(folder);
    names.iter().any(|n| {
        let (short, long) = if n.len() < f.len() { (n, &f) } else { (&f, n) };
        short == long && !f.is_empty() || short.len() >= 5 && short.len() * 2 >= long.len() && long.contains(short.as_str())
    })
}

struct Found {
    dir: PathBuf,
    only: Option<String>,
    score: u8,
    time: SystemTime,
}

fn digits(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The folder a file that was just written is in, and how likely that's a save: 3 and up is as good as sure.
fn judge(root: &Path, own: bool, names: &[String], within: &Path) -> Option<(PathBuf, Option<String>, u8)> {
    let all: Vec<String> = within.iter().map(|c| c.to_string_lossy().into_owned()).collect();
    if !wanted(&all.join("/")) {
        return None;
    }
    let (file, dirs) = all.split_last()?;
    let lows: Vec<String> = dirs.iter().map(|d| d.to_lowercase()).collect();
    let upto = |i: usize| dirs[..=i].iter().fold(root.to_path_buf(), |p, d| p.join(d));
    // Switch and 3DS emulators have a folder for each game.
    if let Some(s) = lows.iter().position(|d| d == "save") {
        let title = |d: &String| digits(d, 16) && d.starts_with("01");
        if let Some(i) = (s + 1..lows.len()).find(|i| title(&lows[*i])) {
            return Some((upto(i), None, 5));
        }
        if lows.get(s + 1).is_some_and(|d| digits(d, 16) && d.starts_with('0')) && lows.get(s + 2).is_some_and(|d| d == "0" || d == "1") {
            return Some((upto(s + 1), None, 5));
        }
    }
    if let Some(i) = lows.windows(4).position(|w| w[0] == "title" && digits(&w[1], 8) && digits(&w[2], 8) && w[3] == "data") {
        return Some((upto(i + 3), None, 5));
    }
    let (_, ext, name) = low(file);
    let kind = ["sav", "save", "srm", "eep", "sra", "fla", "mpk", "savegame", "es3", "rpgsave", "rvdata2", "sl2"].contains(&ext.as_str());
    let named = kind || name.contains("save");
    // "Saved" is where many games also keep all else.
    let says = |d: &&String| d.contains("save") && *d != "saved";
    let saves = lows.iter().position(|d| says(&d)).or_else(|| lows.iter().position(|d| d == "saved"));
    let its = dirs.iter().position(|d| alike(names, d));
    if let Some(i) = saves {
        return Some((upto(i), None, if own || its.is_some() { 4 } else { 2 }));
    }
    if own {
        let only = if kind { format!("*.{ext}") } else { file.clone() };
        let dir = if dirs.is_empty() { root.to_path_buf() } else { upto(dirs.len() - 1) };
        return Some((dir, Some(only), if named { 4 } else { 1 }));
    }
    match its {
        Some(i) => Some((upto(i), None, if named { 4 } else { 3 })),
        None if dirs.is_empty() => None,
        None => Some((upto(dirs.len() - 1), None, if named { 2 } else { 0 })).filter(|f| f.2 > 0),
    }
}

/// Folders that got new files since a game was started, likeliest first.
fn seek(data: &Path, db: &Connection, system: &str, path: &str, since: SystemTime) -> Vec<Found> {
    // Other programs' and, on a Mac, ones that need to be asked for.
    const ASIDE: &[&str] = &[
        "microsoft", "packages", "google", "mozilla", "firefox", "chromium", "discord", "spotify", "slack", "steam", "nvidia", "amd",
        "nvidia corporation", "apple", "addressbook", "callhistorydb", "mobilesync", "clouddocs", "fileprovider", "knowledge", "dock",
        "docker", "code", "npm-cache", "programs", "connecteddevicesplatform", "comms", "zed", "jetbrains", "pip", "caches",
    ];
    let pc = system == pc::ID;
    let names = if pc { pc::names(data, path) } else { vec![] };
    let own = if pc { pc::home(data, path) } else { emu::folder(data, db, system) };
    let mut roots: Vec<(PathBuf, bool)> = own.into_iter().map(|p| (p, pc)).collect();
    for (name, p) in bases(data, system, path) {
        // Looking in Documents makes a Mac ask the player.
        let skip = ["{game}", "{home}"].contains(&name) || name == "{documents}" && cfg!(target_os = "macos");
        if !skip && !roots.iter().any(|r| r.0 == p) {
            roots.push((p, false));
        }
    }
    let until = Instant::now() + Duration::from_secs(25);
    let mut all: HashMap<(PathBuf, Option<String>), (u8, SystemTime)> = HashMap::new();
    for (root, own) in &roots {
        let walk = walkdir::WalkDir::new(root).min_depth(1).max_depth(9).into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let aside = !own && e.depth() == 1 && ASIDE.contains(&name.as_str()) || name.starts_with("com.apple.");
            !e.file_type().is_dir() || !noisy(&name) && !aside && e.path() != data
        });
        for e in walk.flatten().filter(|e| e.file_type().is_file()) {
            if Instant::now() > until {
                break;
            }
            let Some(time) = e.metadata().ok().and_then(|m| m.modified().ok()).filter(|t| *t >= since) else { continue };
            let Some((dir, only, score)) = e.path().strip_prefix(root).ok().and_then(|w| judge(root, *own, &names, w)) else { continue };
            let was = all.entry((dir, only)).or_insert((score, time));
            *was = (was.0.max(score), was.1.max(time));
        }
    }
    let mut all: Vec<Found> = all.into_iter().map(|((dir, only), (score, time))| Found { dir, only, score, time }).collect();
    all.sort_by_key(|f| std::cmp::Reverse((f.score, f.time)));
    all
}

/// What came of looking for a game's saves.
pub enum Learned {
    /// There was nothing to look for, or nothing new.
    Nothing,
    Found,
    /// They're nowhere that can be told, and the player hasn't heard that yet.
    Lost,
}

/// Works out where a game that was just played keeps its saves, unless that's known for sure.
pub fn learn(data: &Path, db: &Connection, system: &str, path: &str, since: SystemTime) -> Result<Learned> {
    let was = place(db, path);
    let known = was.as_ref().is_some_and(|p| p.off() || p.sure);
    if known || was.is_none() && of(data, db, &[(system.into(), path.into())]).pop().flatten().is_some() {
        return Ok(Learned::Nothing);
    }
    let found = seek(data, db, system, path, since);
    let texts: Vec<Value> = found.iter().take(5).map(|f| Place::of(data, system, path, &f.dir, f.only.clone(), true).text()).collect();
    if !texts.is_empty() {
        keep(db, &format!("seen:{path}"), &Value::from(texts).to_string())?;
    }
    // An emulator's folder is only a game's own when it says so.
    let least = if system == pc::ID { 3 } else { 5 };
    if let Some(f) = found.first().filter(|f| f.score >= least) {
        let new = Place::of(data, system, path, &f.dir, f.only.clone(), f.score > 3);
        if was.as_ref().is_none_or(|w| new.sure || w.at != new.at) && At::Folder(f.dir.clone(), f.only.clone()).list().is_ok() {
            set(db, path, &new)?;
            return Ok(if was.is_none() { Learned::Found } else { Learned::Nothing });
        }
    }
    let told = format!("told:{path}");
    let long = since.elapsed().is_ok_and(|d| d > Duration::from_secs(120));
    if was.is_some() || !long || kept(db, &told).is_some() {
        return Ok(Learned::Nothing);
    }
    keep(db, &told, "1")?;
    Ok(Learned::Lost)
}

/// What the player can do about a game's saves, starting with how they are now.
pub fn choices(data: &Path, db: &Connection, system: &str, path: &str) -> Vec<(String, Pick)> {
    let now = of(data, db, &[(system.into(), path.into())]).pop().flatten();
    let own = place(db, path);
    let off = own.as_ref().is_some_and(Place::off);
    let here = now.as_ref().map(|s| match &s.at {
        At::File(p) | At::Own(p, _) => Place::of(data, system, path, p, None, true),
        At::Folder(p, only) => Place::of(data, system, path, p, only.clone(), true),
    });
    let head = match (&here, &now) {
        (Some(p), Some(s)) if s.shared => format!("Synced with every {system} game · {}", p.short()),
        (Some(p), _) => format!("Synced · {}", p.short()),
        _ if off => "Not synced".into(),
        _ => "Play it once and Deck looks for its saves".into(),
    };
    let mut out = vec![(head, Pick::Leave)];
    let seen = kept(db, &format!("seen:{path}")).and_then(|v| serde_json::from_str::<Vec<Value>>(&v).ok()).unwrap_or_default();
    let seen = seen.iter().filter_map(Place::read).filter(|p| here.as_ref().is_none_or(|h| h.at != p.at || h.only != p.only));
    out.extend(seen.map(|p| (format!("Use {}", p.short()), Pick::Use(p))));
    out.push(("Choose a folder".into(), Pick::Look));
    if !off {
        out.push(("Don't sync".into(), Pick::Off));
    }
    out
}

/// Where to start looking for a game's saves by hand.
pub fn starts(data: &Path, system: &str, path: &str) -> Vec<PathBuf> {
    bases(data, system, path).into_iter().map(|b| b.1).filter(|p| p.is_dir()).collect()
}

/// A folder the player picked, if it could be one with saves.
pub fn chosen(data: &Path, system: &str, path: &str, dir: &Path) -> Result<Place> {
    ensure!(bases(data, system, path).iter().all(|b| b.0 == "{game}" || b.1 != dir), "Pick the game's own folder in there");
    let at = At::Folder(dir.into(), None);
    ensure!(at.list().is_ok(), "That folder has more in it than saves. Pick the one with just those.");
    Ok(Place::of(data, system, path, dir, None, true))
}

/// Whether a folder may be this game's alone or one for its whole system, which has to be asked.
pub fn scopes(system: &str, place: &Place) -> Vec<(String, Pick)> {
    vec![
        ("Only this game's saves are there".into(), Pick::Only(place.clone())),
        (format!("Every {system} game's saves are there"), Pick::Every(place.clone())),
    ]
}

/// Goes with what the player picked.
pub fn settle(data: &Path, db: &Connection, system: &str, path: &str, pick: &Pick) -> Result<()> {
    match pick {
        Pick::Off => set(db, path, &Place { at: String::new(), only: None, sure: true }),
        Pick::Every(p) => {
            db.execute("DELETE FROM kept WHERE name=?", [format!("place:{path}")])?;
            // Not from where this one game is.
            let dir = p.find(data, system, path).context("That folder isn't there any more")?;
            set(db, &every(system, "").0, &Place { at: dir.path().to_string_lossy().into_owned(), only: None, sure: true })
        }
        Pick::Use(p) | Pick::Only(p) => {
            // Two games that sync one folder would undo each other's saves.
            let dir = p.find(data, system, path);
            let mut q = db.prepare("SELECT substr(name,7),value FROM kept WHERE name GLOB 'place:*'")?;
            let all = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
            for (other, v) in all.iter().filter(|o| o.0 != path && system != pc::ID) {
                let v = serde_json::from_str(v).ok().and_then(|v| Place::read(&v));
                if v.filter(|v| !v.off()).is_some_and(|v| v.find(data, system, other) == dir) {
                    bail!("Another game's saves are there too, so pick the one for every {system} game");
                }
            }
            set(db, path, p)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_on_a_later_disc_comes_back_on_that_disc() {
        let dir = std::env::temp_dir().join(format!("deck-disc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let own = |name: &str| At::Own(dir.join("PS1").join(name), "pcsx_rearmed".into());
        let (one, two) = (own("one.srm"), own("two.srm"));
        let mut files = Files::from([(String::new(), (b"card".to_vec(), 5)), (STATE.into(), (b"the cave".to_vec(), 5))]);
        place_disc(&mut files, 1);
        one.write(&files).unwrap();

        let here = one.read().unwrap().unwrap();
        let (body, state) = one.pack(&here, &Value::Null).unwrap();
        let (_, size, disc) = state.unwrap();
        assert_eq!(disc, 1);
        let there = two.open(body, size, disc).unwrap().0;
        two.write(&there).unwrap();
        let there = two.read().unwrap().unwrap();
        assert!(same(&here, &there));
        assert_eq!((&there[STATE].0[..], disc_of(&there)), (&b"the cave"[..], 1));

        // The same place on another disc is another place.
        let mut first = there.clone();
        first.remove(DISC);
        assert!(!same(&here, &first));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
