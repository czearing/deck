//! Games that are programs themselves: PC games from outside Steam, ports, and recompiled console games. A folder with a
//! program in it is one game, and is described as the game it's a port of when it's named after one.
use crate::emu::{self, Ready};
use crate::guide::key;
use crate::{tag, versions, whole};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Their system.
pub const ID: &str = "PC";

const KINDS: &[&str] = if cfg!(windows) {
    &["exe", "lnk", "bat"]
} else if cfg!(target_os = "macos") {
    &["app"]
} else {
    &["appimage", "x86_64", "sh"]
};

/// Folders inside a game's that say nothing about it.
const INNER: &[&str] = &[
    "bin", "binaries", "x64", "x86", "win", "win64", "win32", "windows", "release", "build", "dist", "out", "game", "app",
];
/// Folders whose programs aren't games.
const ASIDE: &[&str] = &[
    "emulators", "emulation", "bios", "tools", "redist", "_commonredist", "commonredist", "_redist", "support", "plugins",
    "mods", "directx", "__installer",
];

fn low(name: Option<&std::ffi::OsStr>) -> String {
    name.unwrap_or_default().to_string_lossy().to_lowercase()
}

fn kind(path: &Path) -> Option<usize> {
    let ext = low(path.extension());
    KINDS.iter().position(|k| *k == ext)
}

/// Whether this device can start it by itself.
pub fn runs(path: &Path) -> bool {
    kind(path).is_some()
}

/// A program that reports crashes, which can outlive its game.
pub fn crash(path: &Path) -> bool {
    let name = low(path.file_stem());
    let does = ["handler", "report", "pad", "dump", "send", "upload", "client", "service", "monitor", "helper"];
    name == "crash" || name.contains("crash") && does.iter().any(|d| name.contains(d))
}

/// A program that comes with a game but isn't it.
fn helper(path: &Path) -> bool {
    let name = low(path.file_stem());
    let any = ["unins", "redist", "dxsetup", "dxwebsetup", "dotnet", "prereq", "easyanticheat", "cefprocess", "touchup"];
    let whole = ["setup", "install", "update", "config", "settings", "patcher", "cleanup", "7z", "7za", "ffmpeg"];
    let start = ["setup_", "setup-", "setup "];
    let end = ["setup", "installer", "updater", "config"];
    crash(path)
        || any.iter().any(|w| name.contains(w))
        || whole.contains(&name.as_str())
        || start.iter().any(|w| name.starts_with(w))
        || end.iter().any(|w| name.ends_with(w))
}

/// A folder of games rather than a game's own: a library's, or one in it for PC games.
fn shelf(roots: &[PathBuf], dir: &Path) -> bool {
    let root = |d: &Path| roots.iter().any(|r| r == d);
    let named = || dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| tag::system(ID).is_some_and(|s| s.owns(n)));
    root(dir) || dir.parent().is_some_and(root) && named()
}

/// The folder that's a game's own, if it has one.
fn folder(roots: &[PathBuf], path: &Path) -> Option<PathBuf> {
    if let Some(dir) = whole::of(path) {
        return Some(dir);
    }
    let mut dir = path.parent()?;
    while !shelf(roots, dir) && INNER.contains(&low(dir.file_name()).as_str()) {
        dir = dir.parent()?;
    }
    (!shelf(roots, dir) && dir.parent().is_some()).then(|| dir.to_path_buf())
}

/// Whether a file is a program some device could start, and likely the game itself.
pub fn could(path: &Path) -> bool {
    ["exe", "appimage", "x86_64"].contains(&low(path.extension()).as_str()) && !helper(path)
}

/// Whether a folder it's in is for programs that aren't games.
pub fn aside(path: &Path) -> bool {
    path.iter().any(|n| ASIDE.contains(&low(Some(n)).as_str()))
}

/// What a port's folder is called, without its version and the like.
pub fn plain(raw: &str) -> String {
    let name = tidy(raw).0;
    if key(&name) == key(raw) { raw.to_string() } else { name }
}

/// The folder a program's game is in, for one that's in a folder of its own inside that.
pub fn above(path: &Path) -> &Path {
    let mut dir = path.parent().unwrap_or(path);
    while INNER.contains(&low(dir.file_name()).as_str()) {
        let Some(up) = dir.parent() else { break };
        dir = up;
    }
    dir
}

/// Finds games among the files of a library.
pub struct Seek<'a> {
    roots: &'a [PathBuf],
    emulators: Vec<String>,
}

impl<'a> Seek<'a> {
    pub fn new(data: &Path, roots: &'a [PathBuf]) -> Self {
        Seek { roots, emulators: emu::names(data) }
    }

    fn game(&self, path: &Path) -> bool {
        kind(path).is_some() && !helper(path) && !emu::among(&self.emulators, &low(path.file_name()))
    }

    /// The game that `path` is, or is the folder of. `rom` says whether a file is a game for some other system.
    pub fn at(&self, root: &Path, path: &Path, is_dir: bool, rom: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        let within = path.strip_prefix(root).ok()?;
        if within.iter().any(|n| ASIDE.contains(&low(Some(n)).as_str())) {
            return None;
        }
        // The nearest system its folders are named after.
        let system = within.iter().rev().find_map(|n| tag::SYSTEMS.iter().find(|s| s.owns(&n.to_string_lossy())));
        let system = system.map_or("", |s| s.id);
        // Those have programs of their own, for an emulator to run.
        if matches!(system, "DOS" | "PC98") {
            return None;
        }
        if !is_dir || kind(path).is_some() {
            return (shelf(self.roots, path.parent()?) && self.game(path)).then(|| path.to_path_buf());
        }
        let own = tag::SYSTEMS.iter().any(|s| s.id != ID && s.owns(&path.file_name().unwrap_or_default().to_string_lossy()));
        if own || shelf(self.roots, path) {
            return None;
        }
        let files: Vec<PathBuf> = std::fs::read_dir(path).ok()?.flatten().map(|e| e.path()).collect();
        let games = files.iter().filter(|f| self.game(f));
        let folder: String = low(folder(self.roots, &path.join("x"))?.file_name()).chars().filter(|c| c.is_alphanumeric()).collect();
        let best = games.min_by_key(|f| {
            let name: String = low(f.file_stem()).chars().filter(|c| c.is_alphanumeric()).collect();
            let alike = name.chars().zip(folder.chars()).take_while(|(a, b)| a == b).count();
            // The one named most like its folder, or else the biggest.
            let size = f.metadata().map_or(0, |m| m.len());
            (std::cmp::Reverse(if alike > 2 { alike } else { 0 }), kind(f), std::cmp::Reverse(size), name)
        })?;
        // Games for other systems with a tool beside them. A port can keep the one it was made from.
        let roms = files.iter().filter(|f| rom(f)).count();
        (roms <= if matches!(system, "" | ID) { 2 } else { 0 }).then(|| best.clone())
    }
}

/// What a program says it is.
pub struct Name {
    pub title: String,
    pub edition: Option<String>,
    /// Titles to look for, likeliest first.
    pub tries: Vec<String>,
    /// The system of the game it's a port of, if that's known.
    pub of: Option<String>,
    /// It says it's a port, so it's likelier a console's game than a PC's.
    pub port: bool,
}

/// "MarioKart64Recompiled-v1.2-Windows" as "Mario Kart64 Recompiled" and "Mario Kart64", and whether it's a port.
fn tidy(raw: &str) -> (String, String, bool) {
    let raw = raw.split(['(', '[']).next().unwrap_or(raw).replace(['™', '®', '©'], "");
    let raw = raw.replace("x86_64", "x64").replace("macOS", "mac");
    let raw = raw.trim().trim_end_matches(" - Shortcut");
    let hyphens = !raw.contains(' ');
    let all: Vec<char> = raw.chars().collect();
    let mut spaced = String::new();
    for (i, &c) in all.iter().enumerate() {
        let (was, next) = (i.checked_sub(1).map(|i| all[i]), all.get(i + 1));
        let digits = was.is_some_and(|w| w.is_ascii_digit()) && next.is_some_and(|n| n.is_ascii_digit());
        if c == '_' || (c == '-' && hyphens) || (c == '.' && !digits) {
            spaced.push(' ');
            continue;
        }
        let word = c.is_uppercase() && next.is_some_and(|n| n.is_lowercase());
        if was.is_some_and(|w| c.is_uppercase() && w.is_lowercase() || word && (w.is_ascii_digit() || w.is_uppercase())) {
            spaced.push(' ');
        }
        spaced.push(c);
    }
    const PORT: &[&str] = &["recompiled", "recomp", "recompilation", "port", "ported", "decomp", "decompiled", "pc"];
    const NOISE: &[&str] = &[
        "-", "windows", "win", "win32", "win64", "x64", "x86", "amd64", "arm64", "linux", "mac", "macos", "universal", "release",
        "build", "portable", "launcher", "native", "nightly", "latest", "static", "installer",
    ];
    let version = |w: &str| {
        let n = w.strip_prefix(['v', 'V']).unwrap_or(w);
        let dotted = n.contains('.') || n.len() < w.len();
        let hash = w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit()) && w.contains(|c: char| c.is_ascii_digit())
            && w.contains(|c: char| c.is_alphabetic());
        hash || dotted && n.starts_with(|c: char| c.is_ascii_digit())
    };
    let mut words: Vec<&str> = spaced.split_whitespace().collect();
    let (mut port, mut whole) = (false, None);
    while words.len() > 1 {
        let last = words[words.len() - 1].to_lowercase();
        let ported = PORT.contains(&last.as_str());
        if ported && whole.is_none() {
            whole = Some(words.join(" "));
        }
        if !ported && !version(&last) && !NOISE.contains(&last.as_str()) {
            break;
        }
        port |= ported;
        words.pop();
    }
    let short = words.join(" ");
    (whole.unwrap_or_else(|| short.clone()), short, port)
}

/// The game a port is of, from the user's list and then Deck's, its system, and what that port goes by.
pub fn known(data: &Path, names: &[String]) -> Option<(String, Option<String>, String)> {
    let own = std::fs::read_to_string(data.join("ports.txt")).unwrap_or_default();
    let names: Vec<String> = names.iter().map(|n| key(n)).collect();
    own.lines().chain(include_str!("../assets/ports.txt").lines()).filter(|l| !l.starts_with('#')).find_map(|l| {
        let (from, to) = l.split_once('=')?;
        from.split(',').map(key).find(|n| !n.is_empty() && names.contains(n))?;
        let (title, system) = to.split_once('|').map_or((to, None), |(t, s)| (t, Some(s.trim().to_uppercase())));
        Some((title.trim().to_string(), system, key(from.split(',').next()?)))
    })
}

pub fn name(data: &Path, path: &str) -> Name {
    let at = Path::new(path);
    let folder = folder(&tag::roots(data), at);
    let raws = [folder.as_deref().and_then(Path::file_name), at.file_stem()];
    let raws: Vec<String> = raws.into_iter().flatten().map(|n| n.to_string_lossy().into_owned()).collect();
    let (mut tries, mut port, mut title) = (Vec::new(), false, String::new());
    let mut names = raws.clone();
    for raw in &raws {
        let (whole, short, ported) = tidy(raw);
        port |= ported;
        if title.is_empty() {
            title.clone_from(&short);
        }
        // Many are just called "game" or "launcher".
        let plain = INNER.iter().chain(&["launcher", "main", "start", "play", "run", "client"]).any(|n| short.eq_ignore_ascii_case(n));
        // A port can be listed itself, with little said about it.
        let both = if ported { [short, whole] } else { [whole, short] };
        for t in both.into_iter().filter(|t| !plain && !t.is_empty()) {
            if !tries.contains(&t) {
                tries.push(t);
            }
        }
    }
    names.extend(tries.iter().cloned());
    let tags = raws.iter().find_map(|r| versions::edition(&r[r.find(['(', '['])?..]));
    let recomp = raws.iter().any(|r| r.to_lowercase().contains("recomp"));
    let mut edition = port.then(|| if recomp { "Recompiled" } else { "PC port" }.to_string());
    let mut of = None;
    if let Some((game, system, _)) = known(data, &names) {
        // What it calls itself tells it from the original and from other ports of it.
        edition = tries.iter().max_by_key(|t| t.len()).filter(|t| key(t) != key(&game)).cloned();
        title.clone_from(&game);
        (tries, of) = (vec![game], system);
    }
    if let Some(way) = folder.as_deref().and_then(whole::way) {
        let game = tag::split_name(&way.game).0;
        if of.is_none() {
            (title, tries) = (game, vec![]);
        }
        if !tries.contains(&title) {
            tries.push(title.clone());
        }
        return Name { title, edition: Some(way.edition().into()), tries, of: Some(way.system.into()), port: true };
    }
    let edition = [edition, tags].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    Name { title, edition: Some(edition).filter(|e| !e.is_empty()), tries, of, port }
}

/// What its folder and its program are called, without versions and the like.
fn wholes(data: &Path, path: &str) -> Vec<String> {
    let at = Path::new(path);
    let folder = folder(&tag::roots(data), at);
    bare([folder.as_deref().and_then(Path::file_name), at.file_stem()])
}

fn bare(raws: [Option<&std::ffi::OsStr>; 2]) -> Vec<String> {
    let plain = |n: &String| INNER.iter().chain(&["launcher", "main", "start", "play", "run", "client"]).any(|p| n.eq_ignore_ascii_case(p));
    raws.into_iter().flatten().map(|n| tidy(&n.to_string_lossy()).0).filter(|n| !n.is_empty() && !plain(n)).collect()
}

/// What a program is on every device, whichever version of it that has.
pub fn code(data: &Path, path: &str) -> String {
    code_in(data, &wholes(data, path))
}

/// The same for one that's in a folder with this name.
pub fn code_of(data: &Path, folder: &str, program: &Path) -> String {
    code_in(data, &bare([Some(folder.as_ref()), program.file_stem()]))
}

fn code_in(data: &Path, all: &[String]) -> String {
    known(data, all).map(|k| k.2).or(all.first().map(|n| key(n))).unwrap_or_default()
}

/// Names its saves could be under.
pub fn names(data: &Path, path: &str) -> Vec<String> {
    let stem = Path::new(path).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let all = wholes(data, path);
    let more: Vec<String> = all.iter().map(|n| tidy(n).1).chain([stem]).collect();
    let mut all: Vec<String> = all.iter().chain(&more).map(|n| key(n)).chain([code(data, path)]).filter(|n| n.len() > 2).collect();
    all.sort();
    all.dedup();
    all.retain(|n| !INNER.contains(&n.as_str()));
    all
}

/// Where a game's programs are, to know them by when a launcher starts another.
pub fn home(data: &Path, path: &str) -> Option<PathBuf> {
    let at = Path::new(path);
    if low(at.extension()) == "lnk" {
        let dir = shortcut(at)?.0.parent()?.to_path_buf();
        // Not a folder that every kind of program is in.
        let system = dir.components().count() < 3 || dir.iter().any(|n| low(Some(n)) == "windows");
        return (!system).then_some(dir);
    }
    folder(&tag::roots(data), at).or_else(|| at.is_dir().then(|| at.to_path_buf()))
}

pub fn ready(path: &str) -> Result<Ready> {
    let at = PathBuf::from(path);
    let name = at.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    anyhow::ensure!(at.exists(), "{name} isn't there any more");
    let (program, args) = if low(at.extension()) == "lnk" {
        shortcut(&at).filter(|s| s.0.exists()).with_context(|| format!("{name}'s shortcut doesn't lead to a program"))?
    } else {
        (at, vec![])
    };
    crate::longshot::ready(&program).with_context(|| format!("{name} couldn't be told where its game is"))?;
    let program = emu::inside(program).with_context(|| format!("{name} couldn't be opened"))?;
    Ok(Ready { name, key: String::new(), program, args, save: None })
}

/// The program a Windows shortcut leads to, and what it's started with.
fn shortcut(path: &Path) -> Option<(PathBuf, Vec<String>)> {
    let b = std::fs::read(path).ok()?;
    let two = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize);
    let four = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize);
    let wide = |i: usize, n: usize| -> Option<String> {
        Some(String::from_utf16_lossy(&(0..n).map(|k| two(i + k * 2).map(|c| c as u16)).collect::<Option<Vec<_>>>()?))
    };
    let flags = four(20)?;
    let mut at = 76;
    if flags & 1 > 0 {
        at += 2 + two(at)?;
    }
    if flags & 2 == 0 {
        return None;
    }
    let text = |from: usize| -> Option<String> {
        let rest = b.get(from..)?;
        Some(String::from_utf8_lossy(&rest[..rest.iter().position(|c| *c == 0)?]).into_owned())
    };
    // Somewhere on a network, with no path of its own.
    if four(at + 8)? & 1 == 0 {
        return None;
    }
    let long = |from: usize| wide(from, (0..).find(|k| two(from + k * 2).is_none_or(|c| c == 0))?);
    // The path is in two parts, and in full letters only when it needs them.
    let target = if four(at + 4)? >= 36 {
        long(at + four(at + 28)?)? + &long(at + four(at + 32)?)?
    } else {
        text(at + four(at + 16)?)? + &text(at + four(at + 24)?)?
    };
    at += four(at)?;
    let mut args = String::new();
    for bit in [4, 8, 16, 32] {
        if flags & bit > 0 {
            let n = two(at)?;
            let unicode = flags & 128 > 0;
            if bit == 32 {
                args = if unicode { wide(at + 2, n)? } else { String::from_utf8_lossy(b.get(at + 2..at + 2 + n)?).into_owned() };
            }
            at += 2 + if unicode { n * 2 } else { n };
        }
    }
    let mut out = vec![];
    let mut quoted = false;
    let mut word: Option<String> = None;
    for c in args.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            ' ' if !quoted => out.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    Some((target.into(), out))
}
