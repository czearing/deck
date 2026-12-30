//! What two copies of a game have in common, block by block, so only the rest has to be sent or fetched.
use anyhow::{bail, ensure, Context, Result};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Duration;

pub type Sum = [u8; 20];

/// A file's place in its game, its size, and what each block of it adds up to.
#[derive(Clone)]
pub struct Summed {
    pub path: String,
    pub size: u64,
    pub sums: Vec<Sum>,
}

/// A game as a server has it.
pub struct Sums {
    pub version: String,
    pub run: String,
    pub saves: Option<String>,
    pub block: u64,
    pub files: Vec<Summed>,
}

/// Bytes a file shares with another copy: where they go, which file there has them and where, and how many.
pub struct Take {
    pub at: u64,
    pub of: usize,
    pub from: u64,
    pub size: u64,
}

/// Reads files through, several blocks at once. Nothing if `step` stopped it.
pub fn read(files: &[(PathBuf, u64)], block: u64, step: &mut impl FnMut(f32) -> bool) -> Result<Option<Vec<Vec<Sum>>>> {
    let run = block * 8;
    let todo: Vec<(usize, u64)> = files.iter().enumerate().flat_map(|(i, f)| (0..f.1.div_ceil(run)).map(move |n| (i, n * run))).collect();
    let total: u64 = files.iter().map(|f| f.1).sum();
    let out = Mutex::new(files.iter().map(|f| vec![[0; 20]; f.1.div_ceil(block) as usize]).collect::<Vec<_>>());
    let (next, done, quit) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicBool::new(false));
    let work = || -> Result<()> {
        let (mut buf, mut open): (Vec<u8>, Option<(usize, File)>) = (Vec::new(), None);
        while let Some(&(i, from)) = todo.get(next.fetch_add(1, Relaxed)).filter(|_| !quit.load(Relaxed)) {
            let (path, size) = &files[i];
            let lost = || format!("{} can't be read", path.display());
            if open.as_ref().is_none_or(|o| o.0 != i) {
                open = Some((i, File::open(path).with_context(lost)?));
            }
            let f = &mut open.as_mut().unwrap().1;
            let most = run.min(size - from);
            buf.clear();
            f.seek(SeekFrom::Start(from))?;
            let n = f.take(most).read_to_end(&mut buf).with_context(lost)?;
            ensure!(n as u64 == most, "{} changed in the meantime. Try again.", path.display());
            let sums: Vec<Sum> = buf.chunks(block as usize).map(|b| Sha1::digest(b).into()).collect();
            let first = (from / block) as usize;
            out.lock().unwrap()[i][first..first + sums.len()].copy_from_slice(&sums);
            done.fetch_add(most, Relaxed);
        }
        Ok(())
    };
    let lines = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8).min(todo.len());
    std::thread::scope(|s| -> Result<()> {
        let all: Vec<_> = (0..lines).map(|_| s.spawn(|| work().inspect_err(|_| quit.store(true, Relaxed)))).collect();
        while all.iter().any(|t| !t.is_finished()) {
            if !step(done.load(Relaxed) as f32 / total.max(1) as f32) {
                quit.store(true, Relaxed);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        all.into_iter().try_for_each(|t| t.join().unwrap_or_else(|_| bail!("Something went wrong while reading it")))
    })?;
    Ok((done.load(Relaxed) == total).then(|| out.into_inner().unwrap()))
}

/// The copy that's already there, to look blocks up in.
pub struct Old<'a> {
    files: &'a [Summed],
    block: u64,
    at: HashMap<Sum, (usize, u64)>,
}

impl<'a> Old<'a> {
    pub fn new(files: &'a [Summed], block: u64) -> Self {
        let mut at = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            at.extend(f.sums.iter().enumerate().map(|(n, s)| (*s, (i, n as u64 * block))));
        }
        Old { files, block, at }
    }

    /// Whether it has the very same file in the same place.
    pub fn has(&self, f: &Summed) -> bool {
        self.files.iter().any(|o| o.path == f.path && o.size == f.size && o.sums == f.sums)
    }

    pub fn takes(&self, f: &Summed) -> Vec<Take> {
        let same = self.files.iter().position(|o| o.path == f.path);
        let mut out: Vec<Take> = Vec::new();
        for (n, sum) in f.sums.iter().enumerate() {
            let at = n as u64 * self.block;
            let there = same.filter(|i| self.files[*i].sums.get(n) == Some(sum)).map(|i| (i, at));
            let Some((of, from)) = there.or_else(|| self.at.get(sum).copied()) else { continue };
            let size = self.block.min(f.size - at);
            match out.last_mut().filter(|l| l.of == of && l.at + l.size == at && l.from + l.size == from) {
                Some(l) => l.size += size,
                None => out.push(Take { at, of, from, size }),
            }
        }
        out
    }
}

/// The parts of a file that none of `takes` has.
pub fn lacks(takes: &[Take], size: u64) -> Vec<(u64, u64)> {
    let (mut out, mut at) = (Vec::new(), 0);
    for (from, to) in takes.iter().map(|t| (t.at, t.at + t.size)).chain([(size, size)]) {
        if from > at {
            out.push((at, from));
        }
        at = to;
    }
    out
}
