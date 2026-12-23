//! Games as they start, run and end, in Steam or in an emulator.
use super::*;
use crate::emu::{self, Choice, Ready};
use crate::running::{self, Watch};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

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
                let how = db::open(&data).and_then(|db| emu::ready(&data, &db, &g.system, &g.path));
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
        match run.spawn() {
            Ok(mut child) => {
                (s.host, s.since) = (ready.name, Instant::now());
                let gone = s.gone.clone();
                running::emulating(&self.data, g.id, &g.path, child.id());
                std::thread::spawn(move || {
                    let _ = child.wait();
                    gone.store(true, Relaxed);
                });
                let _ = self.watch.send(Watch::Ours(g.id));
                // Its saves are in this one now, so installing another later changes nothing by itself.
                let _ = emu::choose(&self.db, &g.system, &ready.key);
            }
            Err(e) => {
                self.starting = None;
                self.say(format!("{} couldn't be started: {e}", ready.name));
            }
        }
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
        for r in was.iter().chain(&self.running) {
            let _ = self.db.execute("UPDATE game SET played=unixepoch() WHERE id=?", [r.id]);
            self.rows.remove(&r.id);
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
