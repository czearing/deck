//! An offline guide to nearly every console, computer and arcade game, made from the LaunchBox Games Database. It's
//! fetched whole now and then rather than asked about one game at a time, so a library of any size is described at once.
//! Only what Deck shows is kept, and descriptions only for systems in the library: they're most of its size.
use crate::look::{apart, halves, terms, FEWEST};
use crate::{pc, tag};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const FROM: &str = "https://gamesdb.launchbox-app.com/Metadata.zip";
const PICTURES: &str = "https://images.launchbox-app.com/";
const MONTH: i64 = 30 * 86_400;
/// Goes up when more is kept of the guide, or `SYSTEMS` grows.
const FORMAT: i64 = 1;
/// Letters of a description that are kept.
const LONGEST: usize = 6000;

pub fn key(title: &str) -> String {
    terms(title).concat()
}

fn squeeze(text: &str) -> Vec<u8> {
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let _ = z.write_all(text.as_bytes());
    z.finish().unwrap_or_default()
}

/// Whether the guide is missing or could be out of date.
pub fn due(db: &Connection) -> Result<bool> {
    let was = kept(db)?;
    let have = systems(db)?;
    let old = was.format != FORMAT || was.next < chrono::Utc::now().timestamp();
    Ok(!have.is_empty() && (old || !have.is_subset(&was.systems)))
}

/// The systems in the library.
fn systems(db: &Connection) -> Result<HashSet<String>> {
    let mut have = HashSet::new();
    let mut last = String::new();
    // From one to the next in the index, without reading every game.
    while let Some(s) =
        db.query_row("SELECT min(system) FROM game WHERE system>?", [&last], |r| r.get::<_, Option<String>>(0))?
    {
        last.clone_from(&s);
        if s != "STEAM" {
            have.insert(filed(&s).into());
        }
    }
    Ok(have)
}

/// Whether there's a guide at all yet.
pub fn any(db: &Connection) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM guide)", [], |r| r.get(0))?)
}

/// What's remembered about the guide.
#[derive(Default)]
struct Kept {
    format: i64,
    /// When to look for another.
    next: i64,
    /// Which one it is.
    tag: String,
    /// Those whose descriptions are in it.
    systems: HashSet<String>,
}

fn kept(db: &Connection) -> Result<Kept> {
    let v: Option<String> = db.query_row("SELECT value FROM kept WHERE name='guide'", [], |r| r.get(0)).optional()?;
    let v: serde_json::Value = v.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    Ok(Kept {
        format: v["format"].as_i64().unwrap_or(0),
        next: v["next"].as_i64().unwrap_or(0),
        tag: v["tag"].as_str().unwrap_or("").into(),
        systems: v["systems"].as_array().into_iter().flatten().filter_map(|s| Some(s.as_str()?.to_string())).collect(),
    })
}

fn keep(db: &Connection, wait: i64, tag: &str, systems: &HashSet<String>) -> Result<()> {
    let next = chrono::Utc::now().timestamp() + wait;
    let value = serde_json::json!({ "format": FORMAT, "next": next, "tag": tag, "systems": systems }).to_string();
    db.execute("INSERT OR REPLACE INTO kept VALUES('guide',?)", [value])?;
    Ok(())
}

/// Fetches the guide if there's a newer one and describes the library from it. `ready` holds it back until it's a good
/// time. Returns how many games are in it, if it's new.
pub fn renew(db: &mut Connection, data: &Path, ready: &dyn Fn()) -> Result<Option<usize>> {
    if !due(db)? {
        return Ok(None);
    }
    ready();
    let was = kept(db)?;
    let have = systems(db)?;
    let head = ureq::head(FROM).set("User-Agent", "deck/0.1").timeout(Duration::from_secs(30)).call()?;
    let tag: String =
        head.header("etag").or(head.header("last-modified")).unwrap_or("").replace(char::is_whitespace, "");
    let size: u64 = head.header("content-length").and_then(|n| n.parse().ok()).context("no size for the guide")?;
    if was.format == FORMAT && was.tag == tag && have.is_subset(&was.systems) && any(db)? {
        keep(db, MONTH, &tag, &was.systems)?;
        return Ok(None);
    }
    let file = download(data, &tag, size, ready)?;
    let how = read(db, &file, &have, ready);
    let _ = std::fs::remove_file(&file);
    match how {
        Ok(n) => {
            keep(db, MONTH, &tag, &have)?;
            fit_all(db)?;
            Ok(Some(n))
        }
        Err(e) => {
            // Fetching it again right away would only fail again.
            keep(db, 86_400, if was.format == FORMAT { &was.tag } else { "" }, &have)?;
            Err(e)
        }
    }
}

/// Carries on where it left off, as long as the site still has the same one.
fn download(data: &Path, tag: &str, size: u64, ready: &dyn Fn()) -> Result<PathBuf> {
    let name: String = tag.chars().filter(|c| c.is_alphanumeric()).collect();
    let to = data.join(format!("guide-{name}.zip"));
    for f in std::fs::read_dir(data)?.flatten() {
        let n = f.file_name().to_string_lossy().into_owned();
        if n.starts_with("guide-") && n.ends_with(".zip") && f.path() != to {
            let _ = std::fs::remove_file(f.path());
        }
    }
    let mut out = std::fs::OpenOptions::new().create(true).append(true).open(&to)?;
    let mut buf = vec![0u8; 1 << 18];
    let mut tries = 0;
    let mut have = out.metadata()?.len();
    while have < size {
        ready();
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(30))
            .timeout_read(Duration::from_secs(30))
            .build();
        let got = agent.get(FROM).set("User-Agent", "deck/0.1").set("Range", &format!("bytes={have}-")).call();
        let before = have;
        if let Ok(res) = got {
            if res.status() != 206 {
                out.set_len(0)?;
                have = 0;
            }
            let mut from = res.into_reader();
            while let Ok(n @ 1..) = from.read(&mut buf) {
                out.write_all(&buf[..n])?;
                have += n as u64;
                ready();
            }
        }
        tries = if have > before { 0 } else { tries + 1 };
        ensure!(tries < 3, "the guide's download was interrupted");
        if have < size {
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    if have != size {
        drop(out);
        std::fs::remove_file(&to)?;
        anyhow::bail!("the guide changed during its download");
    }
    Ok(to)
}

/// Hears each record of a LaunchBox list: its kind and its fields.
fn records(from: impl Read, mut hear: impl FnMut(&str, &HashMap<String, String>) -> Result<()>) -> Result<()> {
    let mut from = BufReader::with_capacity(1 << 18, from);
    let mut line = String::new();
    let mut kind = String::new();
    let mut fields: HashMap<String, String> = HashMap::new();
    loop {
        line.clear();
        if from.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let Some(name) =
            line.trim_start().strip_prefix('<').and_then(|l| l.split(['>', ' ', '/']).next()).map(str::to_string)
        else {
            continue;
        };
        if kind.is_empty() {
            if !name.is_empty() && !name.starts_with('?') && name != "LaunchBox" {
                kind = name;
                fields.clear();
            }
            continue;
        }
        if name.is_empty() {
            if line.trim() == format!("</{kind}>") {
                hear(&kind, &fields)?;
                kind.clear();
            }
            continue;
        }
        if line.trim_end().ends_with("/>") {
            continue;
        }
        let end = format!("</{name}>");
        // A description can run over many lines.
        while !line.contains(&end) {
            if from.read_line(&mut line)? == 0 {
                return Ok(());
            }
        }
        let open = line.find('>').map_or(0, |i| i + 1);
        let mut text = line[open..line.find(&end).unwrap_or(line.len()).max(open)].trim().to_string();
        if text.contains('&') {
            for (a, b) in
                [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&#xD;", ""), ("&amp;", "&")]
            {
                text = text.replace(a, b);
            }
        }
        if !text.is_empty() {
            fields.insert(name, text);
        }
    }
}

/// How well a cover from `region` suits.
fn suits(region: Option<&String>) -> u8 {
    match region.map(String::as_str) {
        Some("North America" | "United States") => 4,
        Some("World") => 3,
        None => 2,
        Some("Europe" | "United Kingdom") => 1,
        _ => 0,
    }
}

const TABLES: &str = "CREATE TABLE fresh.guide(id INTEGER PRIMARY KEY, name TEXT, year INTEGER, genre TEXT, developer TEXT,
        publisher TEXT, players TEXT, score INTEGER, votes INTEGER, cover TEXT, more BLOB);
    CREATE TABLE fresh.called(system TEXT, name TEXT, guide INTEGER, edition TEXT, PRIMARY KEY(system, name, guide)) WITHOUT ROWID;";

/// Replaces the guide with the one in `file`. It's put together to one side, so the library is only held up at the end.
fn read(db: &mut Connection, file: &Path, have: &HashSet<String>, ready: &dyn Fn()) -> Result<usize> {
    db.execute("ATTACH '' AS fresh", [])?;
    let how = db.execute_batch(TABLES).map_err(Into::into).and_then(|_| build(db, file, have, ready));
    let how = how.and_then(|n| {
        // A list this short means it wasn't understood.
        ensure!(n > 20_000, "the guide only has {n} games");
        let tx = db.transaction()?;
        tx.execute_batch(
            "DELETE FROM main.guide; INSERT INTO main.guide SELECT * FROM fresh.guide;
            DELETE FROM main.called; INSERT INTO main.called SELECT * FROM fresh.called;",
        )?;
        tx.commit()?;
        Ok(n)
    });
    db.execute("DETACH fresh", [])?;
    let _ = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    how
}

fn build(db: &mut Connection, file: &Path, have: &HashSet<String>, ready: &dyn Fn()) -> Result<usize> {
    let systems: HashMap<&str, &str> = tag::SYSTEMS.iter().flat_map(|s| s.listed.iter().map(|l| (*l, filed(s.id)))).collect();
    let mut zip = zip::ZipArchive::new(std::fs::File::open(file)?)?;
    let tx = db.transaction()?;
    let mut of: HashMap<i64, &str> = HashMap::new();
    let mut told: HashMap<i64, String> = HashMap::new();
    let mut covers: HashMap<i64, (u8, String)> = HashMap::new();
    let mut shots: HashMap<i64, Vec<String>> = HashMap::new();
    // Arcade games by name, for the files that go by a code.
    let mut arcade: HashMap<String, (i64, i64)> = HashMap::new();
    let call = |system: &str, name: &str, id: i64, edition: Option<String>| -> Result<()> {
        if !name.is_empty() {
            tx.prepare_cached("INSERT OR IGNORE INTO fresh.called VALUES(?,?,?,?)")?
                .execute(params![system, name, id, edition])?;
        }
        Ok(())
    };
    // Ports are of games on any system, so theirs are described too.
    let mut ports: HashSet<String> = HashSet::new();
    let data = tag::folder(&tx);
    for path in tx.prepare("SELECT path FROM game WHERE system=?")?.query_map([pc::ID], |r| r.get::<_, String>(0))? {
        ports.extend(pc::name(&data, &path?).tries.iter().map(|t| self::key(t)));
    }
    let mut ported: HashSet<i64> = HashSet::new();
    let mut seen = 0u32;
    records(zip.by_name("Metadata.xml")?, |kind, f| {
        seen += 1;
        if seen.is_multiple_of(20_000) {
            ready();
        }
        let Some(id) = f.get("DatabaseID").and_then(|n| n.parse::<i64>().ok()) else {
            return Ok(());
        };
        match kind {
            "Game" => {
                let (Some(name), Some(system)) =
                    (f.get("Name"), f.get("Platform").and_then(|p| systems.get(p.as_str())))
                else {
                    return Ok(());
                };
                let votes: i64 = f.get("CommunityRatingCount").and_then(|n| n.parse().ok()).unwrap_or(0);
                let stars: Option<f64> = f.get("CommunityRating").and_then(|n| n.parse().ok());
                let score =
                    stars.filter(|_| votes >= FEWEST as i64).map(|s| (s * 20.0).round().clamp(0.0, 100.0) as i64);
                let year = f.get("ReleaseDate").or(f.get("ReleaseYear")).and_then(|d| d.get(..4)?.parse::<i64>().ok());
                tx.prepare_cached("INSERT OR REPLACE INTO fresh.guide VALUES(?,?,?,?,?,?,?,?,?,NULL,NULL)")?.execute(
                    params![
                        id,
                        name,
                        year,
                        f.get("Genres").map(|g| tag::genre(&g.replace("; ", ","))),
                        f.get("Developer"),
                        f.get("Publisher"),
                        f.get("MaxPlayers").filter(|n| *n != "0"),
                        score,
                        votes
                    ],
                )?;
                let key = key(name);
                call(system, &key, id, None)?;
                if *system == "ARC" {
                    let best = arcade.entry(key).or_insert((id, votes));
                    if votes > best.1 {
                        *best = (id, votes);
                    }
                }
                of.insert(id, system);
                if ports.contains(&self::key(name)) {
                    ported.insert(id);
                }
                if let Some(t) = f.get("Overview").filter(|_| have.contains(*system) || ported.contains(&id)) {
                    told.insert(id, t.chars().take(LONGEST).collect());
                }
            }
            "GameAlternateName" => {
                if let (Some(system), Some(name)) = (of.get(&id), f.get("AlternateName")) {
                    let key = key(name);
                    call(system, &key, id, None)?;
                    if *system == "ARC" {
                        arcade.entry(key).or_insert((id, 0));
                    }
                }
            }
            "GameImage" if of.contains_key(&id) => {
                let (Some(file), Some(kind)) = (f.get("FileName"), f.get("Type")) else {
                    return Ok(());
                };
                let suits = suits(f.get("Region"));
                match kind.as_str() {
                    "Box - Front" | "Advertisement Flyer - Front" => {
                        // A flyer is all most arcade games have.
                        let suits = if kind == "Box - Front" { suits + 10 } else { suits };
                        if covers.get(&id).is_none_or(|c| suits > c.0) {
                            covers.insert(id, (suits, file.clone()));
                        }
                    }
                    "Screenshot - Gameplay" if have.contains(of[&id]) || ported.contains(&id) => {
                        let all = shots.entry(id).or_default();
                        if all.len() < 2 {
                            all.push(file.clone());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    for id in of.keys() {
        let more = format!(
            "{}\n\n{}",
            shots.get(id).map(|s| s.join("\n")).unwrap_or_default(),
            told.get(id).map_or("", |s| s)
        );
        let more = Some(more).filter(|m| m.len() > 2).map(|m| squeeze(&m));
        tx.prepare_cached("UPDATE fresh.guide SET cover=?,more=? WHERE id=?")?.execute(params![
            covers.get(id).map(|c| &c.1),
            more,
            id
        ])?;
    }
    // Arcade files are named by code. A game LaunchBox doesn't list still has a name and year here.
    let mut made: HashMap<String, i64> = HashMap::new();
    let mut own: HashSet<i64> = HashSet::new();
    records(zip.by_name("Mame.xml")?, |_, f| {
        let (Some(file), Some(name)) = (f.get("FileName"), f.get("Name")) else {
            return Ok(());
        };
        let yes = |k: &str| f.get(k).is_some_and(|v| v == "true");
        if yes("IsMechanical") || yes("IsFruit") {
            return Ok(());
        }
        let key = key(name);
        let id = match arcade.get(&key).map(|a| a.0).or_else(|| made.get(&key).copied()) {
            Some(id) => id,
            None => {
                let id = -(made.len() as i64) - 1;
                made.insert(key, id);
                own.insert(id);
                tx.prepare_cached("INSERT INTO fresh.guide VALUES(?,?,?,?,NULL,?,NULL,NULL,0,NULL,NULL)")?.execute(
                    params![
                        id,
                        name,
                        f.get("Year").and_then(|y| y.parse::<i64>().ok()),
                        f.get("Genre").map(|g| tag::genre(g)),
                        f.get("Publisher")
                    ],
                )?;
                id
            }
        };
        let edition = f.get("Version").and_then(|v| crate::versions::edition(v));
        call("ARC", &format!("@{}", file.to_lowercase()), id, edition)
    })?;
    tx.commit()?;
    Ok(of.len() + own.len())
}

/// The system a game is under in the guide, where every arcade board is one.
fn filed(system: &str) -> &str {
    if tag::arcade(system) { "ARC" } else { system }
}

/// Systems whose games one list or the other may have put with this one's.
fn near(system: &str) -> &'static [&'static str] {
    match system {
        "GB" => &["GBC"],
        "GBC" => &["GB"],
        "NES" => &["FDS"],
        "FDS" => &["NES"],
        "PCE" => &["PCECD", "SGX"],
        "PCECD" | "SGX" => &["PCE"],
        "NGP" => &["NGPC"],
        "NGPC" => &["NGP"],
        "WS" => &["WSC"],
        "WSC" => &["WS"],
        "NGCD" => &["ARC"],
        _ => &[],
    }
}

/// The game `title` is in the guide.
fn find(db: &Connection, system: &str, title: &str, year: Option<i64>, sure: bool) -> Result<Option<i64>> {
    let want = key(title);
    if want.is_empty() {
        return Ok(None);
    }
    for s in std::iter::once(system).chain(near(system).iter().copied()) {
        let mut q = db.prepare_cached("SELECT g.id,g.name,g.year,g.votes FROM called c JOIN guide g ON g.id=c.guide WHERE c.system=? AND c.name=?")?;
        let all = q
            .query_map([s, &want], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<Vec<(i64, String, Option<i64>, i64)>, _>>()?;
        let off = |y: Option<i64>| year.zip(y).map_or(3, |(a, b)| (a - b).abs());
        let best =
            all.into_iter().filter(|g| sure || off(g.2) <= 1).min_by_key(|g| (key(&g.1) != want, off(g.2) > 1, -g.3));
        if let Some(g) = best {
            return Ok(Some(g.0));
        }
    }
    Ok(None)
}

/// Whether two subtitles say much the same: "The Tribe" and "The Tribes", but not "Central America" and "South America".
fn kin(a: &str, b: &str) -> bool {
    let long = |s: &str| terms(halves(s).1).into_iter().filter(|w| w.chars().count() > 3).collect::<Vec<_>>();
    let (a, b) = (long(a), long(b));
    let start = |w: &str| w.chars().take(4).collect::<String>();
    let shared = a.iter().filter(|w| b.iter().any(|x| start(x) == start(w))).count();
    a.is_empty() || b.is_empty() || shared * 2 > a.len().min(b.len())
}

/// The likeliest game whose title starts the same, for subtitles that differ by a word or a country.
fn like(db: &Connection, system: &str, title: &str, year: Option<i64>) -> Result<Option<i64>> {
    let head = key(halves(title).0);
    if head.len() < 4 {
        return Ok(None);
    }
    let mut q = db.prepare_cached(
        "SELECT DISTINCT g.id,g.name,g.year,g.votes FROM called c JOIN guide g ON g.id=c.guide
        WHERE c.system=?1 AND c.name>=?2 AND c.name<?2||char(1114111) LIMIT 60",
    )?;
    let all = q
        .query_map([system, &head], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<Vec<(i64, String, Option<i64>, i64)>, _>>()?;
    let near = |y: Option<i64>| year.zip(y).is_some_and(|(a, b)| (a - b).abs() <= 1);
    let fits = all.into_iter().filter(|g| kin(title, &g.1)).filter_map(|g| Some((apart(title, &g.1)?, g)));
    // Without the year, only a nearly whole title or a numbered one will do.
    let sure = fits.filter(|(n, g)| matches!(n, 0 | 2 | 4) || near(g.2));
    Ok(sure.min_by_key(|(n, g)| (*n, !near(g.2), -g.3)).map(|(_, g)| g.0))
}

/// Names a game whose file only had a code for it.
fn name(db: &Connection, id: u32, guide: i64, edition: Option<String>) -> Result<()> {
    let name: String = db.prepare_cached("SELECT name FROM guide WHERE id=?")?.query_row([guide], |r| r.get(0))?;
    let was = crate::versions::family(db, id)?;
    let n = db
        .prepare_cached("UPDATE game SET title=?1,sort=?2,edition=?3 WHERE id=?4 AND title<>?1")?
        .execute(params![name, crate::db::sort_key(&name), edition, id])?;
    if n > 0 {
        crate::versions::settle_each(db, &was)?;
    }
    Ok(())
}

/// The game a program is, or is a port of.
fn port(db: &Connection, name: &pc::Name) -> Result<Option<i64>> {
    for title in &name.tries {
        let first = name.of.as_deref().or((!name.port).then_some(pc::ID));
        if let Some(n) = first.map_or(Ok(None), |s| find(db, s, title, None, true))? {
            return Ok(Some(n));
        }
        let mut best: Option<(i64, i64)> = None;
        for s in tag::SYSTEMS {
            if let Some(n) = find(db, s.id, title, None, true)? {
                let votes = db.prepare_cached("SELECT votes FROM guide WHERE id=?")?.query_row([n], |r| r.get(0))?;
                best = best.max(Some((votes, n)));
            }
        }
        if best.is_some() {
            return Ok(best.map(|b| b.1));
        }
    }
    like(db, pc::ID, &name.title, None)
}

/// Names a program after the game it is. One that turns out to be another game starts over.
fn program(db: &Connection, id: u32, path: &str, had: Option<i64>) -> Result<Option<i64>> {
    let name = pc::name(&tag::folder(db), path);
    let found = port(db, &name)?;
    let title = match found {
        Some(n) => db.query_row("SELECT name FROM guide WHERE id=?", [n], |r| r.get(0))?,
        None => name.title,
    };
    if had.is_some() && had != found {
        db.execute(
            "UPDATE game SET year=NULL,genre=NULL,developer=NULL,publisher=NULL,players=NULL,art=NULL,summary=NULL,
            score=NULL,rates=NULL,rank=NULL,looked=0 WHERE id=?",
            [id],
        )?;
        db.execute("DELETE FROM review WHERE game=?", [id])?;
    }
    let was = crate::versions::family(db, id)?;
    db.execute(
        "UPDATE game SET title=?1,sort=?2,edition=?3 WHERE id=?4 AND (title<>?1 OR edition IS NOT ?3)",
        params![title, crate::db::sort_key(&title), name.edition, id],
    )?;
    crate::versions::settle_each(db, &was)?;
    Ok(found)
}

/// The system of the game something is described as.
pub fn system_of(db: &Connection, id: u32) -> Result<Option<String>> {
    let sql = "SELECT system FROM called WHERE guide=(SELECT guide FROM game WHERE id=?) LIMIT 1";
    Ok(db.query_row(sql, [id], |r| r.get(0)).optional()?)
}

/// Describes a game from the guide.
pub fn fit(db: &Connection, id: u32) -> Result<()> {
    type Row = (String, String, String, Option<i64>, Option<i64>);
    let (path, title, system, year, had): Row = db
        .prepare_cached("SELECT path,title,system,year,guide FROM game WHERE id=?")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
    let system = filed(&system);
    let stem = Path::new(&path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut found = None;
    if system == pc::ID {
        found = program(db, id, &path, had)?;
    } else if system == "ARC" {
        let code: Option<(i64, Option<String>)> = db
            .prepare_cached("SELECT guide,edition FROM called WHERE system='ARC' AND name=? LIMIT 1")?
            .query_row([format!("@{}", stem.to_lowercase())], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((n, edition)) = code {
            found = Some(n);
            name(db, id, n, edition)?;
        }
    } else if let Some((short, v)) = stem.split_once("_v").filter(|p| p.1.starts_with(|c: char| c.is_ascii_digit())) {
        // Amiga games packed for a hard drive: "WingsOfFury_v1.0".
        found = find(db, system, short, year, true)?;
        if let Some(n) = found {
            name(db, id, n, Some(format!("v{}", v.replace('_', " · "))))?;
        }
    }
    if found.is_none() && system != pc::ID {
        let named = tag::split_name(stem).0;
        found = find(db, system, &title, year, true)?;
        if found.is_none() && named != title {
            found = find(db, system, &named, year, true)?;
        }
        // One list may leave the subtitle out, which only the year can vouch for.
        let (head, tail) = halves(&title);
        for part in [head, tail] {
            if found.is_none() && !tail.is_empty() {
                found = find(db, system, part, year, false)?;
            }
        }
        if found.is_none() {
            found = like(db, system, &title, year)?;
        }
    }
    let Some(n) = found else {
        if had.is_some() {
            db.execute("UPDATE game SET guide=NULL WHERE id=?", [id])?;
        }
        return Ok(());
    };
    let (score, votes): (Option<i64>, i64) = db
        .prepare_cached("SELECT score,votes FROM guide WHERE id=?")?
        .query_row([n], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let rates = score.map(|_| format!("{votes} players on LaunchBox"));
    let rank = score.map(|s| crate::db::rank(s, votes));
    // A cover guessed from the file's name may not be there.
    db.prepare_cached(
        "UPDATE game SET guide=g.id, score=COALESCE(g.score,game.score), rates=COALESCE(?3,rates), rank=COALESCE(?4,rank),
        art=CASE WHEN g.cover IS NULL OR (art IS NOT NULL AND (state<>3 OR art LIKE 'file:%')) THEN art ELSE ?5||g.cover END,
        year=COALESCE(game.year,g.year), players=COALESCE(game.players,g.players)
        FROM guide g WHERE g.id=?2 AND game.id=?1",
    )?
    .execute(params![id, n, rates, rank, PICTURES])?;
    // Apart from the rest, since these are searched and changing one is slower.
    db.prepare_cached(
        "UPDATE game SET genre=COALESCE(game.genre,g.genre), developer=COALESCE(game.developer,g.developer),
        publisher=COALESCE(game.publisher,g.publisher) FROM guide g
        WHERE g.id=?2 AND game.id=?1 AND ((game.genre IS NULL AND g.genre IS NOT NULL)
            OR (game.developer IS NULL AND g.developer IS NOT NULL) OR (game.publisher IS NULL AND g.publisher IS NOT NULL))",
    )?
    .execute(params![id, n])?;
    Ok(())
}

/// Describes the whole library, a little at a time so it stays usable.
fn fit_all(db: &mut Connection) -> Result<()> {
    let mut last = 0u32;
    loop {
        let some: Vec<u32> = db
            .prepare_cached("SELECT id FROM game WHERE id>? AND system<>'STEAM' AND state<>0 ORDER BY id LIMIT 1000")?
            .query_map([last], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let Some(end) = some.last() else {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            crate::versions::settle_all(&tx)?;
            return Ok(tx.commit()?);
        };
        last = *end;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        some.iter().try_for_each(|id| fit(&tx, *id))?;
        tx.commit()?;
    }
}

/// What the guide says about a game, out of its `more`.
pub fn about(more: Option<Vec<u8>>) -> String {
    let mut text = String::new();
    let read = flate2::read::DeflateDecoder::new(&more.unwrap_or_default()[..]).read_to_string(&mut text);
    read.ok().and_then(|_| text.split_once("\n\n")).map_or(String::new(), |t| t.1.to_string())
}

/// What the guide says about a game, and pictures of it.
pub fn more(db: &Connection, id: u32) -> Result<(Option<String>, Vec<String>)> {
    let raw: Option<Option<Vec<u8>>> = db
        .prepare_cached("SELECT g.more FROM game JOIN guide g ON g.id=game.guide WHERE game.id=?")?
        .query_row([id], |r| r.get(0))
        .optional()?;
    let mut text = String::new();
    if let Some(raw) = raw.flatten() {
        flate2::read::DeflateDecoder::new(&raw[..]).read_to_string(&mut text)?;
    }
    let (shots, told) = text.split_once("\n\n").unwrap_or(("", ""));
    let shots = shots.lines().filter(|l| !l.is_empty()).map(|l| format!("{PICTURES}{l}")).collect();
    Ok((Some(told.trim().to_string()).filter(|t| !t.is_empty()), shots))
}
