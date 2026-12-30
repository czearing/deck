//! Games that are whole folders: whatever's in one, a `deck.txt` at its top says which file to start, as
//! `run = recomp/game.exe`. They're put on a server with `deck add`, and downloaded with everything in them.
//!
//! A console game that can be played in several ways has such a folder for each: `Switch/Some Game/Original` and
//! `Switch/Some Game/Recomp/Its Name`.
use anyhow::{ensure, Result};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const MARK: &str = "deck.txt";
/// Ends the folder that one downloads to.
pub const PART: &str = ".deckpart";
const MOST: usize = 50_000;

/// A name any device can have in a folder, which can't lead out of it.
pub fn name(n: &str) -> bool {
    let bare = n.split('.').next().unwrap_or("").trim_end().to_lowercase();
    let port = bare.strip_prefix("com").or(bare.strip_prefix("lpt")).is_some_and(|d| {
        let mut d = d.chars();
        d.next().is_some_and(|c| c.is_ascii_digit() || "¹²³".contains(c)) && d.next().is_none()
    });
    let device = port || ["con", "prn", "aux", "nul", "conin$", "conout$"].contains(&bare.as_str());
    !n.is_empty() && n.len() <= 240 && !device && !n.ends_with(['.', ' ']) && !n.contains(|c: char| c.is_control() || "<>:\"/\\|?*".contains(c))
}

/// A folder's name in a library.
pub fn shelf(n: &str) -> bool {
    let short = n.as_bytes().windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit());
    name(n) && !short && !n.starts_with(['.', '_', ' '])
}

/// Which way to play a game its folder is for.
pub struct Way {
    pub system: &'static str,
    pub game: String,
    /// What the recompilation is called, unless it's the original.
    pub recomp: Option<String>,
}

impl Way {
    /// What every way to play this game has in common.
    pub fn bond(&self) -> String {
        format!("{}/{}", self.system, self.game.to_lowercase())
    }

    pub fn edition(&self) -> &'static str {
        if self.recomp.is_some() { "Recompiled" } else { "Original" }
    }
}

/// Reads a game's folder as one way to play it, by where it is.
pub fn way(dir: &Path) -> Option<Way> {
    let up = |n: usize| dir.ancestors().nth(n)?.file_name()?.to_str();
    let (recomp, at) = match up(0)? {
        n if n.eq_ignore_ascii_case("Original") => (None, 1),
        n if up(1)?.eq_ignore_ascii_case("Recomp") => (Some(n.to_string()), 2),
        _ => return None,
    };
    let shelf = up(at + 1)?;
    let system = crate::tag::SYSTEMS.iter().find(|s| s.id != crate::pc::ID && s.owns(shelf))?.id;
    Some(Way { system, game: up(at)?.to_string(), recomp })
}

/// Whether a game's folder on a server can be called this: a name, or one with the way to play it.
pub fn slot(n: &str) -> bool {
    n.split('/').all(shelf) && match n.split('/').collect::<Vec<_>>()[..] {
        [_] => true,
        [_, kind] => kind == "Original",
        [_, kind, _] => kind == "Recomp",
        _ => false,
    }
}

/// Whether a file is one of a game's saves, or a copy of them that it keeps beside those.
pub fn save(p: &str, saves: &str) -> bool {
    let (p, saves) = (p.to_lowercase(), saves.to_lowercase());
    p.strip_prefix(&saves).is_some_and(|r| ["", "-backup", "-tx", "-work"].iter().any(|t| r.strip_prefix(t).is_some_and(|r| r.is_empty() || r.starts_with('/'))))
}

/// A file's place in a game's folder, with `/` between its parts.
pub fn inside(p: &str) -> bool {
    p.len() <= 1000 && p.split('/').count() <= 32 && p.split('/').all(name)
}

/// Whether a game can be made of these on any device, with nothing of it landing anywhere else.
pub fn check(files: &[(String, u64)]) -> Result<()> {
    ensure!(files.len() <= MOST, "It has more than {MOST} files");
    let (mut names, mut dirs) = (HashSet::new(), HashSet::new());
    for (p, _) in files {
        let low = p.to_lowercase();
        ensure!(inside(p) && low != MARK, "It can't have a file called \"{p}\"");
        dirs.extend(low.match_indices('/').map(|(i, _)| low[..i].to_string()));
        ensure!(names.insert(low), "It has two files called \"{p}\"");
    }
    ensure!(dirs.is_disjoint(&names), "It has a file and a folder with the same name");
    Ok(())
}

pub fn join(dir: &Path, rel: &str) -> PathBuf {
    dir.join(rel.split('/').collect::<PathBuf>())
}

/// What a folder's `deck.txt` says about something.
fn said(dir: &Path, what: &str) -> Option<String> {
    let at = dir.join(MARK);
    let text = File::open(&at).ok().filter(|f| f.metadata().is_ok_and(|m| m.is_file()))?;
    let mut start = Vec::new();
    text.take(4096).read_to_end(&mut start).ok()?;
    let text = String::from_utf8_lossy(&start);
    let said = text.trim_start_matches('\u{feff}').lines().find_map(|l| l.split_once('=').filter(|l| l.0.trim().eq_ignore_ascii_case(what)))?;
    Some(said.1.trim().replace('\\', "/")).filter(|s| inside(s))
}

/// What it says to start, if that's there.
pub fn run(dir: &Path) -> Option<PathBuf> {
    Some(join(dir, &said(dir, "run")?)).filter(|p| p.is_file())
}

/// Where in its folder it says the game keeps its saves.
pub fn saves(dir: &Path) -> Option<String> {
    said(dir, "saves")
}

/// `kept` are files that were there before the game's own, and so aren't the server's.
pub fn write(dir: &Path, run: &str, saves: Option<&str>, kept: &[&str]) -> Result<()> {
    let kept: String = kept.iter().map(|k| format!("kept = {k}\n")).collect();
    Ok(std::fs::write(dir.join(MARK), format!("run = {run}\n{}{kept}", saves.map(|s| format!("saves = {s}\n")).unwrap_or_default()))?)
}

pub fn kept(dir: &Path) -> Result<HashSet<String>> {
    Ok(std::fs::read_to_string(dir.join(MARK))?.lines().filter_map(|l| l.strip_prefix("kept = ")).map(Into::into).collect())
}

/// The folder a file's game is, on this device or as `https://host/FOLDER-…/Switch/Game` on a server,
/// where one for a way to play a game starts with `PART-` and goes on with that.
pub fn of(path: &Path) -> Option<PathBuf> {
    if let Some((_, rest)) = path.to_str().and_then(|p| p.split_once("://")) {
        let parts = rest.split('/').count();
        let mut names = rest.split('/').skip(1);
        let deep = match names.next()? {
            id if id.starts_with("FOLDER-") => 4,
            id if !id.starts_with("PART-") => return None,
            _ if names.nth(2)? == "Recomp" => 6,
            _ => 5,
        };
        return if parts > deep { path.ancestors().nth(parts - deep).map(Into::into) } else { None };
    }
    path.ancestors().skip(1).find(|d| d.join(MARK).is_file()).map(Into::into)
}

/// Files written as if they were one after another.
pub struct Spread<'a> {
    files: &'a [(PathBuf, u64)],
    ends: Vec<u64>,
    open: Option<(usize, u64, File)>,
}

impl<'a> Spread<'a> {
    pub fn new(files: &'a [(PathBuf, u64)]) -> Self {
        let ends = files.iter().scan(0, |at, f| { *at += f.1; Some(*at) }).collect();
        Spread { files, ends, open: None }
    }

    pub fn write(&mut self, mut at: u64, mut bytes: &[u8]) -> std::io::Result<()> {
        while !bytes.is_empty() {
            let i = self.ends.partition_point(|e| *e <= at);
            let end = *self.ends.get(i).ok_or(std::io::ErrorKind::InvalidInput)?;
            if self.open.as_ref().is_none_or(|o| (o.0, o.1) != (i, at)) {
                let mut f = std::fs::OpenOptions::new().write(true).open(&self.files[i].0)?;
                f.seek(SeekFrom::Start(at + self.files[i].1 - end))?;
                self.open = Some((i, at, f));
            }
            let n = bytes.len().min((end - at) as usize);
            let open = self.open.as_mut().unwrap();
            open.2.write_all(&bytes[..n])?;
            at += n as u64;
            open.1 = at;
            bytes = &bytes[n..];
        }
        Ok(())
    }
}
