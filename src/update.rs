//! Keeps Deck current from its GitHub releases. A new build is fetched and put in place while the old one runs, so the
//! next start is already new. One that keeps failing to start is swapped back for the build before it.
use crate::play::fetch;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::time::Duration;

const FEED: &str = "https://github.com/czearing/deck/releases/latest/download/latest-";
const NAME: &str = if cfg!(windows) { "deck.exe" } else { "deck" };
const APP_EXE: &str = "Contents/MacOS/deck";

/// The release's number. Builds made by hand have none and never replace themselves.
pub fn build() -> Option<u64> {
    #[cfg(feature = "script")]
    if let Ok(n) = std::env::var("DECK_BUILD") {
        return n.parse().ok();
    }
    option_env!("DECK_BUILD")?.parse().ok()
}

pub fn version() -> String {
    match build() {
        Some(n) => format!("Deck 0.1.{n}"),
        None => "Deck, built by hand".into(),
    }
}

fn feed() -> String {
    #[cfg(feature = "script")]
    if let Ok(url) = std::env::var("DECK_FEED") {
        return url;
    }
    format!("{FEED}{}.json", std::env::consts::OS)
}

/// Where Deck was started from, read before an update moves it.
pub fn exe() -> Result<&'static Path> {
    static EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().ok()).as_deref().context("Deck can't find itself")
}

/// A Mac app's signature covers its icon, catalog and executable. Never swap files inside it.
pub fn bundle() -> Option<&'static Path> {
    let bin = exe().ok()?;
    if !cfg!(target_os = "macos") || !bin.ends_with(APP_EXE) {
        return None;
    }
    bin.ancestors().nth(3).filter(|p| p.extension().is_some_and(|e| e == "app"))
}

fn sibling(kind: &str) -> Result<PathBuf> {
    if let Some(app) = bundle() {
        let name = app.file_name().context("Missing app name")?.to_string_lossy();
        Ok(app.with_file_name(format!(".{name}.{kind}")))
    } else {
        Ok(exe()?.with_extension(kind))
    }
}

/// Fetches and puts in place a newer build than `have`; returns its number.
pub fn get(data: &Path, have: u64) -> Result<Option<u64>> {
    let v: Value = serde_json::from_slice(&fetch(&feed())?)?;
    let n = v["build"].as_u64().context("no build number")?;
    let bad = std::fs::read_to_string(data.join("bad-build")).ok().and_then(|s| s.trim().parse().ok());
    if n <= have || bad == Some(n) {
        return Ok(None);
    }
    let asset = if bundle().is_some() { &v["app"] } else { &v };
    let zip = fetch(asset["url"].as_str().context("no address")?)?;
    let sum: String = Sha256::digest(&zip).iter().map(|b| format!("{b:02x}")).collect();
    ensure!(asset["sha256"] == sum.as_str(), "build {n} didn't arrive whole");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip))?;
    let fresh = sibling("new")?;
    if bundle().is_some() {
        clear_bundle(&fresh)?;
        std::fs::create_dir(&fresh)?;
        let unpacked = zip.extract_unwrapped_root_dir(&fresh, zip::read::root_dir_common_filter);
        if unpacked.is_err() || !fresh.join(APP_EXE).is_file() {
            let _ = std::fs::remove_dir_all(&fresh);
            unpacked?;
            anyhow::bail!("Missing Deck executable");
        }
    } else {
        let mut new = Vec::new();
        zip.by_name(NAME)?.read_to_end(&mut new)?;
        std::fs::write(&fresh, new)?;
        #[cfg(unix)]
        std::fs::set_permissions(&fresh, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    }
    swap(&fresh, &sibling("old")?)?;
    Ok(Some(n))
}

fn clear_bundle(path: &Path) -> Result<()> {
    if path.exists() {
        ensure!(path.join(APP_EXE).is_file(), "Not a Deck backup: {}", path.display());
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn swap(fresh: &Path, old: &Path) -> Result<()> {
    let program = bundle().unwrap_or(exe()?);
    if bundle().is_some() {
        clear_bundle(old)?;
    } else {
        // After a second update in one run, `old` may still be running on Windows.
        let spare = sibling("older")?;
        let _ = std::fs::remove_file(&spare);
        if old.exists() && std::fs::remove_file(old).is_err() {
            std::fs::rename(old, spare)?;
        }
    }
    std::fs::rename(program, old)?;
    if let Err(e) = std::fs::rename(fresh, program) {
        std::fs::rename(old, program)?;
        return Err(e.into());
    }
    Ok(())
}

/// Starts the build now in place. The caller closes once its window has had time to appear.
pub fn restart() -> Result<Child> {
    Ok(Command::new(exe()?).args(std::env::args_os().skip(1)).env(crate::running::NEXT, "1").spawn()?)
}

/// Puts the build before this one back, and passes over build `n` from now on.
pub fn undo(data: &Path, n: u64) -> Result<()> {
    std::fs::write(data.join("bad-build"), n.to_string())?;
    swap(&sibling("old")?, &sibling("broken")?)?;
    settle(data);
    Ok(())
}

fn mark(data: &Path) -> PathBuf {
    data.join("starting")
}

/// Notes that Deck is starting. After two starts of a build that never got going, the one before it takes over, and
/// this returns true.
pub fn begin(data: &Path) -> Result<bool> {
    let Some(n) = build() else { return Ok(false) };
    let was = std::fs::read_to_string(mark(data)).unwrap_or_default();
    let tries: u32 =
        was.split_once(' ').filter(|w| w.0 == n.to_string()).and_then(|w| w.1.parse().ok()).unwrap_or(0);
    if tries >= 2 && sibling("old")?.exists() {
        undo(data, n)?;
        restart()?;
        return Ok(true);
    }
    std::fs::create_dir_all(data)?;
    std::fs::write(mark(data), format!("{n} {}", tries + 1))?;
    Ok(false)
}

/// Deck is up and running, or was closed on purpose.
pub fn settle(data: &Path) {
    let _ = std::fs::remove_file(mark(data));
}

/// Tries a few times, as Wi-Fi is often still joining when a device has just been turned on.
pub fn patiently(data: &Path, have: u64) -> Option<u64> {
    for wait in [0, 5, 15, 40] {
        std::thread::sleep(Duration::from_secs(wait));
        match get(data, have) {
            Ok(n) => return n,
            Err(e) => eprintln!("update: {e:#}"),
        }
    }
    None
}
