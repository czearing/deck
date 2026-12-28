//! Looks games up online and keeps what it finds: Steam's description and screenshots, or Backloggd's player rating for
//! a console game the guide has no score for. Both give written reviews. An opened game goes first; then ones played or
//! marked as favorites, and ones without a score. The rest wait until they're opened.
//! `looked` is when a game was last looked up: 0 is never, and `DESCRIBED` has all but its reviews.
use crate::web::fetch;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Duration;

const MONTH: i64 = 30 * 86_400;
/// How long until a game nothing was found for is tried again.
const AGAIN: i64 = 3 * MONTH;
const DESCRIBED: i64 = -1;
/// Between requests, to go easy on the sites.
const GAP: Duration = Duration::from_millis(1500);

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn due(looked: i64) -> bool {
    now() - looked > MONTH
}

/// Returns whether anything new was found.
pub fn up(db: &Connection, id: u32) -> Result<bool> {
    let (path, title, system, year, looked): (String, String, String, Option<i64>, i64) = db.query_row(
        "SELECT path,title,system,year,looked FROM game WHERE id=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let found = match path.strip_prefix("steam:") {
        Some(app) => {
            if looked != DESCRIBED {
                describe(db, &[(id, app.to_string())])?;
            }
            steam_reviews(db, id, app)?
        }
        None if borrow(db, id, &title, &system)? => true,
        // A port is reviewed as the game it's of.
        None => {
            let of = if system == crate::pc::ID { crate::guide::system_of(db, id)? } else { None };
            players(db, id, &title, of.as_ref().unwrap_or(&system), year)?
        }
    };
    db.execute("UPDATE game SET looked=? WHERE id=?", params![now(), id])?;
    Ok(found)
}

/// Works through the games that can't wait to be opened. `ready` holds it back until it's a good time, and `got` hears of each.
pub fn fill(db: &Connection, mut ready: impl FnMut(), mut got: impl FnMut(u32, bool)) -> Result<()> {
    const PLAYED: &str = "SELECT id FROM game WHERE id IN (SELECT id FROM game WHERE played>0 UNION SELECT id FROM game
        WHERE fav>0) AND looked<=0 AND state<>0 AND hidden=0 ORDER BY played DESC LIMIT 1";
    // Where a Steam game places depends on how many reviewed it, which the device doesn't know.
    const STEAM: &str =
        "SELECT id FROM game WHERE system='STEAM' AND looked<=0 AND state<>0 AND hidden=0 ORDER BY rank DESC LIMIT 1";
    const REST: &str =
        "SELECT id FROM game WHERE looked<=0 AND score IS NULL AND state<>0 AND hidden=0 ORDER BY rank DESC LIMIT 1";
    const MISSED: &str =
        "SELECT id FROM game WHERE score IS NULL AND looked>0 AND looked<unixepoch()-?1 AND system<>'STEAM'
        AND hidden=0 ORDER BY looked LIMIT 1";
    let mut tries = 0;
    loop {
        ready();
        let bare: Vec<(u32, String)> = db
            .prepare_cached("SELECT id,substr(path,7) FROM game WHERE system='STEAM' AND tags IS NULL LIMIT 100")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut next: Option<u32> = None;
        for sql in [PLAYED, STEAM, REST] {
            if next.is_none() {
                next = db.prepare_cached(sql)?.query_row([], |r| r.get(0)).optional()?;
            }
        }
        if next.is_none() {
            next = db.prepare_cached(MISSED)?.query_row([AGAIN], |r| r.get(0)).optional()?;
        }
        let Some(id) = next.or(bare.first().map(|b| b.0)) else { return Ok(()) };
        let how = if bare.is_empty() { up(db, id).map(Some) } else { describe(db, &bare).map(|_| None) };
        match how {
            Ok(found) => {
                tries = 0;
                if let Some(found) = found {
                    got(id, found);
                }
                std::thread::sleep(GAP);
            }
            Err(e) => {
                eprintln!("look up {id}: {e:#}");
                tries += 1;
                let away = matches!(
                    e.downcast_ref::<ureq::Error>(),
                    Some(ureq::Error::Transport(_) | ureq::Error::Status(403 | 429, _))
                );
                // One the site can't answer mustn't hold up the rest. Opening it tries again.
                if !away && tries >= 3 && bare.is_empty() {
                    db.execute("UPDATE game SET looked=? WHERE id=?", params![now() - MONTH - 1, id])?;
                    tries = 0;
                }
                std::thread::sleep(Duration::from_secs(if away { 60 << tries.min(5) } else { 10 }));
            }
        }
    }
}

/// Steam's descriptions, screenshots and players' tags, for up to a hundred games in one request.
fn describe(db: &Connection, games: &[(u32, String)]) -> Result<()> {
    let ids: Vec<Value> = games.iter().filter_map(|g| Some(json!({ "appid": g.1.parse::<u32>().ok()? }))).collect();
    let ask = json!({
        "ids": ids,
        "context": { "language": "english", "country_code": "US" },
        "data_request": { "include_basic_info": true, "include_screenshots": true, "include_full_description": true, "include_tag_count": 20 },
    });
    let url = "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json=";
    let v: Value = serde_json::from_slice(&fetch(&format!("{url}{}", crate::art::escape(&ask.to_string())))?)?;
    let items = v["response"]["store_items"].as_array().context("no games in Steam's answer")?;
    let tx = db.unchecked_transaction()?;
    for (id, app) in games {
        let mut tags = String::new();
        if let Some(d) = items.iter().find(|d| d["appid"].as_u64().is_some_and(|n| n.to_string() == *app)) {
            let all = d["tags"].as_array().into_iter().flatten();
            let all = all.filter_map(|t| Some(format!("{}:{}", t["tagid"].as_u64()?, t["weight"].as_u64()?)));
            tags = all.collect::<Vec<_>>().join(",");
            let s = |v: &Value| plain(&unmark(v.as_str().unwrap_or("")));
            // The long description often opens with the short one.
            let (short, long) = (s(&d["basic_info"]["short_description"]), s(&d["full_description_bbcode"]));
            let opening: String = key(&short).chars().take(60).collect();
            let said = if key(&long).chars().take(600).collect::<String>().contains(&opening) {
                vec![long]
            } else {
                vec![short, long]
            };
            let said: Vec<String> = said.into_iter().filter(|t| !t.is_empty()).collect();
            let old: Option<String> = tx.query_row("SELECT shots FROM game WHERE id=?", [id], |r| r.get(0))?;
            let mut shots: Vec<String> =
                old.unwrap_or_default().lines().filter(|l| l.starts_with("steam:")).map(str::to_string).collect();
            let all = ["all_ages_screenshots", "mature_content_screenshots"].map(|k| d["screenshots"][k].as_array());
            shots.extend(all.into_iter().flatten().flatten().filter_map(|s| s["filename"].as_str()).take(8)
                .map(|f| format!("https://shared.akamai.steamstatic.com/store_item_assets/{f}")));
            tx.execute(
                "UPDATE game SET summary=COALESCE(?,summary), shots=? WHERE id=?",
                params![(!said.is_empty()).then(|| said.join("\n\n")), shots.join("\n"), id],
            )?;
        }
        tx.execute(
            "UPDATE game SET tags=?, looked=CASE WHEN looked>0 THEN looked ELSE ? END WHERE id=?",
            params![tags, DESCRIBED, id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Takes what another release of the same game already found.
fn borrow(db: &Connection, id: u32, title: &str, system: &str) -> Result<bool> {
    let twin: Option<u32> = db
        .prepare_cached(
            "SELECT id FROM game WHERE sort=(SELECT sort FROM game WHERE id=?1) AND system=?2 AND title=?3 AND id<>?1
            AND looked>?4 AND score IS NOT NULL LIMIT 1",
        )?
        .query_row(params![id, system, title, now() - MONTH], |r| r.get(0))
        .optional()?;
    let Some(twin) = twin else { return Ok(false) };
    db.execute(
        "UPDATE game SET score=t.score, rates=t.rates, rank=t.rank, summary=COALESCE(game.summary,t.summary)
        FROM game t WHERE t.id=?2 AND game.id=?1",
        [id, twin],
    )?;
    db.execute("INSERT OR REPLACE INTO review(game,body) SELECT ?1,body FROM review WHERE game=?2", [id, twin])?;
    Ok(true)
}

/// How many reviews are kept, and the letters of each.
const KEEP: usize = 10;
const LONGEST: usize = 4000;

fn keep(db: &Connection, id: u32, verdict: Option<&str>, percent: Option<i64>, count: i64, all: Vec<Value>) -> Result<()> {
    if all.is_empty() && verdict.is_none() {
        return Ok(());
    }
    let body = json!({ "verdict": verdict, "percent": percent, "count": count, "all": all }).to_string();
    db.execute("INSERT OR REPLACE INTO review(game,body) VALUES(?,?)", params![id, body])?;
    Ok(())
}

/// A review's words, or nothing when it's a picture made of symbols or a filled-in form.
fn words(text: String) -> Option<String> {
    let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
    if letters < 15 || letters * 2 < text.chars().filter(|c| !c.is_whitespace()).count() || text.contains(['☐', '☑', '🔲']) {
        return None;
    }
    if text.chars().count() <= LONGEST {
        return Some(text);
    }
    let cut: String = text.chars().take(LONGEST).collect();
    Some(format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |c| c.0)))
}

fn steam_reviews(db: &Connection, id: u32, app: &str) -> Result<bool> {
    let ask = |more: &str| -> Result<Value> {
        let url = format!("https://store.steampowered.com/ajaxappreviews/{app}?json=1&purchase_type=all&{more}");
        Ok(serde_json::from_slice(&fetch(&url)?)?)
    };
    let mut v = ask("language=english&filter=all&num_per_page=20&day_range=365")?;
    // The totals that come with those are of English reviews alone.
    let sum = &ask("language=all&num_per_page=0")?["query_summary"];
    let count = sum["total_reviews"].as_i64().unwrap_or(0);
    // The most helpful are picked from the last year, when an old game may have had none.
    if count > 0 && v["reviews"].as_array().is_none_or(|r| r.is_empty()) {
        v = ask("language=english&filter=recent&num_per_page=20")?;
    }
    let all = v["reviews"].as_array().into_iter().flatten().filter_map(|r| {
        let who = &r["author"];
        Some(json!({
            "who": who["personaname"].as_str().unwrap_or("Someone"),
            "text": words(plain(&unmark(r["review"].as_str()?)))?,
            "good": r["voted_up"],
            "hours": who["playtime_at_review"].as_i64().map(|m| m / 60),
            "year": r["timestamp_created"].as_i64().and_then(year),
            "likes": r["votes_up"],
        }))
    });
    // Below ten reviews Steam gives a count instead of a verdict.
    let verdict = sum["review_score_desc"].as_str().filter(|s| count > 0 && !s.contains("user review"));
    let percent = sum["total_positive"].as_i64().filter(|_| count > 0).map(|n| n * 100 / count);
    if let Some(percent) = percent {
        let rates: Option<String> = db.query_row("SELECT rates FROM game WHERE id=?", [id], |r| r.get(0))?;
        let critics = rates.and_then(|r| r.split_once("Metacritic ")?.1.parse().ok()).unwrap_or(0);
        let m = crate::steam::marks(percent, count, critics);
        db.execute("UPDATE game SET score=?, rank=?, rates=? WHERE id=?", params![m.score, m.rank, m.rates, id])?;
    }
    keep(db, id, verdict.or((count > 0).then_some("Few reviews")), percent, count, all.take(KEEP).collect())?;
    Ok(count > 0)
}

fn year(time: i64) -> Option<i64> {
    use chrono::Datelike;
    chrono::DateTime::from_timestamp(time, 0).map(|d| d.year() as i64)
}

/// Steam's [b]marks[/b] taken out, and line ends turned into breaks for `plain`.
fn unmark(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // A bracket that's only a bracket.
        if out.ends_with('\\') {
            out.pop();
            out.push('[');
            rest = &rest[1..];
            continue;
        }
        // A picture's address can sit between its marks.
        if let Some(end) = rest.starts_with("[img").then(|| rest.find("[/img]")).flatten() {
            rest = &rest[end + 6..];
            continue;
        }
        let tag = rest.find(']').map(|e| &rest[1..e]);
        let name = tag.map(|t| t.trim_start_matches('/').split(['=', ' ']).next().unwrap_or(""));
        match name {
            Some("*") => out.push_str("<li>"),
            Some("p") => out.push('\n'),
            Some(
                "b" | "i" | "u" | "h1" | "h2" | "h3" | "h4" | "h5" | "img" | "video" | "previewyoutube" | "expand" | "strike" | "spoiler" | "url" | "list" | "olist" | "quote" | "code"
                | "table" | "tr" | "td" | "th" | "hr" | "noparse",
            ) => {}
            _ => {
                out.push('[');
                rest = &rest[1..];
                continue;
            }
        }
        rest = &rest[tag.map_or(1, |t| t.len() + 2)..];
    }
    out.push_str(rest);
    // Players write bare < and >, unlike the store's pages.
    out.replace('<', "&lt;").replace("&lt;li>", "<li>").replace('\n', "<br>")
}

/// Text from the store's HTML.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut tag: Option<String> = None;
    for c in html.chars() {
        match (&mut tag, c) {
            (None, '<') => tag = Some(String::new()),
            (None, c) => out.push(if c.is_whitespace() { ' ' } else { c }),
            (Some(t), '>') => {
                let t = t.to_lowercase();
                let name: String = t.trim_start_matches('/').chars().take_while(|c| c.is_alphanumeric()).collect();
                match name.as_str() {
                    "li" if !t.starts_with('/') => out.push_str("\n• "),
                    "br" | "p" | "ul" | "h1" | "h2" | "h3" | "div" => out.push('\n'),
                    _ => {}
                }
                tag = None;
            }
            (Some(t), c) => t.push(c),
        }
    }
    for (a, b) in [("&quot;", "\""), ("&#39;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&nbsp;", " "), ("&amp;", "&")] {
        out = out.replace(a, b);
    }
    let lines = out.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| l != "•");
    let lines: Vec<String> = lines.collect();
    let mut kept: Vec<String> = Vec::new();
    for l in lines {
        if !l.is_empty() || kept.last().is_some_and(|k| !k.is_empty()) {
            kept.push(l);
        }
    }
    kept.join("\n").trim().to_string()
}

fn key(title: &str) -> String {
    title.to_lowercase().replace('é', "e").replace('&', "and").chars().filter(|c| c.is_alphanumeric()).collect()
}

/// A title as its words, with numbers all written one way and without the owner's name some lists put in front.
pub fn terms(title: &str) -> Vec<String> {
    const ROMAN: [&str; 9] = ["ii", "iii", "iv", "", "vi", "vii", "viii", "ix", ""];
    let t = crate::db::plain(title).replace('&', " and ");
    let t = t.replace(['\'', '’', '.'], "");
    let t = ["walt disneys ", "disneys "].iter().find_map(|p| t.strip_prefix(p)).unwrap_or(&t);
    let words = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && *w != "the");
    words.map(|w| ROMAN.iter().position(|r| *r == w).map_or(w.to_string(), |n| (n + 2).to_string())).collect()
}

/// A title and its subtitle.
pub fn halves(title: &str) -> (&str, &str) {
    title.split_once(':').or_else(|| title.split_once(" - ")).map_or((title, ""), |(a, b)| (a.trim(), b.trim()))
}

/// How far apart two titles are, when they could be of one game: 0 is the same, and anything else needs the year to agree.
pub fn apart(ours: &str, theirs: &str) -> Option<i64> {
    let (a, b) = (terms(ours), terms(theirs));
    if a.concat() == b.concat() {
        return Some(0);
    }
    let digits = |v: &[String]| v.iter().filter(|w| w.starts_with(|c: char| c.is_ascii_digit())).cloned().collect::<Vec<_>>();
    if digits(&a) != digits(&b) {
        return None;
    }
    let ((h, t), (h2, t2)) = (halves(ours), halves(theirs));
    let same = |x: &str, y: &str| !x.is_empty() && terms(x).concat() == terms(y).concat();
    if (t2.is_empty() && same(h, theirs)) || (t.is_empty() && same(ours, h2)) {
        return Some(1);
    }
    let shared = a.iter().filter(|w| b.contains(w)).count();
    let all = a.len() + b.len() - shared;
    if shared >= 3 && shared * 10 >= all * 7 {
        return Some(2);
    }
    if same(t, theirs) || same(ours, t2) || (same(t, t2) && shared >= 3) {
        return Some(3);
    }
    // A numbered game goes by different subtitles in different countries.
    (same(h, h2) && !digits(&terms(h)).is_empty()).then_some(4)
}

/// The ways to ask for a title, likeliest first: the site finds nothing when a word is off.
fn wordings(title: &str) -> Vec<String> {
    let tidy = |s: &str| {
        let s = s.replace(['é', 'É'], "e").replace(" '", " ").replace([':', '!', '?', ','], " ");
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let (head, tail) = halves(title);
    let mut out = vec![title.replace(':', "").replace(['é', 'É'], "e")];
    let swap = if title.contains(" and ") { title.replace(" and ", " & ") } else { title.replace(" & ", " and ") };
    for s in [title, head, tail, &swap] {
        let s = tidy(s);
        if s.len() > 3 && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// What follows each `mark`, up to `end`.
fn after<'a>(s: &'a str, mark: &'a str, end: char) -> impl Iterator<Item = &'a str> {
    s.split(mark).skip(1).filter_map(move |p| Some(p.split_once(end)?.0))
}

const SITE: &str = "https://backloggd.com";
/// How many ratings make a score. `rank` already gives few of them little say.
pub const FEWEST: u64 = 5;

fn players(db: &Connection, id: u32, title: &str, system: &str, year: Option<i64>) -> Result<bool> {
    let near: &[&str] = match system {
        "GB" => &["gb", "gbc"],
        "GBC" => &["gbc", "gb"],
        "NES" | "FDS" => &["nes", "famicom", "fds"],
        "SNES" => &["snes", "sfam"],
        "MSX" => &["msx", "msx2"],
        "ARC" | "NEOGEO" => &["arcade", "neogeomvs", "neogeoaes"],
        _ => &[crate::tag::system(system).map_or("", |s| s.slug)],
    };
    let mut tried: HashSet<String> = HashSet::new();
    for query in wordings(title) {
        for (game, number) in search(&query, title, year)? {
            // A name shared by dozens of games isn't worth reading them all.
            if tried.len() >= 12 {
                return Ok(false);
            }
            if tried.insert(game.clone()) {
                if let Some(found) = page(db, id, near, &game, number)? {
                    return Ok(found);
                }
            }
        }
        std::thread::sleep(GAP);
    }
    Ok(false)
}

/// Games on Backloggd that could be this one, likeliest first: its address and number.
fn search(query: &str, title: &str, year: Option<i64>) -> Result<Vec<(String, i64)>> {
    let v: Value = serde_json::from_slice(&fetch(&format!("{SITE}/autocomplete.json?query={}", crate::art::escape(query)))?)?;
    let mut hits: Vec<(i64, i64, &str, i64)> = v["suggestions"].as_array().context("no suggestions")?.iter()
        .map(|s| &s["data"])
        .filter_map(|d| {
            let apart = apart(title, d["title"].as_str()?)?;
            let of: Option<i64> = d["year"].as_str().and_then(|y| y.parse().ok());
            // With no year to go by, the oldest is likeliest to be the original.
            let off = year.map_or(of.unwrap_or(9999), |y| of.map_or(5, |o| (y - o).abs()));
            // The site may only have the year of the first of many ports, which a numbered title is safe without.
            let numbered = terms(title).iter().skip(1).any(|w| w.parse::<u32>().is_ok());
            let sure = apart == 0 || (apart == 1 && numbered) || year.is_none() || off <= 1;
            sure.then_some((apart, off, d["slug"].as_str()?, d["id"].as_i64()?))
        })
        .collect();
    hits.sort();
    Ok(hits.into_iter().map(|h| (h.2.to_string(), h.3)).collect())
}

/// Takes what one of the site's pages says, unless that game was never on this system.
fn page(db: &Connection, id: u32, near: &[&str], game: &str, number: i64) -> Result<Option<bool>> {
    std::thread::sleep(GAP);
    let page = String::from_utf8_lossy(&fetch(&format!("{SITE}/games/{game}/"))?).into_owned();
    if !after(&page, "release_platform:", '/').any(|p| near.contains(&p)) {
        return Ok(None);
    }
    let (mut n, mut sum) = (0u64, 0.0);
    // Its ratings chart is drawn twice, for desktop and mobile.
    let bars = after(&page, "data-tippy-content=\"", '"').filter_map(|b| b.split_once(" ★")?.0.split_once(" | "));
    for (count, stars) in bars.take(10) {
        let count: u64 = count.replace(',', "").parse().unwrap_or(0);
        n += count;
        sum += count as f64 * stars.parse::<f64>().unwrap_or(0.0);
    }
    std::thread::sleep(GAP);
    let said = player_reviews(db, id, number)?;
    fill_in(db, id, &page)?;
    if n < FEWEST {
        return Ok(Some(said));
    }
    let score = (sum / n as f64 * 20.0).round() as i64;
    let rates = format!("{n} players on Backloggd");
    let rank = crate::db::rank((score + crate::tag::BACKLOGGD).min(100), n as i64);
    // One measure for the whole library where there is one.
    db.execute(
        "UPDATE game SET score=?, rates=?, rank=? WHERE id=? AND NOT EXISTS(SELECT 1 FROM guide WHERE id=game.guide AND votes>=?)",
        params![score, rates, rank, id, FEWEST],
    )?;
    Ok(Some(true))
}

/// Details the release database didn't have, from the game's page.
fn fill_in(db: &Connection, id: u32, page: &str) -> Result<()> {
    let some = |s: String| (!s.is_empty()).then_some(s);
    let summary = page.split_once("id=\"collapseSummary\"").and_then(|p| p.1.split_once('>')?.1.split_once("</div>"));
    let link = |mark| after(page, mark, '<').next().and_then(|l| some(plain(l.split_once('>')?.1)));
    db.execute(
        "UPDATE game SET summary=COALESCE(summary,?1), genre=COALESCE(genre,?2), developer=COALESCE(developer,?3),
        year=COALESCE(year,?4), art=COALESCE(art,?6)
        WHERE id=?5 AND (summary IS NULL OR genre IS NULL OR developer IS NULL OR year IS NULL OR art IS NULL)",
        params![
            summary.and_then(|s| some(plain(s.0))),
            link("/games/lib/popular/genre:").map(|g| crate::tag::genre(&g)),
            link("href=\"/company/"),
            after(page, "release_year:", '/').next().and_then(|y| y.parse::<i64>().ok()),
            id,
            page.split_once("card-img").and_then(|p| after(p.1, "data-src=\"", '"').next()).filter(|u| u.contains("/co")),
        ],
    )?;
    Ok(())
}

/// The most liked reviews on Backloggd; those hidden as spoilers are left out.
fn player_reviews(db: &Connection, id: u32, number: i64) -> Result<bool> {
    let url = format!("https://backloggd.com/reviews/fetch/liked.turbo_stream?game_id={number}&page=1");
    let page = String::from_utf8_lossy(&fetch(&url)?).into_owned();
    let mut all = Vec::new();
    // Each starts with its writer's link: `<name>/review/<number>/" class="review-game-link"`.
    let starts: Vec<usize> = page.match_indices("\" class=\"review-game-link\"").map(|m| m.0).collect();
    for (i, at) in starts.iter().enumerate() {
        let who = page[..*at].rsplit("/u/").next().and_then(|w| w.split('/').next()).unwrap_or("Someone");
        let card = &page[*at..starts.get(i + 1).copied().unwrap_or(page.len())];
        if card.contains("spoiler") {
            continue;
        }
        let body = card.split_once("id=\"collapseReview").and_then(|c| c.1.split_once('>')).and_then(|c| c.1.split_once("</div>"));
        let Some(text) = body.and_then(|b| words(plain(b.0))) else { continue };
        let first = |mark, end| after(card, mark, end).next();
        all.push(json!({
            "who": who,
            "text": text,
            "stars": first("stars-top\" style=\"width:", '%').and_then(|w| w.parse::<i64>().ok()).map(|w| w / 10),
            "year": first("datetime=\"", '-').and_then(|y| y.parse::<i64>().ok()),
            "likes": card.split_once(" Like").and_then(|c| c.0.rsplit('>').next()?.replace(',', "").parse::<i64>().ok()),
        }));
    }
    all.truncate(KEEP);
    let any = !all.is_empty();
    keep(db, id, None, None, 0, all)?;
    Ok(any)
}
