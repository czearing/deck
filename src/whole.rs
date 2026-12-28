//! Games that are whole folders: whatever's in one, a `deck.txt` at its top says which file to start, as
//! `run = recomp/game.exe`. They're put on a server with `deck add`, and downloaded with everything in them.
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

/// What a folder's `deck.txt` says to start, if that's there.
pub fn run(dir: &Path) -> Option<PathBuf> {
    let at = dir.join(MARK);
    let text = File::open(&at).ok().filter(|f| f.metadata().is_ok_and(|m| m.is_file()))?;
    let mut start = Vec::new();
    text.take(4096).read_to_end(&mut start).ok()?;
    let text = String::from_utf8_lossy(&start);
    let said = text.trim_start_matches('\u{feff}').lines().find_map(|l| l.split_once('=').filter(|l| l.0.trim().eq_ignore_ascii_case("run")))?;
    let said = said.1.trim().replace('\\', "/");
    Some(join(dir, &said)).filter(|p| inside(&said) && p.is_file())
}

/// `kept` are files that were there before the game's own, and so aren't the server's.
pub fn write(dir: &Path, run: &str, kept: &[&str]) -> Result<()> {
    let kept: String = kept.iter().map(|k| format!("kept = {k}\n")).collect();
    Ok(std::fs::write(dir.join(MARK), format!("run = {run}\n{kept}"))?)
}

pub fn kept(dir: &Path) -> Result<HashSet<String>> {
    Ok(std::fs::read_to_string(dir.join(MARK))?.lines().filter_map(|l| l.strip_prefix("kept = ")).map(Into::into).collect())
}

/// The folder a file's game is, on this device or as `https://host/FOLDER-…/Switch/Game` on a server.
pub fn of(path: &Path) -> Option<PathBuf> {
    if let Some((_, rest)) = path.to_str().and_then(|p| p.split_once("://")) {
        let parts = rest.split('/').count();
        let whole = rest.split('/').nth(1)?.starts_with("FOLDER-") && parts > 4;
        return if whole { path.ancestors().nth(parts - 4).map(Into::into) } else { None };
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
