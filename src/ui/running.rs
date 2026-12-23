//! Steam games as they start, run and end. Emulated ones are in `player`.
use super::*;
use crate::running::{self, Watch};

pub struct Running {
    pub app: u32,
    pub id: u32,
    pub title: String,
}

pub struct Starting {
    app: u32,
    title: String,
    since: Instant,
    /// When the game was first seen running, and when it was last pushed to the front.
    seen: Option<Instant>,
    pushed: Option<Instant>,
}

impl App {
    pub(super) fn start(&mut self, g: &Game) {
        let Some(app) = g.steam().and_then(|a| a.parse().ok()) else { return };
        running::give_way();
        if device::open(&format!("steam://rungameid/{app}")).is_err() {
            return self.say("Steam couldn't be opened");
        }
        let _ = self.watch.send(Watch::Ours(app));
        self.starting = Some(Starting { app, title: g.title.clone(), since: Instant::now(), seen: None, pushed: None });
    }

    pub(super) fn is_running(&self, id: u32) -> bool {
        self.running.as_ref().is_some_and(|r| r.id == id)
    }

    /// Nothing but Deck itself is going on.
    pub(super) fn alone(&self) -> bool {
        matches!(self.play, Play::No) && self.running.is_none() && self.starting.is_none()
    }

    pub(super) fn closing(&self) -> bool {
        self.quitting.is_some_and(|t| t.elapsed() < Duration::from_secs(12))
    }

    pub(super) fn back_to(&mut self) {
        let Some(r) = &self.running else { return };
        let _ = self.watch.send(Watch::Ours(r.app));
        running::give_way();
        if !running::show(r.app) {
            let note = format!("{} has no window to show yet", r.title);
            self.say(note);
        }
    }

    /// Closes the running game, then starts `next` if there is one.
    pub(super) fn quit(&mut self, next: Option<Game>) {
        let Some(r) = &self.running else { return };
        // It has to be moving to close, so it's no longer held still.
        let _ = self.watch.send(Watch::Ours(r.app));
        running::quit(r.app);
        self.quitting = Some(Instant::now());
        self.next = next;
    }

    pub(super) fn changed(&mut self, app: Option<u32>) {
        let was = self.running.take();
        self.running = app.and_then(|app| {
            let q = "SELECT id,title FROM game WHERE path=?";
            self.db.query_row(q, [format!("steam:{app}")], |r| Ok(Running { app, id: r.get(0)?, title: r.get(1)? })).ok()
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
        if self.running.as_ref().is_some_and(|r| r.app == s.app) {
            let seen = *s.seen.get_or_insert_with(Instant::now);
            if !focused || seen.elapsed() > Duration::from_secs(30) {
                self.starting = None;
                return;
            }
            if seen.elapsed() > SETTLES && s.pushed.is_none_or(|t| t.elapsed() > SETTLES) {
                s.pushed = Some(Instant::now());
                running::give_way();
                running::show(s.app);
            }
        } else if s.since.elapsed() > Duration::from_secs(90) {
            let note = format!("{} hasn't started. Steam may be waiting for you.", s.title);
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
        let what = if s.seen.is_some() { "Opening…" } else { "Starting in Steam…" };
        p.text(full.center() + vec2(0.0, 10.0), Align2::CENTER_TOP, what, plain(16.0), TEXT_2);
        self.foot(p, full, &[["B", "Esc", "Back to Deck"]]);
    }
}
