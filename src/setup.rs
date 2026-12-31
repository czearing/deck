//! How the player's server plays each system and game, so they're the same here as there.
use crate::libretro::Pad;
use crate::server::{Fail, Server};
use anyhow::{Context, Result};
use base64::prelude::{Engine, BASE64_STANDARD};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// What a core is told about a game, on top of its own defaults.
#[derive(Default)]
pub struct Setup {
    pub options: HashMap<String, String>,
    /// The kind of controller to plug in.
    pub device: Option<u32>,
    /// The ending of the file it keeps the game's save in by itself.
    pub save: Option<String>,
    /// The cartridge as the core has to see it.
    pub rom: Option<Vec<u8>>,
    /// The console's own software, by name.
    files: Vec<(String, Vec<u8>)>,
    /// What the button in each place does, if that's something else.
    buttons: Vec<(u32, Option<u32>)>,
    /// What the right stick presses, as up, down, left and right.
    stick: Option<[u32; 4]>,
}

fn all(data: &Path) -> PathBuf {
    data.join("play").join("systems.json")
}

fn one(own: &Path, stem: &str) -> PathBuf {
    own.join(format!("{stem}.setup"))
}

fn load(at: &Path) -> Value {
    std::fs::read(at).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn store(at: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(at.parent().context("nowhere")?)?;
    let part = PathBuf::from(format!("{}.part", at.display()));
    std::fs::write(&part, bytes)?;
    Ok(std::fs::rename(part, at)?)
}

/// Asks the server how it plays each system, if that's changed.
pub fn renew(data: &Path, server: &Server) -> Result<(), Fail> {
    let have = load(&all(data));
    let heads: Vec<_> = have["tag"].as_str().map(|t| ("if-none-match", t)).into_iter().collect();
    let res = match server.call("GET", "/systems", &heads, None, 15) {
        Err(Fail::Never) => return Ok(()),
        how => how?,
    };
    if res.status() == 304 {
        return Ok(());
    }
    let tag = res.header("etag").map(str::to_string);
    let new: Value = serde_json::from_slice(&crate::server::read(res)?).context("The server's systems made no sense")?;
    Ok(store(&all(data), json!({ "tag": tag, "systems": new["systems"] }).to_string().as_bytes())?)
}

/// A core's name. It becomes part of an address and a path.
fn named(v: &Value) -> Option<String> {
    let plain = |c: &&str| !c.is_empty() && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    v.as_str().filter(plain).map(Into::into)
}

/// The core for each system the server plays on one.
pub fn cores(data: &Path) -> Vec<(String, String)> {
    let all = load(&all(data));
    let list = all["systems"].as_object().into_iter().flatten();
    list.filter_map(|(s, v)| Some((s.clone(), named(&v["core"])?))).collect()
}

/// The core the server plays this game on, if it says to use that over the usual one.
pub fn core(data: &Path, system: &str, rom: &Path) -> Option<String> {
    let usual = named(&load(&all(data))["systems"][system]["newer"])?;
    let game = one(&data.join("play").join(system), &rom.file_stem()?.to_string_lossy());
    named(&load(&game)["core"]).or(Some(usual))
}

/// Gets what this one game needs, unless it's here already.
pub fn fetch(data: &Path, server: &Server, system: &str, id: impl FnOnce() -> Result<String>, rom: &str) -> Result<(), Fail> {
    let all = load(&all(data));
    let Some(now) = all["systems"][system]["setup"].as_str() else { return Ok(()) };
    let stem = Path::new(rom).file_stem().unwrap_or_default().to_string_lossy();
    let at = one(&data.join("play").join(system), &stem);
    if load(&at)["for"] == now {
        return Ok(());
    }
    let mut new: Value = match server.call("GET", &format!("/games/{}/setup", id()?), &[], None, 4) {
        // It isn't one of the server's games.
        Err(Fail::Never) => json!({}),
        how => serde_json::from_slice(&crate::server::read(how?)?).context("The server's answer made no sense")?,
    };
    new.as_object_mut().context("The server's answer made no sense")?.insert("for".into(), now.into());
    Ok(store(&at, new.to_string().as_bytes())?)
}

impl Setup {
    pub fn read(data: &Path, system: &str, core: &Path, stem: &str) -> Self {
        let all = load(&all(data));
        let v = &all["systems"][system];
        let name = core.file_stem().unwrap_or_default().to_string_lossy();
        let game = load(&one(&data.join("play").join(system), stem));
        // What's meant for one core means nothing to another.
        if ![&v["core"], &v["newer"], &game["core"]].iter().any(|c| c.as_str() == Some(name.trim_end_matches("_libretro"))) {
            return Self::default();
        }
        let options = [v, &game].into_iter().filter_map(|v| v["options"].as_object()).flatten();
        let bit = |v: &Value| v.as_u64().filter(|b| *b < 24).map(|b| b as u32);
        let bytes = |v: &Value| BASE64_STANDARD.decode(v.as_str()?).ok();
        let button = |b: &Value| Some((bit(&b[0]).filter(|b| *b < 16)?, bit(&b[1])));
        let file = |f: &Value| Some((f["file"].as_str().filter(|n| crate::tag::plain_name(n))?.to_string(), bytes(&f["data"])?));
        let ending = |e: &&str| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric());
        Setup {
            options: options.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(),
            device: v["device"].as_u64().map(|d| d as u32),
            save: v["save"].as_str().filter(ending).map(Into::into),
            rom: bytes(&game["rom"]),
            files: game["files"].as_array().into_iter().flatten().filter_map(file).collect(),
            buttons: v["buttons"].as_array().into_iter().flatten().filter_map(button).collect(),
            stick: v["stick"].as_array().and_then(|s| s.iter().map(bit).collect::<Option<Vec<_>>>()?.try_into().ok()),
        }
    }

    /// The folder the core finds the console's own software in: the player's, unless the server gave what it needs.
    pub fn bios(&self, usual: &Path, own: &Path) -> Result<PathBuf> {
        if self.files.is_empty() {
            return Ok(usual.into());
        }
        let dir = own.join("bios");
        for (name, bytes) in &self.files {
            if !std::fs::read(dir.join(name)).is_ok_and(|b| b == *bytes) {
                store(&dir.join(name), bytes)?;
            }
        }
        Ok(dir)
    }

    /// Turns what's held on the controller into what the game takes it for.
    pub fn press(&self, pad: &mut Pad) {
        let mut on = Vec::new();
        let was = pad.held;
        for (from, to) in &self.buttons {
            pad.held &= !(1 << from);
            on.extend(to.filter(|_| was >> from & 1 == 1));
        }
        if let Some([up, down, left, right]) = self.stick {
            let [_, _, x, y] = pad.sticks;
            pad.sticks[2..].fill(0);
            let ways = [(y < -16000, up), (y > 16000, down), (x < -16000, left), (x > 16000, right)];
            on.extend(ways.iter().filter(|w| w.0).map(|w| w.1));
        }
        for bit in on {
            match bit {
                0..16 => pad.held |= 1 << bit,
                // Then each way of the two sticks, right before left and down before up.
                _ => pad.sticks[(bit as usize - 16) / 2] = if bit % 2 == 0 { i16::MAX } else { -i16::MAX },
            }
        }
    }
}
