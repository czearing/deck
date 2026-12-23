//! One game, many files: regions, languages, revisions, betas, translations and hacks with the same title on the same
//! system. One of them leads and is the one lists show; the others are `BEHIND` it, and are chosen on its page.
use crate::tag::file_name;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::cmp::Reverse;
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
        if !square {
            let disc = ["disc ", "disk ", "cd "].iter().any(|d| low.starts_with(d));
            if !disc && !tag.is_empty() {
                out.push(tag.split(',').map(str::trim).collect::<Vec<_>>().join(", "));
            }
        } else if let Some(t) = ["t-", "t+", "t "].iter().find_map(|t| low.strip_prefix(t)) {
            let code: String = t.chars().take_while(|c| c.is_alphabetic()).collect();
            let language = LANGUAGES.iter().find(|l| code == l.0 || code == l.1.to_lowercase() || l.0 == "en" && code == "eng");
            let by = low.find(" by ").and_then(|i| tag.get(i..)).unwrap_or("");
            out.insert(0, format!("{} translation{by}", language.map_or("Fan", |l| l.1)));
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
    let kind = if low.starts_with("english translation") {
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

/// Chooses which version of a game leads, and moves what belongs to the game as a whole to it.
pub fn settle(db: &Connection, system: &str, sort: &str) -> Result<()> {
    struct One {
        id: u32,
        weight: i64,
        local: bool,
        pick: i64,
        played: i64,
        fav: bool,
        hidden: i64,
    }
    if system == "STEAM" {
        return Ok(());
    }
    let mut q = db.prepare_cached(
        "SELECT id,edition,state,path,local,pick,played,fav,hidden FROM game WHERE system=? AND sort=?",
    )?;
    let all = q
        .query_map([system, sort], |r| {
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
    let hidden = all.iter().any(|v| v.hidden == 1) as i64;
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
            FROM (SELECT * FROM game WHERE system=?1 AND sort=?2 AND id<>?3
                ORDER BY looked>0 DESC, art IS NULL, year IS NULL, genre IS NULL, id LIMIT 1) t
            WHERE game.id=?3 AND (game.looked<t.looked OR game.art IS NULL OR game.year IS NULL OR game.genre IS NULL)",
        )?
        .execute(params![system, sort, lead])?;
        db.prepare_cached(
            "INSERT OR IGNORE INTO review(game,body)
            SELECT ?3,body FROM game JOIN review ON game=id WHERE system=?1 AND sort=?2 AND id<>?3 LIMIT 1",
        )?
        .execute(params![system, sort, lead])?;
    }
    Ok(())
}

/// Settles every game that has versions, or had.
pub fn settle_all(db: &Connection) -> Result<()> {
    let mut q = db.prepare("SELECT system,sort FROM game GROUP BY system,sort HAVING count(*)>1 OR max(hidden)=2")?;
    let all = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<(String, String)>, _>>()?;
    all.iter().try_for_each(|(system, sort)| settle(db, system, sort))
}

/// Settles the game that `id` is a version of.
pub fn settle_one(db: &Connection, id: u32) -> Result<()> {
    let (system, sort) = key(db, id)?;
    settle(db, &system, &sort)
}

fn key(db: &Connection, id: u32) -> Result<(String, String)> {
    Ok(db.query_row("SELECT system,sort FROM game WHERE id=?", [id], |r| Ok((r.get(0)?, r.get(1)?)))?)
}

/// Every version of a game, best first; empty if there's only one.
pub fn of(db: &Connection, id: u32) -> Result<Vec<Version>> {
    let (system, sort) = key(db, id)?;
    if system == "STEAM" {
        return Ok(vec![]);
    }
    let mut q = db.prepare_cached("SELECT id,edition,state,path,local FROM game WHERE system=? AND sort=?")?;
    let mut all = q
        .query_map([system, sort], |r| {
            let (edition, path): (Option<String>, String) = (r.get(1)?, r.get(3)?);
            let w = weight(edition.as_deref().unwrap_or(""), matches!(r.get(2)?, 1i64 | 2), &path);
            Ok((r.get(0)?, w, edition, path, r.get(4)?))
        })?
        .collect::<Result<Vec<(u32, i64, Option<String>, String, bool)>, _>>()?;
    if all.len() < 2 {
        return Ok(vec![]);
    }
    all.sort_by_key(|v| (Reverse(v.1), v.0));
    let same = |e: &Option<String>| all.iter().filter(|v| v.2 == *e).count() > 1;
    let name = |v: &(u32, i64, Option<String>, String, bool)| {
        let name = v.2.clone().filter(|_| !same(&v.2)).unwrap_or_else(|| file_name(&v.3).to_string());
        if v.4 { name } else { format!("{name} · to download") }
    };
    Ok(all.iter().map(|v| Version { id: v.0, name: name(v) }).collect())
}

/// Makes a version the one that leads from now on.
pub fn pick(db: &Connection, id: u32) -> Result<()> {
    let (system, sort) = key(db, id)?;
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "UPDATE game SET pick=(SELECT max(pick)+1 FROM game WHERE system=?1 AND sort=?2) WHERE id=?3",
        params![system, sort, id],
    )?;
    settle(&tx, &system, &sort)?;
    Ok(tx.commit()?)
}
