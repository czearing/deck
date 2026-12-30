//! One game, many files: regions, languages, revisions, betas, translations and hacks of the same game on the same
//! system. One of them leads and is the one lists show; the others are `BEHIND` it, and are chosen on its page.
use crate::tag::file_name;
use anyhow::Result;
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::Path;

/// What `hidden` is for a version that another stands for. It's 1 for a game the user hid.
const BEHIND: i64 = 2;

pub struct Version {
    pub id: u32,
    pub name: String,
}

const LANGUAGES: [(&str, &str); 16] = [
    ("en", "English"),
    ("fr", "French"),
    ("de", "German"),
    ("es", "Spanish"),
    ("spa", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("br", "Brazilian"),
    ("nl", "Dutch"),
    ("sv", "Swedish"),
    ("pl", "Polish"),
    ("ru", "Russian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("chi", "Chinese"),
];

/// Regions as older lists write them.
const REGIONS: [(&str, &str); 13] = [
    ("U", "USA"),
    ("J", "Japan"),
    ("E", "Europe"),
    ("W", "World"),
    ("JU", "Japan, USA"),
    ("UE", "USA, Europe"),
    ("JUE", "World"),
    ("F", "France"),
    ("G", "Germany"),
    ("S", "Spain"),
    ("I", "Italy"),
    ("K", "Korea"),
    ("A", "Australia"),
];

/// Tags about the cartridge, which say nothing of the version.
const NOISE: [&str; 6] = ["c", "sgb enhanced", "gb compatible", "cgb+sgb enhanced", "rumble version", "ndsi enhanced"];

/// What a file's name says apart from its title: "(Japan) (Rev 1) [T-En by Someone v1.0] [n]" is
/// "English translation by Someone v1.0 · Japan · Rev 1".
pub fn edition(tags: &str) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = tags;
    while let Some(at) = rest.find(['(', '[']) {
        let square = rest[at..].starts_with('[');
        let inner = &rest[at + 1..];
        let Some(end) = inner.find(if square { ']' } else { ')' }) else { break };
        let (tag, low) = (inner[..end].trim(), inner[..end].trim().to_lowercase());
        rest = &inner[end + 1..];
        // Marks from old dumping tools: a letter, and which one it is.
        let mark = low.chars().next().filter(|_| low.chars().skip(1).all(|c| c.is_ascii_digit()));
        if let Some(t) = ["t-", "t+"].iter().find_map(|t| low.strip_prefix(t)).filter(|_| !square) {
            // "T+Eng1.2b_Someone"
            let code: String = t.chars().take_while(|c| c.is_alphabetic()).collect();
            let (version, by) = tag.get(2 + code.len()..).unwrap_or("").split_once('_').unwrap_or((&t[code.len()..], ""));
            let by = if by.is_empty() { String::new() } else { format!(" by {}", by.replace('_', " ")) };
            let version = if version.is_empty() { String::new() } else { format!(" {version}") };
            out.insert(0, format!("{} translation{version}{by}", language(&code)));
        } else if !square {
            let disc = ["disc ", "disk ", "cd "].iter().any(|d| low.starts_with(d));
            if let Some(r) = REGIONS.iter().find(|r| r.0 == tag) {
                out.push(r.1.into());
            } else if low == "hi" {
                out.push("Hack".into());
            } else if !disc && !tag.is_empty() && !NOISE.contains(&low.as_str()) {
                out.push(tag.split(',').map(str::trim).collect::<Vec<_>>().join(", "));
            }
        } else if let Some(t) = ["t-", "t+", "t "].iter().find_map(|t| low.strip_prefix(t)) {
            let code: String = t.chars().take_while(|c| c.is_alphabetic()).collect();
            let by = low.find(" by ").and_then(|i| tag.get(i..)).unwrap_or("");
            out.insert(0, format!("{} translation{by}", language(&code)));
        } else if let Some(m) = mark {
            match m {
                'b' => out.push("Bad dump".into()),
                'h' => out.push("Hack".into()),
                'a' => out.push("Alternate".into()),
                _ => {}
            }
        } else if low.len() > 2 && !low.starts_with("add by") {
            out.push(tag.into());
        }
    }
    (!out.is_empty()).then(|| out.join(" · "))
}

fn language(code: &str) -> &'static str {
    let same = |l: &&(&str, &str)| code == l.0 || code == l.1.to_lowercase() || code.len() == 3 && l.1.to_lowercase().starts_with(code);
    LANGUAGES.iter().find(same).map_or("Fan", |l| l.1)
}

/// A file's edition by its name and where it's kept.
pub fn edition_of(path: &str) -> Option<String> {
    let path = Path::new(path);
    let name = path.file_stem()?.to_str()?;
    let found = edition(&name[name.find(['(', '['])?..]);
    let hacks = || path.parent()?.file_name()?.to_str().filter(|n| n.to_lowercase().contains("hack"));
    if hacks().is_some() && !found.as_ref().is_some_and(|e| e.contains("translation") || e.to_lowercase().contains("hack")) {
        return Some(["Hack".to_string()].into_iter().chain(found).collect::<Vec<_>>().join(" · "));
    }
    found
}

/// Higher leads: a finished release in English, then one translated to it, then other languages, betas and hacks.
fn weight(edition: &str, known: bool, path: &str) -> i64 {
    let low = edition.to_lowercase();
    let has = |all: &[&str]| low.split(|c: char| !c.is_alphanumeric()).any(|w| all.contains(&w));
    let kind = if low.starts_with("recompiled") {
        5
    } else if low.starts_with("english translation") {
        3
    } else if low.contains("translation") || low.contains("bad dump") || has(&["hack", "pirate", "bootleg"]) {
        0
    } else if has(&["beta", "proto", "prototype", "demo", "sample", "kiosk", "alternate"]) {
        1
    } else if has(&["usa", "world", "europe", "uk", "australia", "canada", "en"]) {
        4
    } else {
        2
    };
    let place = [("usa", 400), ("world", 300), ("europe", 200), ("japan", 100)].iter().find(|r| has(&[r.0])).map_or(0, |r| r.1);
    let revision = low.split(" · ").find_map(|t| t.strip_prefix("rev ")).map_or(0, |r| r.parse().unwrap_or(1).clamp(0, 9) * 5);
    let later = if has(&["collection", "console", "evercade", "switch"]) { -60 } else { 0 };
    // A list of discs over the first of them.
    let discs = path.to_lowercase().ends_with(".m3u") as i64;
    kind * 1000 + place + revision + later + known as i64 * 50 + discs
}

/// Every version of the game `id` is one of: those with its title, or that the guide knows as the same game under
/// another title, like a translated one, or that share a folder as ways to play it. PC games go by title alone, since their guide is often the console game's.
pub fn family(db: &Connection, id: u32) -> Result<Vec<u32>> {
    let mut q = db.prepare_cached(
        "WITH RECURSIVE kin(id,system,sort,guide,bond) AS (
            SELECT id,system,sort,guide,bond FROM game WHERE id=?
            UNION SELECT g.id,g.system,g.sort,g.guide,g.bond FROM kin JOIN game g ON g.system=kin.system AND g.sort=kin.sort
                WHERE kin.system<>'STEAM'
            UNION SELECT g.id,g.system,g.sort,g.guide,g.bond FROM kin JOIN game g ON g.system=kin.system AND g.guide=kin.guide
                WHERE kin.system NOT IN ('STEAM','PC')
            UNION SELECT g.id,g.system,g.sort,g.guide,g.bond FROM kin JOIN game g ON g.bond=kin.bond)
        SELECT id FROM kin",
    )?;
    let all = q.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(all)
}

/// Chooses which version of a game leads, and moves what belongs to the game as a whole to it.
fn settle(db: &Connection, family: &[u32]) -> Result<()> {
    struct One {
        id: u32,
        weight: i64,
        local: bool,
        pick: i64,
        played: i64,
        fav: bool,
        hidden: i64,
    }
    let ids = format!("{family:?}");
    let mut q = db.prepare_cached(
        "SELECT id,edition,state,path,local,pick,played,fav,hidden FROM game WHERE id IN (SELECT value FROM json_each(?))",
    )?;
    let all = q
        .query_map([&ids], |r| {
            let edition: Option<String> = r.get(1)?;
            let known = matches!(r.get(2)?, 1i64 | 2);
            Ok(One {
                id: r.get(0)?,
                weight: weight(edition.as_deref().unwrap_or(""), known, r.get_ref(3)?.as_str()?),
                local: r.get(4)?,
                pick: r.get(5)?,
                played: r.get(6)?,
                fav: r.get(7)?,
                hidden: r.get(8)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let Some(lead) = all.iter().max_by_key(|v| (v.pick, v.played, v.local, v.weight, Reverse(v.id))).map(|v| v.id) else {
        return Ok(());
    };
    let (played, fav) = (all.iter().map(|v| v.played).max().unwrap_or(0), all.iter().any(|v| v.fav));
    let hidden = if all.iter().any(|v| v.hidden == 1) { 1 } else if all.iter().all(|v| v.hidden == 3) { 3 } else { 0 };
    let mut set = db.prepare_cached("UPDATE game SET played=?,fav=?,hidden=? WHERE id=?")?;
    for v in &all {
        let want = if v.id == lead { (played, fav, hidden) } else { (0, false, BEHIND) };
        if (v.played, v.fav, v.hidden) != want {
            set.execute(params![want.0, want.1, want.2, v.id])?;
        }
    }
    if all.len() > 1 {
        // A hack or a rare release has little of its own, so it takes what's missing from the best known version.
        db.prepare_cached(
            "UPDATE game SET art=COALESCE(game.art,t.art), year=COALESCE(game.year,t.year), genre=COALESCE(game.genre,t.genre),
            developer=COALESCE(game.developer,t.developer), publisher=COALESCE(game.publisher,t.publisher),
            series=COALESCE(game.series,t.series), players=COALESCE(game.players,t.players),
            summary=COALESCE(game.summary,t.summary), shots=COALESCE(game.shots,t.shots), score=COALESCE(game.score,t.score),
            rates=COALESCE(game.rates,t.rates), rank=COALESCE(game.rank,t.rank), looked=max(game.looked,t.looked)
            FROM (SELECT * FROM game WHERE id IN (SELECT value FROM json_each(?1)) AND id<>?2
                ORDER BY looked>0 DESC, art IS NULL, year IS NULL, genre IS NULL, id LIMIT 1) t
            WHERE game.id=?2 AND (game.looked<t.looked OR game.art IS NULL OR game.year IS NULL OR game.genre IS NULL)",
        )?
        .execute(params![ids, lead])?;
        db.prepare_cached(
            "INSERT OR IGNORE INTO review(game,body)
            SELECT ?2,body FROM review WHERE game IN (SELECT value FROM json_each(?1)) AND game<>?2 LIMIT 1",
        )?
        .execute(params![ids, lead])?;
    }
    Ok(())
}

/// Settles every game that has versions, or had.
pub fn settle_all(db: &Connection) -> Result<()> {
    let mut q = db.prepare(
        "SELECT min(id) FROM game WHERE system<>'STEAM' GROUP BY system,sort HAVING count(*)>1
        UNION SELECT min(id) FROM game WHERE system NOT IN ('STEAM','PC') AND guide IS NOT NULL GROUP BY system,guide HAVING count(*)>1
        UNION SELECT min(id) FROM game WHERE bond IS NOT NULL GROUP BY bond HAVING count(*)>1
        UNION SELECT id FROM game WHERE hidden=2",
    )?;
    let all = q.query_map([], |r| r.get(0))?.collect::<Result<Vec<u32>, _>>()?;
    settle_each(db, &all)
}

/// Settles the games that `ids` are versions of. Changing a title or a guide can split a family, so what was one before
/// is settled as a whole after.
pub fn settle_each(db: &Connection, ids: &[u32]) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.contains(id) {
            let all = family(db, *id)?;
            settle(db, &all)?;
            seen.extend(all);
        }
    }
    Ok(())
}

/// Settles the game that `id` is a version of.
pub fn settle_one(db: &Connection, id: u32) -> Result<()> {
    settle(db, &family(db, id)?)
}

/// Every version of a game, best first; empty if there's only one.
pub fn of(db: &Connection, id: u32) -> Result<Vec<Version>> {
    struct One {
        id: u32,
        weight: i64,
        name: String,
        path: String,
        local: bool,
    }
    let all = family(db, id)?;
    if all.len() < 2 {
        return Ok(vec![]);
    }
    let sort: String = db.query_row("SELECT sort FROM game WHERE id=?", [id], |r| r.get(0))?;
    let mut q = db.prepare_cached(
        "SELECT id,edition,state,path,local,title,sort FROM game WHERE id IN (SELECT value FROM json_each(?))",
    )?;
    let mut all = q
        .query_map([format!("{all:?}")], |r| {
            let (edition, path): (Option<String>, String) = (r.get(1)?, r.get(3)?);
            let weight = weight(edition.as_deref().unwrap_or(""), matches!(r.get(2)?, 1i64 | 2), &path);
            let title = (r.get_ref(6)?.as_str()? != sort).then(|| r.get(5)).transpose()?;
            let name = title.into_iter().chain(edition).collect::<Vec<String>>().join(" · ");
            Ok(One { id: r.get(0)?, weight, name, path, local: r.get(4)? })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    all.sort_by_key(|v| (Reverse(v.weight), v.id));
    let name = |v: &One| {
        let clear = !v.name.is_empty() && all.iter().filter(|o| o.name == v.name).count() == 1;
        let recomp = || crate::whole::way(&crate::whole::of(Path::new(&v.path))?)?.recomp;
        let name = if clear { v.name.clone() } else { recomp().map_or_else(|| file_name(&v.path).into(), |r| format!("Recompiled · {r}")) };
        if v.local { name } else { format!("{name} · to download") }
    };
    Ok(all.iter().map(|v| Version { id: v.id, name: name(v) }).collect())
}

/// Makes a version the one that leads from now on.
pub fn pick(db: &Connection, id: u32) -> Result<()> {
    // Waits its turn from the start, as one that only reads at first can't wait later.
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let all = family(&tx, id)?;
    tx.execute(
        "UPDATE game SET pick=(SELECT max(pick)+1 FROM game WHERE id IN (SELECT value FROM json_each(?1))) WHERE id=?2",
        params![format!("{all:?}"), id],
    )?;
    settle(&tx, &all)?;
    Ok(tx.commit()?)
}
