//! Tells Switch emulators where a game's updates and DLC are, so they're used without installing them, and finds where
//! those and recompilations keep a game's save.
use crate::{tag, whole};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const FILES: &[&str] = &["nsp", "xci", "nsz", "xcz"];

struct Extra {
    at: PathBuf,
    number: u64,
    version: u64,
}

fn ext(p: &Path) -> String {
    p.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// The names of what's packed in an .nsp.
fn names(at: &Path) -> Option<Vec<String>> {
    let mut f = std::fs::File::open(at).ok()?;
    let mut head = [0; 16];
    f.read_exact(&mut head).ok()?;
    let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap()) as u64;
    if !head.starts_with(b"PFS0") || word(4) > 10_000 || word(8) > 1 << 20 {
        return None;
    }
    f.seek(SeekFrom::Start(16 + word(4) * 24)).ok()?;
    let mut all = Vec::new();
    f.take(word(8)).read_to_end(&mut all).ok()?;
    Some(String::from_utf8_lossy(&all).split('\0').filter(|n| !n.is_empty()).map(Into::into).collect())
}

/// A Switch game's own number: in its name, the ticket that comes with it, or the name of its folder.
pub fn number(at: &Path) -> Option<u64> {
    let hex = |s: &str| u64::from_str_radix(s, 16).ok().filter(|_| s.len() == 16 && s.starts_with("01"));
    let named = |p: &Path| p.file_name()?.to_str()?.split(['[', ']', '(', ')']).find_map(|s| hex(s.trim()));
    let ticket = || names(at)?.iter().filter(|n| n.ends_with(".tik")).find_map(|n| hex(n.get(..16)?));
    named(at).or_else(ticket).or_else(|| named(at.parent()?))
}

/// Puts the updates and DLC in a game's folder on its emulator's lists. What the player put there stays.
pub fn ready(emulator: &str, program: &Path, rom: &Path) {
    let how = match emulator {
        "Ryujinx" => ryujinx(program, rom),
        "Eden" => eden(program, rom),
        _ => return,
    };
    if let Err(e) = how {
        eprintln!("updates for {}: {e:#}", rom.display());
    }
}

/// The game's number, and the updates and DLC for it.
fn extras(rom: &Path) -> Option<(u64, PathBuf, Vec<Extra>)> {
    let dir = whole::of(rom)?;
    let base = number(rom)? & !0x1FFF;
    let files = walkdir::WalkDir::new(&dir).max_depth(4).into_iter().flatten().filter(|e| e.file_type().is_file()).map(|e| e.into_path());
    let one = |at: PathBuf| {
        let number = number(&at).filter(|n| n & !0x1FFF == base && *n != base)?;
        let name = tag::file_name(at.to_str()?);
        let version = name.split(['[', ']']).find_map(|s| s.trim().strip_prefix('v')?.parse().ok()).unwrap_or(0);
        Some(Extra { at, number, version })
    };
    let all = files.filter(|p| p != rom && FILES.contains(&ext(p).as_str())).filter_map(one).collect();
    Some((base, dir, all))
}

fn write(at: &Path, text: &str) -> Result<()> {
    let part = at.with_extension("deckpart");
    std::fs::write(&part, text)?;
    Ok(std::fs::rename(&part, at)?)
}

fn read(at: &Path) -> Result<Option<Value>> {
    match std::fs::read(at) {
        Ok(b) => Ok(Some(serde_json::from_slice(b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&b)).context("its list can't be read")?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn ryujinx_home(program: &Path) -> Option<PathBuf> {
    // On a Mac, `portable` is beside the app.
    let app = program.ancestors().find(|p| ext(p) == "app").unwrap_or(program);
    let own = app.parent().map(|p| p.join("portable")).filter(|p| p.is_dir());
    own.or_else(|| Some(dirs::config_dir()?.join("Ryujinx")))
}

fn ryujinx(program: &Path, rom: &Path) -> Result<()> {
    let Some((base, dir, all)) = extras(rom) else { return Ok(()) };
    let home = ryujinx_home(program).context("It has no folder")?;
    let games = home.join("games").join(format!("{base:016x}"));
    let (mut updates, dlc): (Vec<Extra>, Vec<Extra>) = all.into_iter().filter(|e| ["nsp", "xci"].contains(&ext(&e.at).as_str())).partition(|e| e.number & 0xFFF == 0x800);
    updates.sort_by_key(|e| e.version);

    if let Some(best) = updates.last() {
        let at = games.join("updates.json");
        let was = read(&at)?;
        let mut now = was.clone().filter(Value::is_object).unwrap_or(json!({}));
        let mut paths: Vec<String> = now["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(Into::into)).collect();
        // Ones of ours that an update took away.
        paths.retain(|p| !Path::new(p).starts_with(&dir) || Path::new(p).is_file());
        for u in &updates {
            let path = u.at.to_string_lossy().into_owned();
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        // One the player picked from elsewhere is left alone.
        let picked = now["selected"].as_str().map(Path::new).is_some_and(|p| p.is_file() && !p.starts_with(&dir));
        if !picked {
            now["selected"] = json!(best.at.to_string_lossy());
        }
        now["paths"] = json!(paths);
        if was.as_ref() != Some(&now) {
            std::fs::create_dir_all(&games)?;
            write(&at, &serde_json::to_string_pretty(&now)?)?;
        }
    }

    if !dlc.is_empty() {
        let at = games.join("dlc.json");
        let was = read(&at)?;
        let mut now: Vec<Value> = was.as_ref().and_then(|v| v.as_array().cloned()).unwrap_or_default();
        now.retain(|d| d["path"].as_str().is_none_or(|p| !Path::new(p).starts_with(&dir) || Path::new(p).is_file()));
        for d in &dlc {
            let path = d.at.to_string_lossy();
            if now.iter().any(|n| n["path"] == *path) {
                continue;
            }
            let packed = names(&d.at).unwrap_or_default();
            let packed = packed.iter().filter(|n| n.ends_with(".nca") && !n.ends_with(".cnmt.nca"));
            let list: Vec<Value> = packed.map(|n| json!({ "path": format!("/{n}"), "title_id": d.number, "is_enabled": true })).collect();
            if !list.is_empty() {
                now.push(json!({ "path": path, "dlc_nca_list": list }));
            }
        }
        let now = Value::Array(now);
        if was.as_ref() != Some(&now) && now != json!([]) {
            std::fs::create_dir_all(&games)?;
            write(&at, &serde_json::to_string_pretty(&now)?)?;
        }
    }
    Ok(())
}

fn eden(program: &Path, rom: &Path) -> Result<()> {
    let Some((_, _, all)) = extras(rom) else { return Ok(()) };
    let own = program.parent().map(|p| p.join("user")).filter(|p| p.is_dir()).map(|p| p.join("config"));
    let usual = || if cfg!(windows) { Some(dirs::config_dir()?.join("eden").join("config")) } else { Some(dirs::home_dir()?.join(".config").join("eden")) };
    let at = own.or_else(usual).context("It has no folder")?.join("qt-config.ini");
    // It makes this the first time it's opened.
    let Ok(text) = std::fs::read_to_string(&at) else { return Ok(()) };
    let mut dirs: Vec<PathBuf> = all.iter().filter_map(|e| Some(e.at.parent()?.to_path_buf())).collect();
    dirs.sort();
    dirs.dedup();
    if let Some(new) = listed(&text, &dirs) {
        write(&at, &new)?;
    }
    Ok(())
}

/// Eden's settings with these folders among those it looks for updates in, unless they are already.
fn listed(text: &str, dirs: &[PathBuf]) -> Option<String> {
    const KEY: &str = "Paths\\external_content_dirs\\";
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(Into::into).collect();
    let from = match lines.iter().position(|l| l.trim() == "[UI]") {
        Some(i) => i + 1,
        None => {
            lines.push("[UI]".into());
            lines.len()
        }
    };
    let to = lines[from..].iter().position(|l| l.trim_start().starts_with('[')).map_or(lines.len(), |i| from + i);
    let value = |name: &str| {
        let mut all = lines[from..to].iter().enumerate();
        all.find_map(|(i, l)| l.split_once('=').filter(|l| l.0.trim() == format!("{KEY}{name}")).map(|l| (from + i, l.1.trim().trim_matches('"').to_string())))
    };
    let size = value("size");
    let count: usize = size.as_ref().and_then(|s| s.1.parse().ok()).unwrap_or(0);
    let have: Vec<PathBuf> = (1..=count).filter_map(|n| Some(value(&format!("{n}\\path"))?.1.into())).collect();
    let new: Vec<String> = dirs.iter().filter(|d| !have.iter().any(|h| d.starts_with(h))).map(|d| d.to_string_lossy().replace('\\', "/")).collect();
    if new.is_empty() {
        return None;
    }
    let bare = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || "/:_- ".contains(c));
    let mut add: Vec<String> = new.iter().enumerate().map(|(i, d)| format!("{KEY}{}\\path={}", count + i + 1, if bare(d) { d.clone() } else { format!("\"{d}\"") })).collect();
    let total = format!("{KEY}size={}", count + new.len());
    let at = match size {
        Some((i, _)) => {
            lines[i] = total;
            i
        }
        None => {
            add.push(total);
            from
        }
    };
    lines.splice(at..at, add);
    Some(lines.join(end) + end)
}

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn dirs_in(at: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(at).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
}

/// When anything in a folder was last written.
fn newest(dir: &Path) -> Option<SystemTime> {
    let files = walkdir::WalkDir::new(dir).into_iter().flatten().filter(|e| e.file_type().is_file());
    files.filter_map(|e| e.metadata().ok()?.modified().ok()).max()
}

/// The game one of Ryujinx's save folders is for, and whether it's a player's own save.
fn labelled(dir: &Path) -> Option<(u64, bool)> {
    ["ExtraData0", "ExtraData1"].iter().find_map(|n| {
        let b = std::fs::read(dir.join(n)).ok().filter(|b| b.len() > 32)?;
        let game = u64::from_le_bytes(b[..8].try_into().ok()?);
        // A player's, or one for the whole console.
        (game != 0 && [1, 3].contains(&b[32])).then_some((game, b[32] == 1))
    })
}

/// The game an emulator's save folder is for.
pub fn game_of(dir: &Path) -> Option<u64> {
    let named = |d: &Path| d.file_name()?.to_str().filter(|n| is_hex(n, 16) && n.starts_with("01")).and_then(|n| u64::from_str_radix(n, 16).ok());
    named(dir).or_else(|| labelled(dir).map(|l| l.0)).or_else(|| labelled(dir.parent()?).map(|l| l.0))
}

/// The folder with a game's save in an emulator. Ryujinx only has one once the game was opened in it.
pub fn saves(program: &Path, game: u64) -> Option<PathBuf> {
    let name = program.file_stem()?.to_str()?.to_lowercase();
    if name.contains("ryujinx") {
        let all = dirs_in(&ryujinx_home(program)?.join("bis/user/save"));
        let its = all.into_iter().filter_map(|d| Some((labelled(&d).filter(|l| l.0 == game)?.1, newest(&d), d)));
        // It starts from what's in `0`, and only works in `1`.
        return Some(its.max()?.2.join("0"));
    }
    // Eden, and others made from the same emulator.
    let name = name.split(|c: char| !c.is_ascii_alphanumeric()).next()?;
    let own = program.parent().map(|p| p.join("user")).filter(|p| p.is_dir());
    let config = own.as_ref().map(|p| p.join("config")).or_else(|| if cfg!(windows) { Some(dirs::config_dir()?.join(name).join("config")) } else { Some(dirs::home_dir()?.join(".config").join(name)) })?;
    let home = own.or_else(|| if cfg!(windows) { Some(dirs::config_dir()?.join(name)) } else { Some(dirs::home_dir()?.join(".local/share").join(name)) })?;
    let text = std::fs::read_to_string(config.join("qt-config.ini")).unwrap_or_default();
    let set = |key: &str| text.lines().find_map(|l| l.split_once('=').filter(|l| l.0.trim() == key)).map(|l| l.1.trim().trim_matches('"'));
    let nand = set("nand_directory").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir()).unwrap_or(home.join("nand"));
    let save = nand.join("user/save");

    let users = std::fs::read(nand.join("system/save/8000000000000010/su/avators/profiles.dat")).unwrap_or_default();
    let users: Vec<&[u8]> = users.get(16..).unwrap_or_default().chunks_exact(200).map(|u| &u[..16]).filter(|u| u.iter().any(|b| *b != 0)).collect();
    let now = set("current_user").and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
    let user = users.get(now).or(users.first());
    let (all, game) = (save.join("0".repeat(16)), format!("{game:016X}"));
    // Where it's to go one day, which it already looks at first.
    let later = user.map(|u| save.join("account").join(u.iter().map(|b| format!("{b:02x}")).collect::<String>()).join(&game).join("0"));
    let usual = user.map(|u| all.join(backwards(u).to_uppercase()).join(&game));
    let there = || dirs_in(&all).into_iter().map(|d| d.join(&game)).filter(|d| d.is_dir()).max_by_key(|d| newest(d));
    later.filter(|d| d.is_dir()).or_else(|| usual.clone().filter(|d| d.is_dir())).or_else(there).or(usual)
}

/// How a user's number is written in the name of a folder.
fn backwards(user: &[u8]) -> String {
    user.iter().rev().map(|b| format!("{b:02x}")).collect()
}

/// The Switch game a program is a recompilation of: that of the original beside it, or else the one its own notes name.
pub fn made_from(program: &Path) -> Option<u64> {
    let dir = whole::of(program)?;
    let way = whole::way(&dir).filter(|w| w.system == "SWITCH")?;
    way.recomp?;
    let base = |n: u64| n & !0x1FFF;
    let files = |at: &Path, deep| walkdir::WalkDir::new(at).max_depth(deep).into_iter().flatten().filter(|e| e.file_type().is_file());
    let original = dir.parent()?.parent()?.join("Original");
    if let Some(n) = files(&original, 4).filter(|e| FILES.contains(&ext(e.path()).as_str())).find_map(|e| number(e.path())) {
        return Some(base(n));
    }
    let notes = files(&dir, 2).filter(|e| ["json", "ini", "toml", "txt"].contains(&ext(e.path()).as_str()) && e.metadata().is_ok_and(|m| m.len() < 1 << 20));
    let mut named = std::collections::BTreeSet::new();
    for text in notes.filter_map(|e| std::fs::read_to_string(e.path()).ok()) {
        let all = text.split(['[', ']', '"']).filter(|s| is_hex(s, 16) && s.starts_with("01"));
        named.extend(all.filter_map(|s| u64::from_str_radix(s, 16).ok()).map(base));
    }
    named.pop_first().filter(|_| named.is_empty())
}

/// The folder with a recompilation's save, if it keeps that as a Switch does: a folder for each user, in `profile`.
pub fn recomp_saves(program: &Path) -> Option<PathBuf> {
    let profile = program.parent()?.join("profile");
    let user = std::fs::read(profile.join("account.uid")).ok().filter(|u| u.len() == 16).map(|u| profile.join("save").join(backwards(&u)));
    let named = |d: &PathBuf| d.file_name().and_then(|n| n.to_str()).is_some_and(|n| is_hex(n, 32));
    let save = user.or_else(|| dirs_in(&profile.join("save")).into_iter().filter(named).max_by_key(|d| newest(d)))?;
    // One it couldn't put in place yet is what it goes on from.
    let waits = |d: PathBuf| Some((d.file_name()?.to_str()?.strip_prefix("ready-")?.parse::<u32>().ok()?, d));
    Some(dirs_in(&profile.join("save-tx")).into_iter().filter_map(waits).max().map_or(save, |w| w.1))
}
