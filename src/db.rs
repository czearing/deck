//! The catalog. The app never holds games in memory, only their order: four bytes a game. Titles, tags and art are read
//! for the few cards on screen, so a million games browse like a thousand.
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::path::{Path, PathBuf};

pub fn data_dir() -> PathBuf {
    std::env::var_os("DECK_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::data_local_dir().unwrap_or_default().join("Deck"))
}

/// The last step of `upgrade`, which goes up with each one added.
const VERSION: i64 = 18;

pub fn open(dir: &Path) -> Result<Connection> {
    std::fs::create_dir_all(dir)?;
    let db = Connection::open(dir.join("deck.db"))?;
    db.busy_timeout(std::time::Duration::from_secs(20))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-8000; PRAGMA mmap_size=1073741824;",
    )?;
    // Each part of Deck that reads the library opens it for itself, so an up-to-date one is ready at once.
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < VERSION {
        upgrade(&db, dir)?;
    }
    borrow_known(&db, dir)?;
    Ok(db)
}

fn upgrade(db: &Connection, dir: &Path) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS game(
            id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, title TEXT NOT NULL, sort TEXT NOT NULL,
            system TEXT NOT NULL, edition TEXT, year INTEGER, genre TEXT, developer TEXT, publisher TEXT, series TEXT,
            players TEXT, summary TEXT, sha1 TEXT, art TEXT, size INTEGER NOT NULL DEFAULT 0,
            modified INTEGER NOT NULL DEFAULT 0, state INTEGER NOT NULL DEFAULT 0, seen INTEGER NOT NULL DEFAULT 0,
            fav INTEGER NOT NULL DEFAULT 0, played INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX IF NOT EXISTS g_sort ON game(sort);
        CREATE INDEX IF NOT EXISTS g_system ON game(system);
        CREATE INDEX IF NOT EXISTS g_genre ON game(genre);
        CREATE INDEX IF NOT EXISTS g_year ON game(year);
        CREATE INDEX IF NOT EXISTS g_developer ON game(developer);
        CREATE INDEX IF NOT EXISTS g_publisher ON game(publisher);
        CREATE INDEX IF NOT EXISTS g_series ON game(series) WHERE series IS NOT NULL;
        CREATE INDEX IF NOT EXISTS g_fav ON game(fav) WHERE fav>0;
        CREATE INDEX IF NOT EXISTS g_played ON game(played) WHERE played>0;
        CREATE INDEX IF NOT EXISTS g_todo ON game(id) WHERE state=0;
        CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(title, series, developer, publisher, genre, content='game',
            content_rowid='id', prefix='1 2 3', tokenize='unicode61 remove_diacritics 2');
        CREATE TRIGGER IF NOT EXISTS g_ai AFTER INSERT ON game BEGIN
            INSERT INTO fts(rowid,title,series,developer,publisher,genre)
            VALUES(new.id,new.title,new.series,new.developer,new.publisher,new.genre); END;
        CREATE TRIGGER IF NOT EXISTS g_ad AFTER DELETE ON game BEGIN
            INSERT INTO fts(fts,rowid,title,series,developer,publisher,genre)
            VALUES('delete',old.id,old.title,old.series,old.developer,old.publisher,old.genre); END;
        CREATE TRIGGER IF NOT EXISTS g_au AFTER UPDATE OF title,series,developer,publisher,genre ON game BEGIN
            INSERT INTO fts(fts,rowid,title,series,developer,publisher,genre)
            VALUES('delete',old.id,old.title,old.series,old.developer,old.publisher,old.genre);
            INSERT INTO fts(rowid,title,series,developer,publisher,genre)
            VALUES(new.id,new.title,new.series,new.developer,new.publisher,new.genre); END;
        CREATE TABLE IF NOT EXISTS known(
            sha1 TEXT PRIMARY KEY, system TEXT NOT NULL, name TEXT NOT NULL, genre TEXT, developer TEXT, publisher TEXT,
            year INTEGER, players TEXT, art TEXT) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS k_name ON known(system, name);",
    )?;
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 1 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
            ALTER TABLE game ADD score INTEGER;
            ALTER TABLE game ADD rates TEXT;
            ALTER TABLE game ADD local INTEGER NOT NULL DEFAULT 1;
            ALTER TABLE game ADD origin TEXT;
            ALTER TABLE game ADD shots TEXT;
            ALTER TABLE game ADD pad TEXT;
            ALTER TABLE game ADD looked INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE known ADD summary TEXT;
            CREATE INDEX g_score ON game(score) WHERE score IS NOT NULL;
            CREATE INDEX g_local ON game(local);
            CREATE INDEX g_origin ON game(origin) WHERE origin IS NOT NULL;
            PRAGMA user_version=1;
            COMMIT;",
        )?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 2 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
            CREATE INDEX IF NOT EXISTS g_genre_score ON game(genre, score) WHERE score IS NOT NULL;
            CREATE INDEX IF NOT EXISTS g_system_score ON game(system, score) WHERE score IS NOT NULL;
            PRAGMA user_version=2;
            COMMIT;",
        )?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 3 {
        // Everything is looked up again when next opened, for its reviews.
        db.execute_batch(
            "BEGIN IMMEDIATE;
            ALTER TABLE game ADD rank INTEGER;
            CREATE TABLE review(game INTEGER PRIMARY KEY, body TEXT NOT NULL);
            CREATE TRIGGER g_review AFTER DELETE ON game BEGIN DELETE FROM review WHERE game=old.id; END;
            DROP INDEX g_genre_score;
            DROP INDEX g_system_score;
            CREATE INDEX g_rank ON game(rank) WHERE rank IS NOT NULL;
            CREATE INDEX g_genre_rank ON game(genre, rank) WHERE rank IS NOT NULL;
            CREATE INDEX g_system_rank ON game(system, rank) WHERE rank IS NOT NULL;
            UPDATE game SET rank=score*9 WHERE score IS NOT NULL;
            UPDATE game SET looked=0 WHERE looked>0;
            PRAGMA user_version=3;
            COMMIT;",
        )?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 4 {
        db.execute_batch("PRAGMA user_version=4")?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 5 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
            ALTER TABLE game ADD hidden INTEGER NOT NULL DEFAULT 0;
            CREATE INDEX g_hidden ON game(hidden) WHERE hidden>0;
            PRAGMA user_version=5;
            COMMIT;",
        )?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 6 {
        // Counts leave out what's hidden without reading anything but an index.
        let tx = db.unchecked_transaction()?;
        tx.execute_batch("ALTER TABLE game ADD pick INTEGER NOT NULL DEFAULT 0; CREATE INDEX g_kin ON game(system, sort, hidden);")?;
        for c in ["system", "genre", "year", "developer", "publisher", "series", "score", "local"] {
            let only = if matches!(c, "series" | "score") { format!(" WHERE {c} IS NOT NULL") } else { String::new() };
            tx.execute_batch(&format!("DROP INDEX g_{c}; CREATE INDEX g_{c} ON game({c}, hidden){only};"))?;
        }
        for c in ["genre", "system"] {
            tx.execute_batch(&format!(
                "DROP INDEX g_{c}_rank; CREATE INDEX g_{c}_rank ON game({c}, rank) WHERE rank IS NOT NULL AND hidden=0;"
            ))?;
        }
        tx.execute_batch("PRAGMA user_version=6")?;
        tx.commit()?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 7 {
        // Games nothing was found for are looked up again, now that more of them can be.
        db.execute_batch(
            "BEGIN IMMEDIATE;
            ALTER TABLE game ADD tags TEXT;
            CREATE INDEX g_tags ON game(id) WHERE tags<>'';
            CREATE INDEX g_untagged ON game(id) WHERE system='STEAM' AND tags IS NULL;
            CREATE INDEX g_missed ON game(looked) WHERE score IS NULL AND looked>0 AND system<>'STEAM' AND hidden=0;
            UPDATE game SET looked=0 WHERE score IS NULL AND looked>0 AND system<>'STEAM';
            UPDATE game SET summary=replace(summary,'\\[','[') WHERE looked<>0 AND summary LIKE '%\\[%';
            PRAGMA user_version=7;
            COMMIT;",
        )?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 8 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
            ALTER TABLE game ADD guide INTEGER;
            CREATE TABLE guide(id INTEGER PRIMARY KEY, name TEXT NOT NULL, year INTEGER, genre TEXT, developer TEXT,
                publisher TEXT, players TEXT, score INTEGER, votes INTEGER NOT NULL, cover TEXT, more BLOB);
            CREATE TABLE called(system TEXT, name TEXT, guide INTEGER, edition TEXT, PRIMARY KEY(system, name, guide))
                WITHOUT ROWID;
            CREATE TABLE kept(name TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
            DROP INDEX IF EXISTS g_unseen;
            CREATE INDEX g_unseen ON game(rank) WHERE looked<=0 AND score IS NULL AND hidden=0;
            PRAGMA user_version=8;
            COMMIT;",
        )?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 9 {
        // Retro games place by their ratings alone. Each says how many gave one, as in "12 players on Backloggd".
        db.execute_batch(&format!(
            "BEGIN IMMEDIATE;
            ALTER TABLE game DROP COLUMN seen;
            WITH r AS (SELECT id, max(COALESCE(CAST(rates AS INTEGER),0),1) v,
                min(score+CASE WHEN rates LIKE '%Backloggd' THEN {} ELSE 0 END,100) s FROM game WHERE system<>'STEAM')
            UPDATE game SET rank=(r.s*r.v+2800)*10/(r.v+40) FROM r
            WHERE r.id=game.id AND rank IS NOT (r.s*r.v+2800)*10/(r.v+40);
            PRAGMA user_version=9;
            COMMIT;",
            crate::tag::BACKLOGGD
        ))?;
        // The emulator Deck once had inside kept its cores here.
        let _ = std::fs::remove_dir_all(dir.join("cores"));
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 10 {
        let tx = db.unchecked_transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS folder(path TEXT NOT NULL UNIQUE, local INTEGER NOT NULL, place INTEGER NOT NULL DEFAULT 0);",
        )?;
        // These were once listed in files.
        let listed = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
        let (mut games, sources) = (listed("games.txt"), listed("sources.txt"));
        if games.trim().is_empty() {
            games = dirs::home_dir().unwrap_or_default().join("Games").to_string_lossy().into_owned();
        }
        for (text, local) in [(&games, true), (&sources, false)] {
            for path in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                tx.execute("INSERT OR IGNORE INTO folder(path,local) VALUES(?,?)", rusqlite::params![path, local])?;
            }
        }
        // Switch 2 games were taken for Switch ones. The next scan sorts them out, and they're looked up again.
        tx.execute_batch(
            "UPDATE game SET modified=0, looked=0, guide=NULL, score=NULL WHERE system='SWITCH'
                AND (path LIKE '%switch%2%' OR path LIKE '%ns2%' OR path LIKE '%nsw2%');
            PRAGMA user_version=10;",
        )?;
        tx.commit()?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 11 {
        // RetroArch was noted down for playing these when nothing else could. Deck does now.
        for s in crate::emu::own_systems() {
            db.execute("DELETE FROM kept WHERE name='emu:'||? AND value='RetroArch'", [s])?;
        }
        db.execute_batch("PRAGMA user_version=11")?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 12 {
        // The server's list is read again, for which of its games play in a browser.
        db.execute_batch(
            "BEGIN IMMEDIATE;
            ALTER TABLE game ADD cloud TEXT;
            CREATE INDEX g_cloud ON game(id) WHERE cloud IS NOT NULL;
            DELETE FROM kept WHERE name='offers';
            PRAGMA user_version=12;
            COMMIT;",
        )?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 13 {
        // And again, for the arcade games in it.
        db.execute_batch("DELETE FROM kept WHERE name='offers'; PRAGMA user_version=13")?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 14 {
        // Neo Geo games were among the arcade ones. The next scan sorts out the ones in folders of their own.
        let tx = db.unchecked_transaction()?;
        tx.execute_batch(
            "UPDATE game SET system='NEOGEO' WHERE system='ARC' AND local=0 AND path LIKE 'http%/NEOGEO-%';
            UPDATE game SET modified=0 WHERE system='ARC' AND path LIKE '%neo%geo%' AND path NOT LIKE 'http%';
            INSERT OR IGNORE INTO kept SELECT 'emu:NEOGEO',value FROM kept WHERE name='emu:ARC';
            PRAGMA user_version=14;",
        )?;
        tx.commit()?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 15 {
        // Versions of a game under other titles or accents were games of their own.
        let tx = db.unchecked_transaction()?;
        // `bond` is what the ways to play one game share, as "SWITCH/some game".
        tx.execute_batch("ALTER TABLE game ADD bond TEXT; CREATE INDEX g_guide ON game(system, guide) WHERE guide IS NOT NULL")?;
        let rows = |sql: &str| -> Result<Vec<(u32, String, String)>> {
            Ok(tx.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?)
        };
        for (id, title, was) in rows("SELECT id,title,sort FROM game")? {
            let now = sort_key(&title);
            if now != was {
                tx.execute("UPDATE game SET sort=? WHERE id=?", params![now, id])?;
            }
        }
        let names: Vec<(String, String)> = tx
            .prepare("SELECT DISTINCT system,name FROM called WHERE name GLOB '*[^ -~]*'")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (system, name) in names {
            let now = plain(&name);
            if now != name {
                let sql = "INSERT OR IGNORE INTO called SELECT system,?1,guide,edition FROM called WHERE system=?2 AND name=?3";
                tx.execute(sql, params![now, system, name])?;
                tx.execute("DELETE FROM called WHERE system=? AND name=?", params![system, name])?;
            }
        }
        let lost = "SELECT id,'','' FROM game WHERE guide IS NULL AND state<>0 AND system NOT IN ('STEAM','PC')";
        rows(lost)?.iter().try_for_each(|g| crate::guide::fit(&tx, g.0))?;
        crate::tag::edit(&tx)?;
        // One of them hidden for being there twice shouldn't hide the game.
        tx.execute_batch(
            "UPDATE game SET hidden=2 WHERE hidden=1 AND system NOT IN ('STEAM','PC') AND EXISTS
                (SELECT 1 FROM game o WHERE o.system=game.system AND o.guide=game.guide AND o.hidden=0);
            PRAGMA user_version=15;",
        )?;
        tx.commit()?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 16 {
        let tx = db.unchecked_transaction()?;
        let has = "SELECT EXISTS(SELECT 1 FROM pragma_table_info('game') WHERE name='bond')";
        if !tx.query_row(has, [], |r| r.get::<_, bool>(0))? {
            tx.execute_batch("ALTER TABLE game ADD bond TEXT")?;
        }
        tx.execute_batch(
            "ALTER TABLE game ADD unfit INTEGER NOT NULL DEFAULT 0;
            CREATE INDEX g_bond ON game(bond, hidden) WHERE bond IS NOT NULL;
            PRAGMA user_version=16;",
        )?;
        crate::versions::settle_all(&tx)?;
        tx.commit()?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 17 {
        // Nintendo DS saves were looked for beside the game even when melonDS keeps them elsewhere. The player's own there
        // were never met, so they get to pick.
        db.execute_batch("DELETE FROM kept WHERE name GLOB 'save:*.nds'; PRAGMA user_version=17")?;
    }
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 18 {
        // Deck plays these by itself now, and goes on where a game was left on any device, which melonDS can't. It was only
        // in use for want of that.
        db.execute_batch("DELETE FROM kept WHERE name='emu:NDS' AND value='melonDS'; PRAGMA user_version=18")?;
    }
    Ok(())
}

/// Whether lists show games this device can't run.
pub fn shows_unfit(db: &Connection) -> bool {
    crate::cloud::kept(db, "unfit").is_some()
}

/// Hides games this device can't run, or shows them again. `hidden` is 3 for those.
pub fn hide_unfit(db: &Connection) -> Result<usize> {
    let n = db.execute("UPDATE game SET hidden=0 WHERE hidden=3 AND (unfit=0 OR ?)", [shows_unfit(db)])?;
    Ok(n + db.execute("UPDATE game SET hidden=3 WHERE unfit=1 AND hidden=0 AND NOT ?", [shows_unfit(db)])?)
}

/// A new device starts from the `known.db` shipped beside the app, so games are recognised offline.
fn borrow_known(db: &Connection, dir: &Path) -> Result<()> {
    if db.query_row("SELECT EXISTS(SELECT 1 FROM known)", [], |r| r.get(0))? {
        return Ok(());
    }
    let beside = match crate::update::bundle() {
        Some(app) => Some(app.join("Contents/Resources/known.db")),
        None => std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("known.db"))),
    };
    if let Some(from) = beside.into_iter().chain([dir.join("known.db")]).find(|f| f.exists()) {
        db.execute("ATTACH ? AS pack", [from.to_string_lossy()])?;
        db.execute("INSERT OR IGNORE INTO main.known SELECT * FROM pack.known", [])?;
        db.execute("DETACH pack", [])?;
    }
    Ok(())
}

/// Writes the release database to `to`, for shipping with the app.
pub fn pack(db: &Connection, to: &Path) -> Result<usize> {
    let _ = std::fs::remove_file(to);
    db.execute("ATTACH ? AS pack", [to.to_string_lossy()])?;
    db.execute(
        "CREATE TABLE pack.known(sha1 TEXT PRIMARY KEY, system TEXT, name TEXT, genre TEXT, developer TEXT,
        publisher TEXT, year INTEGER, players TEXT, art TEXT, summary TEXT) WITHOUT ROWID",
        [],
    )?;
    let n = db.execute("INSERT INTO pack.known SELECT sha1,system,name,genre,developer,
        publisher,year,players,art,NULL FROM main.known", [])?;
    db.execute("DETACH pack", [])?;
    Ok(n)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Facet {
    /// The order games come in, chosen like a tag.
    Sort,
    Place,
    System,
    Genre,
    Rating,
    Decade,
    Developer,
    Publisher,
    Series,
}

pub const SORTS: [&str; 4] = ["Top rated", "Newest", "Recently added", "A–Z"];
pub const HERE: &str = "On this device";
pub const AWAY: &str = "To download";
/// Games the user keeps out of every other list.
pub const HIDDEN: &str = "Hidden";
/// The rating tiers, with the lowest score out of 100 in each.
pub const TIERS: [(&str, i64); 4] = [("Acclaimed", 80), ("Favorable", 65), ("Mixed", 50), ("Unfavorable", 0)];

pub fn tier(score: i64) -> usize {
    TIERS.iter().position(|t| score >= t.1).unwrap_or(3)
}

/// Where a score out of 100 from `votes` people places a game. Few votes pull it toward the middle, so a handful of
/// fans can't put a game above one that thousands love.
pub fn rank(score: i64, votes: i64) -> i64 {
    (score * votes + 70 * 40) * 10 / (votes + 40)
}

/// The same for Steam, where a few hundred reviews is few. The more there are the closer it gets to its real score, so
/// it's one of the best only when very many people say so.
pub fn steam_rank(score: i64, votes: i64) -> i64 {
    let doubt = 0.5f64.powf((votes as f64 + 1.0).log10());
    (score as f64 * 10.0 - (score as f64 - 50.0) * 10.0 * doubt).round() as i64
}

impl Facet {
    pub const ALL: [Facet; 9] = [
        Facet::Sort,
        Facet::Place,
        Facet::System,
        Facet::Genre,
        Facet::Rating,
        Facet::Decade,
        Facet::Developer,
        Facet::Publisher,
        Facet::Series,
    ];
    pub fn label(self) -> &'static str {
        ["Sort", "Where", "System", "Genre", "Rating", "Decade", "Developer", "Publisher", "Series"][self as usize]
    }
    fn column(self) -> &'static str {
        ["", "local", "system", "genre", "score", "year", "developer", "publisher", "series"][self as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Shelf {
    /// Rows of picks rather than one list.
    #[default]
    Home,
    All,
    Recent,
    Favorites,
    /// Games like one of them.
    Like(u32),
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Query {
    pub shelf: Shelf,
    pub text: String,
    pub tags: Vec<(Facet, String)>,
}

impl Query {
    /// Which of `SORTS` the list is in; the last played come in their own order.
    pub fn sort(&self) -> usize {
        let picked = self.tags.iter().find(|t| t.0 == Facet::Sort).and_then(|t| SORTS.iter().position(|s| *s == t.1));
        picked.unwrap_or(if self.shelf == Shelf::Favorites { 3 } else { 0 })
    }
}

/// A row on the home screen.
#[derive(Clone, Debug)]
pub struct Rail {
    pub title: String,
    pub ids: Vec<u32>,
    /// Systems and how many games each has, in the row that has those instead of games.
    pub systems: Vec<(String, u32)>,
    /// The whole list it's taken from.
    pub all: Query,
}

#[derive(Clone, Debug, Default)]
pub struct Game {
    pub id: u32,
    pub path: String,
    pub title: String,
    pub system: String,
    pub edition: Option<String>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub developer: Option<String>,
    pub publisher: Option<String>,
    pub series: Option<String>,
    pub players: Option<String>,
    pub art: Option<String>,
    pub fav: bool,
    pub played: i64,
    /// Out of 100.
    pub score: Option<i64>,
    /// On this device, rather than waiting to be downloaded.
    pub local: bool,
    /// Where on the server it plays in a browser.
    pub cloud: Option<String>,
    /// The picture for its card: the server's small one if it's from there.
    pub card: Option<String>,
}

impl Game {
    pub fn steam(&self) -> Option<&str> {
        self.path.strip_prefix("steam:")
    }
}

/// What only a game's own page shows, read when it's opened.
#[derive(Clone, Debug, Default)]
pub struct Detail {
    pub summary: Option<String>,
    pub shots: Vec<String>,
    pub rates: Option<String>,
    pub pad: Option<String>,
    pub origin: Option<String>,
    pub hidden: bool,
    /// Its server has a newer one.
    pub update: bool,
    pub looked: i64,
    pub size: i64,
    /// The overall verdict and how many wrote one.
    pub verdict: Option<(String, i64)>,
    pub reviews: Vec<Review>,
}

#[derive(Clone, Debug, Default)]
pub struct Review {
    pub who: String,
    pub text: String,
    /// Whether they recommend it, where that's asked.
    pub good: Option<bool>,
    /// Out of ten half stars.
    pub stars: Option<i64>,
    /// Hours played when it was written.
    pub hours: Option<i64>,
    pub year: Option<i64>,
    pub likes: i64,
}

pub fn detail(db: &Connection, g: &Game) -> Result<Detail> {
    type Raw = (Detail, Option<String>, Option<String>);
    let (mut d, shots, sha1): Raw = db.query_row(
        "SELECT summary,rates,pad,origin,looked,size,shots,sha1,hidden=1 FROM game WHERE id=?",
        [g.id],
        |r| {
            let d = Detail {
                summary: r.get(0)?,
                shots: vec![],
                rates: r.get(1)?,
                pad: r.get(2)?,
                origin: r.get(3)?,
                looked: r.get(4)?,
                size: r.get(5)?,
                hidden: r.get(8)?,
                ..Default::default()
            };
            Ok((d, r.get(6)?, r.get(7)?))
        },
    )?;
    d.update = g.local && crate::cloud::kept(db, &format!("new:{}", g.path)).is_some();
    let known = |sql: &str, p: &[&dyn rusqlite::ToSql]| {
        db.prepare_cached(&format!("SELECT system,name,summary FROM known WHERE {sql} LIMIT 1"))?
            .query_row(p, |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))
            .optional()
    };
    if g.steam().is_none() {
        let stem = Path::new(&g.path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let k = match known("sha1=?", params![sha1])? {
            None => known("system=? AND name=?", params![g.system, stem])?,
            k => k,
        };
        let (told, shots) = crate::guide::more(db, g.id)?;
        let pictured = k.is_some();
        d.summary = told.or(d.summary);
        if let Some((system, name, summary)) = k {
            d.summary = d.summary.or(summary);
            if let Some(s) = crate::tag::system(&system) {
                let name = crate::tag::art_name(&name);
                d.shots.extend(["Named_Snaps", "Named_Titles"].map(|k| format!("{k}:{}/{name}", s.art)));
            }
        } else if let Some(a) = g.art.as_ref().filter(|a| crate::tag::system(&g.system).is_some_and(|s| !s.art.is_empty() && a.starts_with(s.art))) {
            // A version nobody lists shows the pictures of the one its cover is from.
            d.shots.extend(["Named_Snaps", "Named_Titles"].map(|k| format!("{k}:{a}")));
        }
        if !pictured && !shots.is_empty() {
            d.shots = shots;
        }
    }
    d.shots.extend(shots.unwrap_or_default().lines().map(str::to_string));
    let body: Option<String> =
        db.prepare_cached("SELECT body FROM review WHERE game=?")?.query_row([g.id], |r| r.get(0)).optional()?;
    if let Some(v) = body.and_then(|b| serde_json::from_str::<serde_json::Value>(&b).ok()) {
        d.verdict = v["verdict"].as_str().map(|s| (s.to_string(), v["count"].as_i64().unwrap_or(0)));
        d.reviews = v["all"].as_array().into_iter().flatten().map(|r| Review {
            who: r["who"].as_str().unwrap_or("").into(),
            text: r["text"].as_str().unwrap_or("").into(),
            good: r["good"].as_bool(),
            stars: r["stars"].as_i64(),
            hours: r["hours"].as_i64(),
            year: r["year"].as_i64(),
            likes: r["likes"].as_i64().unwrap_or(0),
        }).collect();
    }
    Ok(d)
}

fn game(r: &Row) -> rusqlite::Result<Game> {
    let (path, art): (String, Option<String>) = (r.get(1)?, r.get(11)?);
    let from: Option<String> = r.get(17)?;
    let card = match crate::server::id_in(from.as_deref().unwrap_or(&path)) {
        Some(id) => Some(format!("cover:{id}|{}", art.as_deref().unwrap_or(""))),
        None => art.clone(),
    };
    Ok(Game {
        id: r.get(0)?,
        path,
        title: r.get(2)?,
        system: r.get(3)?,
        edition: r.get(4)?,
        year: r.get(5)?,
        genre: r.get(6)?,
        developer: r.get(7)?,
        publisher: r.get(8)?,
        series: r.get(9)?,
        players: r.get(10)?,
        art,
        fav: r.get(12)?,
        played: r.get(13)?,
        score: r.get(14)?,
        local: r.get(15)?,
        cloud: r.get(16)?,
        card,
    })
}

pub fn games(db: &Connection, ids: &[u32]) -> Result<Vec<Game>> {
    let mut q = db.prepare_cached(
        "SELECT id,path,title,system,edition,year,genre,developer,publisher,series,players,art,fav,played,score,
        local,cloud,origin FROM game WHERE id=?",
    )?;
    Ok(ids.iter().filter_map(|id| q.query_row([id], game).optional().transpose()).collect::<Result<_, _>>()?)
}

/// A set of game ids, one bit each.
struct Bits(Vec<u64>);
impl Bits {
    fn add(&mut self, id: u32) {
        let i = id as usize / 64;
        if i >= self.0.len() {
            self.0.resize(i + 1, 0);
        }
        self.0[i] |= 1 << (id % 64);
    }
    fn has(&self, id: u32) -> bool {
        self.0.get(id as usize / 64).is_some_and(|w| w >> (id % 64) & 1 == 1)
    }
}

/// Keeps the whole library's order and answers a view by walking it past the sets its filters match.
#[derive(Default)]
pub struct Catalog {
    /// One for each of `SORTS`, read when first wanted.
    orders: [Vec<u32>; SORTS.len()],
    /// Games no list shows, other than the one of hidden games.
    out: Option<Bits>,
    /// Games with reviews, those with the most first. Read by the first search.
    fame: Vec<u32>,
    /// Versions with the one shown for them, so a game is found by any of its titles. Read by the first search.
    stand: Option<Vec<(u32, u32)>>,
}

/// Far more people review games on Steam than elsewhere, so each site's count is brought to a like scale. Steam's own
/// is only known once a game has been looked up.
const FAME: &str = "SELECT game.id FROM game LEFT JOIN review ON review.game=game.id AND system='STEAM' WHERE score IS NOT NULL
    ORDER BY CASE WHEN system='STEAM' THEN COALESCE(json_extract(body,'$.count'),5000)
        WHEN rates LIKE '%LaunchBox' THEN CAST(rates AS INTEGER)*100 ELSE CAST(rates AS INTEGER)*5 END DESC, rank DESC";

impl Catalog {
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    fn order(&mut self, db: &Connection, sort: usize) -> Result<()> {
        if !self.orders[sort].is_empty() {
            return Ok(());
        }
        let (first, rest) = match sort {
            0 => ("SELECT id FROM game WHERE rank IS NOT NULL ORDER BY rank DESC, year DESC", 1),
            1 => ("SELECT id FROM game WHERE year>0 ORDER BY year DESC", 3),
            2 => ("SELECT id FROM game ORDER BY id DESC", sort),
            _ => ("SELECT id FROM game ORDER BY sort", sort),
        };
        let mut out = ids(db, first, params![])?;
        // Games without a score or year follow the ones that have it.
        if rest != sort {
            self.order(db, rest)?;
            let mut have = Bits(Vec::new());
            out.iter().for_each(|id| have.add(*id));
            out.extend(self.orders[rest].iter().filter(|id| !have.has(**id)));
        }
        self.orders[sort] = out;
        Ok(())
    }

    pub fn list(&mut self, db: &Connection, q: &Query) -> Result<Vec<u32>> {
        self.order(db, q.sort())?;
        let want = q.tags.iter().any(|t| t.0 == Facet::Place && t.1 == HIDDEN);
        let mut sets = Vec::new();
        if want {
            sets.push(set(db, "SELECT id FROM game WHERE hidden>0 AND hidden=1", params![])?);
        }
        if !crate::net::online() {
            sets.push(set(db, "SELECT id FROM game WHERE local=1", params![])?);
        }
        if self.out.is_none() {
            self.out = Some(set(db, "SELECT id FROM game WHERE hidden>0", params![])?);
        }
        for (f, v) in q.tags.iter().filter(|t| t.0 != Facet::Sort) {
            let c = f.column();
            sets.push(match f {
                Facet::Decade => {
                    let from: i64 = v.trim_end_matches('s').parse()?;
                    set(db, "SELECT id FROM game WHERE year>=? AND year<?", params![from, from + 10])?
                }
                Facet::Rating => {
                    let i = TIERS.iter().position(|t| t.0 == v).unwrap_or(0);
                    let below = if i == 0 { 101 } else { TIERS[i - 1].1 };
                    set(db, "SELECT id FROM game WHERE score>=? AND score<?", params![TIERS[i].1, below])?
                }
                Facet::Place if want => continue,
                Facet::Place => set(db, "SELECT id FROM game WHERE local=?", params![v == HERE])?,
                Facet::System if crate::tag::platform_id(v) == crate::pc::ID => {
                    set(db, "SELECT id FROM game WHERE system IN ('STEAM',?)", params![crate::pc::ID])?
                }
                // A recompilation is a PC program, but stands for the console's game.
                Facet::System => {
                    let sql = "SELECT id FROM game WHERE system=?1 UNION ALL SELECT id FROM game WHERE bond>?1||'/' AND bond<?1||'0'";
                    set(db, sql, params![v])?
                }
                _ => set(db, &format!("SELECT id FROM game WHERE {c}=?"), params![v])?,
            });
        }
        let text = sort_key(&q.text);
        let words: Vec<_> = words(&q.text).map(|w| format!("\"{w}\"*")).collect();
        if !words.is_empty() {
            if self.stand.is_none() {
                let sql = "SELECT v.id,g.id FROM game v JOIN game g ON g.system=v.system AND g.guide=v.guide AND g.hidden<>2
                    WHERE v.hidden=2 AND v.system NOT IN ('STEAM','PC')";
                let all = db.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
                self.stand = Some(all);
            }
            sets.push(found(set(db, "SELECT rowid FROM fts WHERE fts MATCH ?", params![words.join(" ")])?, &self.stand));
        }
        let base = match q.shelf {
            Shelf::Home | Shelf::All => None,
            Shelf::Recent => {
                Some(ids(db, "SELECT id FROM game WHERE played>0 ORDER BY played DESC LIMIT 200", params![])?)
            }
            Shelf::Like(id) => Some(alike(db, id, 200)?),
            Shelf::Favorites => {
                sets.push(set(db, "SELECT id FROM game WHERE fav>0", params![])?);
                None
            }
        };
        let keep = |id: &u32| (want || self.out.as_ref().is_none_or(|o| !o.has(*id))) && sets.iter().all(|s| s.has(*id));
        let out: Vec<u32> = base.as_ref().unwrap_or(&self.orders[q.sort()]).iter().copied().filter(keep).collect();
        if words.is_empty() || text.is_empty() {
            return Ok(out);
        }
        if base.is_some() || q.tags.iter().any(|t| t.0 == Facet::Sort) {
            return Ok(out);
        }
        // By how well the title fits: all of it, its start, some of its words, or only its series, makers or genre.
        // Those that fit alike go by how many reviews they have.
        let end = format!("{text}\u{10ffff}");
        let fits = [
            set(db, "SELECT id FROM game WHERE sort=?", params![text])?,
            set(db, "SELECT id FROM game WHERE sort>=? AND sort<?", params![text, end])?,
            set(db, "SELECT rowid FROM fts WHERE fts MATCH ?", params![format!("title : ({})", words.join(" "))])?,
        ]
        .map(|s| found(s, &self.stand));
        if self.fame.is_empty() {
            self.fame = ids(db, FAME, params![])?;
        }
        let mut have = Bits(Vec::new());
        let mut tiers: [Vec<u32>; 4] = Default::default();
        for id in self.fame.iter().chain(&out).copied().filter(keep) {
            if !have.has(id) {
                have.add(id);
                tiers[fits.iter().position(|f| f.has(id)).unwrap_or(3)].push(id);
            }
        }
        Ok(tiers.concat())
    }
}

/// Adds the games shown for the versions in a set.
fn found(mut set: Bits, stand: &Option<Vec<(u32, u32)>>) -> Bits {
    for (version, game) in stand.iter().flatten() {
        if set.has(*version) {
            set.add(*game);
        }
    }
    set
}

const ROW: usize = 24;

/// Without internet only what's on this device is shown.
fn here() -> &'static str {
    if crate::net::online() { "hidden=0" } else { "hidden=0 AND local=1" }
}

/// Takes the first games of a query for a row, skipping other editions of one already in it.
fn row(
    db: &Connection,
    into: &mut Vec<u32>,
    seen: &mut Vec<String>,
    sql: &str,
    p: &[&dyn rusqlite::ToSql],
    most: usize,
) -> Result<()> {
    let mut q = db.prepare_cached(sql)?;
    let mut rows = q.query(p)?;
    while let Some(r) = rows.next()? {
        let sort: String = r.get(1)?;
        if into.len() < most && !seen.contains(&sort) {
            into.push(r.get(0)?);
            seen.push(sort);
        }
    }
    Ok(())
}

/// Half a row of the best with a tag, then other good ones that change each day. Each is one index lookup, whatever the size.
fn picks(db: &Connection, f: Facet, v: &str, day: u64, seen: &mut Vec<String>) -> Result<Vec<u32>> {
    let (c, here) = (f.column(), here());
    let mut out = Vec::new();
    let mut n = day.wrapping_mul(0x9e3779b97f4a7c15) ^ v.bytes().fold(7, |a, b| a * 31 + b as u64);
    let best = format!("SELECT id,sort FROM game WHERE {c}=?1 AND rank IS NOT NULL AND {here} ORDER BY rank DESC LIMIT 200");
    row(db, &mut out, seen, &best, params![v], ROW / 2)?;
    let mixed = format!("SELECT id,sort FROM ({best}) ORDER BY (id*2654435761+?2)*2654435761%1000003");
    row(db, &mut out, seen, &mixed, params![v, (n % 1000003) as i64], ROW)?;
    let last: i64 = db.query_row(&format!("SELECT COALESCE(max(id),0) FROM game WHERE {c}=? AND {here}"), [v], |r| r.get(0))?;
    // A few on from anywhere, as a big library can have hardly any with a cover.
    let any = format!(
        "SELECT id,sort FROM (SELECT id,sort,art FROM game WHERE {c}=? AND {here} AND id>=? LIMIT 200) WHERE art IS NOT NULL LIMIT 1"
    );
    for _ in 0..ROW * 2 {
        if out.len() >= ROW {
            break;
        }
        n ^= n << 13;
        n ^= n >> 7;
        n ^= n << 17;
        row(db, &mut out, seen, &any, params![v, (n % (last.max(0) as u64 + 1)) as i64], ROW)?;
    }
    Ok(out)
}

/// Games like this one, closest first. What each is about counts the most, wherever it's kept: genres are broad, and
/// Steam's are often wrong.
pub fn alike(db: &Connection, id: u32, most: usize) -> Result<Vec<u32>> {
    let sql = "SELECT g.sort,COALESCE(g.tags,''),g.system,g.genre,g.developer,g.series,g.year,COALESCE(g.summary,''),k.genre,k.more
        FROM game g LEFT JOIN guide k ON k.id=g.guide WHERE g.id=?";
    type Text = Option<String>;
    type One = (String, String, String, Text, Text, Text, Option<i64>, String, Text, Option<Vec<u8>>);
    let (sort, tags, system, genre, developer, series, year, summary, second, more): One = db.query_row(sql, [id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?))
    })?;
    // Its series, its makers' other games, and the best of its genres and of its system.
    let sql = "SELECT g.id,g.sort,g.rank,g.series=?1 AND ?1<>'',g.developer=?2 AND ?2<>'',g.genre IN (?3,?7) OR k.genre IN (?3,?7),
            g.system=?5,abs(g.year-?4),COALESCE(g.summary,''),k.more,g.system='STEAM' FROM game g LEFT JOIN guide k ON k.id=g.guide
        WHERE g.hidden=0 AND g.id<>?6 AND g.id IN (
            SELECT * FROM (SELECT id FROM game WHERE series=?1 AND ?1<>'' AND hidden=0 LIMIT 200)
            UNION SELECT * FROM (SELECT id FROM game WHERE developer=?2 AND ?2<>'' AND hidden=0 LIMIT 300)
            UNION SELECT * FROM (SELECT id FROM game WHERE genre=?3 AND rank IS NOT NULL AND hidden=0 ORDER BY rank DESC LIMIT 1500)
            UNION SELECT * FROM (SELECT id FROM game WHERE genre=?7 AND rank IS NOT NULL AND hidden=0 ORDER BY rank DESC LIMIT 1000)
            UNION SELECT * FROM (SELECT id FROM game WHERE system=?5 AND rank IS NOT NULL AND hidden=0 ORDER BY rank DESC LIMIT 500))";
    struct Near {
        id: u32,
        sort: String,
        fits: f64,
        series: bool,
        genre: bool,
        summary: String,
        more: Option<Vec<u8>>,
    }
    let steam = system == "STEAM";
    let mut q = db.prepare_cached(&sql.replace("hidden=0", here()))?;
    let near = q.query_map(params![series, developer, genre, year, system, id, second], |r| {
        let on = |i| -> rusqlite::Result<bool> { Ok(r.get::<_, Option<bool>>(i)?.unwrap_or(false)) };
        let (series, maker, system) = (on(3)?, on(4)?, on(6)?);
        let genre = on(5)? && on(10)? == steam;
        let years = r.get::<_, Option<i64>>(7)?.unwrap_or(10).min(10) as f64;
        let good = r.get::<_, Option<i64>>(2)?.unwrap_or(0) as f64 / 1000.0;
        let part = |on: bool, much: f64| if on { much } else { 0.0 };
        let fits = part(series, 1.2) + part(maker, 0.15) + part(genre, 0.2) + part(system, 0.1) + good * 0.3 - years * 0.02;
        Ok(Near { id: r.get(0)?, sort: r.get(1)?, fits, series, genre, summary: r.get(8)?, more: r.get(9)? })
    })?;
    let mut near: Vec<Near> = near.collect::<Result<_, _>>()?;
    let versions = crate::versions::family(db, id)?;
    near.retain(|n| !versions.contains(&n.id));
    let own = format!("{sort} {summary} {}", crate::guide::about(more.as_deref()));
    let said = by_words(&own, &near, |n| format!("{} {} {}", n.sort, n.summary, crate::guide::about(n.more.as_deref())));
    let mut all: HashMap<u32, (f64, String)> = HashMap::new();
    for (n, said) in near.into_iter().zip(said) {
        // Players' tags say more than a genre does, so with those a genre alone isn't enough.
        if n.series || said > 0.12 || tags.is_empty() && n.genre {
            all.insert(n.id, (n.fits + said * 9.0, n.sort));
        }
    }
    if !tags.is_empty() {
        for (close, id, sort) in by_tags(db, id, &tags)? {
            all.entry(id).or_insert((0.0, sort)).0 += close * 2.0;
        }
    }
    let mut near: Vec<_> = all.into_iter().map(|(id, (close, sort))| (close, id, sort)).collect();
    near.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut seen = HashSet::from([sort]);
    Ok(near.into_iter().filter(|n| seen.insert(n.2.clone())).take(most).map(|n| n.1).collect())
}

/// How alike each text is to this one, from 0 to 1. Words few of them use count the most.
fn by_words<T: Sync>(own: &str, all: &[T], text: impl Fn(&T) -> String + Sync) -> Vec<f64> {
    // Boxer, boxers and boxing are one word.
    let stem = |w: &str| {
        let w = w.strip_suffix('s').unwrap_or(w);
        let w = ["ing", "er", "ed", "e"].iter().find_map(|e| w.strip_suffix(e).filter(|w| w.len() > 2)).unwrap_or(w);
        BuildHasherDefault::<DefaultHasher>::default().hash_one(w)
    };
    let split = |text: &str| -> HashSet<u64> { words(&text.to_lowercase()).filter(|w| w.len() > 3).map(stem).collect() };
    let own = split(own);
    // Reading the texts is nearly all of the work, so a few cores share it.
    let all: Vec<HashSet<u64>> = std::thread::scope(|s| {
        let (split, text) = (&split, &text);
        let read = |part: &'_ [T]| part.iter().map(|t| split(&text(t))).collect::<Vec<_>>();
        let parts = all.chunks(all.len().div_ceil(4).max(1)).map(|part| s.spawn(move || read(part)));
        let parts: Vec<_> = parts.collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    });
    let mut count: HashMap<u64, f64> = HashMap::new();
    all.iter().flatten().for_each(|w| *count.entry(*w).or_default() += 1.0);
    let n = all.len() as f64 + 1.0;
    let weight = |w: &u64| (n / (count.get(w).unwrap_or(&0.0) + 1.0)).ln().max(0.0).powi(2);
    // A few words in common say little, so short texts count as longer ones.
    let long = |t: &HashSet<u64>| (t.iter().map(weight).sum::<f64>() + 200.0).sqrt();
    let len = long(&own);
    all.iter().map(|t| t.intersection(&own).map(weight).sum::<f64>() / (len * long(t))).collect()
}

/// Compares what players on Steam say each game is. A tag few games have says more than one most do.
fn by_tags(db: &Connection, id: u32, own: &str) -> Result<Vec<(f64, u32, String)>> {
    const FLOOR: f64 = 0.25;
    let read = |tags: &str| -> Vec<(u32, f64)> {
        let all = tags.split(',').filter_map(|t| t.split_once(':'));
        let all: Vec<(u32, f64)> = all.filter_map(|(t, w)| Some((t.parse().ok()?, w.parse().ok()?))).collect();
        let top = all.iter().map(|t| t.1).fold(1.0, f64::max);
        all.into_iter().map(|(t, w)| (t, (w / top).sqrt())).collect()
    };
    let mut q = db.prepare_cached(&format!("SELECT id,sort,tags FROM game WHERE tags<>'' AND {}", here()))?;
    let all: Vec<(u32, String, String)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    let mut all: Vec<_> = all.into_iter().map(|(id, sort, tags)| (id, sort, read(&tags))).collect();
    let mut count: HashMap<u32, f64> = HashMap::new();
    all.iter().flat_map(|g| &g.2).for_each(|t| *count.entry(t.0).or_default() += 1.0);
    let n = all.len() as f64 + 1.0;
    let weigh = |tags: &mut Vec<(u32, f64)>| {
        tags.iter_mut().for_each(|t| t.1 *= (n / count.get(&t.0).unwrap_or(&1.0)).ln());
        let long = tags.iter().map(|t| t.1 * t.1).sum::<f64>().sqrt().max(1e-9);
        tags.iter_mut().for_each(|t| t.1 /= long);
    };
    let mut own = read(own);
    weigh(&mut own);
    let own: HashMap<u32, f64> = own.into_iter().collect();
    all.iter_mut().for_each(|g| weigh(&mut g.2));
    let near = all.into_iter().filter(|g| g.0 != id).map(|(id, sort, tags)| {
        (tags.iter().map(|t| t.1 * own.get(&t.0).unwrap_or(&0.0)).sum::<f64>(), id, sort)
    });
    Ok(near.filter(|g| g.0 >= FLOOR).collect())
}

/// The home screen: what you're playing, then the best, the new and a way into the rest.
pub fn home(db: &Connection, day: u64) -> Result<Vec<Rail>> {
    let mut out: Vec<Rail> = Vec::new();
    let query = |shelf, tags| Query { shelf, tags, text: String::new() };
    let sorted = |i: usize| query(Shelf::All, vec![(Facet::Sort, SORTS[i].to_string())]);
    let list = |sql: &str| -> Result<Vec<u32>> {
        let mut ids = Vec::new();
        row(db, &mut ids, &mut Vec::new(), &format!("SELECT id,sort FROM game WHERE {} AND {sql} LIMIT 72", here()), params![], ROW)?;
        Ok(ids)
    };
    // The best overall aren't repeated further down.
    let top = list("rank IS NOT NULL AND score IS NOT NULL ORDER BY rank DESC, year DESC")?;
    let mut seen: Vec<String> = games(db, &top)?.iter().map(|g| sort_key(&g.title)).collect();
    let playing = list("played>0 ORDER BY played DESC")?;
    let recent = games(db, &playing[..playing.len().min(6)])?;
    out.push(Rail { title: "Continue playing".into(), ids: playing, systems: Vec::new(), all: query(Shelf::Recent, vec![]) });
    // The last game with enough like it.
    for g in recent {
        let ids = alike(db, g.id, ROW)?;
        if ids.len() >= 5 {
            seen.push(sort_key(&g.title));
            seen.extend(games(db, &ids)?.iter().map(|g| sort_key(&g.title)));
            out.push(Rail { title: format!("Because you played {}", g.title), ids, systems: Vec::new(), all: query(Shelf::Like(g.id), vec![]) });
            break;
        }
    }
    out.push(Rail { title: "Top rated".into(), ids: top, systems: Vec::new(), all: sorted(0) });
    for (title, sql, sort) in [
        ("New releases", "year>0 ORDER BY year DESC", 1),
        ("Recently added", "1 ORDER BY id DESC", 2),
    ] {
        out.push(Rail { title: title.into(), ids: list(sql)?, systems: Vec::new(), all: sorted(sort) });
    }
    let mut systems = facet(db, Facet::System)?;
    systems.sort_by_key(|s| crate::tag::by_age().position(|a| a.0 == s.0).unwrap_or(usize::MAX));
    out.push(Rail { title: "Platforms".into(), ids: Vec::new(), systems, all: query(Shelf::All, vec![]) });
    for (v, _) in facet(db, Facet::Genre)?.into_iter().take(5) {
        let ids = picks(db, Facet::Genre, &v, day, &mut seen)?;
        out.push(Rail { title: v.clone(), ids, systems: Vec::new(), all: query(Shelf::All, vec![(Facet::Genre, v)]) });
    }
    out.retain(|r| !r.ids.is_empty() || !r.systems.is_empty());
    Ok(out)
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

fn ids(db: &Connection, sql: &str, p: &[&dyn rusqlite::ToSql]) -> Result<Vec<u32>> {
    let mut q = db.prepare_cached(sql)?;
    let out = q.query_map(p, |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(out)
}

fn set(db: &Connection, sql: &str, p: &[&dyn rusqlite::ToSql]) -> Result<Bits> {
    let mut bits = Bits(Vec::new());
    let mut q = db.prepare_cached(sql)?;
    let mut rows = q.query(p)?;
    while let Some(r) = rows.next()? {
        bits.add(r.get(0)?);
    }
    Ok(bits)
}

/// A tag's values with how many games have each, most first (decades and systems in their own order).
pub fn facet(db: &Connection, f: Facet) -> Result<Vec<(String, u32)>> {
    if f == Facet::Sort {
        return Ok(SORTS.map(|s| (s.to_string(), 0)).to_vec());
    }
    let mut out = count(db, f)?;
    if f == Facet::Place {
        out.push((HIDDEN.into(), db.query_row("SELECT count(*) FROM game WHERE hidden>0 AND hidden=1", [], |r| r.get(0))?));
    }
    out.retain(|v| v.1 > 0);
    Ok(out)
}

fn count(db: &Connection, f: Facet) -> Result<Vec<(String, u32)>> {
    let (c, here) = (f.column(), here());
    if matches!(f, Facet::Rating | Facet::Place) {
        let mut out: Vec<(String, u32)> = match f {
            Facet::Rating => TIERS.iter().map(|t| (t.0.to_string(), 0)).collect(),
            _ => [HERE, AWAY].map(|v| (v.to_string(), 0)).to_vec(),
        };
        let mut q = db.prepare_cached(&format!("SELECT {c}, count(*) FROM game WHERE {here} AND {c} IS NOT NULL GROUP BY {c}"))?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let v: i64 = r.get(0)?;
            let i = if f == Facet::Rating { tier(v) } else { (v == 0) as usize };
            out[i].1 += r.get::<_, u32>(1)?;
        }
        return Ok(out);
    }
    let sql = match f {
        // By year first, which its index has in order already.
        Facet::Decade => format!(
            "SELECT (year/10*10)||'s', sum(n) FROM (SELECT year, count(*) n FROM game WHERE {here} AND year>0 GROUP BY year)
            GROUP BY 1 ORDER BY 1 DESC"
        ),
        _ => {
            let by = if f == Facet::System { "1" } else { "2 DESC, 1" };
            format!("SELECT {c}, count(*) FROM game WHERE {here} AND {c} IS NOT NULL GROUP BY {c} ORDER BY {by} LIMIT 500")
        }
    };
    let mut q = db.prepare_cached(&sql)?;
    let mut out: Vec<(String, u32)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    if f == Facet::System {
        let sql = format!("SELECT substr(bond,1,instr(bond,'/')-1), count(*) FROM game WHERE {here} AND bond IS NOT NULL AND system='PC' GROUP BY 1");
        let more = db.prepare_cached(&sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<(String, u32)>, _>>()?;
        for (system, n) in more {
            match out.binary_search_by(|s| s.0.as_str().cmp(&system)) {
                Ok(i) => out[i].1 += n,
                Err(i) => out.insert(i, (system, n)),
            }
        }
        if let Some(i) = out.iter().position(|s| s.0 == "STEAM") {
            let n = out.remove(i).1;
            match out.iter_mut().find(|s| s.0 == crate::pc::ID) {
                Some(pc) => pc.1 += n,
                None => out.insert(i, (crate::pc::ID.into(), n)),
            }
        }
    }
    Ok(out)
}

/// Lowercase text without its accents, which one list has and another leaves out.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        let letter = match c {
            '\u{300}'..='\u{36f}' => continue,
            'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'ď' | 'đ' => 'd',
            'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
            'ğ' => 'g',
            'ì'..='ï' | 'ī' | 'į' | 'ı' | 'ǐ' => 'i',
            'ł' => 'l',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò'..='ö' | 'ø' | 'ō' | 'ő' | 'ơ' | 'ǒ' => 'o',
            'ř' => 'r',
            'ś' | 'ş' | 'š' | 'ș' => 's',
            'ť' | 'ţ' | 'ț' => 't',
            'ù'..='ü' | 'ū' | 'ů' | 'ű' | 'ư' | 'ǔ' | 'ǚ' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            'ß' => {
                out.push('s');
                's'
            }
            'æ' | 'œ' => {
                out.push(if c == 'æ' { 'a' } else { 'o' });
                'e'
            }
            c => c,
        };
        out.push(letter);
    }
    out
}

/// What a title sorts under: lowercase, without accents, a leading article or punctuation.
pub fn sort_key(title: &str) -> String {
    let t = plain(title);
    let t = ["the ", "a ", "an "].iter().find_map(|a| t.strip_prefix(a)).unwrap_or(&t);
    let t: String = t.chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}
