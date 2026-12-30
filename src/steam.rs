//! Steam, read from the client's own files: which games are owned and installed, their tags, ratings and art. No account
//! or key is needed. Steam itself installs and starts them.
use crate::db::{self, sort_key};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

/// Where Steam is installed, if it is.
pub fn dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let home = dirs::home_dir().unwrap_or_default();
        let mut at = vec![
            home.join("Library/Application Support/Steam"),
            home.join(".local/share/Steam"),
            home.join(".steam/steam"),
            PathBuf::from("C:\\Program Files (x86)\\Steam"),
        ];
        if cfg!(windows) {
            let out = crate::device::quiet("reg").args(["query", "HKCU\\Software\\Valve\\Steam", "/v", "SteamPath"]).output();
            let out = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            if let Some((_, p)) = out.split_once("REG_SZ") {
                at.insert(0, PathBuf::from(p.trim()));
            }
        }
        at.into_iter().find(|p| p.join("steamapps").is_dir())
    })
    .as_deref()
}

/// Valve's text format as JSON. Everything is a string or an object.
fn text(s: &str) -> Value {
    let mut tokens = Vec::new();
    let mut c = s.chars();
    while let Some(ch) = c.next() {
        match ch {
            '{' | '}' => tokens.push(Err(ch)),
            '"' => {
                let mut t = String::new();
                while let Some(ch) = c.next() {
                    match ch {
                        '"' => break,
                        '\\' => t.extend(c.next()),
                        _ => t.push(ch),
                    }
                }
                tokens.push(Ok(t));
            }
            _ => {}
        }
    }
    fn object(t: &mut std::vec::IntoIter<Result<String, char>>) -> Value {
        let mut m = Map::new();
        while let Some(Ok(k)) = t.next() {
            let v = match t.next() {
                Some(Ok(v)) => Value::String(v),
                Some(Err('{')) => object(t),
                _ => break,
            };
            m.insert(k.to_lowercase(), v);
        }
        Value::Object(m)
    }
    object(&mut tokens.into_iter())
}

fn read(path: &Path) -> Value {
    std::fs::read(path).map(|b| text(&String::from_utf8_lossy(&b))).unwrap_or_default()
}

fn number(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0)
}

/// The `common` section of each wanted app from Steam's cached store data: a folder of files in newer versions, one
/// `appinfo.vdf` in older ones.
fn info(cache: &Path, want: impl Fn(u32) -> bool) -> Result<HashMap<u32, Value>> {
    struct Bytes<'a>(&'a [u8], usize);
    impl<'a> Bytes<'a> {
        fn take(&mut self, n: usize) -> Result<&'a [u8]> {
            let s = self.0.get(self.1..self.1 + n).context("cut short")?;
            self.1 += n;
            Ok(s)
        }
        fn u32(&mut self) -> Result<u32> {
            Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
        }
        fn str(&mut self) -> Result<String> {
            let n = self.0[self.1..].iter().position(|b| *b == 0).context("cut short")?;
            let s = String::from_utf8_lossy(self.take(n)?).into_owned();
            self.1 += 1;
            Ok(s)
        }
        fn object(&mut self, names: Option<&[String]>) -> Result<Value> {
            let mut m = Map::new();
            loop {
                let kind = self.take(1)?[0];
                if kind == 8 {
                    return Ok(Value::Object(m));
                }
                let key = match names {
                    Some(n) => n.get(self.u32()? as usize).context("bad name")?.clone(),
                    None => self.str()?,
                };
                let v = match kind {
                    0 => self.object(names)?,
                    1 => self.str()?.into(),
                    2 => (self.u32()? as i32).into(),
                    7 => u64::from_le_bytes(self.take(8)?.try_into()?).into(),
                    k => bail!("unknown field type {k}"),
                };
                m.insert(key, v);
            }
        }
    }
    let mut out = HashMap::new();
    for f in std::fs::read_dir(cache.join("appinfo")).into_iter().flatten().flatten() {
        let all = std::fs::read(f.path())?;
        let mut b = Bytes(&all, 0);
        if b.u32()? != 0x0756_442A {
            continue;
        }
        b.take(12)?;
        let (count, index, names, text) = (b.u32()?, b.u32()? as usize, b.u32()?, b.u32()? as usize);
        b.take(12)?;
        let mut t = Bytes(&all, b.1 + index);
        let body = t.1 + text;
        let names = (0..names).map(|_| t.str()).collect::<Result<Vec<_>>>()?;
        for _ in 0..count {
            let (id, at, size, more) = (b.u32()?, b.u32()? as usize, b.u32()? as usize, b.u32()? as usize);
            b.take(more)?;
            if want(id) {
                // A checksum comes first.
                let app = Bytes(&all, body + at).take(size).and_then(|a| Bytes(a, 20).object(Some(&names)));
                if let Ok(mut v) = app {
                    out.insert(id, v["appinfo"]["common"].take());
                }
            }
        }
    }
    if !out.is_empty() {
        return Ok(out);
    }
    let all = std::fs::read(cache.join("appinfo.vdf"))?;
    let mut b = Bytes(&all, 0);
    let version = b.u32()?;
    b.u32()?;
    let (head, names) = match version {
        0x0756_4429 => {
            let at = u64::from_le_bytes(b.take(8)?.try_into()?) as usize;
            let mut t = Bytes(&all, at);
            let n = t.u32()?;
            (60, Some((0..n).map(|_| t.str()).collect::<Result<Vec<_>>>()?))
        }
        0x0756_4428 => (60, None),
        v => bail!("appinfo version {v:x} isn't known"),
    };
    loop {
        let id = b.u32()?;
        if id == 0 {
            return Ok(out);
        }
        let size = b.u32()? as usize;
        let body = b.take(size)?;
        if want(id) {
            if let Ok(mut v) = Bytes(body, head).object(names.as_deref()) {
                out.insert(id, v["appinfo"]["common"].take());
            }
        }
    }
}

struct Installed {
    name: String,
    ready: bool,
    size: i64,
    home: PathBuf,
}

fn libraries(steam: &Path) -> Vec<PathBuf> {
    let list = read(&steam.join("steamapps/libraryfolders.vdf"));
    let mut out = vec![steam.join("steamapps")];
    for l in list["libraryfolders"].as_object().into_iter().flat_map(|o| o.values()) {
        if let Some(p) = l["path"].as_str() {
            let p = Path::new(p).join("steamapps");
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Where Steam puts what it installs.
pub fn commons() -> Vec<PathBuf> {
    dir().map(libraries).unwrap_or_default().into_iter().map(|l| l.join("common")).collect()
}

fn installed(steam: &Path) -> HashMap<u32, Installed> {
    let mut out = HashMap::new();
    let all = libraries(steam).into_iter().filter_map(|l| Some((std::fs::read_dir(&l).ok()?, l)));
    for (f, l) in all.flat_map(|(d, l)| d.flatten().map(move |f| (f, l.clone()))) {
        let name = f.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix("appmanifest_").and_then(|n| n.strip_suffix(".acf")?.parse().ok()) else {
            continue;
        };
        let a = &read(&f.path())["appstate"];
        let name = a["name"].as_str().unwrap_or("").to_string();
        let home = l.join("common").join(a["installdir"].as_str().unwrap_or("?"));
        out.insert(id, Installed { name, ready: number(&a["stateflags"]) & 4 != 0, size: number(&a["sizeondisk"]), home });
    }
    out
}

/// The folder of each installed game.
pub fn homes() -> Vec<(u32, PathBuf)> {
    dir().map(installed).unwrap_or_default().into_iter().map(|(id, i)| (id, i.home)).collect()
}

/// The signed-in account's settings: the ones Steam wrote last.
fn account(steam: &Path) -> Option<PathBuf> {
    let users = std::fs::read_dir(steam.join("userdata")).ok()?.flatten();
    users
        .map(|u| u.path().join("config/localconfig.vdf"))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max()
        .map(|x| x.1)
}

/// Whether Steam says a game runs on this device. Linux runs those for Windows too. A Mac runs no 32-bit ones since 2019,
/// which are those not marked otherwise.
fn fits(common: &Value) -> bool {
    let has = |key: &str, what: &str| common[key].as_str().is_some_and(|l| l.split(',').any(|o| o.trim() == what));
    if cfg!(target_os = "macos") {
        let apple = cfg!(target_arch = "aarch64") && has("osextended", "macosapplesilicon");
        has("oslist", "macos") && (apple || has("osextended", "macos64") || number(&common["osarch"]) == 64)
    } else {
        !cfg!(windows) || common["oslist"].as_str().is_none_or(|l| l.is_empty()) || has("oslist", "windows")
    }
}

/// Changes whenever a game is installed, removed or bought, so a sync can be skipped.
pub fn stamp() -> Vec<SystemTime> {
    let Some(steam) = dir() else { return vec![] };
    let files = libraries(steam).into_iter().chain(["appcache/appinfo.vdf", "appcache/appinfo"].map(|p| steam.join(p))).chain(account(steam));
    files.filter_map(|p| std::fs::metadata(p).ok()?.modified().ok()).collect()
}

fn genre(common: &Value) -> Option<&'static str> {
    // Broad labels such as Indie and Action come last, so a farming RPG isn't just "Indie".
    const GENRES: [(i64, &str); 11] = [
        (3, "RPG"),
        (2, "Strategy"),
        (9, "Racing"),
        (18, "Sports"),
        (28, "Simulation"),
        (29, "MMO"),
        (25, "Adventure"),
        (1, "Action"),
        (4, "Casual"),
        (23, "Indie"),
        (37, "Free to play"),
    ];
    let has: Vec<i64> = common["genres"].as_object()?.values().map(number).collect();
    GENRES.iter().find(|g| has.contains(&g.0)).map(|g| g.1)
}

fn made_by(common: &Value, kind: &str) -> Option<String> {
    let all = common["associations"].as_object()?.values();
    all.into_iter().find(|a| a["type"] == kind)?["name"].as_str().map(str::to_string)
}

fn asset(common: &Value, name: &str, usual: &str) -> String {
    common["library_assets_full"][name]["image"]["english"].as_str().unwrap_or(usual).to_string()
}

fn year(time: i64) -> Option<i64> {
    use chrono::Datelike;
    (time > 0).then(|| chrono::DateTime::from_timestamp(time, 0).map(|d| d.year() as i64)).flatten()
}

/// Brings the library in line with Steam's; returns how many games changed.
pub fn sync(db: &mut Connection) -> Result<usize> {
    let Some(steam) = dir() else { return Ok(0) };
    let here = installed(steam);
    let owned = account(steam).map(|p| read(&p)).unwrap_or_default();
    let owned = &owned["userlocalconfigstore"]["software"]["valve"]["steam"]["apps"];
    // When games were marked as unplayed, which counts until they're played again.
    let off: HashMap<String, i64> = db
        .prepare("SELECT substr(name,16),CAST(value AS INTEGER) FROM kept WHERE name GLOB 'unplayed:steam:*'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let played = |id: u32| {
        let id = id.to_string();
        let at = number(&owned[&id]["lastplayed"]);
        if off.get(&id).is_some_and(|off| at <= *off) { 0 } else { at }
    };
    let mut ids: Vec<u32> = owned.as_object().into_iter().flat_map(|o| o.keys()).filter_map(|k| k.parse().ok()).collect();
    ids.extend(here.keys());
    ids.sort_unstable();
    ids.dedup();
    // Steam clears its store cache when it updates. Until it's back, games already listed keep their details, and only
    // installed ones can be added.
    let info = info(&steam.join("appcache"), |id| ids.binary_search(&id).is_ok()).unwrap_or_else(|e| {
        eprintln!("steam: {e:#}");
        HashMap::new()
    });
    let blind = info.is_empty();
    let counted = counted(db)?;
    let tx = db.transaction()?;
    let mut changed = 0;
    let mut met = HashSet::new();
    for id in ids {
        let none = Value::Null;
        let c = info.get(&id).unwrap_or(&none);
        let on = here.get(&id);
        if blind {
            let (local, size) = (on.is_some_and(|i| i.ready), on.map_or(0, |i| i.size));
            let known = tx
                .prepare_cached("UPDATE game SET local=?1, size=?2, played=max(played,?3), unfit=unfit AND NOT ?1 WHERE path=?4")?
                .execute(params![local, size, played(id), format!("steam:{id}")])?;
            if known > 0 {
                changed += known;
                met.insert(format!("steam:{id}"));
                continue;
            }
        }
        let is_game = c["type"].as_str().map_or(on.is_some() && c.is_null(), |t| t.eq_ignore_ascii_case("game"));
        let Some(name) = c["name"].as_str().or(on.map(|i| i.name.as_str())).filter(|n| is_game && !n.is_empty()) else {
            continue;
        };
        let title: String = name.chars().filter(|c| !matches!(c, '™' | '®' | '©')).collect();
        let (players, critics) = (number(&c["review_percentage"]), number(&c["metacritic_score"]));
        // Steam's own verdict tells roughly how many reviews are behind its percentage.
        let votes = match number(&c["review_score"]) {
            9 => 5000,
            8 if players >= 95 => 150,
            0 | 7 => 0,
            _ => 2000,
        };
        let (players, votes) = counted.get(&id).copied().unwrap_or((players, votes));
        let Marks { score, rank, rates } = marks(players, votes, critics);
        let pad = match c["controller_support"].as_str() {
            Some("full") => Some("Full controller support"),
            Some("partial") => Some("Some controller support"),
            _ => None,
        };
        let released = [&c["original_release_date"], &c["steam_release_date"]].map(number).into_iter().find(|t| *t > 0);
        let path = format!("steam:{id}");
        changed += tx
            .prepare_cached(
                "INSERT INTO game(path,title,sort,system,year,genre,developer,publisher,series,art,size,state,local,played,
                score,rates,pad,rank) VALUES(?1,?2,?3,'STEAM',?4,?5,?6,?7,?8,?9,?10,1,?11,?12,?13,?14,?15,?16)
                ON CONFLICT(path) DO UPDATE SET title=excluded.title,sort=excluded.sort,year=excluded.year,
                genre=excluded.genre,developer=excluded.developer,publisher=excluded.publisher,series=excluded.series,
                art=excluded.art,size=excluded.size,local=excluded.local,played=max(played,excluded.played),
                score=excluded.score,rates=excluded.rates,pad=excluded.pad,
                rank=excluded.rank
                WHERE title<>excluded.title OR local<>excluded.local OR size<>excluded.size OR played<excluded.played
                OR score IS NOT excluded.score OR rank IS NOT excluded.rank OR pad IS NOT excluded.pad OR art IS NOT excluded.art OR genre IS NOT excluded.genre",
            )?
            .execute(params![
                path,
                title.trim(),
                sort_key(&title),
                year(released.unwrap_or(0)),
                genre(c),
                made_by(c, "developer"),
                made_by(c, "publisher"),
                made_by(c, "franchise"),
                format!("steam:{id}/{}", asset(c, "library_capsule", "library_600x900.jpg")),
                on.map_or(0, |i| i.size),
                on.is_some_and(|i| i.ready),
                played(id),
                score,
                rates,
                pad,
                rank
            ])?;
        tx.prepare_cached("UPDATE game SET shots=? WHERE path=? AND shots IS NULL")?.execute(params![
            format!("steam:{id}/{}", asset(c, "library_hero", "library_hero.jpg")),
            path
        ])?;
        // One that's installed runs somehow.
        let unfit = on.is_none() && !fits(c);
        tx.prepare_cached("UPDATE game SET unfit=?1 WHERE path=?2 AND unfit<>?1")?.execute(params![unfit, path])?;
        met.insert(path);
    }
    changed += crate::db::hide_unfit(&tx)?;
    let all: Vec<String> =
        tx.prepare("SELECT path FROM game WHERE system='STEAM'")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for path in all.iter().filter(|p| !met.contains(*p)) {
        changed += tx.execute("DELETE FROM game WHERE path=?", [path])?;
    }
    tx.commit()?;
    Ok(changed)
}

/// A picture's bytes, from Steam's cache when it has it. `art` is `<app>/<file>`.
pub fn picture(art: &str) -> Option<PathBuf> {
    let (id, file) = art.split_once('/')?;
    let cache = dir()?.join("appcache/librarycache").join(id);
    let whole = cache.join(file);
    if whole.exists() {
        return Some(whole);
    }
    let name = Path::new(file).file_name()?;
    std::fs::read_dir(cache).ok()?.flatten().map(|d| d.path().join(name)).find(|p| p.exists())
}

pub struct Marks {
    pub score: Option<i64>,
    pub rank: Option<i64>,
    pub rates: Option<String>,
}

/// A game's score is the share of players who recommend it, or the critics' when too few have said. `players` is that
/// share out of 100 and `votes` how many reviews are behind it. 0 is none.
pub fn marks(players: i64, votes: i64, critics: i64) -> Marks {
    const ENOUGH: i64 = 50;
    let players = (players > 0 && votes >= ENOUGH).then_some(players);
    let critics = (critics > 0).then_some(critics);
    // Critics score lower than players do, so theirs is raised to compare. They only place a game few have reviewed.
    let rank = players.map(|s| db::steam_rank(s, votes)).or(critics.map(|s| db::steam_rank((s + 8).min(100), 500)));
    let rates: Vec<String> =
        [players.map(|s| format!("Steam {s}%")), critics.map(|s| format!("Metacritic {s}"))].into_iter().flatten().collect();
    Marks {
        score: players.or(critics),
        rank,
        rates: (!rates.is_empty()).then(|| rates.join(" · ")),
    }
}

/// Real review totals of the games looked up so far. What Steam keeps on the device leaves out players who got the
/// game elsewhere, which for some is nearly everyone.
fn counted(db: &Connection) -> Result<HashMap<u32, (i64, i64)>> {
    let mut q = db.prepare(
        "SELECT substr(path,7), json_extract(body,'$.percent'), json_extract(body,'$.count') FROM review
        JOIN game ON id=game WHERE path LIKE 'steam:%' AND json_extract(body,'$.percent') IS NOT NULL",
    )?;
    let all = q.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?))))?;
    Ok(all.flatten().filter_map(|(id, n)| Some((id.parse().ok()?, n))).collect())
}
