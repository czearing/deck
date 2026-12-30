//! Longshot, a port that reads the game from the player's own file each time it runs, and keeps where that is by its full
//! path. A copy of it from a server has the path of the device it came from, so it's told where the file is here.
use crate::whole;
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Where in its folder it keeps the player's save.
pub const SAVES: &str = "profile/saves/save";
const PROFILE: &str = "profile/profile.json";

/// Whether this folder is one.
pub fn is(dir: &Path) -> bool {
    dir.join("longshot_release.json").is_file() && whole::join(dir, PROFILE).is_file()
}

/// Points one that came with its original to that, if the file it was made from isn't there. It builds itself again from
/// it as it starts. Without the original here, it asks the player for the file by itself.
pub fn ready(program: &Path) -> Result<()> {
    let Some(dir) = program.parent().filter(|d| is(d)) else { return Ok(()) };
    let at = whole::join(dir, PROFILE);
    let mut profile: Value = serde_json::from_slice(&std::fs::read(&at)?)?;
    let was = profile["game"].as_str().unwrap_or("").to_string();
    if Path::new(&was).exists() {
        return Ok(());
    }
    let Some(game) = original(dir, was.rsplit(['/', '\\']).next().unwrap_or("")) else { return Ok(()) };
    profile["game"] = game.to_str().context("The original's folder has a name that can't be read")?.into();
    let new = at.with_extension("json.deck");
    std::fs::write(&new, serde_json::to_vec_pretty(&profile)?)?;
    Ok(std::fs::rename(new, at)?)
}

/// The original's file beside a recompilation from a server: the one called `name`, or else the only one.
fn original(dir: &Path, name: &str) -> Option<PathBuf> {
    whole::way(dir)?.recomp?;
    let all = walkdir::WalkDir::new(dir.parent()?.parent()?.join("Original")).max_depth(3).into_iter().flatten();
    let nup = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("nup"));
    let mut all: Vec<PathBuf> = all.filter(|e| e.file_type().is_file() && nup(e.path())).map(|e| e.into_path()).collect();
    let i = all.iter().position(|p| p.file_name().is_some_and(|n| n == name)).or((all.len() == 1).then_some(0))?;
    Some(all.swap_remove(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(at: &Path, text: &str) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }

    fn game(dir: &Path) -> String {
        let v: Value = serde_json::from_slice(&std::fs::read(dir.join("profile/profile.json")).unwrap()).unwrap();
        assert_eq!(v["name"], "Default");
        v["game"].as_str().unwrap().into()
    }

    #[test]
    fn a_downloaded_copy_finds_its_original() {
        let top = std::env::temp_dir().join(format!("deck-longshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let dir = top.join("Switch 2/A Game/Recomp/Longshot");
        let program = dir.join("Longshot.exe");
        let gone = r#"{"v":1,"name":"Default","game":"Q:\\Not Here\\a_v1.nup"}"#;
        write(&dir.join("profile/profile.json"), gone);
        ready(&program).unwrap();
        assert_eq!(game(&dir), "Q:\\Not Here\\a_v1.nup", "it isn't known to be one yet");

        write(&dir.join("longshot_release.json"), "{}");
        ready(&program).unwrap();
        assert_eq!(game(&dir), "Q:\\Not Here\\a_v1.nup", "there's no original here");

        let original = top.join("Switch 2/A Game/Original/Game");
        write(&original.join("a_v1.nup"), "x");
        write(&original.join("b.nup"), "x");
        ready(&program).unwrap();
        assert_eq!(PathBuf::from(game(&dir)), original.join("a_v1.nup"));

        // One that has its file is left as it is.
        let own = top.join("own.nup");
        write(&own, "x");
        write(&dir.join("profile/profile.json"), &serde_json::json!({ "name": "Default", "game": own }).to_string());
        ready(&program).unwrap();
        assert_eq!(PathBuf::from(game(&dir)), own);
        std::fs::remove_dir_all(&top).unwrap();
    }
}
