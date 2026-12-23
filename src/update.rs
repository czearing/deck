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

/// Fetches and puts in place a newer build than `have`; returns its number.
pub fn get(data: &Path, have: u64) -> Result<Option<u64>> {
    let v: Value = serde_json::from_slice(&fetch(&feed())?)?;
    let n = v["build"].as_u64().context("no build number")?;
    let bad = std::fs::read_to_string(data.join("bad-build")).ok().and_then(|s| s.trim().parse().ok());
    if n <= have || bad == Some(n) {
        return Ok(None);
    }
    let zip = fetch(v["url"].as_str().context("no address")?)?;
    let sum: String = Sha256::digest(&zip).iter().map(|b| format!("{b:02x}")).collect();
    ensure!(v["sha256"] == sum.as_str(), "build {n} didn't arrive whole");
    let mut new = Vec::new();
    zip::ZipArchive::new(std::io::Cursor::new(zip))?.by_name(NAME)?.read_to_end(&mut new)?;
    put(&new)?;
    Ok(Some(n))
}

/// Swaps the program's file. A running one can't be overwritten on Windows, but it can be moved aside.
fn put(new: &[u8]) -> Result<()> {
    let exe = exe()?;
    let (fresh, old) = (exe.with_extension("new"), exe.with_extension("old"));
    std::fs::write(&fresh, new)?;
    #[cfg(unix)]
    std::fs::set_permissions(&fresh, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    // After a second update in one run, `old` is the program still running and can only be moved.
    let spare = exe.with_extension("older");
    let _ = std::fs::remove_file(&spare);
    if old.exists() && std::fs::remove_file(&old).is_err() {
        std::fs::rename(&old, &spare)?;
    }
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(&fresh, exe) {
        std::fs::rename(&old, exe)?;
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
    let exe = exe()?;
    std::fs::write(data.join("bad-build"), n.to_string())?;
    let broken = exe.with_extension("broken");
    let _ = std::fs::remove_file(&broken);
    std::fs::rename(exe, &broken)?;
    std::fs::rename(exe.with_extension("old"), exe)?;
    settle(data);
    Ok(())
}

fn mark(data: &Path) -> PathBuf {
    data.join("starting")
}

/// Notes that Deck is starting. After two starts of a build that never got going, the one before it takes over, and
/// this returns true.
pub fn begin(data: &Path) -> Result<bool> {
    let exe = exe()?;
    let Some(n) = build() else { return Ok(false) };
    let was = std::fs::read_to_string(mark(data)).unwrap_or_default();
    let tries: u32 =
        was.split_once(' ').filter(|w| w.0 == n.to_string()).and_then(|w| w.1.parse().ok()).unwrap_or(0);
    let old = exe.with_extension("old");
    if tries >= 2 && old.exists() {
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
