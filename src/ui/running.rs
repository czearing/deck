//! Games as they start, run and end, in Steam or in an emulator.
use super::*;
use crate::cloud::{self, Done, Fail, Pick};
use crate::emu::{self, Choice, Ready};
use crate::pc;
use crate::running::{self, Watch};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub const BAD_KEY: &str = "Your server doesn't take the key in server.txt";

pub struct Running {
    pub id: u32,
    pub title: String,
}

pub struct Starting {
    id: u32,
    title: String,
    /// What it starts in, once that's known.
    host: String,
    /// The emulator has closed.
    gone: Arc<AtomicBool>,
    since: Instant,
    /// When the game was first seen running, and when it was last pushed to the front.
    seen: Option<Instant>,
    pushed: Option<Instant>,
}

impl App {
    pub(super) fn start(&mut self, g: &Game) {
        self.start_from(g, Pick::Ask);
    }

    fn start_from(&mut self, g: &Game, pick: Pick) {
        let mut new = Starting {
            id: g.id,
            title: g.title.clone(),
            host: String::new(),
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
            let (g, data, tell) = (g.clone(), self.data.clone(), self.tell.clone());
            std::thread::spawn(move || {
                let how = db::open(&data).and_then(|db| {
                    if g.system == pc::ID {
                        return Ok(Ok(Ok(pc::ready(&g.path)?)));
                    }
                    let how = emu::ready(&data, &db, &g.system, &g.path)?;
                    if let Ok(Ready { save: Some(at), .. }) = &how {
                        match cloud::sync(&data, &db, &g.system, &g.path, at, pick) {
                            Ok(Done::Clash(mine, theirs)) => return Ok(Err([mine, theirs])),
                            Err(Fail::Other(e)) => eprintln!("save of {}: {e}", g.title),
                            _ => {}
                        }
                    }
                    Ok(Ok(how))
                });
                let how = match how {
                    Ok(Err(times)) => return drop(tell.send(Told::Clash(Box::new(g), times))),
                    Ok(Ok(how)) => Ok(how),
                    Err(e) => Err(e),
                };
                let _ = tell.send(Told::Emulator(Box::new(g), how.map_err(|e| e.to_string())));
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
                (s.host, s.since) = (ready.name, Instant::now());
                let (gone, program) = (s.gone.clone(), g.system == pc::ID);
                running::emulating(&self.data, g.id, &g.path, child.id());
                std::thread::spawn(move || {
                    let _ = child.wait();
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

    /// Asks which save to go on from.
    pub(super) fn clash(&mut self, g: Game, [mine, theirs]: [i64; 2]) {
        if self.starting.take_if(|s| s.id == g.id && s.host.is_empty()).is_none() {
            return;
        }
        if !matches!(&self.view, View::Game(p) if p.g.id == g.id) {
            self.open(g);
        }
        if let View::Game(page) = &mut self.view {
            let name = |what: &str, at| format!("{what} · {}", cloud::ago(at));
            page.over = Over::Keep(0, [name("Use this device's save", mine), name("Use the server's save", theirs)]);
        }
        self.say("Saved in two places. The other one is kept as a backup.");
    }

    pub(super) fn keep(&mut self, at: usize, g: Game) {
        self.start_from(&g, [Pick::Mine, Pick::Theirs][at]);
    }

    /// Sends the save of a game that just closed.
    fn send_save(&self, id: u32) {
        let Some(g) = db::games(&self.db, &[id]).ok().and_then(|mut v| v.pop()) else { return };
        if g.steam().is_some() || g.system == pc::ID || cloud::server(&self.data).is_none() {
            return;
        }
        let (data, tell, ctx) = (self.data.clone(), self.tell.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let Ok(db) = db::open(&data) else { return };
            let Some(at) = emu::saves(&data, &db, &[(g.system.clone(), g.path.clone())]).pop().flatten() else { return };
            let note = match cloud::sync(&data, &db, &g.system, &g.path, &at, Pick::Send) {
                Ok(Done::Clash(..)) => format!("{} was also saved elsewhere. Pick a save when you next play it.", g.title),
                Err(Fail::Away) => "Your server is away. This save goes up once it's back.".into(),
                Err(Fail::Key) => BAD_KEY.into(),
                Err(Fail::Other(e)) => return eprintln!("save of {}: {e}", g.title),
                _ => return,
            };
            let _ = tell.send(Told::Note(note));
            ctx.request_repaint();
        });
    }

    /// Opens the server's settings to fill in, or tries the server that's there.
    pub(super) fn cloud(&mut self) -> anyhow::Result<()> {
        let Some(server) = cloud::server(&self.data) else {
            device::open(&cloud::settings(&self.data)?.to_string_lossy())?;
            self.say("Fill in your server's address and key, then pick Cloud saves again");
            return Ok(());
        };
        self.say("Trying your server…");
        let (data, tell, ctx) = (self.data.clone(), self.tell.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            cloud::retry();
            let how = server.check().and_then(|()| cloud::catch_up(&data, &db::open(&data)?));
            let note = match how {
                Ok(()) => "Cloud saves are on, and all sent".into(),
                Err(Fail::Away) => "Your server is away. Saves go up once it's back.".into(),
                Err(Fail::Key) => BAD_KEY.into(),
                Err(Fail::Never) => "There are no cloud saves at that address, or the server needs an update".into(),
                Err(e) => format!("Cloud saves didn't work: {e:?}"),
            };
            let _ = tell.send(Told::Note(note));
            ctx.request_repaint();
        });
        Ok(())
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
        self.running.is_none() && self.starting.is_none()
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
            self.db.query_row("SELECT title FROM game WHERE id=?", [id], |r| Ok(Running { id, title: r.get(0)? })).ok()
        });
        let ids: Vec<u32> = was.iter().chain(&self.running).map(|r| r.id).collect();
        for id in ids {
            self.write(move |db| Ok(db.execute("UPDATE game SET played=unixepoch() WHERE id=?", [id])?), move |app, _| {
                app.refresh(id);
                app.relist();
            });
        }
        if let Some(r) = was.filter(|r| Some(r.id) != id) {
            self.send_save(r.id);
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
        const SETTLES: Duration = Duration::from_millis(2500);
        let Some(s) = &mut self.starting else { return };
        if self.running.as_ref().is_some_and(|r| r.id == s.id) {
            let seen = *s.seen.get_or_insert_with(Instant::now);
            if !focused || seen.elapsed() > Duration::from_secs(30) {
                self.starting = None;
                return;
            }
            if seen.elapsed() > SETTLES && s.pushed.is_none_or(|t| t.elapsed() > SETTLES) {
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
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    /// While a game starts, Back is the only thing to press.
    pub(super) fn wait(&mut self, acts: &mut Vec<Act>) {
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
        let Some(s) = &self.starting else { return };
        ui.interact(full, Id::new("waiting"), Sense::click_and_drag());
        let p = ui.painter();
        p.rect_filled(full, 0.0, Color32::from_black_alpha(225));
        p.text(full.center() - vec2(0.0, 6.0), Align2::CENTER_BOTTOM, &s.title, bold(28.0), TEXT);
        let what = match s.host.as_str() {
            _ if s.seen.is_some() => "Opening…".to_string(),
            "" => "Getting ready…".to_string(),
            host => format!("Starting in {host}…"),
        };
        p.text(full.center() + vec2(0.0, 10.0), Align2::CENTER_TOP, what, plain(16.0), TEXT_2);
        self.foot(p, full, &[["B", "Esc", "Back to Deck"]]);
    }
}
