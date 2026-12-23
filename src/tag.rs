//! Finds games on disk and tags them. A scan lists files at once under their file names; tagging then works through the
//! untagged ones by content hash, so it can stop anywhere and carry on next time.
use crate::db::sort_key;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub struct System {
    pub id: &'static str,
    pub name: &'static str,
    exts: &'static [&'static str],
    /// The libretro core it plays with.
    pub core: &'static str,
    /// Its folder at thumbnails.libretro.com.
    pub art: &'static str,
}

const fn sys(
    id: &'static str,
    name: &'static str,
    exts: &'static [&'static str],
    core: &'static str,
    art: &'static str,
) -> System {
    System { id, name, exts, core, art }
}

pub const SYSTEMS: &[System] = &[
    sys("A26", "Atari 2600", &["a26"], "stella2014", "Atari - 2600"),
    sys("GB", "Game Boy", &["gb"], "gambatte", "Nintendo - Game Boy"),
    sys("GBA", "Game Boy Advance", &["gba"], "mgba", "Nintendo - Game Boy Advance"),
    sys("GBC", "Game Boy Color", &["gbc"], "gambatte", "Nintendo - Game Boy Color"),
    sys("GEN", "Genesis", &["md", "gen", "smd"], "genesis_plus_gx", "Sega - Mega Drive - Genesis"),
    sys("NES", "NES", &["nes", "unf", "unif"], "fceumm", "Nintendo - Nintendo Entertainment System"),
    sys("PCE", "TurboGrafx-16", &["pce"], "mednafen_pce_fast", "NEC - PC Engine - TurboGrafx 16"),
    sys("SNES", "Super Nintendo", &["sfc", "smc"], "snes9x", "Nintendo - Super Nintendo Entertainment System"),
];

/// How the thumbnail server spells a release's name.
pub fn art_name(name: &str) -> String {
    name.replace(['&', '*', '/', ':', '`', '<', '>', '?', '\\', '|', '"'], "_")
}

/// A system's name for people.
pub fn named(id: &str) -> &str {
    if id == "STEAM" {
        return "Steam";
    }
    system(id).map_or(id, |s| s.name)
}

pub fn system(id: &str) -> Option<&'static System> {
    SYSTEMS.iter().find(|s| s.id == id)
}

/// "Zelda, The - Link (USA) (Rev 1)" as a title and its edition.
fn split_name(name: &str) -> (String, Option<String>) {
    let at = name.find(['(', '[']).unwrap_or(name.len());
    let mut title = name[..at].trim().to_string();
    for a in ["The", "A", "An"] {
        let end = format!(", {a}");
        if let Some(i) = title.find(&end).filter(|i| matches!(title[i + end.len()..].chars().next(), None | Some(' '))) {
            title = format!("{a} {}{}", &title[..i], &title[i + end.len()..]);
            break;
        }
    }
    if name[at..].contains("[T-En") || name[at..].contains("[T Eng") {
        return (title.replace(" - ", ": "), Some("English translation".into()));
    }
    let edition = name[at..].trim_start_matches(['(', '[']).split([')', ']']).next().filter(|e| !e.is_empty());
    (title.replace(" - ", ": "), edition.map(str::to_string))
}

/// One short genre from the databases' many spellings, such as "Action,Platformer,2D".
pub fn genre(raw: &str) -> String {
    let low = raw.to_lowercase();
    // The first match wins, so narrower genres come before the broad ones they're filed under.
    const GENRES: [(&str, &str); 30] = [
        ("action rpg", "Action RPG"),
        ("role-playing", "RPG"),
        ("rpg", "RPG"),
        ("pinball", "Pinball"),
        ("puzzle", "Puzzle"),
        ("beat", "Beat 'em up"),
        ("wrestling", "Wrestling"),
        ("fighting", "Fighting"),
        ("platform", "Platformer"),
        ("light gun", "Light gun"),
        ("lightgun", "Light gun"),
        ("shoot", "Shooter"),
        ("racing", "Racing"),
        ("driving", "Racing"),
        ("run & gun", "Shooter"),
        ("fishing", "Sports"),
        ("sport", "Sports"),
        ("board", "Board and card"),
        ("card", "Board and card"),
        ("parlor", "Board and card"),
        ("casino", "Board and card"),
        ("gambling", "Board and card"),
        ("compilation", "Compilation"),
        ("strategy", "Strategy"),
        ("simulation", "Simulation"),
        ("education", "Educational"),
        ("music", "Music"),
        ("action adventure", "Action adventure"),
        ("adventure", "Adventure"),
        ("action", "Action"),
    ];
    GENRES.iter().find(|g| low.contains(g.0)).map_or_else(|| raw.replace(',', ", "), |g| g.1.to_string())
}

/// The folders games are kept in: `games.txt` in the data folder, one a line, or ~/Games.
pub fn roots(data: &Path) -> Vec<PathBuf> {
    let listed = listed(data, "games.txt");
    if listed.is_empty() {
        vec![dirs::home_dir().unwrap_or_default().join("Games")]
    } else {
        listed
    }
}

/// Drives and network folders games can be downloaded from: `sources.txt`, one a line.
pub fn sources(data: &Path) -> Vec<PathBuf> {
    listed(data, "sources.txt")
}

fn listed(data: &Path, file: &str) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(data.join(file)).unwrap_or_default();
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

fn secs(t: std::time::SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A file's name and size as one number, for spotting copies without holding a million names.
fn mark(name: &str, size: i64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (name.to_lowercase(), size).hash(&mut h);
    h.finish()
}

fn file_name(path: &str) -> &str {
    Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or(path)
}

/// Lists new and changed files and forgets missing ones, first on this device and then in `sources`. A folder that
/// isn't there (an unplugged drive) is left alone.
pub fn scan(db: &mut Connection, roots: &[PathBuf], sources: &[PathBuf]) -> Result<usize> {
    let run = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64;
    let by_ext: HashMap<&str, &System> = SYSTEMS.iter().flat_map(|s| s.exts.iter().map(move |e| (*e, s))).collect();
    let mut changed = 0;
    let mut have = std::collections::HashSet::new();
    for (root, local) in roots.iter().map(|r| (r, true)).chain(sources.iter().map(|r| (r, false))) {
        if !root.is_dir() {
            continue;
        }
        if !local && have.is_empty() {
            let mut q = db.prepare("SELECT path,size FROM game WHERE local=1")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                have.insert(mark(file_name(r.get_ref(0)?.as_str()?), r.get(1)?));
            }
        }
        let mut tx = db.transaction()?;
        let mut broken = false;
        for (n, entry) in walkdir::WalkDir::new(root).follow_links(true).into_iter().enumerate() {
            let Ok(entry) = entry else {
                broken = true;
                continue;
            };
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
            let Some(system) = by_ext.get(ext.as_str()).filter(|_| entry.file_type().is_file()) else { continue };
            let (Ok(meta), Some(p)) = (entry.metadata(), path.to_str()) else { continue };
            let modified = meta.modified().map_or(0, secs);
            let size = meta.len() as i64;
            // Already downloaded, or put on the device by hand.
            if !local && have.contains(&mark(file_name(p), size)) {
                continue;
            }
            let same = tx
                .prepare_cached("UPDATE game SET seen=? WHERE path=? AND size=? AND modified=?")?
                .execute(params![run, p, size, modified])?;
            if same == 0 {
                let (title, edition) = split_name(path.file_stem().and_then(|s| s.to_str()).unwrap_or(p));
                tx.prepare_cached(
                    "INSERT INTO game(path,title,sort,system,edition,size,modified,seen,local) VALUES(?,?,?,?,?,?,?,?,?)
                    ON CONFLICT(path) DO UPDATE SET size=excluded.size,modified=excluded.modified,seen=excluded.seen,state=0",
                )?
                .execute(params![p, title, sort_key(&title), system.id, edition, size, modified, run, local])?;
                changed += 1;
            }
            // Short transactions keep the library usable during a long scan.
            if n % 2000 == 1999 {
                tx.commit()?;
                tx = db.transaction()?;
            }
        }
        if !broken {
            let under = format!("{}{}", root.display(), std::path::MAIN_SEPARATOR);
            changed += tx.execute(
                "DELETE FROM game WHERE seen<>? AND local=? AND substr(path,1,length(?))=?",
                params![run, local, under, under],
            )?;
        }
        tx.commit()?;
    }
    Ok(changed)
}

/// Copies a game from its source to this device. `step` hears how far along it is and stops it by returning false;
/// a stopped or failed copy leaves nothing behind.
pub fn download(db: &mut Connection, id: u32, root: &Path, mut step: impl FnMut(f32) -> bool) -> Result<bool> {
    use std::io::{Read, Write};
    let (from, system): (String, String) =
        db.query_row("SELECT path,system FROM game WHERE id=? AND local=0", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut src = std::fs::File::open(&from).context("Its drive or network folder isn't connected")?;
    let size = src.metadata()?.len();
    let dir = root.join(&system);
    std::fs::create_dir_all(&dir).context("Couldn't make a folder for it")?;
    let to = dir.join(file_name(&from));
    anyhow::ensure!(!to.exists(), "A file with this name is already on this device");
    let part = dir.join(format!("{}.part", file_name(&from)));
    let mut copy = || -> Result<bool> {
        let mut out = std::fs::File::create(&part)?;
        let mut buf = vec![0u8; 1 << 20];
        let mut done = 0u64;
        loop {
            let n = src.read(&mut buf).context("The download was interrupted")?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).context("Couldn't save it. Is this device full?")?;
            done += n as u64;
            if !step(done as f32 / size.max(1) as f32) {
                return Ok(false);
            }
        }
        anyhow::ensure!(done == size, "The download was interrupted");
        out.sync_all()?;
        std::fs::rename(&part, &to)?;
        Ok(true)
    };
    let done = copy();
    if !matches!(done, Ok(true)) {
        let _ = std::fs::remove_file(&part);
        return done;
    }
    let path = to.to_str().context("This file's name can't be read")?;
    let modified = std::fs::metadata(&to)?.modified().map_or(0, secs);
    let tx = db.transaction()?;
    // A scan may have met the new file first.
    tx.execute("DELETE FROM game WHERE path=? AND id<>?", params![path, id])?;
    tx.execute(
        "UPDATE game SET path=?,origin=?,local=1,state=0,size=?,modified=? WHERE id=?",
        params![path, from, size as i64, modified, id],
    )?;
    tx.commit()?;
    tag(db, 1, Some(id))?;
    Ok(true)
}

/// Deletes a downloaded game's file, only while its source still has it. Saves are kept.
pub fn remove(db: &Connection, id: u32) -> Result<()> {
    let (path, origin, size): (String, String, i64) = db.query_row(
        "SELECT path,origin,size FROM game WHERE id=? AND local=1 AND origin IS NOT NULL",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let there = std::fs::metadata(&origin).ok().filter(|m| m.len() as i64 == size);
    let there = there.context("Connect the drive it came from first, so you can get it back")?;
    std::fs::remove_file(&path).context("Couldn't delete its file")?;
    db.execute("DELETE FROM game WHERE path=? AND id<>?", params![origin, id])?;
    db.execute(
        "UPDATE game SET path=?,origin=NULL,local=0,modified=? WHERE id=?",
        params![origin, there.modified().map_or(0, secs), id],
    )?;
    Ok(())
}

fn hashes(path: &Path) -> Result<Vec<String>> {
    let data = std::fs::read(path)?;
    let hex = |b: &[u8]| Sha1::digest(b).iter().map(|b| format!("{b:02X}")).collect::<String>();
    let mut out = vec![hex(&data)];
    // Databases list some dumps without the header a copier or emulator added.
    if data.starts_with(b"NES\x1a") {
        out.push(hex(&data[16..]));
    } else if data.len() % 1024 == 512 {
        out.push(hex(&data[512..]));
    }
    Ok(out)
}

/// Tags up to `n` waiting games, or just `only`; returns how many it got through. Games still in a source are known by
/// name alone: reading a million files over a network to hash them would take days.
pub fn tag(db: &mut Connection, n: usize, only: Option<u32>) -> Result<usize> {
    let todo: Vec<(i64, String, String, bool)> = db
        .prepare_cached("SELECT id,path,system,local FROM game WHERE state=0 AND (?2 IS NULL OR id=?2) LIMIT ?1")?
        .query_map(params![n as i64, only], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    // Read outside the transaction, so a slow drive doesn't hold up the library.
    let read: Vec<_> = todo
        .iter()
        .map(|(_, p, _, local)| if *local { hashes(Path::new(p)).unwrap_or_default() } else { vec![] })
        .collect();
    let tx = db.transaction()?;
    for ((id, path, sys, _), sums) in todo.iter().zip(read) {
        const COLS: &str = "SELECT name,genre,developer,publisher,year,players,art,system FROM known";
        type Known = (String, [Option<String>; 3], Option<i64>, Option<String>, Option<String>, String);
        let row = |r: &rusqlite::Row| -> rusqlite::Result<Known> {
            Ok((r.get(0)?, [r.get(1)?, r.get(2)?, r.get(3)?], r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
        };
        let mut hit = None;
        for sum in &sums {
            hit = tx.prepare_cached(&format!("{COLS} WHERE sha1=?"))?.query_row([sum], row).optional()?;
            if hit.is_some() {
                break;
            }
        }
        let mut state = 1;
        if hit.is_none() {
            state = 2;
            let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
            hit = tx
                .prepare_cached(&format!("{COLS} WHERE system=? AND name=? LIMIT 1"))?
                .query_row([sys.as_str(), stem], row)
                .optional()?;
        }
        let sum = sums.first();
        if let Some((name, [genre, developer, publisher], year, players, art, system)) = hit {
            let (title, edition) = split_name(&name);
            tx.prepare_cached(
                "UPDATE game SET title=?,sort=?,edition=?,genre=?,developer=?,publisher=?,year=?,players=?,
                art=COALESCE(art,?),system=?,sha1=?,state=?,rank=COALESCE(rank,?) WHERE id=?",
            )?
            .execute(params![
                title, sort_key(&title), edition, genre, developer, publisher, year, players, art, system, sum, state,
                rank(&system, &title, None), id
            ])?;
        } else {
            tx.prepare_cached("UPDATE game SET sha1=?,state=3 WHERE id=?")?.execute(params![sum, id])?;
        }
    }
    tx.commit()?;
    Ok(todo.len())
}

/// Loads the libretro hash databases (clrmamepro) that games are recognised by. `dir` holds `nes.dat`,
/// `nes-genre.dat`, `nes-art.json` and so on.
pub fn load_known(db: &mut Connection, dir: &Path) -> Result<usize> {
    let tx = db.transaction()?;
    let mut n = 0;
    for s in SYSTEMS {
        let low = s.id.to_lowercase();
        let read = |f: String| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
        let mut extra: HashMap<String, HashMap<&str, String>> = HashMap::new();
        for (file, key) in [
            ("genre", "genre"),
            ("developer", "developer"),
            ("publisher", "publisher"),
            ("releaseyear", "releaseyear"),
            ("maxusers", "users"),
        ] {
            let mut value = None;
            for line in read(format!("{low}-{file}.dat")).lines().map(str::trim) {
                if let Some(v) = line.strip_prefix(key).filter(|v| v.starts_with(' ')) {
                    value = Some(v.trim().trim_matches('"').to_string());
                } else if let (Some(crc), Some(v)) = (field(line, "crc"), value.take()) {
                    extra.entry(crc.to_uppercase()).or_default().insert(key, v);
                }
            }
        }
        let art: serde_json::Value = serde_json::from_str(&read(format!("{low}-art.json"))).unwrap_or_default();
        let art: std::collections::HashSet<&str> = art["tree"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["path"].as_str()?.strip_prefix("Named_Boxarts/")?.strip_suffix(".png"))
            .collect();
        // A release without its own cover borrows one from another region, American if there is one.
        let mut alike: HashMap<String, &str> = HashMap::new();
        for a in art.iter().filter(|a| !a.contains('[')) {
            let best = alike.entry(sort_key(&split_name(a).0)).or_insert(a);
            if (!a.contains("(USA"), *a) < (!best.contains("(USA"), *best) {
                *best = a;
            }
        }
        let mut name = String::new();
        for line in read(format!("{low}.dat")).lines().map(str::trim) {
            if let Some(v) = line.strip_prefix("name ") {
                name = v.trim().trim_matches('"').to_string();
            } else if let Some(sha) = line.strip_prefix("rom ").and_then(|l| field(l, "sha1")) {
                let more = field(line, "crc").and_then(|c| extra.get(&c.to_uppercase()));
                let get = |k| more.and_then(|m| m.get(k));
                let safe = art_name(&name);
                let own = art.get(safe.as_str()).copied();
                let url = own.or_else(|| alike.get(&sort_key(&split_name(&safe).0)).copied()).map(|a| format!("{}/{a}", s.art));
                let year = get("releaseyear").and_then(|y| y.parse::<i64>().ok());
                tx.prepare_cached("INSERT OR REPLACE INTO known VALUES(?,?,?,?,?,?,?,?,?,NULL)")?.execute(params![
                    sha.to_uppercase(), s.id, name, get("genre").map(|g| genre(g)), get("developer"), get("publisher"), year,
                    get("users"), url
                ])?;
                n += 1;
            }
        }
    }
    tx.commit()?;
    let descriptions = dir.join("openvgdb.sqlite");
    if descriptions.exists() {
        db.execute("ATTACH ? AS vg", [descriptions.to_string_lossy()])?;
        db.execute_batch(
            "CREATE TEMP TABLE told AS SELECT upper(o.romHashSHA1) sha1, max(r.releaseDescription) said
                FROM vg.ROMs o JOIN vg.RELEASES r ON r.romID=o.romID
                WHERE r.releaseDescription<>'' AND o.romHashSHA1<>'' GROUP BY 1;
            CREATE INDEX told_sha1 ON told(sha1);
            UPDATE known SET summary=(SELECT said FROM told WHERE told.sha1=known.sha1);
            DROP TABLE told;",
        )?;
        db.execute("DETACH vg", [])?;
    }
    Ok(n)
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut parts = line.split_whitespace();
    parts.find(|p| *p == key)?;
    parts.next()
}

/// Where a retro game places in lists. `rated` is its score and how many gave one. Most games haven't been looked up,
/// so how well known one is counts too, and stands alone until then.
pub fn rank(system: &str, title: &str, rated: Option<(i64, i64)>) -> Option<i64> {
    static FAME: OnceLock<HashMap<(&str, String), i64>> = OnceLock::new();
    let all = FAME.get_or_init(|| {
        include_str!("../assets/fame.tsv")
            .lines()
            .filter_map(|l| {
                let mut parts = l.split('\t');
                let (system, title, n) = (parts.next()?, parts.next()?, parts.next()?.parse::<i64>().ok()?);
                Some(((system, sort_key(&split_name(title).0)), 600 + 300 * n / (n + 60)))
            })
            .collect()
    });
    let fame = all.get(&(self::system(system)?.id, sort_key(title))).copied();
    // Stars run lower than Steam's percentages, so they're raised to compare.
    let Some(stars) = rated.map(|(score, votes)| crate::db::rank((score + 10).min(100), votes)) else { return fame };
    Some((stars + fame.unwrap_or(600)) / 2)
}

/// Places every retro game.
pub fn weigh(db: &Connection) -> Result<()> {
    let mut q = db.prepare("SELECT id,system,title,score FROM game WHERE system<>'STEAM'")?;
    let mut set = db.prepare("UPDATE game SET rank=? WHERE id=?")?;
    let mut rows = q.query([])?;
    let mut all: Vec<(i64, i64)> = Vec::new();
    while let Some(r) = rows.next()? {
        let (system, title, score): (String, String, Option<i64>) = (r.get(1)?, r.get(2)?, r.get(3)?);
        if let Some(n) = rank(&system, &title, score.map(|s| (s, 100))) {
            all.push((n, r.get(0)?));
        }
    }
    for (n, id) in all {
        set.execute([n, id])?;
    }
    Ok(())
}
