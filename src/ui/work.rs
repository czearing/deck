//! What happens off the drawing thread. Each of these sleeps until it's asked for something.
use super::*;
use anyhow::Context as _;
use crate::{guide, look, server, steam, tag, update};

/// Answers lists and tag counts.
pub fn lists(data: PathBuf, home: Early, asks: Receiver<Ask>, tell: Sender<Told>, ctx: Context) {
    std::thread::spawn(move || {
        let Ok(db) = db::open(&data) else { return };
        let mut cat = Catalog::default();
        let mut version = -1i64;
        let mut home = Some(home);
        while let Ok(first) = asks.recv() {
            // Only the newest list matters when typing outruns it.
            let mut todo = vec![first];
            todo.extend(asks.try_iter());
            let newest = todo.iter().rposition(|a| matches!(a, Ask::List(..) | Ask::Home(_)));
            for (i, a) in todo.into_iter().enumerate() {
                let told = match a {
                    Ask::List(..) | Ask::Home(_) if Some(i) != newest => continue,
                    Ask::List(n, q) => {
                        let now = db.query_row("PRAGMA data_version", [], |r| r.get(0)).unwrap_or(0);
                        if now != version {
                            cat.forget();
                            version = now;
                        }
                        Told::List(n, cat.list(&db, &q).unwrap_or_default())
                    }
                    Ask::Home(day) => Told::Home(match home.take() {
                        Some(early) => early.join().unwrap_or_default(),
                        None => db::home(&db, day).unwrap_or_default(),
                    }),
                    Ask::Like(id) => Told::Like(id, db::alike(&db, id, 24).unwrap_or_default()),
                    Ask::Facet(f) => Told::Facet(f, db::facet(&db, f).unwrap_or_default()),
                };
                if tell.send(told).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        }
    });
}

/// Looks for new games at launch and when asked, then tags what's waiting. Steam is looked at again on return to Deck.
pub fn watch(data: PathBuf, checks: Receiver<Check>, tell: Sender<Told>, ctx: Context) {
    std::thread::spawn(move || {
        let say = |t| {
            let _ = tell.send(t);
            ctx.request_repaint();
        };
        let mut steam_was = Vec::new();
        let mut run = |c: Check| -> anyhow::Result<()> {
            let mut db = db::open(&data)?;
            let now = steam::stamp();
            if now != steam_was {
                if steam::sync(&mut db)? > 0 {
                    say(Told::Changed);
                }
                steam_was = now;
            }
            let meet = |db: &rusqlite::Connection, all: bool| {
                match crate::history::sync(&data, db, all) {
                    Ok(true) => say(Told::Changed),
                    Err(server::Fail::Other(e)) => eprintln!("history: {e}"),
                    _ => {}
                }
                match crate::cloud::catch_up(&data, db) {
                    Ok(0) => {}
                    Ok(1) => say(Told::Note("A game was also saved elsewhere. Pick a save when you next play it.".into())),
                    Ok(n) => say(Told::Note(format!("{n} games were also saved elsewhere. Pick a save when you next play each."))),
                    Err(server::Fail::Key) => say(Told::Note(server::AGAIN.into())),
                    Err(server::Fail::Other(e)) => eprintln!("saves: {e}"),
                    _ => {}
                }
            };
            if matches!(c, Check::Steam) {
                meet(&db, false);
                return Ok(());
            }
            if let Err(e) = crate::emu::look_again(&data, &db) {
                eprintln!("emulators: {e:#}");
            }
            let (roots, sources) = (tag::roots(&data), tag::sources(&data));
            let mut found = tag::scan(&mut db, &roots, &sources)?;
            // One taken away meanwhile had its games listed again.
            let kept = tag::folders(&db)?;
            for gone in roots.iter().chain(&sources).filter(|p| !kept.iter().any(|k| k.0 == **p)) {
                tag::remove_folder(&db, gone)?;
                found += 1;
            }
            if let Some(s) = server::get(&data) {
                let was = tag::late(&db)?;
                match tag::scan_server(&mut db, &s) {
                    Ok(n) => {
                        found += n;
                        let now = tag::late(&db)?;
                        match now.difference(&was).collect::<Vec<_>>()[..] {
                            [] => {}
                            [one] => say(Told::Note(format!("There's an update for {one} on your server"))),
                            ref all => say(Told::Note(format!("There are updates for {} games on your server", all.len()))),
                        }
                    }
                    Err(server::Fail::Key) => say(Told::Note(server::AGAIN.into())),
                    Err(e) => eprintln!("server: {e:?}"),
                }
                // Signed out meanwhile.
                if server::get(&data).is_none_or(|now| now.door.address != s.door.address) {
                    server::forget(&db, &s.door.address)?;
                    found += 1;
                }
            }
            if found > 0 {
                say(Told::Changed);
            }
            // Only now are the server's games here to say when they were played.
            meet(&db, true);
            let mut told = Instant::now();
            let mut left: u32 = db.query_row("SELECT count(*) FROM game WHERE state=0", [], |r| r.get(0))?;
            while left > 0 {
                say(Told::Tagging(left));
                let done = tag::tag(&mut db, 128, None)? as u32;
                left = if done == 0 { 0 } else { left.saturating_sub(done) };
                if left == 0 || told.elapsed() > Duration::from_secs(5) {
                    say(Told::Changed);
                    told = Instant::now();
                }
            }
            Ok(())
        };
        let mut next = Some(Check::Files);
        while let Some(c) = next {
            if let Err(e) = run(c) {
                eprintln!("scan: {e:#}");
            }
            say(Told::Tagging(0));
            next = checks.recv().ok();
        }
    });
}

/// Downloads games one after another.
pub fn downloads(data: PathBuf, gets: Receiver<u32>, stop: Stop, tell: Sender<Told>, ctx: Context) {
    std::thread::spawn(move || {
        while let Ok(id) = gets.recv() {
            let mut told: Option<Instant> = None;
            let how = db::open(&data).and_then(|mut db| {
                let root = tag::roots(&data).into_iter().next().context("Choose where downloads go in Settings → Game folders")?;
                tag::download(&mut db, id, &root, |f| {
                    if told.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
                        told = Some(Instant::now());
                        let _ = tell.send(Told::Getting(id, f));
                        if ctx.input(|i| i.focused) {
                            ctx.request_repaint();
                        }
                    }
                    !stop.lock().unwrap().contains(&id)
                })
            });
            stop.lock().unwrap().remove(&id);
            let _ = tell.send(Told::Got(id, how.map_err(|e| e.to_string())));
            ctx.request_repaint();
        }
    });
}

/// Looks opened games up online, newest first. Ones passed over wait until they're opened again.
pub fn finder(data: PathBuf, finds: Receiver<u32>, tell: Sender<Told>, ctx: Context) {
    std::thread::spawn(move || {
        let Ok(db) = db::open(&data) else { return };
        while let Ok(id) = finds.recv() {
            let id = finds.try_iter().last().unwrap_or(id);
            match look::up(&db, id) {
                Ok(true) => {
                    let _ = tell.send(Told::Looked(id));
                    ctx.request_repaint();
                }
                Ok(false) => {}
                Err(e) => eprintln!("look up: {e:#}"),
            }
            std::thread::sleep(Duration::from_millis(1500));
        }
    });
}

/// Fetches the guide, then looks up what it leaves out, while `calm` allows. The first guide doesn't wait for power.
pub fn filler(data: PathBuf, calm: Calm, tell: Sender<Told>, ctx: Context) {
    std::thread::spawn(move || {
        crate::device::unhurried();
        let Ok(mut db) = db::open(&data) else { return };
        let wait = |need: Ease| drop(calm.1.wait_while(calm.0.lock().unwrap(), |now| *now < need));
        loop {
            let need = if guide::any(&db).unwrap_or(false) { Ease::Plugged } else { Ease::Front };
            match guide::renew(&mut db, &data, &|| wait(need)) {
                Ok(Some(_)) => {
                    let _ = tell.send(Told::Changed);
                    ctx.request_repaint();
                }
                Ok(None) => {}
                Err(e) => eprintln!("guide: {e:#}"),
            }
            // Heard at the next frame, so it never wakes the screen.
            let got = |id, _| drop(tell.send(Told::Looked(id)));
            if let Err(e) = look::fill(&db, || wait(Ease::Plugged), got) {
                eprintln!("look up: {e:#}");
            }
            std::thread::sleep(Duration::from_secs(600));
            wait(Ease::Front);
        }
    });
}

/// Puts newer builds in place when nudged.
pub fn updates(data: PathBuf, nudges: Receiver<()>, tell: Sender<Told>, ctx: Context) {
    let Some(mut have) = update::build() else { return };
    std::thread::spawn({
        let data = data.clone();
        move || {
            std::thread::sleep(Duration::from_secs(8));
            update::settle(&data);
        }
    });
    std::thread::spawn(move || {
        crate::device::unhurried();
        while nudges.recv().is_ok() {
            nudges.try_iter().for_each(drop);
            if let Some(n) = update::patiently(&data, have) {
                have = n;
                if tell.send(Told::Updated(n)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        }
    });
}

/// Changes the library, and returns what follows on screen.
pub(super) type Write = Box<dyn FnOnce(&rusqlite::Connection) -> Box<dyn FnOnce(&mut App) + Send> + Send>;

/// Makes the user's changes in order, waiting as long as it takes for whatever else is writing.
pub(super) fn writes(data: PathBuf, jobs: Receiver<Write>, tell: Sender<Told>, ctx: Context) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let Ok(db) = db::open(&data) else { return };
        let _ = db.busy_timeout(Duration::from_secs(600));
        for job in jobs {
            let _ = tell.send(Told::Wrote(job(&db)));
            ctx.request_repaint();
        }
    })
}
