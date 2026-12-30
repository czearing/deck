//! `deck add`: puts a game on the player's server. It tells by itself what's in a folder: the game's own files with its
//! updates and DLC, recompilations of it, or a PC game. The server takes them from admins only.
use crate::cloud::{self, keep, Done, Pick};
use crate::guide::key;
use crate::delta::{self, Old, Summed, Take};
use crate::server::{self, Fail, Offer, Server};
use crate::switch::{number, FILES as SWITCH};
use crate::{db, emu, longshot, pc, saves, switch, tag, whole};
use serde_json::json;
use anyhow::{bail, ensure, Context, Result};
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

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

#[derive(Clone)]
struct Item {
    /// Where it goes in the game's folder.
    path: String,
    /// Where it is, or nothing for one that's on the server already.
    from: Option<PathBuf>,
    size: u64,
    time: u64,
}

enum Kind {
    Original,
    Recomp(String),
    /// A PC game, which is a folder by itself.
    Pc,
}

/// One folder for the server.
struct Part {
    kind: Kind,
    files: Vec<Item>,
    /// The files that could start it, and the one that does.
    able: Vec<String>,
    run: String,
    saves: Option<String>,
    on: bool,
}

struct Game {
    title: String,
    system: &'static str,
    parts: Vec<Part>,
    /// What isn't sent.
    out: Vec<String>,
}

/// What sending a part comes down to.
struct Load {
    shelf: String,
    folder: String,
    files: Vec<Item>,
    run: String,
    /// The one there now.
    old: Option<String>,
    fresh: usize,
    /// How many look the same as there, which is only sure once they're read.
    same: usize,
}

fn add(data: &Path, args: &[String]) -> Result<()> {
    let typed = if args.is_empty() { ask("Drag a game's folder or file here, then press Enter: ")? } else { args.join(" ") };
    let at = clean(&typed);
    let at = std::path::absolute(&at)?.components().collect::<PathBuf>();
    let real = at.canonicalize().with_context(|| format!("There's nothing at {}", at.display()))?;
    let within = |p: PathBuf| p.canonicalize().is_ok_and(|p| p.starts_with(&real));
    ensure!(!dirs::home_dir().is_some_and(within) && !tag::roots(data).into_iter().any(within), "Pick one game's folder, not all of them");
    let server = server::get(data).context("Sign in first: open Deck and choose Settings → Server")?;

    say!("Looking at what's in there…\n");
    let (files, links) = walk(&at)?;
    let there = offers(&server)?;
    let mut game = sort(data, &at, files)?;
    if links > 0 {
        game.out.push(format!("{links} links"));
    }
    game.title = settle(&there, &game, &game.title);
    let (loads, own) = loop {
        let loads = game.parts.iter().map(|p| load(&server, &there, &game, p)).collect::<Result<Vec<_>>>()?;
        let own: Vec<_> = game.parts.iter().zip(&loads).map(|(p, l)| if p.on { save(data, &there, &game, p, l) } else { None }).collect();
        show(&server, &game, &loads, &own);
        let said = ask("\nPress Enter to send it, or type a number to change it: ")?;
        match said.as_str() {
            "" if game.parts.iter().any(|p| p.on) => break (loads, own),
            "" => say!("\nThere's nothing to send.\n"),
            "1" => {
                let name = ask("The game's name: ")?;
                if !name.is_empty() {
                    game.title = settle(&there, &game, &name);
                }
            }
            "2" if !matches!(game.parts[0].kind, Kind::Pc) => game.system = console()?,
            n => match n.parse::<usize>().ok().and_then(|n| game.parts.get_mut(n.checked_sub(3)?)) {
                Some(p) => change(p)?,
                None => say!("\nThere's no {n}.\n"),
            },
        }
    };

    let db = db::open(data)?;
    for (part, load) in game.parts.iter().zip(&loads).filter(|p| p.0.on) {
        let there = load.old.is_some() && load.fresh + load.same == 0;
        let sent = if there { load.old.clone().map(|id| (id, None)) } else { send(&server, load, part.saves.as_deref())? };
        // This device knows its own copy as that one.
        let own = part.files.iter().find(|f| f.path == part.run).and_then(|f| f.from.as_ref());
        if let Some((own, (id, version))) = own.zip(sent) {
            keep(&db, &format!("twin:{}", own.to_string_lossy()), &id)?;
            // One that was downloaded and then changed here is the server's again, all of it.
            let all = |d: &PathBuf| load.files.iter().all(|f| f.from.as_ref().is_some_and(|p| *p == whole::join(d, &f.path)));
            if let Some((dir, version)) = whole::of(own).filter(all).zip(version) {
                whole::write(&dir, &load.run, part.saves.as_deref(), &[])?;
                tag::got(&db, &dir, own, &version, load.files.iter().map(|f| f.path.as_str()))?;
            }
        }
    }
    let mut kept = Vec::new();
    for (part, save) in game.parts.iter().zip(&own).filter(|p| p.0.on) {
        let Some(save) = save else {
            if let Some(dir) = saved(part) {
                say!("\nDeck can't tell which game that recompilation's save is of. Add the original too, then run this again.\n");
                kept.push(dir.display().to_string());
            }
            continue;
        };
        match send_save(data, &db, save) {
            Ok(true) => say!("\nYour save is on {} too.\n", server.door.name),
            Ok(false) => kept.push(save.at.path().display().to_string()),
            Err(e) => {
                say!("\nYour save couldn't be sent: {:#}\n", why(e));
                kept.push(save.at.path().display().to_string());
            }
        }
    }
    let left = if game.out.is_empty() { "" } else { ", except what was left out" };
    say!("\nAll of it is on {}{left}. You can delete it here and download it again any time.\n", server.door.name);
    if !kept.is_empty() {
        say!("The save in this folder wasn't sent, so keep that if you want it: {}\n", kept.join(", "));
    }
    Ok(())
}

fn ask(what: &str) -> Result<String> {
    say!("{what}");
    let mut line = String::new();
    ensure!(std::io::stdin().read_line(&mut line)? > 0, "\nNothing was sent.");
    Ok(line.trim().to_string())
}

/// A path as terminals write one that's dragged in.
fn clean(typed: &str) -> PathBuf {
    let t = typed.trim();
    let t = t.strip_prefix("& ").unwrap_or(t).trim();
    if let Some(t) = ['"', '\''].iter().find_map(|q| t.strip_prefix(*q)?.strip_suffix(*q)) {
        return t.into();
    }
    if cfg!(windows) || Path::new(t).exists() {
        return t.into();
    }
    let (mut out, mut all) = (String::new(), t.chars());
    while let Some(c) = all.next() {
        out.extend(if c == '\\' { all.next() } else { Some(c) });
    }
    out.into()
}

/// Everything in a folder, and how many links were passed over.
fn walk(at: &Path) -> Result<(Vec<Item>, usize)> {
    let (mut out, mut links) = (Vec::new(), 0);
    let dir = if at.is_dir() { at } else { at.parent().context("That has no folder")? };
    for e in walkdir::WalkDir::new(at).sort_by_file_name() {
        let e = e.context("Part of that folder can't be read")?;
        links += usize::from(e.path_is_symlink());
        let name = e.file_name().to_string_lossy().to_lowercase();
        if !e.file_type().is_file() || [whole::MARK, ".ds_store", "thumbs.db", "desktop.ini"].contains(&name.as_str()) || name.starts_with("._") {
            continue;
        }
        let rel: Option<Vec<&str>> = e.path().strip_prefix(dir)?.iter().map(|p| p.to_str()).collect();
        let meta = e.metadata()?;
        let time = meta.modified()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let path = rel.context("One of its files has a name that can't be read")?.join("/");
        out.push(Item { path, from: Some(e.into_path()), size: meta.len(), time });
    }
    Ok((out, links))
}

fn ext(path: &str) -> String {
    Path::new(path).extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn stem(path: &str) -> &str {
    Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or(path)
}

fn under(path: &str, dir: &str) -> bool {
    dir.is_empty() || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// Tells what each file of a game is part of.
fn sort(data: &Path, at: &Path, files: Vec<Item>) -> Result<Game> {
    ensure!(files.iter().any(|f| f.size > 0), "There's nothing in there");
    let top = if at.is_dir() { at.file_name() } else { at.file_stem() }.and_then(|n| n.to_str()).context("That folder has no name")?;
    let emulators = emu::names(data);
    let program = |f: &&Item| {
        let name = tag::file_name(&f.path).to_lowercase();
        pc::could(Path::new(&f.path)) && !pc::aside(Path::new(&f.path)) && !emu::among(&emulators, &name)
    };
    let mut dirs: Vec<String> = files.iter().filter(program).map(|f| pc::above(Path::new(&f.path)).to_string_lossy().replace('\\', "/")).collect();
    dirs.sort_by_key(|d| (d.len(), d.clone()));
    dirs.dedup();
    let mut apart: Vec<String> = Vec::new();
    for d in dirs {
        if !apart.iter().any(|a| under(&d, a)) {
            apart.push(d);
        }
    }
    // A game's own files, for some console. A port can come with some that are part of it, but not a Switch game.
    let made = |f: &Item, all: bool| {
        let e = ext(&f.path);
        let zip = ["zip", "7z"].contains(&e.as_str());
        SWITCH.contains(&e.as_str()) || (all || !zip) && !apart.iter().any(|d| under(&f.path, d)) && tag::SYSTEMS.iter().any(|s| s.reads(&e))
    };
    let zips = !files.iter().any(|f| made(f, false));
    let rom = |f: &Item| made(f, zips);
    let any = files.iter().any(rom);

    let (mut parts, mut of, mut names, mut like) = (Vec::new(), None, Vec::new(), false);
    for d in &apart {
        let own = if d.is_empty() { top } else { tag::file_name(d) };
        let mut able: Vec<&Item> = files.iter().filter(program).filter(|f| under(&f.path, d)).collect();
        able.sort_by_key(|f| {
            let (name, dir) = (key(stem(&f.path)), key(own));
            let alike = name.chars().zip(dir.chars()).take_while(|(a, b)| a == b).count();
            (f.path.matches('/').count(), std::cmp::Reverse(if alike > 2 { alike } else { 0 }), std::cmp::Reverse(f.size))
        });
        let says = pc::name(data, &able[0].from.as_ref().unwrap().to_string_lossy());
        let system = says.of.filter(|s| s != pc::ID && s != "DOS").and_then(|s| Some(tag::system(&s)?.id));
        like |= system.is_some() || [own, stem(&able[0].path)].iter().any(|n| n.to_lowercase().contains("recomp"));
        of = of.or(system);
        names.push(says.title);
        let cut = |p: &str| if d.is_empty() { p.to_string() } else { p[d.len() + 1..].to_string() };
        // One that's just in "recomp" goes by its program.
        let bare = ["recomp", "recompiled", "recompilation", "recomps", "port", "ports", "pc"].contains(&own.to_lowercase().as_str());
        let name = pc::plain(if bare { stem(&able[0].path) } else { own });
        let able: Vec<String> = able.iter().take(9).map(|f| cut(&f.path)).collect();
        let mine = files.iter().filter(|f| under(&f.path, d) && !rom(f)).map(|f| Item { path: cut(&f.path), ..f.clone() }).collect();
        parts.push(Part { kind: Kind::Recomp(safe(&name)), files: mine, run: able[0].clone(), able, saves: None, on: true });
    }
    ensure!(any || !parts.is_empty(), "There's no game in there that Deck knows");
    if !any && !like {
        // A PC game, with everything in its folder.
        let mut part = parts.swap_remove(0);
        let full = |d: &str, p: &str| if d.is_empty() { p.to_string() } else { format!("{d}/{p}") };
        part.able = part.able.iter().map(|p| full(&apart[0], p)).chain(files.iter().filter(program).map(|f| f.path.clone())).collect();
        let mut met = HashSet::new();
        part.able.retain(|p| met.insert(p.clone()));
        part.able.truncate(9);
        part.run = part.able[0].clone();
        (part.kind, part.files) = (Kind::Pc, files);
        let mut game = Game { title: top.into(), system: pc::ID, parts: vec![part], out: vec![] };
        without_saves(&mut game);
        return Ok(game);
    }

    let mut out: Vec<String> = Vec::new();
    let mut system = of;
    if any {
        let dir_of = |p: &str| p.rsplit_once('/').map_or("", |d| d.0).to_string();
        let homes: HashSet<String> = files.iter().filter(|f| rom(f)).map(|f| dir_of(&f.path)).collect();
        let taken = |f: &Item| apart.iter().any(|d| under(&f.path, d)) && !rom(f);
        let program = |f: &Item| ["exe", "dll"].contains(&ext(&f.path).as_str());
        let mut mine: Vec<Item> = Vec::new();
        for f in files.iter().filter(|f| !taken(f)) {
            if rom(f) || !program(f) && (parts.is_empty() || homes.contains(&dir_of(&f.path))) {
                mine.push(f.clone());
            } else {
                out.push(f.path.clone());
            }
        }
        let roms: Vec<&Item> = files.iter().filter(|f| rom(f)).collect();
        let (part, title) = if roms.iter().any(|f| SWITCH.contains(&ext(&f.path).as_str())) {
            system = Some(if roms.iter().any(|f| tag::system_in(f.from.as_ref().unwrap()) == Some("SWITCH2")) { "SWITCH2" } else { "SWITCH" });
            switch(mine)?
        } else {
            system = roms.iter().find_map(|f| tag::system_in(f.from.as_ref().unwrap()).filter(|s| *s != pc::ID)).or(system);
            other(mine, &roms)?
        };
        names.push(title);
        parts.insert(0, part);
    }
    names.push(top.into());
    let title = names.into_iter().find(|n| !n.is_empty()).unwrap_or_default();
    let system = match system {
        Some(s) => s,
        None => console()?,
    };
    let mut game = Game { title, system, parts, out };
    without_saves(&mut game);
    Ok(game)
}

/// The folder a part has its saves in, if there are any.
fn saved(part: &Part) -> Option<PathBuf> {
    let run = part.files.iter().find(|f| f.path == part.run)?.from.as_ref()?;
    let dir = whole::join(run.ancestors().nth(part.run.split('/').count())?, part.saves.as_deref()?);
    saves::At::Folder(dir.clone(), None).time().map(|_| dir)
}

/// The save that came with a part, to go up beside it. There's none for a Switch game that can't be told.
fn save(data: &Path, there: &[Offer], game: &Game, part: &Part, load: &Load) -> Option<saves::Save> {
    let dir = saved(part)?;
    let run = part.files.iter().find(|f| f.path == part.run)?.from.as_ref()?;
    let mut of = None;
    if game.system == "SWITCH" && matches!(part.kind, Kind::Recomp(_)) && switch::recomp_saves(run).is_some() {
        let rom = |p: &Path| SWITCH.contains(&ext(&p.to_string_lossy()).as_str());
        let here = game.parts.iter().filter(|p| matches!(p.kind, Kind::Original)).flat_map(|p| &p.files).filter_map(|f| f.from.as_deref()).filter(|p| rom(p)).find_map(number);
        let original = format!("{}/Original", game.title);
        let theirs = || there.iter().filter(|g| g.whole.as_ref().is_some_and(|w| w.0 == load.shelf && w.1 == original)).map(|g| Path::new(&g.file)).filter(|p| rom(p)).find_map(number);
        let top = run.ancestors().nth(part.run.split('/').count())?;
        of = Some(here.or_else(theirs).map(|n| n & !0x1FFF).or_else(|| switch::noted(top, 2))?);
    }
    saves::added(data, run, &dir, tag::file_name(&load.folder), of)
}

/// Sends a save unless there's another on the server that the player would rather keep, and says whether it's there.
fn send_save(data: &Path, db: &rusqlite::Connection, save: &saves::Save) -> Result<bool, Fail> {
    let sync = |pick| cloud::sync(data, db, pc::ID, &save.key, save, pick);
    let Done::Clash(here, there) = sync(Pick::Send)? else { return Ok(true) };
    say!("\nYour server has another save of this game, from {}. The one in this folder is from {}.\n", when(there), when(here));
    let mine = ask("Press Enter to keep the server's, or type 2 to use this one: ").is_ok_and(|s| s == "2");
    if mine {
        sync(Pick::Mine)?;
    }
    Ok(mine)
}

fn when(at: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(at, 0).single().map_or_else(|| "some time ago".into(), |t| t.format("%b %-d, %Y at %-I:%M %p").to_string())
}

/// Leaves out what a player saved, which goes up as a save instead.
fn without_saves(game: &mut Game) {
    for p in game.parts.iter_mut().filter(|p| !matches!(p.kind, Kind::Original)) {
        // Beside the program, which can be in a folder of its own.
        let by = p.run.rsplit_once('/').map_or(String::new(), |d| format!("{}/", d.0));
        let run = p.files.iter().find(|f| f.path == p.run).and_then(|f| f.from.as_ref());
        let console = tag::file_name(&p.run).eq_ignore_ascii_case("totk.exe") || game.system == "SWITCH" && run.is_some_and(|r| switch::recomp_saves(r).is_some());
        let named = |n: &&str| ["save", "saves", "savedata", "savegame", "savegames"].contains(&n.to_lowercase().as_str());
        let first = |by: &str| p.files.iter().find_map(|f| f.path.strip_prefix(by)?.split_once('/').map(|n| n.0).filter(named)).map(|n| format!("{by}{n}"));
        p.saves = if console { Some(format!("{by}profile/save")) } else if run.and_then(|r| r.parent()).is_some_and(longshot::is) { Some(format!("{by}{}", longshot::SAVES)) } else { first("").or_else(|| first(&by)) };
        let Some(saves) = &p.saves else { continue };
        let players = format!("{by}profile/player-").to_lowercase();
        p.files.retain(|f| !(whole::save(&f.path, saves) || console && f.path.to_lowercase().starts_with(&players)));
    }
}

/// Puts a Switch game's files in `Game`, `Updates` and `DLC`.
fn switch(mut files: Vec<Item>) -> Result<(Part, String)> {
    let mut games: Vec<(u64, String, u64)> = Vec::new();
    let mut unsure = Vec::new();
    for (i, f) in files.iter_mut().enumerate().filter(|f| SWITCH.contains(&ext(&f.1.path).as_str())) {
        let name = tag::file_name(&f.path).to_string();
        let low = f.path.to_lowercase();
        let place = match f.from.as_ref().and_then(|p| number(p)) {
            Some(n) if n & 0xFFF == 0x800 => "Updates",
            Some(n) if n & 0x1FFF == 0 => {
                games.push((n, name.clone(), f.size));
                "Game"
            }
            Some(_) => "DLC",
            None if low.contains("dlc") => "DLC",
            None if low.contains("update") || low.contains("[upd]") => "Updates",
            None => {
                unsure.push((i, f.size, name));
                continue;
            }
        };
        f.path = format!("{place}/{name}");
    }
    // The biggest is the game itself, if nothing says so.
    unsure.sort_by_key(|u| std::cmp::Reverse(u.1));
    for (i, size, name) in unsure {
        let place = if games.is_empty() { "Game" } else { "Updates" };
        if games.is_empty() {
            games.push((0, name.clone(), size));
        }
        files[i].path = format!("{place}/{name}");
    }
    ensure!(games.iter().all(|g| g.0 == games[0].0), "There's more than one game in there. Send them one at a time.");
    let able: Vec<String> = games.iter().map(|g| format!("Game/{}", g.1)).collect();
    let run = able.iter().find(|r| ["nsp", "xci"].contains(&ext(r).as_str())).or(able.first()).cloned().unwrap_or_default();
    let title = games.first().map(|g| &g.1).or(files.first().map(|f| &f.path)).map(|n| stem(n)).filter(|n| !switch::coded(n)).map(|n| tag::split_name(n).0).unwrap_or_default();
    Ok((Part { kind: Kind::Original, files, able, run, saves: None, on: true }, title))
}

fn other(mut files: Vec<Item>, roms: &[&Item]) -> Result<(Part, String)> {
    // Folders that all of it is in say nothing.
    let mut shared = files[0].path.rsplit_once('/').map_or("", |d| d.0).to_string();
    while !files.iter().all(|f| under(&f.path, &shared)) {
        shared = shared.rsplit_once('/').map_or("", |d| d.0).to_string();
    }
    let skip = if shared.is_empty() { 0 } else { shared.len() + 1 };
    files.iter_mut().for_each(|f| f.path = f.path[skip..].to_string());
    let mut able: Vec<String> = roms.iter().map(|f| f.path[skip..].to_string()).collect();
    let rank = |p: &str| match ext(p).as_str() {
        "m3u" => 0,
        "cue" | "gdi" => 1,
        _ => 2,
    };
    able.sort_by_key(|p| (rank(p), p.clone()));
    let run = able[0].clone();
    let title = tag::split_name(stem(&run)).0;
    able.truncate(9);
    Ok((Part { kind: Kind::Original, files, able, run, saves: None, on: true }, title))
}

fn console() -> Result<&'static str> {
    loop {
        let name = ask("Which console is it for, such as Switch or N64? ")?;
        match tag::SYSTEMS.iter().find(|s| s.id != pc::ID && s.owns(&name)) {
            Some(s) => return Ok(s.id),
            None => say!("Deck doesn't know that one.\n"),
        }
    }
}

fn change(p: &mut Part) -> Result<()> {
    if !p.on {
        p.on = true;
        return Ok(());
    }
    say!("\n");
    for (i, f) in p.able.iter().enumerate() {
        say!("  {}  start {f}\n", i + 1);
    }
    let name = if matches!(p.kind, Kind::Recomp(_)) { ", a new name for it" } else { "" };
    let said = ask(&format!("Type which file starts it{name}, or - to leave it out: "))?;
    match (said.as_str(), said.parse::<usize>()) {
        ("", _) => {}
        ("-", _) => p.on = false,
        (_, Ok(n)) if n > 0 && n <= p.able.len() => p.run.clone_from(&p.able[n - 1]),
        _ if matches!(p.kind, Kind::Recomp(_)) => p.kind = Kind::Recomp(safe(&said)),
        _ => say!("There's no {said}.\n"),
    }
    Ok(())
}

/// A title as a folder's name on any device.
fn safe(title: &str) -> String {
    let t = title.replace(": ", " - ").replace(['<', '>', ':', '"', '/', '\\', '|', '?', '*'], " ");
    t.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches(['.', ' ', '_']).to_string()
}

fn offers(server: &Server) -> Result<Vec<Offer>> {
    let (mut all, mut next) = (Vec::new(), None);
    loop {
        let Some(page) = server.offers(next.as_deref(), None).map_err(why)? else { return Ok(all) };
        all.extend(page.games.into_iter().filter(|g| g.whole.is_some()));
        next = page.next;
        if next.is_none() {
            return Ok(all);
        }
    }
}

/// The folder on the server for a game's system, and the names in it.
fn shelf(there: &[Offer], system: &str) -> String {
    let sys = tag::system(system).unwrap();
    let used = there.iter().filter_map(|g| g.whole.as_ref()).find(|w| sys.owns(&w.0));
    used.map_or(sys.name.into(), |w| w.0.clone())
}

/// What the server calls a game, if it has it.
fn settle(there: &[Offer], game: &Game, title: &str) -> String {
    let shelf = shelf(there, game.system);
    let all = there.iter().filter_map(|g| g.whole.as_ref()).filter(|w| w.0 == shelf);
    all.map(|w| w.1.split('/').next().unwrap()).find(|n| key(n) == key(title)).map_or_else(|| safe(title), Into::into)
}

/// Works out what the server lacks of a part.
fn load(server: &Server, there: &[Offer], game: &Game, part: &Part) -> Result<Load> {
    let shelf = shelf(there, game.system);
    let on = |w: &&(String, String)| w.0 == shelf;
    let title = &game.title;
    let folder = match &part.kind {
        Kind::Pc => title.clone(),
        Kind::Original => format!("{title}/Original"),
        Kind::Recomp(name) => {
            let same = |w: &(String, String)| w.1.strip_prefix(&format!("{title}/Recomp/")).filter(|n| key(n) == key(name)).map(str::to_string);
            let name = there.iter().filter_map(|g| g.whole.as_ref()).filter(on).find_map(same).unwrap_or(name.clone());
            format!("{title}/Recomp/{name}")
        }
    };
    ensure!(whole::shelf(&shelf) && whole::slot(&folder), "A folder can't be called \"{folder}\" on every device");
    let is = |f: &str| there.iter().find(|g| g.whole.as_ref().is_some_and(|w| w.0 == shelf && w.1.eq_ignore_ascii_case(f)));
    // One from before there were parts. The server moves it to `Original` once a part is added.
    let flat = is(title).filter(|_| !matches!(part.kind, Kind::Pc));
    ensure!(flat.is_none_or(|g| !pc::could(Path::new(&g.file))), "Your server has {title} as one folder that starts {}, so parts can't be added to it. Rename {shelf}/{title} there first, then run this again.", flat.map_or("", |g| &g.file));
    let old = is(&folder).or(flat.filter(|_| matches!(part.kind, Kind::Original)));
    let (mut files, mut run) = (part.files.clone(), part.run.clone());
    if let Some(old) = old.filter(|_| part.on && matches!(part.kind, Kind::Original)) {
        // What's there stays, and this adds to it.
        let have = server.files(&old.id)?.files;
        let top = |p: &str| p.split_once('/').map(|p| p.0.to_lowercase());
        // Older ones have a Switch game's files side by side.
        let beside = |p: &str, f: &str| !p.contains('/') && SWITCH.contains(&ext(p).as_str()) && db::plain(p) == db::plain(tag::file_name(f));
        let like = |p: &str, n: u64, f: &Item| n == f.size && (db::plain(p) == db::plain(&f.path) || beside(p, &f.path) || part.run.starts_with("Game/") && SWITCH.contains(&ext(p).as_str()) && top(p) == top(&f.path));
        let there: Vec<Item> = files.extract_if(.., |f| have.iter().any(|(p, n)| like(p, *n, f))).collect();
        let (fresh, mut same) = (files.len(), 0);
        for (path, size) in have {
            if !files.iter().any(|f| db::plain(&f.path) == db::plain(&path)) {
                // A Switch game's files say what they are. Others can have changed without their size showing it.
                let own = there.iter().find(|f| like(&path, size, f)).filter(|_| !SWITCH.contains(&ext(&path).as_str()));
                same += usize::from(own.is_some());
                files.push(Item { path, from: own.and_then(|f| f.from.clone()), size, time: own.map_or(0, |f| f.time) });
            }
        }
        if ext(&run) != "m3u" || !files.iter().any(|f| f.path == run) {
            run.clone_from(&old.file);
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        return Ok(Load { shelf, folder, files, run, old: Some(old.id.clone()), fresh, same });
    }
    ensure!(!part.on || !run.is_empty(), "That's only an update or DLC. Add it together with the game.");
    let plays = !matches!(part.kind, Kind::Original) || !["nsz", "xcz"].contains(&ext(&run).as_str());
    ensure!(!part.on || plays, "Deck can't start a .{} file. Turn it into .nsp or .xci first.", ext(&run));
    whole::check(&files.iter().map(|f| (f.path.clone(), f.size)).collect::<Vec<_>>())?;
    let fresh = files.len();
    Ok(Load { shelf, folder, files, run, old: old.map(|o| o.id.clone()), fresh, same: 0 })
}

fn show(server: &Server, game: &Game, loads: &[Load], own: &[Option<saves::Save>]) {
    say!("\n  1  Game      {}\n", game.title);
    say!("  {}  Console   {}\n", if game.system == pc::ID { ' ' } else { '2' }, tag::named(game.system));
    for (i, (p, l)) in game.parts.iter().zip(loads).enumerate() {
        let name = match &p.kind {
            Kind::Original => "Original",
            Kind::Recomp(_) => "Recomp",
            Kind::Pc => "Files",
        };
        say!("  {}  {name:<8}  ", i + 3);
        if !p.on {
            say!("left out\n");
            continue;
        }
        if let Kind::Recomp(_) = p.kind {
            say!("{}, ", tag::file_name(&l.folder));
        }
        let new: Vec<&Item> = l.files.iter().filter(|f| f.from.is_some()).collect();
        let size = human(new.iter().map(|f| f.size).sum());
        let files = |n: usize| if n == 1 { "1 file".to_string() } else { format!("{n} files") };
        match (&l.old, &p.kind) {
            (Some(_), Kind::Original) if new.is_empty() => say!("already there\n"),
            (Some(_), Kind::Original) if l.fresh == 0 => say!("already there. Only what changed is sent.\n"),
            (Some(_), Kind::Original) => say!("adds {}, up to {size}, to the one there\n", files(l.fresh)),
            (old, _) => {
                let old = if old.is_some() { "\n               Takes the place of the one there. Only what changed is sent." } else { "" };
                say!("{}, {size}, starts {}{old}\n", files(new.len()), l.run);
            }
        }
        if let Some(t) = own[i].as_ref().and_then(|s| s.at.time()) {
            say!("               and your save, from {}\n", when(chrono::DateTime::<chrono::Utc>::from(t).timestamp()));
        }
        if matches!(p.kind, Kind::Original) {
            new.iter().filter(|f| SWITCH.contains(&ext(&f.path).as_str())).take(20).for_each(|f| say!("               {}\n", f.path));
        }
    }
    if !game.out.is_empty() {
        let more = game.out.len().saturating_sub(5);
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        say!("     Left out  {}{more}\n", game.out[..game.out.len().min(5)].join(", "));
    }
    say!("     Goes to   {}/{} on {}, as {}\n", loads[0].shelf, game.title, server.door.name, server.user);
}

fn why(e: Fail) -> anyhow::Error {
    anyhow::anyhow!(match e {
        Fail::Away => "Your server is away. Run this again to go on where it stopped.".into(),
        Fail::Key => server::AGAIN.into(),
        Fail::Barred => "Only an admin of your server can add games".into(),
        Fail::Never => "Your server doesn't take games, or needs an update".into(),
        Fail::Stale => "What's on your server changed in the meantime. Run this again.".into(),
        Fail::Other(e) if e.ends_with(" 400") => "Your server needs an update to take this".into(),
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

/// What of a part the server has already, by what's in its files: the version there, whether each file is the same there,
/// and what it can take from it otherwise.
struct Shared {
    version: String,
    all: bool,
    keep: Vec<bool>,
    take: Vec<Vec<Take>>,
    there: Vec<Summed>,
}

fn shared(server: &Server, load: &Load, saves: Option<&str>) -> Result<Option<Shared>> {
    // A Switch game's files have nothing in common with an update to it.
    let any = load.files.iter().any(|f| f.from.is_some() && !SWITCH.contains(&ext(&f.path).as_str()));
    let Some(old) = load.old.as_ref().filter(|_| any) else { return Ok(None) };
    let told = |what: &str, f: f32| {
        let line = format!("{what} {:.0}%", f * 100.0);
        say!("\r{line:<70}");
        true
    };
    say!("\nLooking at what changed in {}\n", load.folder);
    let there = match server.sums(old, |f| told("Your server is reading its copy.", f)) {
        // It's from before it could tell.
        Err(Fail::Never) => return Ok(None),
        how => how.map_err(why)?.context("Nothing was sent.")?,
    };
    let own: Vec<(PathBuf, u64)> = load.files.iter().filter_map(|f| Some((f.from.clone()?, f.size))).collect();
    let mut sums = delta::read(&own, there.block, &mut |f| told("Reading yours.", f))?.context("Nothing was sent.")?.into_iter();
    say!("\r{:<70}\r", "");
    let old = Old::new(&there.files, there.block);
    let (mut keep, mut take) = (Vec::new(), Vec::new());
    for f in &load.files {
        let mine = f.from.is_some().then(|| Summed { path: f.path.clone(), size: f.size, sums: sums.next().unwrap() });
        let same = mine.as_ref().is_none_or(|m| old.has(m));
        keep.push(same);
        take.push(mine.filter(|_| !same).map_or(vec![], |m| old.takes(&m)));
    }
    let all = keep.iter().all(|k| *k) && keep.len() == there.files.len() && load.run == there.run && saves == there.saves.as_deref();
    Ok(Some(Shared { version: there.version, all, keep, take, there: there.files }))
}

/// Sends a part, and answers what the server calls it and its version, unless that got lost.
fn send(server: &Server, load: &Load, saves: Option<&str>) -> Result<Option<(String, Option<String>)>> {
    let (line, files) = (server::up(), &load.files);
    let size: u64 = files.iter().map(|f| f.size).sum();
    let shared = shared(server, load, saves)?;
    if let Some(s) = shared.as_ref().filter(|s| s.all) {
        say!("It's the same there already.\n");
        return Ok(load.old.clone().map(|id| (id, Some(s.version.clone()))));
    }
    let stamp = saves::hex(files.iter().map(|f| format!("{}{}{}\n", f.path, f.size, f.time)).collect::<String>().as_bytes());
    let one = |(i, f): (usize, &Item)| match &shared {
        _ if f.from.is_none() => json!({ "path": f.path, "size": f.size, "keep": true }),
        Some(s) if s.keep[i] => json!({ "path": f.path, "size": f.size, "keep": true }),
        Some(s) => {
            let take: Vec<_> = s.take[i].iter().map(|t| json!([t.at, s.there[t.of].path, t.from, t.size])).collect();
            json!({ "path": f.path, "size": f.size, "take": take })
        }
        None => json!({ "path": f.path, "size": f.size }),
    };
    let list: Vec<_> = files.iter().enumerate().map(one).collect();
    let base = shared.as_ref().map(|s| &s.version);
    let plan = json!({ "in": load.shelf, "folder": load.folder, "run": load.run, "saves": saves, "files": list, "stamp": stamp, "replace": load.old.is_some(), "base": base });
    let begin = || server.begin(&line, &plan);
    say!("\nSending {}\n", load.folder);
    let (id, piece, have) = keep_at(begin).0.map_err(why)?;
    if !have.is_empty() && load.old.is_none() {
        say!("Going on where it stopped.\n");
    }
    let count = size.div_ceil(piece);
    let left: Vec<u64> = (0..count).filter(|n| !have.contains(n)).collect();
    let bytes = |n: u64| piece.min(size - n * piece);
    let due: u64 = left.iter().map(|n| bytes(*n)).sum();
    if due < size {
        say!("{} of {} has to go.\n", human(due), human(size));
    }
    let (next, done, quit) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicBool::new(false));
    let work = || -> Result<()> {
        while let Some(&n) = left.get(next.fetch_add(1, Relaxed)).filter(|_| !quit.load(Relaxed)) {
            let body = read(files, n * piece, bytes(n))?;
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
            let speed = now as f64 / began.elapsed().as_secs_f64().max(0.1);
            let line = format!("{}%  {} of {}  {}/s", now * 100 / due.max(1), human(now), human(due), human(speed as u64));
            say!("\r{line:<70}");
            std::thread::sleep(Duration::from_millis(250));
        }
        all.into_iter().try_for_each(|t| t.join().unwrap_or_else(|_| bail!("Something went wrong while sending it")))
    })?;
    let how = match keep_at(|| server.finish(&line, &id)) {
        // The first answer got lost on its way.
        (Err(Fail::Never), true) => {
            let is = |g: &Offer| g.whole.as_ref().is_some_and(|w| w.0 == load.shelf && w.1 == load.folder) && (base.is_none() || g.version.as_ref() != base);
            offers(server)?.into_iter().find(is).map(|g| Some((g.id, g.version))).ok_or(Fail::Stale)
        }
        (how, _) => how,
    };
    say!("\r{:<70}\n", "100%");
    how.map_err(why)
}

/// Part of a folder's files, as if they were one after another.
fn read(files: &[Item], from: u64, size: u64) -> Result<Vec<u8>> {
    let (mut out, mut at) = (Vec::with_capacity(size as usize), 0);
    for Item { path: name, from: place, size: len, .. } in files {
        let (a, b) = (from.max(at), (from + size).min(at + len));
        // The server has it, and passes over this.
        if place.is_none() && a < b {
            out.resize(out.len() + (b - a) as usize, 0);
        } else if let Some(place) = place.as_ref().filter(|_| a < b) {
            let mut f = std::fs::File::open(place).with_context(|| format!("{name} can't be read"))?;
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
