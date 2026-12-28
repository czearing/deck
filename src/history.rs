//! What was last played, on any of the player's devices. The server has one list: what's played here goes on it, and what's
//! on it is under Continue playing here.
use crate::cloud::{self, keep, kept, Fail};
use crate::server;
use crate::{pc, saves, versions};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

/// The most games a server lists. One that's missing from a full list may only be too long ago.
const MANY: usize = 1000;

/// What the server and this device last told each other.
struct Known {
    tag: Option<String>,
    list: HashMap<String, i64>,
    /// When the last game this device told of was played.
    told: i64,
}

fn known(db: &Connection) -> Known {
    let v: Value = kept(db, "played").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
    let list = v["list"].as_object().into_iter().flatten().filter_map(|(id, at)| Some((id.clone(), at.as_i64()?))).collect();
    Known { tag: v["tag"].as_str().map(Into::into), list, told: v["told"].as_i64().unwrap_or(0) }
}

fn note(db: &Connection, k: &Known) -> Result<()> {
    keep(db, "played", &json!({ "tag": k.tag, "list": k.list, "told": k.told }).to_string())
}

/// What the server calls a game.
fn id(data: &Path, db: &Connection, system: &str, path: &str) -> Option<String> {
    if let Some(id) = server::id_in(path) {
        return Some(id.into());
    }
    if system != pc::ID {
        return cloud::id(db, system, path).ok();
    }
    let from: Option<String> = db.query_row("SELECT origin FROM game WHERE path=?", [path], |r| r.get(0)).optional().ok()?.flatten();
    let from = from.as_deref().and_then(server::id_in).map(Into::into);
    from.or_else(|| kept(db, &format!("twin:{path}"))).or_else(|| Some(saves::id_of(data, path)))
}

/// Every place in the library where one of these is, with its id.
fn find(data: &Path, db: &Connection, address: &str, ids: &HashSet<&str>) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut add = |id: &str, path: &str| {
        if ids.contains(id) {
            out.push((id.to_string(), path.to_string()));
        }
    };
    let mut there = db.prepare("SELECT path FROM game WHERE path>? AND path<? LIMIT 1")?;
    for id in ids {
        let ends = [format!("{address}/{id}/"), format!("{address}/{id}0")];
        if let Some(path) = there.query_row(ends, |r| r.get::<_, String>(0)).optional()? {
            add(id, &path);
        }
    }
    let mut q = db.prepare("SELECT path,origin,system FROM game WHERE local=1 AND (origin IS NOT NULL OR system=?)")?;
    let mut rows = q.query([pc::ID])?;
    while let Some(r) = rows.next()? {
        let (path, from): (String, Option<String>) = (r.get(0)?, r.get(1)?);
        if let Some(id) = from.as_deref().and_then(server::id_in) {
            add(id, &path);
        }
        if r.get::<_, String>(2)? == pc::ID {
            add(&saves::id_of(data, &path), &path);
        }
    }
    let mut q = db.prepare("SELECT name,value FROM kept WHERE name GLOB 'twin:*' OR name GLOB 'rom:*'")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let (name, value): (String, String) = (r.get(0)?, r.get(1)?);
        if let Some((_, path)) = name.split_once(':') {
            add(value.rsplit(' ').next().unwrap_or(""), path);
        }
    }
    Ok(out)
}

/// Takes a game off Continue playing, here and then everywhere, whichever version was played there.
pub fn forget(db: &Connection, game: u32) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO kept SELECT 'off:'||path,'' FROM game WHERE id IN (SELECT value FROM json_each(?))
        AND system<>'STEAM' AND EXISTS (SELECT 1 FROM kept WHERE name='played')",
        [format!("{:?}", versions::family(db, game)?)],
    )?;
    // Steam goes on saying when it was played.
    db.execute("INSERT OR REPLACE INTO kept SELECT 'unplayed:'||path,unixepoch() FROM game WHERE id=? AND system='STEAM'", [game])?;
    db.execute("UPDATE game SET played=0 WHERE id=?", [game])?;
    Ok(())
}

/// Brings the list here and the server's together, and says whether anything here changed. `all` goes over games it's
/// had before too, for ones that have only just come into the library.
pub fn sync(data: &Path, db: &Connection, all: bool) -> Result<bool, Fail> {
    let Some(server) = server::get(data).filter(|_| !cloud::resting()) else { return Ok(false) };
    let mut k = known(db);
    let heads: Vec<(&str, &str)> = k.tag.as_deref().map(|t| ("if-none-match", t)).into_iter().collect();
    let res = match server.call("GET", "/played", &heads, None, 15) {
        // It keeps no such list.
        Err(Fail::Never) => return Ok(false),
        Err(Fail::Away) => return Err(cloud::away()),
        res => res?,
    };
    let paths: Vec<(String, Option<String>)> = db
        .prepare("SELECT substr(name,5),(SELECT system FROM game WHERE path=substr(name,5)) FROM kept WHERE name GLOB 'off:*'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let off: HashSet<String> = paths.iter().filter_map(|(path, system)| id(data, db, system.as_deref()?, path)).collect();
    let mut was = HashMap::new();
    let news = res.status() != 304;
    if news {
        let tag = res.header("etag").map(str::to_string);
        let mut text = Vec::new();
        res.into_reader().take(4 << 20).read_to_end(&mut text).map_err(|_| cloud::away())?;
        let v: Value = serde_json::from_slice(&text)?;
        if v["states"] == true {
            keep(db, "states", "1")?;
        }
        if v["slots"] == true && kept(db, "slots").is_none() {
            keep(db, "slots", "1")?;
            // Those saved before now have never been sent.
            cloud::retry();
        }
        let one = |g: &Value| Some((g["id"].as_str()?.to_string(), g["at"].as_i64()?));
        let list = v["played"].as_array().into_iter().flatten().filter_map(one).collect();
        was = std::mem::replace(&mut k.list, list);
        k.tag = tag;
    }
    let mut changed = false;
    if news || all {
        let left = was.iter().filter(|w| k.list.len() < MANY && !k.list.contains_key(w.0));
        let left: HashMap<&str, i64> = left.map(|(id, at)| (id.as_str(), *at)).collect();
        let fresh = k.list.iter().filter(|(id, at)| !off.contains(*id) && (all || was.get(*id) != Some(at)));
        let ids: HashSet<&str> = fresh.map(|f| f.0.as_str()).chain(left.keys().copied()).collect();
        let found = find(data, db, &server.door.address, &ids)?;
        let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        for (id, path) in &found {
            let about = tx.query_row("SELECT id FROM game WHERE path=?", [path], |r| r.get::<_, u32>(0));
            let Some(game) = about.optional()? else { continue };
            let all = format!("{:?}", versions::family(&tx, game)?);
            // Taken off the list elsewhere, and not played here since.
            if let Some(at) = left.get(id.as_str()) {
                let sql = "UPDATE game SET played=0 WHERE id IN (SELECT value FROM json_each(?)) AND played>0 AND played<=?";
                changed |= tx.execute(sql, params![all, at])? > 0;
                continue;
            }
            let sql = "UPDATE game SET played=?1 WHERE id=?2 AND (SELECT max(played) FROM game WHERE id IN (SELECT value FROM json_each(?3)))<?1";
            if tx.execute(sql, params![k.list[id], game, all])? > 0 {
                versions::settle_one(&tx, game)?;
                changed = true;
            }
        }
        note(&tx, &k)?;
        tx.commit()?;
    }
    let mine: Vec<(String, String, i64)> = db
        .prepare("SELECT system,path,played FROM game WHERE played>? AND system<>'STEAM' ORDER BY played DESC LIMIT 300")?
        .query_map([k.told], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut played = HashMap::new();
    for (system, path, at) in &mine {
        if let Some(id) = id(data, db, system, path).filter(|id| k.list.get(id).is_none_or(|there| there < at)) {
            played.insert(id, *at);
        }
    }
    let gone = off.iter().filter(|id| !played.contains_key(*id)).map(|id| (id, &0));
    let send: Vec<Value> = gone.chain(&played).map(|(id, at)| json!({ "id": id, "at": at })).collect();
    if !send.is_empty() {
        let body = json!({ "played": send }).to_string();
        match server.call("POST", "/played", &[], Some(body.as_bytes()), 20) {
            Err(Fail::Away) => return Err(cloud::away()),
            how => how?,
        };
    }
    if !mine.is_empty() || !paths.is_empty() {
        for (path, _) in &paths {
            db.execute("DELETE FROM kept WHERE name=?", [format!("off:{path}")])?;
        }
        k.list.retain(|id, _| !off.contains(id));
        k.list.extend(played);
        k.told = mine.first().map_or(k.told, |m| m.2);
        note(db, &k)?;
    }
    Ok(changed)
}
