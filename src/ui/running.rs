//! Games as they start, run and end, in Steam or in an emulator.
use super::*;
use crate::cloud::{self, Done, Fail, Pick};
use crate::emu::{self, Choice, Ready};
use crate::pc;
use crate::server;
use crate::running::{self, Watch};
use crate::saves::{self, Learned};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::RecvTimeoutError;
use std::time::SystemTime;

pub struct Running {
    pub id: u32,
    pub title: String,
    since: SystemTime,
    /// Its save is looked after until this is dropped.
    _kept: Sender<()>,
}

pub struct Starting {
    id: u32,
    title: String,
    /// What it starts in, once that's known.
    host: String,
    /// That's Deck's own player.
    own: bool,
    /// The emulator has closed.
    gone: Arc<AtomicBool>,
    since: Instant,
    /// When the game was first seen running, and when it was last pushed to the front.
    seen: Option<Instant>,
    pushed: Option<Instant>,
}

impl App {
    pub(super) fn start(&mut self, g: &Game) {
        if stream::streams(g) {
            return self.stream(g);
        }
        self.start_from(g, Pick::Ask);
    }

    fn start_from(&mut self, g: &Game, pick: Pick) {
        let mut new = Starting {
            id: g.id,
            title: g.title.clone(),
            host: String::new(),
            own: false,
            gone: Default::default(),
            since: Instant::now(),
            seen: None,
            pushed: None,
        };
        if let Some(app) = g.steam() {
            running::give_way();
            if device::open(&format!("steam://rungameid/{app}")).is_err() {
                return self.say("Steam couldn't be opened");
            }
            let _ = self.watch.send(Watch::Ours(g.id));
            new.host = "Steam".into();
        } else {
            // Finding its emulator takes a moment, and that may have something to download first.
            let (g, data, tell, ctx) = (g.clone(), self.data.clone(), self.tell.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let how = db::open(&data).and_then(|db| {
                    let program = g.system == pc::ID;
                    let mut how = if program { Ok(pc::ready(&g.path)?) } else { emu::ready(&data, &db, &g.system, &g.path)? };
                    let Ok(ready) = &how else { return Ok(Ok(how)) };
                    // The player picked one, so it's that or nothing.
                    let picked = matches!(pick, Pick::Mine | Pick::Theirs);
                    if server::get(&data).is_none() || !crate::net::online() {
                        anyhow::ensure!(!picked, "You're offline, so that save couldn't be put in place. The game wasn't started.");
                        return Ok(Ok(how));
                    }
                    let sync = || {
                        if program && saves::unknown(&db, &g.path) {
                            cloud::place(&data, &db, &g.path)?;
                        }
                        match saves::pick(&data, &db, &g.system, &g.path, ready.save.clone()) {
                            Some(save) => cloud::sync(&data, &db, &g.system, &g.path, &save, pick),
                            None => Ok(Done::Fine),
                        }
                    };
                    match cloud::again(if picked { 3 } else { 1 }, sync) {
                        Err(e) if picked => {
                            let why = if let Fail::Other(e) = &e { e.to_string() } else { server::lost(&e).to_string() };
                            anyhow::bail!("That save couldn't be put in place, so the game wasn't started. {why}. Try again in a moment.");
                        }
                        Ok(Done::Clash(mine, theirs)) => return Ok(Err((Some(mine), theirs))),
                        Ok(Done::Found(theirs)) => return Ok(Err((None, theirs))),
                        Err(Fail::Other(e)) => drop(tell.send(Told::Note(format!("This save couldn't be synced: {e}")))),
                        Err(e) => drop(tell.send(Told::Note(format!("{}. Playing with this device's save.", server::lost(&e).trim_end_matches('.'))))),
                        Ok(Done::Fine) => {}
                    }
                    // What came may be from another core than what was here.
                    if matches!(g.system.as_str(), "GB" | "GBC") {
                        how = emu::ready(&data, &db, &g.system, &g.path)?;
                    }
                    Ok(Ok(how))
                });
                let _ = tell.send(match how {
                    Ok(Err(times)) => Told::Clash(Box::new(g), times),
                    Ok(Ok(how)) => Told::Emulator(Box::new(g), Ok(how)),
                    Err(e) => Told::Emulator(Box::new(g), Err(e.to_string())),
                });
                ctx.request_repaint();
            });
        }
        self.starting = Some(new);
    }

    /// Starts a game in the emulator found for it, or offers what else could play it.
    pub(super) fn emulate(&mut self, g: Game, how: Result<Result<Ready, Vec<Choice>>, String>) {
        // Backed out of since.
        let Some(s) = self.starting.as_mut().filter(|s| s.id == g.id && s.host.is_empty()) else { return };
        let ready = match how {
            Ok(Ok(ready)) => ready,
            Ok(Err(all)) => {
                self.starting = None;
                self.say(format!("{} games need an emulator", system(&g.system)));
                if let (View::Game(page), false) = (&mut self.view, all.is_empty()) {
                    page.over = Over::With(0, all);
                }
                return;
            }
            Err(e) => {
                self.starting = None;
                return self.say(e);
            }
        };
        running::give_way();
        let mut run = std::process::Command::new(&ready.program);
        run.args(&ready.args).current_dir(ready.program.parent().unwrap_or(&self.data));
        if ready.key == emu::OWN && std::env::args().any(|a| a == "--window") {
            run.arg("--window");
        }
        match run.spawn() {
            Ok(mut child) => {
                (s.host, s.own, s.since) = (ready.name, ready.key == emu::OWN, Instant::now());
                let (gone, program) = (s.gone.clone(), g.system == pc::ID);
                running::emulating(&self.data, g.id, &g.path, child.id());
                std::thread::spawn(move || {
                    running::over(&mut child);
                    // It may only have been a launcher, with the game still to come.
                    if program {
                        std::thread::sleep(Duration::from_secs(5));
                    }
                    gone.store(true, Relaxed);
                });
                let _ = self.watch.send(Watch::Ours(g.id));
                // Its saves are in this one now, so installing another later changes nothing by itself.
                if !program {
                    let (system, key) = (g.system.clone(), ready.key.clone());
                    self.write(move |db| emu::choose(db, &system, &key), |_, ()| {});
                }
            }
            Err(e) => {
                self.starting = None;
                self.say(format!("{} couldn't be started: {e}", ready.name));
            }
        }
    }

    /// Asks which save to go on from. There may be none here.
    pub(super) fn clash(&mut self, g: Game, (mine, theirs): (Option<i64>, i64)) {
        if self.starting.take_if(|s| s.id == g.id && s.host.is_empty()).is_none() {
            return;
        }
        if !matches!(&self.view, View::Game(p) if p.g.id == g.id) {
            self.open(g);
        }
        if let View::Game(page) = &mut self.view {
            let name = |what: &str, at| format!("{what} · {}", cloud::ago(at));
            let here = mine.map_or("Start without a save".into(), |at| name("Use this device's save", at));
            page.over = Over::Keep(usize::from(mine.is_none()), [here, name("Use the server's save", theirs)]);
        }
        self.say(match mine {
            Some(_) => "Saved in two places. The other one is kept as a backup.",
            None => "Your server has a save of this game. It stays there either way.",
        });
    }

    pub(super) fn keep(&mut self, at: usize, g: Game) {
        self.start_from(&g, [Pick::Mine, Pick::Theirs][at]);
    }

    /// A game whose save is Deck's to sync.
    fn synced(&self, id: u32) -> Option<Game> {
        let g = db::games(&self.db, &[id]).ok()?.pop()?;
        (g.steam().is_none() && server::get(&self.data).is_some()).then_some(g)
    }

    /// Sends a running game's save now and then, as the device may go to sleep or run out before it's closed.
    fn look_after(&self, id: u32) -> Sender<()> {
        let (kept, over) = std::sync::mpsc::channel();
        if let Some(g) = self.synced(id) {
            let data = self.data.clone();
            std::thread::spawn(move || {
                let mut save = None;
                while over.recv_timeout(Duration::from_secs(60)) == Err(RecvTimeoutError::Timeout) {
                    let Ok(db) = db::open(&data) else { continue };
                    let save = save.get_or_insert_with(|| saves::of(&data, &db, &[(g.system.clone(), g.path.clone())]).pop().flatten());
                    let Some(save) = save else { return };
                    // What goes wrong is said once the game is closed.
                    if cloud::due(&db, save) {
                        let _ = cloud::sync(&data, &db, &g.system, &g.path, save, Pick::Send);
                    }
                }
            });
        }
        kept
    }

    /// Sends the save of a game that just closed, and finds out where that is the first time.
    fn send_save(&self, id: u32, since: SystemTime) {
        let Some(g) = self.synced(id) else { return };
        let (data, tell, ctx) = (self.data.clone(), self.tell.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let Ok(db) = db::open(&data) else { return };
            let new = saves::learn(&data, &db, &g.system, &g.path, since).unwrap_or(Learned::Nothing);
            let say = |note: String| {
                let _ = tell.send(Told::Note(note));
                ctx.request_repaint();
            };
            if let Learned::Lost = new {
                return say(format!("Deck couldn't find {}'s saves. Pick them in Advanced → Save location.", g.title));
            }
            let Some(save) = saves::of(&data, &db, &[(g.system.clone(), g.path.clone())]).pop().flatten() else { return };
            say(match cloud::sync(&data, &db, &g.system, &g.path, &save, Pick::Send) {
                Ok(Done::Clash(..)) => format!("{} was also saved elsewhere. Pick a save when you next play it.", g.title),
                Err(Fail::Away) => "Your server is away. This save goes up once it's back.".into(),
                Err(Fail::Key) => server::AGAIN.into(),
                Err(Fail::Other(e)) => format!("{}'s save couldn't be synced: {e}", g.title),
                _ if matches!(new, Learned::Found) => format!("Found {}'s saves. They're synced from now on.", g.title),
                _ => return,
            });
        });
    }

    /// Lists where a game's saves are and could be, once that's been looked for.
    pub(super) fn saves_of(&self, g: Game) {
        let (data, tell, ctx) = (self.data.clone(), self.tell.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let all = db::open(&data).map(|db| saves::choices(&data, &db, &g.system, &g.path)).unwrap_or_default();
            let _ = tell.send(Told::Saves(g.id, all));
            ctx.request_repaint();
        });
    }

    /// Does what was picked in that list.
    pub(super) fn settle_saves(&mut self, g: Game, pick: saves::Pick) {
        match pick {
            saves::Pick::Leave => return,
            saves::Pick::Look => return self.seek_saves(g),
            _ => {}
        }
        let (data, tell, ctx) = (self.data.clone(), self.tell.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tell.send(Told::Note(settled(&data, &g, &pick)));
            ctx.request_repaint();
        });
    }

    /// Goes with a folder found by hand. One of an emulator may be for more than this game.
    pub(super) fn saves_in(&mut self, g: Game, dir: PathBuf) {
        self.open(g.clone());
        let (data, tell, ctx) = (self.data.clone(), self.tell.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tell.send(match saves::chosen(&data, &g.system, &g.path, &dir) {
                Ok(place) if g.system == pc::ID => Told::Note(settled(&data, &g, &saves::Pick::Use(place))),
                Ok(place) => Told::Saves(g.id, saves::scopes(&g.system, &place)),
                Err(e) => Told::Note(e.to_string()),
            });
            ctx.request_repaint();
        });
    }

    /// Lists what could play a game, once that's been looked for.
    pub(super) fn play_with(&mut self, g: Game) {
        let (data, tell) = (self.data.clone(), self.tell.clone());
        std::thread::spawn(move || {
            let all = db::open(&data).map(|db| emu::choices(&data, &db, &g.system)).unwrap_or_default();
            let _ = tell.send(Told::Choices(g.id, all));
        });
    }

    pub(super) fn is_running(&self, id: u32) -> bool {
        self.running.as_ref().is_some_and(|r| r.id == id)
    }

    /// Nothing but Deck itself is going on.
    pub(super) fn alone(&self) -> bool {
        self.running.is_none() && self.starting.is_none() && self.web.is_none()
    }

    pub(super) fn closing(&self) -> bool {
        self.quitting.is_some_and(|t| t.elapsed() < Duration::from_secs(12))
    }

    pub(super) fn back_to(&mut self) {
        let Some(r) = &self.running else { return };
        let _ = self.watch.send(Watch::Ours(r.id));
        running::give_way();
        if !running::show(r.id) {
            let note = format!("{} has no window to show yet", r.title);
            self.say(note);
        }
    }

    /// Closes the running game, then starts `next` if there is one.
    pub(super) fn quit(&mut self, next: Option<Game>) {
        let Some(r) = &self.running else { return };
        // It has to be moving to close, so it's no longer held still.
        let _ = self.watch.send(Watch::Ours(r.id));
        running::quit(r.id);
        self.quitting = Some(Instant::now());
        self.next = next;
    }

    pub(super) fn changed(&mut self, id: Option<u32>) {
        let was = self.running.take();
        self.running = id.and_then(|id| {
            self.db.query_row("SELECT title FROM game WHERE id=?", [id], |r| r.get(0)).ok().map(|title| {
                // One that was running before Deck was may have saved a while ago.
                let ours = self.starting.as_ref().filter(|s| s.id == id).map_or(Duration::from_secs(600), |s| s.since.elapsed());
                Running { id, title, since: SystemTime::now() - ours, _kept: self.look_after(id) }
            })
        });
        let ids: Vec<u32> = was.iter().chain(&self.running).map(|r| r.id).collect();
        for id in ids {
            self.write(move |db| Ok(db.execute("UPDATE game SET played=unixepoch() WHERE id=?", [id])?), move |app, _| {
                app.refresh(id);
                app.relist();
                // Other devices hear of it too.
                let _ = app.check.send(Check::Steam);
            });
        }
        if let Some(r) = was.filter(|r| Some(r.id) != id) {
            self.send_save(r.id, r.since);
        }
        self.quitting = None;
        if let (None, Some(g)) = (&self.running, self.next.take()) {
            self.start(&g);
        }
        if let View::Game(page) = &self.view {
            self.refresh(page.g.id);
        }
        self.relist();
    }

    /// Sees a game that's starting to the front, which some don't reach by themselves.
    pub(super) fn usher(&mut self, focused: bool, ctx: &Context) {
        let Some(s) = &mut self.starting else { return };
        // Others show a window or two of their own first. Deck's player only has the one.
        let settles = Duration::from_millis(if s.own { 150 } else { 2500 });
        if self.running.as_ref().is_some_and(|r| r.id == s.id) {
            let seen = *s.seen.get_or_insert_with(Instant::now);
            if !focused || seen.elapsed() > Duration::from_secs(30) {
                self.starting = None;
                return;
            }
            if seen.elapsed() >= settles && s.pushed.is_none_or(|t| t.elapsed() >= settles) {
                s.pushed = Some(Instant::now());
                running::give_way();
                running::show(s.id);
            }
        } else if s.gone.load(Relaxed) {
            let note = format!("{} closed by itself. Open it once to check it's set up.", s.host);
            self.starting = None;
            self.say(note);
            return;
        } else if s.since.elapsed() > Duration::from_secs(90) && !s.host.is_empty() {
            let note = format!("{} hasn't started. {} may be waiting for you.", s.title, s.host);
            self.starting = None;
            self.say(note);
            return;
        }
        ctx.request_repaint_after(settles.min(Duration::from_millis(500)));
    }

    /// While a game starts, Back is the only thing to press.
    pub(super) fn wait(&mut self, acts: &mut Vec<Act>) {
        if self.web.is_some() {
            if !self.streaming() && acts.contains(&Act::Back) {
                self.unstream();
            }
            return acts.clear();
        }
        if self.starting.is_none() {
            return;
        }
        if acts.contains(&Act::Back) {
            self.starting = None;
            let _ = self.watch.send(Watch::Never);
        }
        acts.clear();
    }

    pub(super) fn waiting(&self, ui: &mut Ui, full: Rect) {
        let (title, what) = match (&self.starting, self.opening()) {
            (_, Some(title)) => (title, "Opening…".to_string()),
            (Some(s), _) => (s.title.as_str(), match s.host.as_str() {
                _ if s.seen.is_some() => "Opening…".to_string(),
                "" => "Getting ready…".to_string(),
                host => format!("Starting in {host}…"),
            }),
            _ => return,
        };
        ui.interact(full, Id::new("waiting"), Sense::click_and_drag());
        let p = ui.painter();
        p.rect_filled(full, 0.0, Color32::from_black_alpha(225));
        p.text(full.center() - vec2(0.0, 6.0), Align2::CENTER_BOTTOM, title, bold(28.0), TEXT);
        p.text(full.center() + vec2(0.0, 10.0), Align2::CENTER_TOP, what, plain(16.0), TEXT_2);
        // Said now, as the game covers everything once it's open.
        self.foot(p, full, &[[if self.web.is_some() { "View Menu" } else { "B" }, "Esc", "Back to Deck"]]);
    }
}

/// Keeps where a game's saves are and syncs them right away. Gives what to tell the player.
fn settled(data: &std::path::Path, g: &Game, pick: &saves::Pick) -> String {
    let how = || {
        let db = db::open(data)?;
        saves::settle(data, &db, &g.system, &g.path, pick)?;
        cloud::retry();
        match saves::of(data, &db, &[(g.system.clone(), g.path.clone())]).pop().flatten() {
            Some(save) => cloud::sync(data, &db, &g.system, &g.path, &save, Pick::Ask).map(Some),
            None => Ok(None),
        }
    };
    match how() {
        Ok(None) => "Its saves stay on this device".into(),
        Ok(Some(Done::Found(_))) => "Your server has a save of it. Pick whether to use that when you next play it.".into(),
        Ok(Some(Done::Clash(..))) => "It was also saved elsewhere. Pick a save when you next play it.".into(),
        Ok(_) => "Its saves are synced".into(),
        Err(Fail::Away) => "Your server is away. Its saves go up once it's back.".into(),
        Err(Fail::Other(e)) => e.to_string(),
        Err(e) => server::lost(&e).into(),
    }
}
