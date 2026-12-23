//! Finds the emulators on this device and starts games in them. Which there are and how each starts is in
//! `assets/emulators.txt`, which one in the data folder can add to.
use crate::tag;
use crate::web::fetch;
use anyhow::{Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Default, PartialEq)]
pub struct Emulator {
    pub name: String,
    systems: Vec<String>,
    programs: Vec<String>,
    run: Vec<String>,
    pub site: String,
}

/// A game's emulator, and what to start it with.
pub struct Ready {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

fn read(text: &str) -> Vec<Emulator> {
    let mut all: Vec<Emulator> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            all.push(Emulator { name: name.trim().into(), ..Default::default() });
        } else if let (Some(e), Some((key, v))) = (all.last_mut(), line.split_once('=')) {
            let v = v.trim();
            match key.trim() {
                "systems" => e.systems = v.split_whitespace().map(str::to_uppercase).collect(),
                // A whole path can have spaces in it.
                "programs" if Path::new(v).is_absolute() => e.programs = vec![v.into()],
                "programs" => e.programs = v.split_whitespace().map(str::to_string).collect(),
                "run" => e.run = v.split_whitespace().map(str::to_string).collect(),
                "site" => e.site = v.into(),
                _ => {}
            }
        }
    }
    all
}

/// The emulators that play `system`, best first.
pub fn suits(data: &Path, system: &str) -> Vec<Emulator> {
    let mut all = read(&std::fs::read_to_string(data.join("emulators.txt")).unwrap_or_default());
    for e in read(include_str!("../assets/emulators.txt")) {
        if !all.iter().any(|a| a.name.eq_ignore_ascii_case(&e.name)) {
            all.push(e);
        }
    }
    all.retain(|e| e.systems.iter().any(|s| s == system));
    all
}

/// The emulator that plays this game and how, or nothing if none is on this device.
pub fn ready(data: &Path, system: &str, rom: &str) -> Result<Option<Ready>> {
    for e in suits(data, system) {
        let Some(program) = e.programs.iter().find_map(|p| find(p)) else { continue };
        let core = match tag::system(system) {
            Some(s) if e.run.iter().any(|a| a == "{core}") => core(&program, s.core)?.to_string_lossy().into_owned(),
            _ => String::new(),
        };
        let args = e.run.iter().map(|a| a.replace("{core}", &core).replace("{rom}", rom)).collect();
        let name = e.name.split(" for ").next().unwrap_or(&e.name).to_string();
        return Ok(Some(Ready { name, program, args }));
    }
    Ok(None)
}

/// Whether `name` fits a pattern where * stands for anything.
fn fits(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((a, b)) => name.strip_prefix(a).is_some_and(|rest| (0..=rest.len()).any(|i| rest.is_char_boundary(i) && fits(b, &rest[i..]))),
    }
}

/// Where programs get installed or unpacked. In the first kind everything's an emulator; the others hold much else.
fn places() -> [Vec<PathBuf>; 2] {
    let home = dirs::home_dir().unwrap_or_default();
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut own = vec![home.join("Emulators"), home.join("Emulation")];
    let mut any = Vec::new();
    if cfg!(windows) {
        own.extend(env("APPDATA").map(|p| p.join("EmuDeck").join("Emulators")));
        own.push(home.join("scoop").join("apps"));
        for drive in ["C:\\", "D:\\", "E:\\"].map(PathBuf::from) {
            own.extend(["Emulators", "Emulation"].map(|n| drive.join(n)));
            any.push(drive);
        }
        any.extend(["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA", "APPDATA"].iter().filter_map(|k| env(k)));
        any.extend(env("LOCALAPPDATA").map(|p| p.join("Programs")));
        any.extend(["Downloads", "Desktop"].map(|n| home.join(n)));
    } else {
        any.extend([PathBuf::from("/Applications"), home.join("Applications")]);
        any.extend(["/var/lib/flatpak/exports/bin".into(), home.join(".local/share/flatpak/exports/bin")]);
    }
    any.extend(crate::steam::commons());
    any.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths));
    [own, any]
}

fn find(pattern: &str) -> Option<PathBuf> {
    if Path::new(pattern).is_absolute() {
        return Path::new(pattern).exists().then(|| inside(pattern.into())).flatten();
    }
    // Names for other systems.
    let kind = Path::new(pattern).extension().and_then(|e| e.to_str()).unwrap_or("");
    if (kind == "exe") != cfg!(windows) || kind == "app" && cfg!(not(target_os = "macos")) {
        return None;
    }
    let low = pattern.to_lowercase();
    let hint: String = low.chars().take_while(|c| c.is_alphanumeric()).collect();
    let hint = hint.trim_end_matches("windows64").trim_end_matches("windows").to_string();
    let [own, any] = places();
    let own = own.iter().find_map(|p| seek(p, &low, &hint, true, 3));
    own.or_else(|| any.iter().find_map(|p| seek(p, &low, &hint, false, 2))).and_then(inside)
}

/// Looks in `dir` and then in the folders in it: only ones named like the emulator, unless `all`.
fn seek(dir: &Path, low: &str, hint: &str, all: bool, deep: u32) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut more: Vec<(PathBuf, bool)> = Vec::new();
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if fits(low, &name) && (name.ends_with(".app") || e.path().is_file()) {
            found.push(e.path());
        } else if deep > 0 && !name.ends_with(".app") && e.path().is_dir() {
            let named = name.contains(hint);
            if all || named {
                more.push((e.path(), all || named));
            }
        }
    }
    // The newest, when the version is in the name.
    found.into_iter().max().or_else(|| {
        more.sort();
        more.iter().rev().find_map(|(p, all)| seek(p, low, hint, *all, deep - 1))
    })
}

/// The program inside a Mac app.
fn inside(path: PathBuf) -> Option<PathBuf> {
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

/// RetroArch's core for a system, put where RetroArch keeps them if it isn't there yet.
fn core(program: &Path, name: &str) -> Result<PathBuf> {
    let (os, ext) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", _) => ("windows/x86_64", "dll"),
        ("macos", "aarch64") => ("apple/osx/arm64", "dylib"),
        ("macos", _) => ("apple/osx/x86_64", "dylib"),
        _ => ("linux/x86_64", "so"),
    };
    let home = match std::env::consts::OS {
        "windows" => program.parent().context("RetroArch isn't in a folder")?.to_path_buf(),
        "macos" => dirs::data_dir().unwrap_or_default().join("RetroArch"),
        _ => dirs::config_dir().unwrap_or_default().join("retroarch"),
    };
    let settings = [home.join("retroarch.cfg"), home.join("config").join("retroarch.cfg")];
    let settings = settings.iter().find_map(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let set = settings.lines().find_map(|l| l.strip_prefix("libretro_directory")?.split('"').nth(1));
    let dir = match set.filter(|s| !s.is_empty() && *s != "default") {
        Some(s) if s.starts_with(':') => home.join(s[1..].trim_start_matches(['\\', '/'])),
        Some(s) if s.starts_with("~/") => dirs::home_dir().unwrap_or_default().join(&s[2..]),
        Some(s) => s.into(),
        None => home.join("cores"),
    };
    let file = format!("{name}_libretro.{ext}");
    let path = dir.join(&file);
    if !path.exists() {
        let zip = fetch(&format!("https://buildbot.libretro.com/nightly/{os}/latest/{file}.zip"))
            .context("Couldn't download RetroArch's core for this system. Check your connection.")?;
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip))?;
        let mut core = Vec::new();
        zip.by_name(&file)?.read_to_end(&mut core)?;
        std::fs::create_dir_all(&dir)?;
        let part = path.with_extension("part");
        std::fs::write(&part, &core)
            .and_then(|_| std::fs::rename(&part, &path))
            .context("Couldn't add a core to RetroArch. Add it from RetroArch's Online Updater.")?;
    }
    Ok(path)
}
