//! Finds the emulators on this device and starts games in them. Which there are and how each starts is in
//! `assets/emulators.txt`, which one in the data folder can add to. Deck itself plays what it can. Past that none is
//! favoured: the last used for a system plays it, and any program can be picked.
use crate::saves::At;
use crate::web::fetch;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Deck's own player, in the list like any other.
pub const OWN: &str = "Deck";

#[derive(Default)]
struct Emulator {
    name: String,
    systems: Vec<String>,
    programs: Vec<String>,
    run: Vec<String>,
    /// The core it loads for each system, for one that works that way.
    cores: Vec<(String, String)>,
    site: String,
    /// Where it keeps in-game saves, each for some systems or, with none named, for all.
    saves: Vec<(Vec<String>, String)>,
}

/// A game's emulator, and what to start it with.
pub struct Ready {
    pub name: String,
    /// What `choose` keeps it by.
    pub key: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The game's in-game save, there or not, if it's known where that goes, and whose it is.
    pub save: Option<(At, String)>,
}

/// Something in the list of what could play a game.
#[derive(Clone, PartialEq)]
pub struct Choice {
    pub label: String,
    pub does: Does,
}

#[derive(Clone, PartialEq)]
pub enum Does {
    /// Plays the game's system from now on: the name of a known emulator, or the whole path of another program.
    Play(String),
    /// Opens where to get it.
    Get(String),
}

fn read(text: &str) -> Vec<Emulator> {
    let mut all: Vec<Emulator> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            all.push(Emulator { name: name.trim().into(), ..Default::default() });
        } else if let (Some(e), Some((key, v))) = (all.last_mut(), line.split_once('=')) {
            let v = v.trim();
            let words = || v.split_whitespace().map(str::to_string);
            match key.trim() {
                "systems" => e.systems.extend(words().map(|s| s.to_uppercase())),
                "cores" => {
                    e.cores = words().filter_map(|w| w.split_once(':').map(|(s, c)| (s.to_uppercase(), c.into()))).collect();
                    e.systems.extend(e.cores.iter().map(|c| c.0.clone()));
                }
                // A whole path can have spaces in it.
                "programs" if Path::new(v).is_absolute() => e.programs = vec![v.into()],
                "programs" => e.programs = words().collect(),
                "run" => e.run = words().collect(),
                "saves" => {
                    let (of, at) = v.split_once(": ").unwrap_or(("", v));
                    e.saves.push((of.split_whitespace().map(str::to_uppercase).collect(), at.trim().into()));
                }
                "site" => e.site = v.into(),
                _ => {}
            }
        }
    }
    all
}

/// Every emulator Deck knows, the user's own first and then those made for the fewest systems.
fn catalog(data: &Path) -> Vec<Emulator> {
    let mut all = read(&std::fs::read_to_string(data.join("emulators.txt")).unwrap_or_default());
    let mut rest = read(include_str!("../assets/emulators.txt"));
    rest.sort_by_key(|e| e.systems.len());
    let set: Vec<String> = all.iter().filter(|e| e.name == OWN).flat_map(|e| &e.cores).map(|c| c.0.clone()).collect();
    for e in rest {
        match all.iter_mut().find(|a| a.name.eq_ignore_ascii_case(&e.name)) {
            Some(own) => {
                if own.cores.is_empty() {
                    own.cores = e.cores;
                }
                if own.saves.is_empty() {
                    own.saves = e.saves;
                }
            }
            None => all.push(e),
        }
    }
    // Deck plays a system on the core the player's server does, as a place kept on one doesn't open on another.
    if let Some(own) = all.iter_mut().find(|e| e.name == OWN) {
        for (system, core) in crate::setup::cores(data) {
            if set.contains(&system) {
                continue;
            }
            if !own.systems.contains(&system) {
                own.systems.push(system.clone());
            }
            own.cores.retain(|c| c.0 != system);
            own.cores.push((system, core));
        }
    }
    all
}

/// Those that play `system`, starting with the one in use and then Deck itself.
fn suited<'a>(all: &'a [Emulator], system: &str, used: Option<&str>) -> Vec<&'a Emulator> {
    let mut suits: Vec<&Emulator> = all.iter().filter(|e| e.systems.iter().any(|s| s == system)).collect();
    suits.sort_by_key(|e| (used != Some(&e.name), e.name != OWN));
    suits
}

/// What last played a system.
fn used(db: &Connection, system: &str) -> Option<String> {
    let mut q = db.prepare_cached("SELECT value FROM kept WHERE name='emu:'||?").ok()?;
    q.query_row([system], |r| r.get(0)).optional().ok().flatten()
}

pub fn choose(db: &Connection, system: &str, key: &str) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO kept VALUES('emu:'||?,?)", [system, key])?;
    Ok(())
}

/// Where an emulator was the last time it was looked for, which is kept as nowhere if it wasn't found, as going through every place takes seconds.
fn known(db: &Connection, e: &Emulator) -> Option<PathBuf> {
    // The user's own word for where it is comes first.
    if e.programs.iter().any(|p| Path::new(p).is_absolute()) {
        return None;
    }
    crate::cloud::kept(db, &format!("prog:{}", e.name)).map(PathBuf::from).filter(|p| p.exists())
}

fn remember(db: &Connection, e: &Emulator, program: &Path) -> Result<()> {
    if e.name == OWN || e.programs.iter().any(|p| Path::new(p).is_absolute()) {
        return Ok(());
    }
    let Some(program) = program.to_str() else { return Ok(()) };
    db.execute("INSERT OR REPLACE INTO kept VALUES('prog:'||?,?)", [&*e.name, program])?;
    Ok(())
}

/// Looks again for the emulators whose places are remembered, as one may have been moved or have a newer version by now.
pub fn look_again(data: &Path, db: &Connection) -> Result<()> {
    let all = catalog(data);
    let some: Vec<&Emulator> = all.iter().filter(|e| crate::cloud::kept(db, &format!("prog:{}", e.name)).is_some()).collect();
    if some.is_empty() {
        return Ok(());
    }
    let here = programs(&some);
    for e in some {
        match pick(e, &here) {
            Some(p) => remember(db, e, &p)?,
            None => remember(db, e, Path::new(""))?,
        }
    }
    Ok(())
}

/// The first of these that's here and opens the game. Nothing is looked for if it's Deck, or the one in use and its place
/// is known.
fn first<'a, 'h>(db: &Connection, suits: &[&'a Emulator], used: Option<&str>, rom: &str, here: &dyn Fn() -> &'h [Found]) -> Option<(&'a Emulator, PathBuf)> {
    suits.iter().filter(|e| opens(e, rom)).find_map(|e| {
        let near = if e.name == OWN { pick(e, &[]) } else { known(db, e).filter(|_| used == Some(&e.name)) };
        Some((*e, near.or_else(|| pick(e, here()))?))
    })
}

/// The emulator that plays this game and how, or what else could when none here is known to.
pub fn ready(data: &Path, db: &Connection, system: &str, rom: &str) -> Result<Result<Ready, Vec<Choice>>> {
    let used = used(db, system);
    if let Some(program) = used.as_deref().map(PathBuf::from).filter(|p| p.is_absolute() && p.exists()) {
        let (name, key) = (called(&program), program.to_string_lossy().into_owned());
        let program = inside(program).with_context(|| format!("{name} couldn't be opened"))?;
        return Ok(Ok(Ready { name, key, program, args: vec![rom.into()], save: None }));
    }
    let all = catalog(data);
    let suits = suited(&all, system, used.as_deref());
    let here = LazyCell::new(|| programs(&suits));
    let Some((e, program)) = first(db, &suits, used.as_deref(), rom, &|| &here[..]) else {
        return Ok(Err(choices(data, db, system)));
    };
    remember(db, e, &program)?;
    let at = Path::new(rom);
    let save = save(e, &all, data, &program, system, at);
    let mut core_at = String::new();
    if e.run.iter().any(|a| a == "{core}") {
        let usual = core_for(e, &all, data, system, at).with_context(|| format!("{} has no core for this system", e.name))?;
        let known = if let Some(At::Own(p, _)) = &save { crate::saves::core(p, &usual) } else { &usual };
        core_at = core(&cores(e, &program, data)?, known, e.name == OWN)?.to_string_lossy().into_owned();
    }
    let fill = |a: &String| match a.as_str() {
        "{core}" => core_at.clone(),
        "{folder}" => at.parent().unwrap_or(at).to_string_lossy().into_owned(),
        "{system}" => system.into(),
        "{bios}" => bios(data, db, &suits, &|| &here[..]).to_string_lossy().into_owned(),
        "{name}" => at.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        _ => a.replace("{rom}", rom),
    };
    if let Some(At::Own(to, _)) = save.as_ref().filter(|s| !s.path().exists()) {
        // Goes on from where another emulator left off.
        let others = suits.iter().filter(|o| o.name != OWN);
        let theirs = others.filter_map(|o| self::save(o, &all, data, &pick(o, &here)?, system, at)).filter_map(|s| match s {
            At::File(p) => Some(p).filter(|p| p.exists()),
            _ => None,
        });
        if let Some(from) = theirs.max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok()) {
            std::fs::copy(from, to)?;
        }
    }
    if system == "SWITCH" {
        crate::switch::ready(&e.name, &program, at, &crate::tag::roots(data));
    }
    let save = save.map(|s| (s, e.name.clone()));
    Ok(Ok(Ready { name: e.name.clone(), key: e.name.clone(), args: e.run.iter().map(fill).collect(), program, save }))
}

fn opens(e: &Emulator, rom: &str) -> bool {
    e.name != OWN || !rom.to_lowercase().ends_with(".7z")
}

/// Where the consoles' own software is: Deck's folder for it, or RetroArch's until something is put there.
fn bios<'h>(data: &Path, db: &Connection, suits: &[&Emulator], here: &dyn Fn() -> &'h [Found]) -> PathBuf {
    let own = data.join("bios");
    let _ = std::fs::create_dir_all(&own);
    if std::fs::read_dir(&own).is_ok_and(|mut d| d.next().is_some()) {
        return own;
    }
    let theirs = suits.iter().find(|e| e.name == "RetroArch").and_then(|e| {
        let gone = || crate::cloud::kept(db, "prog:RetroArch").is_some_and(|p| p.is_empty());
        let program = known(db, e).or_else(|| if gone() { None } else { pick(e, here()) });
        let _ = remember(db, e, program.as_deref().unwrap_or(Path::new("")));
        retroarch(&program?).ok()
    });
    let theirs = theirs.map(|(home, settings)| {
        setting(&settings, "system_directory").filter(|s| *s != "default").map_or_else(|| home.join("system"), |s| placed(&home, s))
    });
    theirs.filter(|p| p.is_dir()).unwrap_or(own)
}

fn core_for(e: &Emulator, all: &[Emulator], data: &Path, system: &str, rom: &Path) -> Option<String> {
    let theirs = if e.name == OWN { crate::setup::core(data, system, rom) } else { None };
    let mut known = e.cores.iter().chain(all.iter().flat_map(|a| &a.cores));
    theirs.or_else(|| Some(known.find(|c| c.0 == system)?.1.clone()))
}

/// Where the emulators in use keep the saves of these games, each a system and a path.
pub fn saves(data: &Path, db: &Connection, games: &[(String, String)]) -> Vec<Option<(At, String)>> {
    let all = catalog(data);
    let mut plays = HashMap::new();
    let mut one = |(system, rom): &(String, String)| {
        let found = plays.entry((system.clone(), rom.to_lowercase().ends_with(".7z"))).or_insert_with(|| {
            let used = used(db, system).filter(|u| !Path::new(u).is_absolute());
            let suits = suited(&all, system, used.as_deref());
            let here = LazyCell::new(|| programs(&suits));
            first(db, &suits, used.as_deref(), rom, &|| &here[..])
        });
        let (e, program) = found.as_ref()?;
        Some((save(e, &all, data, program, system, Path::new(rom))?, e.name.clone()))
    };
    games.iter().map(&mut one).collect()
}

/// The emulator in use for a system.
pub fn program(data: &Path, db: &Connection, system: &str) -> Option<PathBuf> {
    let used = used(db, system);
    if let Some(p) = used.as_deref().map(PathBuf::from).filter(|p| p.is_absolute()) {
        return Some(p);
    }
    let all = catalog(data);
    let suits = suited(&all, system, used.as_deref());
    let here = programs(&suits);
    suits.iter().filter(|e| e.name != OWN).find_map(|e| pick(e, &here))
}

/// Where the emulator in use for a system is.
pub fn folder(data: &Path, db: &Connection, system: &str) -> Option<PathBuf> {
    program(data, db, system)?.parent().map(Into::into)
}

/// Where an emulator keeps a game's save: the newest there is, or else the first place that could take one.
fn save(e: &Emulator, all: &[Emulator], data: &Path, program: &Path, system: &str, rom: &Path) -> Option<At> {
    let text = |p: Option<PathBuf>| p.unwrap_or_default().to_string_lossy().into_owned();
    let mut any = Vec::new();
    for (_, at) in e.saves.iter().filter(|s| s.0.is_empty() || s.0.iter().any(|s| s == system)) {
        let mut at = at.clone();
        if at.contains("{cores}") {
            let Some(dir) = core_saves(program, &core_for(e, all, data, system, rom)?, rom) else { continue };
            at = at.replace("{cores}", &text(Some(dir)));
        }
        if at.contains("{data}") {
            at = at.replace("{data}", &data.to_string_lossy()).replace("{system}", system);
            let _ = std::fs::create_dir_all(Path::new(&at).parent()?);
        }
        if at.contains("{melonds}") {
            at = at.replace("{melonds}", &text(melonds_saves(program).or(rom.parent().map(Into::into))));
        }
        at = at.replace("{folder}", &text(rom.parent().map(Into::into)));
        at = at.replace("{program}", &text(program.parent().map(Into::into)));
        at = at.replace("{documents}", &text(dirs::document_dir())).replace("{config}", &text(dirs::data_dir()));
        at = at.replace("{local}", &text(dirs::data_local_dir()));
        let shared = at.ends_with('/');
        any.push((shared, PathBuf::from(at.replace("{home}", &text(dirs::home_dir())).replace("{name}", &rom.file_stem()?.to_string_lossy()))));
    }
    // One folder for every game of a system.
    if any.iter().any(|a| a.0) {
        let dir = any.iter().find(|a| a.1.is_dir()).or(any.iter().find(|a| a.1.parent().is_some_and(Path::is_dir)))?;
        return Some(At::Folder(dir.1.components().collect(), None));
    }
    let any: Vec<PathBuf> = any.into_iter().map(|a| a.1).collect();
    let time = |p: &PathBuf| p.metadata().ok()?.modified().ok();
    let newest = any.iter().filter(|p| time(p).is_some()).max_by_key(|p| time(p)).cloned();
    let made = |p: &PathBuf| e.saves.iter().any(|s| s.1.contains("{cores}")) || p.parent().is_some_and(Path::is_dir);
    let at = newest.or_else(|| any.into_iter().find(made))?;
    Some(match core_for(e, all, data, system, rom).filter(|_| e.name == OWN) {
        Some(core) => At::Own(at, core),
        None => At::File(at),
    })
}

/// The folder melonDS is set to keep saves in, unless that's each game's own.
fn melonds_saves(program: &Path) -> Option<PathBuf> {
    let beside = program.parent()?;
    let mut homes = vec![beside.to_path_buf()];
    homes.extend(dirs::config_dir().map(|d| d.join("melonDS")));
    homes.extend(dirs::preference_dir().map(|d| d.join("melonDS")));
    // Newer ones have a .toml, and leave the .ini they took over from behind.
    let settings = homes.iter().flat_map(|h| ["melonDS.toml", "melonDS.ini"].map(|n| h.join(n))).find_map(|p| std::fs::read_to_string(p).ok())?;
    let dir = setting(&settings, "SaveFilePath")?.trim_matches('\'').replace("\\\\", "\\");
    Some(beside.join(dir))
}

/// The folder RetroArch has a core keep saves in, which by default is named after the core.
fn core_saves(program: &Path, core: &str, rom: &Path) -> Option<PathBuf> {
    const NAMES: [(&str, &str); 15] = [
        ("snes9x", "Snes9x"),
        ("mgba", "mGBA"),
        ("gambatte", "Gambatte"),
        ("fceumm", "FCEUmm"),
        ("genesis_plus_gx", "Genesis Plus GX"),
        ("picodrive", "PicoDrive"),
        ("pcsx_rearmed", "PCSX-ReARMed"),
        ("melondsds", "melonDS DS"),
        ("mupen64plus_next", "Mupen64Plus-Next"),
        ("mednafen_pce_fast", "Beetle PCE Fast"),
        ("mednafen_supergrafx", "Beetle SuperGrafx"),
        ("mednafen_vb", "Beetle VB"),
        ("mednafen_wswan", "Beetle WonderSwan"),
        ("mednafen_ngp", "Beetle NeoPop"),
        ("mednafen_lynx", "Beetle Lynx"),
    ];
    let (home, settings) = retroarch(program).ok()?;
    let on = |k: &str, usual: bool| setting(&settings, k).map_or(usual, |v| v == "true");
    let beside = rom.parent()?.to_path_buf();
    let mut dir = match setting(&settings, "savefile_directory").filter(|s| *s != "default") {
        _ if on("savefiles_in_content_dir", false) => beside.clone(),
        Some(s) => placed(&home, s),
        None if cfg!(target_os = "macos") => dirs::document_dir()?.join("RetroArch").join("saves"),
        None => home.join("saves"),
    };
    if on("sort_savefiles_by_content_enable", false) {
        dir.push(beside.file_name()?);
    }
    if on("sort_savefiles_enable", true) {
        dir.push(NAMES.iter().find(|n| n.0 == core)?.1);
    }
    Some(dir)
}

/// RetroArch's own folder, and its settings.
fn retroarch(program: &Path) -> Result<(PathBuf, String)> {
    let home = match std::env::consts::OS {
        "windows" => program.parent().context("RetroArch isn't in a folder")?.to_path_buf(),
        "macos" => dirs::data_dir().unwrap_or_default().join("RetroArch"),
        _ => dirs::config_dir().unwrap_or_default().join("retroarch"),
    };
    let settings = [home.join("retroarch.cfg"), home.join("config").join("retroarch.cfg")];
    let settings = settings.iter().find_map(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    Ok((home, settings))
}

fn setting<'a>(settings: &'a str, name: &str) -> Option<&'a str> {
    let mut all = settings.lines().filter_map(|l| l.split_once('='));
    let v = all.find(|l| l.0.trim() == name)?.1.trim().trim_matches('"');
    Some(v).filter(|v| !v.is_empty())
}

/// A folder as RetroArch writes it, where : is its own.
fn placed(home: &Path, dir: &str) -> PathBuf {
    match dir {
        s if s.starts_with(':') => home.join(s[1..].trim_start_matches(['\\', '/'])),
        s if s.starts_with("~/") => dirs::home_dir().unwrap_or_default().join(&s[2..]),
        s => s.into(),
    }
}

/// The systems Deck plays by itself.
pub fn own_systems() -> Vec<String> {
    read(include_str!("../assets/emulators.txt")).into_iter().find(|e| e.name == OWN).map(|e| e.systems).unwrap_or_default()
}

/// Everything that could play a system: the emulators here that are known to, any other program among the user's
/// emulators, and where to get one when there's little to pick from.
pub fn choices(data: &Path, db: &Connection, system: &str) -> Vec<Choice> {
    let used = used(db, system);
    let all = catalog(data);
    let every: Vec<&Emulator> = all.iter().collect();
    let here = programs(&every);
    let play = |name: String, key: String| {
        let label = if used.as_ref() == Some(&key) { format!("{name} · in use") } else { name };
        Choice { label, does: Does::Play(key) }
    };
    let (have, lack): (Vec<_>, Vec<_>) = suited(&all, system, used.as_deref()).into_iter().partition(|e| pick(e, &here).is_some());
    let mut out: Vec<Choice> = have.iter().map(|e| play(e.name.clone(), e.name.clone())).collect();
    out.extend(strangers(&here).iter().map(|p| play(called(p), p.to_string_lossy().into_owned())));
    if have.len() < 2 {
        let lack = lack.iter().filter(|e| !e.site.is_empty());
        out.extend(lack.map(|e| Choice { label: format!("Get {}", e.name), does: Does::Get(e.site.clone()) }));
    }
    out
}

/// What to call a program that isn't known. On Windows its folder says more than the file does.
fn called(program: &Path) -> String {
    let folder = program.parent().filter(|p| cfg!(windows) && !own().iter().any(|o| o == p)).and_then(Path::file_name);
    folder.or(program.file_stem()).unwrap_or_default().to_string_lossy().into_owned()
}

/// What the programs of every known emulator are called.
pub fn names(data: &Path) -> Vec<String> {
    catalog(data).iter().flat_map(|e| &e.programs).map(|p| p.to_lowercase()).collect()
}

pub fn among(names: &[String], file: &str) -> bool {
    names.iter().any(|n| fits(n, file))
}

/// Whether `name` fits a pattern where * stands for anything.
pub fn fits(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((a, b)) => name.strip_prefix(a).is_some_and(|rest| (0..=rest.len()).any(|i| rest.is_char_boundary(i) && fits(b, &rest[i..]))),
    }
}

/// Where emulators get unpacked, and little else.
fn own() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut own = vec![home.join("Emulators"), home.join("Emulation")];
    if cfg!(windows) {
        own.extend(std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("EmuDeck").join("Emulators")));
        own.extend(["C:\\", "D:\\", "E:\\"].iter().flat_map(|d| ["Emulators", "Emulation"].map(|n| Path::new(d).join(n))));
    }
    own
}

/// Where programs of every kind get installed or unpacked.
fn shared() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut any = Vec::new();
    if cfg!(windows) {
        any.push(home.join("scoop").join("apps"));
        any.extend(["C:\\", "D:\\", "E:\\"].map(PathBuf::from));
        any.extend(["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA", "APPDATA"].iter().filter_map(|k| env(k)));
        any.extend(env("LOCALAPPDATA").map(|p| p.join("Programs")));
        any.extend(["Downloads", "Desktop"].map(|n| home.join(n)));
    } else {
        any.extend([PathBuf::from("/Applications"), home.join("Applications")]);
        any.extend(["/var/lib/flatpak/exports/bin".into(), home.join(".local/share/flatpak/exports/bin")]);
    }
    any.extend(crate::steam::commons());
    // Not where programming tools go, like .cargo, as some share an emulator's name.
    let tools = |p: &PathBuf| {
        let hidden = |n: &str| n.starts_with('.') && n.len() > 2 && ![".local", ".nix-profile"].contains(&n);
        p.iter().any(|n| hidden(&n.to_string_lossy()))
    };
    any.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths).filter(|p| !tools(p)));
    any
}

/// Folders beside emulators that hold none, and can be huge.
const BESIDE: [&str; 6] = ["roms", "bios", "saves", "storage", "textures", "tools"];

/// A program with one of the names looked for.
struct Found {
    /// Which place it's in and how deep: the nearest is the likeliest.
    near: (usize, u32),
    name: String,
    path: PathBuf,
}

#[derive(Default)]
struct Look {
    names: Vec<String>,
    hints: Vec<String>,
    found: Vec<Found>,
}

/// Goes through every place once, looking for any of these emulators.
fn programs(all: &[&Emulator]) -> Vec<Found> {
    let mut look = Look::default();
    for p in all.iter().flat_map(|e| &e.programs) {
        // Some names are for other systems.
        let kind = Path::new(p).extension().and_then(|e| e.to_str()).unwrap_or("");
        if Path::new(p).is_absolute() || (kind == "exe") != cfg!(windows) || kind == "app" && cfg!(not(target_os = "macos")) {
            continue;
        }
        let low = p.to_lowercase();
        let hint: String = low.chars().take_while(|c| c.is_alphanumeric()).collect();
        look.hints.push(hint.trim_end_matches("windows64").trim_end_matches("windows").to_string());
        look.names.push(low);
    }
    let own = own();
    own.iter().enumerate().for_each(|(i, p)| look.seek(p, true, (i, 0), 3));
    let mut met = HashSet::new();
    for (i, p) in shared().iter().enumerate().filter(|(_, p)| met.insert(p.to_path_buf())) {
        look.seek(p, false, (own.len() + i, 0), 2);
    }
    look.found
}

impl Look {
    /// Looks in `dir` and in the folders in it: only those named like an emulator, unless `all`.
    fn seek(&mut self, dir: &Path, all: bool, near: (usize, u32), deep: u32) {
        let Ok(dir) = std::fs::read_dir(dir) else { return };
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let app = name.ends_with(".app");
            if self.names.iter().any(|n| fits(n, &name)) && (app || e.path().is_file()) {
                self.found.push(Found { near, name, path: e.path() });
            } else if deep > 0 && !app && !BESIDE.contains(&name.as_str()) {
                // A short name turns up inside too many others.
                let like = |h: &String| if h.len() < 5 { name.starts_with(h.as_str()) } else { name.contains(h.as_str()) };
                let named = !all && self.hints.iter().any(like);
                if (all || named) && e.path().is_dir() {
                    self.seek(&e.path(), true, (near.0, near.1 + 1), deep - 1);
                }
            }
        }
    }
}

/// Where an emulator is, if it was found.
fn pick(e: &Emulator, here: &[Found]) -> Option<PathBuf> {
    if e.name == OWN {
        return crate::update::exe().ok().map(Into::into);
    }
    let one = |p: &String| {
        if Path::new(p).is_absolute() {
            return Some(PathBuf::from(p)).filter(|p| p.exists());
        }
        let low = p.to_lowercase();
        let fit = here.iter().filter(|f| fits(&low, &f.name));
        // The newest, when the version is in the name.
        Some(fit.min_by(|a, b| a.near.cmp(&b.near).then_with(|| b.path.cmp(&a.path)))?.path.clone())
    };
    e.programs.iter().find_map(one).and_then(inside)
}

/// Programs among the user's emulators that aren't a known one.
fn strangers(here: &[Found]) -> Vec<PathBuf> {
    let kind = match std::env::consts::OS {
        "windows" => "exe",
        "macos" => "app",
        _ => "appimage",
    };
    let program = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(kind));
    let mut out = Vec::new();
    for e in own().iter().filter_map(|p| std::fs::read_dir(p).ok()).flatten().flatten() {
        let (path, name) = (e.path(), e.file_name().to_string_lossy().to_lowercase());
        if BESIDE.contains(&name.as_str()) || here.iter().any(|f| f.path.starts_with(&path)) {
            continue;
        }
        if program(&path) {
            out.push(path);
        } else if path.is_dir() {
            // The one named most like its folder, or else the biggest, which a setup or crash helper isn't.
            let all = walkdir::WalkDir::new(&path).max_depth(2).into_iter().flatten().filter(|f| program(f.path()));
            let best = all.max_by_key(|f| {
                let file = f.file_name().to_string_lossy().to_lowercase();
                let alike = file.chars().zip(name.chars()).take_while(|(a, b)| a == b).count();
                (if alike > 2 { alike } else { 0 }, f.metadata().map_or(0, |m| m.len()))
            });
            out.extend(best.map(|f| f.into_path()));
        }
    }
    out.sort();
    out
}

/// The program inside a Mac app.
pub fn inside(path: PathBuf) -> Option<PathBuf> {
    if path.extension().is_none_or(|e| e != "app") {
        return Some(path);
    }
    let stem = path.file_stem()?.to_string_lossy().to_lowercase();
    let mut all: Vec<PathBuf> = std::fs::read_dir(path.join("Contents/MacOS")).ok()?.flatten().map(|e| e.path()).collect();
    // The one named most like the app, which can have its version in its name.
    all.sort_by_key(|p| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        (!stem.starts_with(&name), name)
    });
    all.into_iter().next()
}

/// The folder an emulator loads cores from.
fn cores(e: &Emulator, program: &Path, data: &Path) -> Result<PathBuf> {
    if e.name == OWN {
        return Ok(data.join("play").join("cores"));
    }
    let (home, settings) = retroarch(program)?;
    let set = setting(&settings, "libretro_directory").filter(|s| *s != "default");
    Ok(set.map_or_else(|| home.join("cores"), |s| placed(&home, s)))
}

/// The ones Deck builds itself, from its `cores` folder.
const CHANGED: [&str; 3] = ["bluemsx", "gw", "parallel_n64"];

const RELEASE: &str = "https://github.com/czearing/deck/releases/download/cores";

/// The hash of the build Deck plays on here, the same version as in Novel's player.
fn pin(name: &str) -> Option<&'static str> {
    let column = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", _) => 1,
        ("macos", "aarch64") => 2,
        _ => return None,
    };
    let lines = include_str!("../cores/pinned.txt").lines().map(|l| l.split(' ').collect::<Vec<_>>());
    lines.into_iter().find(|l| l[0] == name)?.get(column).copied()
}

/// The hash of a core, which is kept beside it as they're large.
fn hash(path: &Path) -> Result<String> {
    let of = path.metadata()?;
    let stamp = format!("{} {}", of.len(), of.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_nanos());
    let beside = path.with_extension("sum");
    let known = std::fs::read_to_string(&beside).unwrap_or_default();
    if let Some((_, sum)) = known.split_once('\n').filter(|k| k.0 == stamp) {
        return Ok(sum.into());
    }
    let sum = sha256(&std::fs::read(path)?);
    let _ = std::fs::write(beside, format!("{stamp}\n{sum}"));
    Ok(sum)
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Gets the cores already here in the version they should be, so no game has to wait for one.
pub fn renew(data: &Path) {
    let dir = data.join("play").join("cores");
    for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if let Some(name) = name.strip_suffix(std::env::consts::DLL_SUFFIX).and_then(|n| n.strip_suffix("_libretro")) {
            if let Err(e) = core(&dir, name, true) {
                eprintln!("{name}: {e:#}");
            }
        }
    }
}

/// A core, downloaded if it isn't there yet. Deck's own are the version Novel's player has, and the rest stay as they are.
fn core(dir: &Path, name: &str, own: bool) -> Result<PathBuf> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (os, ext) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", _) => ("windows/x86_64", "dll"),
        ("macos", "aarch64") => ("apple/osx/arm64", "dylib"),
        ("macos", _) => ("apple/osx/x86_64", "dylib"),
        _ => ("linux/x86_64", "so"),
    };
    let file = format!("{name}_libretro.{ext}");
    let path = dir.join(&file);
    let there = path.exists();
    if let Some(want) = pin(name).filter(|_| own) {
        if there && hash(&path).is_ok_and(|h| h == want) {
            return Ok(path);
        }
        match get(&format!("{RELEASE}/{file}-{}.zip", &want[..12]), dir, &file, Some(want)) {
            Ok(()) => return Ok(path),
            Err(e) => eprintln!("{file}: {e:#}"),
        }
    }
    if !there {
        get(&format!("https://buildbot.libretro.com/nightly/{os}/latest/{file}.zip"), dir, &file, None)?;
    }
    Ok(path)
}

/// Downloads a core and what comes with it.
fn get(from: &str, dir: &Path, file: &str, want: Option<&str>) -> Result<()> {
    let zip = fetch(from).context("Couldn't download what plays this system. Check your connection.")?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip))?;
    let mut core = Vec::new();
    zip.by_name(file)?.read_to_end(&mut core)?;
    anyhow::ensure!(want.is_none_or(|w| sha256(&core) == w), "The download of what plays this system is damaged");
    std::fs::create_dir_all(dir)?;
    // The console's own software can come with it, in a folder with its name.
    let beside: Vec<String> = zip.file_names().filter(|n| *n != file && !n.ends_with('/')).map(Into::into).collect();
    for name in beside {
        let mut f = zip.by_name(&name)?;
        let to = dir.join(f.enclosed_name().context("A download came with a file that can't be saved")?);
        std::fs::create_dir_all(to.parent().unwrap_or(dir))?;
        std::io::copy(&mut f, &mut std::fs::File::create(to)?)?;
    }
    let path = dir.join(file);
    let part = path.with_extension("part");
    std::fs::write(&part, &core)
        .and_then(|_| std::fs::rename(&part, &path))
        .context("Couldn't save what plays this system. Check there's space for it.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_place_is_used_until_the_emulator_is_gone() {
        let dir = std::env::temp_dir().join(format!("deck-known-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = crate::db::open(&dir).unwrap();
        let program = dir.join("some.exe");
        std::fs::write(&program, "").unwrap();
        let e = Emulator { name: "Some".into(), programs: vec!["some.exe".into()], ..Default::default() };
        let looked = std::cell::Cell::new(0);
        let here = || {
            looked.set(looked.get() + 1);
            &[][..]
        };
        let at = |used| first(&db, &[&e], used, "game.nds", &here).map(|f| f.1);
        assert_eq!((at(Some("Some")), looked.get()), (None, 1));
        remember(&db, &e, &program).unwrap();
        assert_eq!((at(Some("Some")), looked.get()), (Some(program.clone()), 1));
        // Only the one in use skips the search.
        assert_eq!((at(None), looked.get()), (None, 2));
        std::fs::remove_file(&program).unwrap();
        assert_eq!((at(Some("Some")), looked.get()), (None, 3));
        // The user's own word for where it is wins.
        std::fs::write(&program, "").unwrap();
        let set = Emulator { name: "Some".into(), programs: vec![dir.join("other.exe").to_string_lossy().into()], ..Default::default() };
        assert_eq!(known(&db, &set), None);
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn melonds_saves_are_where_it_is_set_to_keep_them() {
        let dir = std::env::temp_dir().join(format!("deck-melonds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("melonDS.exe");
        let set = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        set("melonDS.ini", "BIOS9Path=\nSaveFilePath=\nSavestatePath=x\n");
        assert_eq!(melonds_saves(&program), None);
        set("melonDS.ini", "SaveFilePath=C:/Some Folder/Saves\nSavestatePath=x\n");
        assert_eq!(melonds_saves(&program), Some(dir.join("C:/Some Folder/Saves")));
        set("melonDS.toml", "[Instance0]\nSaveFilePath = \"C:\\\\Some\\\\Saves\"\n");
        assert_eq!(melonds_saves(&program), Some(dir.join("C:\\Some\\Saves")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_system_is_played_on_the_core_the_server_has_unless_the_user_chose_one() {
        let dir = std::env::temp_dir().join(format!("deck-cores-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("play")).unwrap();
        let server = r#"{"systems":{"SNES":{"core":"theirs"},"NEW":{"core":"fresh"}}}"#;
        std::fs::write(dir.join("play").join("systems.json"), server).unwrap();
        let on = |system: &str| -> Vec<String> {
            let all = catalog(&dir);
            let own = all.iter().find(|e| e.name == OWN).unwrap();
            own.cores.iter().filter(|c| c.0 == system).map(|c| c.1.clone()).collect()
        };
        assert_eq!((on("SNES"), on("NEW")), (vec!["theirs".to_string()], vec!["fresh".to_string()]));
        std::fs::write(dir.join("emulators.txt"), format!("[{OWN}]\ncores = SNES:mine\n")).unwrap();
        assert_eq!(on("SNES")[0], "mine");
        assert!(!on("SNES").contains(&"theirs".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
