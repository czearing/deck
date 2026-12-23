//! Playing a game: pause menu, save slots, settings and fast forward.
use super::*;
use crate::play::Settings;

pub struct Session {
    game: Game,
    pub player: Player,
    picture: Option<TextureHandle>,
    pub menu: Option<Menu>,
    since: Instant,
    /// When progress was last kept.
    kept: Instant,
    fast: bool,
}

pub enum Menu {
    Main(usize),
    /// The slot, whether saving over it was asked for once, and what each holds.
    States(usize, bool, Vec<Slot>),
    Settings(usize),
    Controls,
}

pub struct Slot {
    saved: Option<i64>,
    shot: Option<TextureHandle>,
}

const MAIN: [&str; 7] = ["Resume", "Save", "Save states", "Settings", "Controls", "Restart", "Save & exit"];
const SLOTS: usize = 5;

fn ago(at: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let plural = |n: i64, s: &str| format!("{n} {s}{} ago", if n == 1 { "" } else { "s" });
    match (now - at) / 60 {
        ..1 => "Just now".into(),
        m @ 1..60 => plural(m, "minute"),
        m @ 60..1440 => plural(m / 60, "hour"),
        m => plural(m / 1440, "day"),
    }
}

/// A system's own buttons: name, libretro bit, and its key.
fn controls(system: &str) -> &'static [(&'static str, u32, Key)] {
    match system {
        "GBA" => &[("A", 8, Key::X), ("B", 0, Key::Z), ("L", 10, Key::A), ("R", 11, Key::S)],
        "SNES" => &[
            ("A", 8, Key::S),
            ("B", 0, Key::X),
            ("X", 9, Key::A),
            ("Y", 1, Key::Z),
            ("L", 10, Key::Q),
            ("R", 11, Key::W),
        ],
        "GEN" => &[
            ("A", 1, Key::Z),
            ("B", 0, Key::X),
            ("C", 8, Key::C),
            ("X", 10, Key::A),
            ("Y", 9, Key::S),
            ("Z", 11, Key::D),
        ],
        "PCE" => &[("I", 8, Key::X), ("II", 0, Key::Z)],
        "A26" => &[("Fire", 0, Key::Z)],
        _ => &[("A", 8, Key::X), ("B", 0, Key::Z)],
    }
}

/// Nintendo's A is on the right and an Xbox controller's at the bottom, so these go by the letter unless swapped.
fn lettered(system: &str) -> bool {
    matches!(system, "GB" | "GBC" | "GBA" | "NES" | "SNES" | "PCE")
}

/// The controller button in the place of a libretro bit.
fn pad_name(bit: u32) -> &'static str {
    ["A", "X", "View", "Menu", "", "", "", "", "B", "Y", "LB", "RB"][bit as usize]
}

/// The button on the other side of the diamond.
fn across(bit: u32) -> u32 {
    match bit {
        0 | 1 => bit + 8,
        8 | 9 => bit - 8,
        _ => bit,
    }
}

fn setting_names(system: &str) -> Vec<&'static str> {
    let mut v = vec!["Fast forward", "Screen size", "Picture"];
    if matches!(system, "GB" | "GBC" | "GBA") {
        v.push("Frame blending");
    }
    v.push("Volume");
    if lettered(system) {
        v.push("Swap A and B");
    }
    v
}

fn setting_value(s: &Settings, name: &str) -> String {
    let on = |b: bool| if b { "On" } else { "Off" }.to_string();
    match name {
        "Fast forward" => format!("{}×", s.speed),
        "Screen size" => if s.whole { "Pixel perfect" } else { "Fit" }.into(),
        "Picture" => if s.smooth { "Smooth" } else { "Pixelated" }.into(),
        "Frame blending" => on(s.blend),
        "Volume" => format!("{}%", s.volume),
        _ => on(s.swap),
    }
}

/// `wrap` lets one button go round the whole range.
fn change(s: &mut Settings, name: &str, up: bool, wrap: bool) {
    match name {
        "Fast forward" => s.speed = 2 + (s.speed - 2 + if up { 1 } else { 2 }) % 3,
        "Screen size" => s.whole = !s.whole,
        "Picture" => s.smooth = !s.smooth,
        "Frame blending" => s.blend = !s.blend,
        "Volume" if up && s.volume >= 100 => s.volume = if wrap { 0 } else { 100 },
        "Volume" => s.volume = if up { s.volume + 5 } else { s.volume.saturating_sub(5) },
        _ => s.swap = !s.swap,
    }
}

fn filter(s: &Settings) -> TextureOptions {
    if s.smooth { TextureOptions::LINEAR } else { TextureOptions::NEAREST }
}

impl App {
    pub(super) fn save_path(&self, id: u32) -> PathBuf {
        let hash = self.db.query_row("SELECT sha1 FROM game WHERE id=?", [id], |r| r.get::<_, Option<String>>(0));
        self.data.join("saves").join(hash.ok().flatten().unwrap_or_else(|| format!("game-{id}")))
    }

    fn starting(&mut self, p: &Painter, full: Rect, ctx: &Context) {
        let Play::Starting(g, rx) = &self.play else { return };
        centered(p, full, "Starting…", plain(16.0), TEXT_2);
        let Ok(core) = rx.try_recv() else { return ctx.request_repaint_after(Duration::from_millis(50)) };
        let game = g.clone();
        self.settings.apply();
        match core.and_then(|c| Player::start(&c, game.path.as_ref(), self.save_path(game.id))) {
            Ok(player) => {
                let _ = self.db.execute("UPDATE game SET played=unixepoch() WHERE id=?", [game.id]);
                self.rows.remove(&game.id);
                let now = Instant::now();
                let s = Session { game, player, picture: None, menu: None, since: now, kept: now, fast: false };
                self.play = Play::On(Box::new(s));
                self.input.swallow();
            }
            Err(e) => {
                self.play = Play::No;
                self.say(e.to_string());
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn playing(&mut self, ui: &mut Ui, ctx: &Context) {
        let full = ui.max_rect();
        let p = ui.painter().clone();
        p.rect_filled(full, 0.0, Color32::BLACK);
        let mut s = match std::mem::replace(&mut self.play, Play::No) {
            Play::On(s) => s,
            other => {
                self.play = other;
                return self.starting(&p, full, ctx);
            }
        };
        let running = s.menu.is_none();
        if running {
            self.frame(&mut s, ctx);
        }
        if let Some(t) = &s.picture {
            let size = t.size_vec2();
            let px = ctx.pixels_per_point();
            let k = (full.width() * px / size.x).min(full.height() * px / size.y).floor();
            let r = if self.settings.whole && k >= 1.0 {
                let r = Rect::from_center_size(full.center(), size * k / px);
                Rect::from_min_size((r.min * px).round() / px, r.size())
            } else {
                fit(full, vec2(s.player.aspect(t.size()), 1.0))
            };
            image(&p, t, r, 0.0);
        }
        // The press that opened the menu isn't also a press in it, so the menu starts on the next frame.
        if running {
            self.overlay(&s, &p, full);
            self.play = Play::On(s);
            return ctx.request_repaint();
        }
        // A paused game draws nothing until something is pressed.
        if self.menu(&mut s, ui, full, ctx) {
            self.play = Play::On(s);
            return;
        }
        let id = s.game.id;
        drop(s);
        self.input.swallow();
        self.rows.remove(&id);
        if let Some(g) = db::games(&self.db, &[id]).ok().and_then(|mut v| v.pop()) {
            self.open(g);
        }
        if matches!(self.query.shelf, Shelf::Recent | Shelf::Home) {
            self.relist();
        }
        ctx.request_repaint();
    }

    fn frame(&mut self, s: &mut Session, ctx: &Context) {
        let sys = s.game.system.as_str();
        #[allow(unused_mut)]
        let mut now = self.input.game(ctx, controls(sys));
        #[cfg(feature = "script")]
        for a in self.script.step(ctx) {
            match a {
                Act::Back => now.menu = true,
                Act::Ok => now.keys |= 1 << 3 | 1,
                Act::NextLetter => s.fast = !s.fast,
                _ => {}
            }
        }
        let mut pad = now.pad;
        if lettered(sys) && !self.settings.swap {
            pad = (0..16).filter(|b| pad >> b & 1 == 1).fold(0, |p, b| p | 1 << across(b));
        }
        if !cfg!(feature = "script") {
            s.fast = now.fast;
        }
        let speed = if s.fast { self.settings.speed } else { 1 };
        if let Some(f) = s.player.run(pad | now.keys, speed) {
            let how = filter(&self.settings);
            match &mut s.picture {
                Some(t) => t.set(f, how),
                None => s.picture = Some(ctx.load_texture("game", f, how)),
            }
        }
        if now.menu {
            s.menu = Some(Menu::Main(0));
            self.input.swallow();
        }
        if now.menu || s.kept.elapsed() > Duration::from_secs(60) {
            s.kept = Instant::now();
            if s.player.store().is_err() {
                self.say("This game couldn't be saved. Check the free space.");
            }
        }
    }

    /// Drawn over a running game: that it's going fast, and for the first moments how to pause.
    fn overlay(&self, s: &Session, p: &Painter, full: Rect) {
        let pad = self.input.pad;
        if s.fast {
            let g = p.layout_no_wrap(format!("{}×", self.settings.speed), bold(13.0), TEXT);
            let r = Rect::from_min_size(pos2(full.right() - 76.0, full.top() + 16.0), vec2(60.0, 26.0));
            p.rect_filled(r, 13.0, Color32::from_black_alpha(150));
            for x in [12.0, 19.0] {
                let c = r.left_center() + vec2(x, 0.0);
                let tri = vec![c + vec2(0.0, -4.5), c + vec2(7.0, 0.0), c + vec2(0.0, 4.5)];
                p.add(Shape::convex_polygon(tri, TEXT, Stroke::NONE));
            }
            p.galley(pos2(r.left() + 31.0, r.center().y - g.size().y / 2.0), g, TEXT);
        }
        if s.since.elapsed() < Duration::from_secs(5) {
            let r = Rect::from_center_size(full.center_bottom() - vec2(0.0, 36.0), vec2(290.0, 38.0));
            p.rect_filled(r, 19.0, Color32::from_black_alpha(200));
            let all = [["View Menu", "Esc", "Pause"], ["RT", "Tab", "Hold: fast forward"]];
            hints(p, r.left() + 14.0, r.center().y, &all, pad);
        }
    }

    fn slots(&self, s: &Session, ctx: &Context) -> Vec<Slot> {
        (0..SLOTS)
            .map(|i| {
                let (saved, shot) = s.player.slot(i);
                let shot = shot.map(|c| ctx.load_texture(format!("slot{i}"), c, TextureOptions::LINEAR));
                Slot { saved, shot }
            })
            .collect()
    }

    fn keep(&mut self, s: &Session, i: usize) {
        match s.player.save(i) {
            Ok(()) if i == 0 => self.say("Saved"),
            Ok(()) => self.say(format!("Saved to slot {}", i + 1)),
            Err(e) => self.say(format!("Couldn't save: {e}")),
        }
    }

    fn resume(&mut self, s: &mut Session, ctx: &Context) {
        s.player.resume();
        s.menu = None;
        self.input.swallow();
        ctx.request_repaint();
    }

    /// The pause menu and what it opens. False once the game is left.
    fn menu(&mut self, s: &mut Session, ui: &mut Ui, full: Rect, ctx: &Context) -> bool {
        let mut acts = self.input.acts(ctx, false);
        if ctx.input(|i| i.key_pressed(Key::S)) {
            acts.push(Act::Search);
        }
        #[cfg(feature = "script")]
        acts.extend(self.script.step(ctx));
        let p = ui.painter().clone();
        ui.interact(full, Id::new("paused"), Sense::click());
        p.rect_filled(full, 0.0, Color32::from_black_alpha(200));
        let what = match s.menu {
            Some(Menu::States(..)) => "Save states · Your place is also kept every minute and whenever you pause",
            Some(Menu::Settings(_)) => "Settings for every game",
            Some(Menu::Controls) => "Controls",
            _ => "Paused",
        };
        let w = full.width() - GUTTER * 2.0;
        let t = line(&p, full.min + vec2(GUTTER, 26.0), &s.game.title, bold(22.0), TEXT, w);
        line(&p, t.left_bottom() + vec2(0.0, 4.0), what, plain(14.0), TEXT_2, w);
        match s.menu.take() {
            Some(Menu::Main(at)) => return self.paused(s, at, acts, ui, full, ctx),
            Some(Menu::States(at, sure, slots)) => self.states(s, (at, sure, slots), acts, ui, full, ctx),
            Some(Menu::Settings(at)) => self.options(s, at, acts, ui, full, ctx),
            Some(Menu::Controls) => self.list_controls(s, acts, &p, full, ctx),
            None => {}
        }
        true
    }

    fn paused(&mut self, s: &mut Session, mut at: usize, acts: Vec<Act>, ui: &mut Ui, full: Rect, ctx: &Context) -> bool {
        let p = ui.painter().clone();
        let mut pick = None;
        for a in acts {
            match a {
                Act::Up => at = at.saturating_sub(1),
                Act::Down => at = (at + 1).min(MAIN.len() - 1),
                Act::Ok => pick = Some(at),
                Act::Back => pick = Some(0),
                _ => {}
            }
        }
        let area = Rect::from_center_size(full.center(), vec2(320.0, MAIN.len() as f32 * 58.0 - 10.0));
        for (i, name) in MAIN.into_iter().enumerate() {
            let r = Rect::from_min_size(area.min + vec2(0.0, i as f32 * 58.0), vec2(320.0, 48.0));
            p.rect_filled(r, 10.0, if i == at { ACCENT } else { SURFACE_2 });
            centered(&p, r, name, bold(15.0), if i == at { BG } else { TEXT });
            if ui.interact(r, Id::new(("pause", i)), Sense::click()).clicked() {
                (at, pick) = (i, Some(i));
            }
        }
        self.foot(&p, full, &[["A", "Enter", "Select"], ["B", "Esc", "Resume"]]);
        s.menu = Some(Menu::Main(at));
        let Some(i) = pick else { return true };
        match MAIN[i] {
            "Save" => self.keep(s, 0),
            "Save states" => s.menu = Some(Menu::States(0, false, self.slots(s, ctx))),
            "Settings" => s.menu = Some(Menu::Settings(0)),
            "Controls" => s.menu = Some(Menu::Controls),
            "Save & exit" => match s.player.store() {
                Ok(()) => return false,
                Err(e) => self.say(format!("Couldn't save, so the game is still open: {e}")),
            },
            name => {
                if name == "Restart" {
                    s.player.reset();
                }
                self.resume(s, ctx);
            }
        }
        ctx.request_repaint();
        true
    }

    fn states(
        &mut self,
        s: &mut Session,
        (mut at, mut sure, mut slots): (usize, bool, Vec<Slot>),
        acts: Vec<Act>,
        ui: &mut Ui,
        full: Rect,
        ctx: &Context,
    ) {
        let p = ui.painter().clone();
        let (mut load, mut save) = (false, false);
        for a in acts {
            match a {
                Act::Left | Act::Right => {
                    at = if a == Act::Left { at.saturating_sub(1) } else { (at + 1).min(SLOTS - 1) };
                    sure = false;
                }
                Act::Ok if slots[at].saved.is_some() => load = true,
                Act::Ok | Act::Search => save = true,
                Act::Back => {
                    s.menu = Some(Menu::Main(2));
                    return ctx.request_repaint();
                }
                _ => {}
            }
        }
        let gap = 16.0;
        let w = ((full.width() - GUTTER * 2.0 + gap) / SLOTS as f32 - gap).min(260.0);
        let left = full.center().x - (SLOTS as f32 * (w + gap) - gap) / 2.0;
        let h = w * 2.0 / 3.0;
        for (i, slot) in slots.iter().enumerate() {
            let min = pos2(left + i as f32 * (w + gap), full.center().y - h / 2.0 - 20.0);
            let r = Rect::from_min_size(min, vec2(w, h));
            p.rect(r, 10.0, SURFACE_2, Stroke::new(1.0, SURFACE_3), StrokeKind::Inside);
            match &slot.shot {
                Some(t) => image(&p, t, fit(r.shrink(1.0), vec2(s.player.aspect(t.size()), 1.0)), 6.0),
                None => centered(&p, r, if slot.saved.is_some() { "No preview" } else { "Empty" }, plain(13.0), TEXT_3),
            }
            let name = if i == 0 { "Main save".into() } else { format!("Slot {}", i + 1) };
            line(&p, r.left_bottom() + vec2(2.0, 12.0), &name, bold(14.0), if i == at { ACCENT } else { TEXT }, w);
            if let Some(t) = slot.saved {
                line(&p, r.left_bottom() + vec2(2.0, 32.0), &ago(t), plain(12.0), TEXT_3, w);
            }
            if i == at {
                ring(&p, r, 10.0);
            }
            if ui.interact(r, Id::new(("slot", i)), Sense::click()).clicked() {
                // A second tap does what the A button would.
                if i == at {
                    (load, save) = (slot.saved.is_some(), slot.saved.is_none());
                }
                (at, sure) = (i, false);
                ctx.request_repaint();
            }
        }
        if save && slots[at].saved.is_some() && !sure {
            (sure, save) = (true, false);
        }
        if save {
            sure = false;
            self.keep(s, at);
            slots = self.slots(s, ctx);
            ctx.request_repaint();
        }
        if slots[at].saved.is_some() {
            let over = if sure { "Press again to overwrite" } else { "Save here" };
            self.foot(&p, full, &[["A", "Enter", "Load"], ["X", "S", over], ["B", "Esc", "Back"]]);
        } else {
            self.foot(&p, full, &[["A", "Enter", "Save here"], ["B", "Esc", "Back"]]);
        }
        s.menu = Some(Menu::States(at, sure, slots));
        if load {
            match s.player.load(at) {
                Ok(()) => self.resume(s, ctx),
                Err(e) => self.say(e.to_string()),
            }
            ctx.request_repaint();
        }
    }

    fn options(&mut self, s: &mut Session, mut at: usize, acts: Vec<Act>, ui: &mut Ui, full: Rect, ctx: &Context) {
        let p = ui.painter().clone();
        let names = setting_names(&s.game.system);
        let was = self.settings.clone();
        for a in acts {
            match a {
                Act::Up => at = at.saturating_sub(1),
                Act::Down => at = (at + 1).min(names.len() - 1),
                Act::Left => change(&mut self.settings, names[at], false, false),
                Act::Right => change(&mut self.settings, names[at], true, false),
                Act::Ok => change(&mut self.settings, names[at], true, true),
                Act::Back => {
                    s.menu = Some(Menu::Main(3));
                    return ctx.request_repaint();
                }
                _ => {}
            }
        }
        let area = Rect::from_center_size(full.center(), vec2(520.0, names.len() as f32 * 58.0 - 10.0));
        for (i, name) in names.iter().enumerate() {
            let r = Rect::from_min_size(area.min + vec2(0.0, i as f32 * 58.0), vec2(520.0, 48.0));
            p.rect_filled(r, 10.0, if i == at { SURFACE_3 } else { SURFACE_2 });
            if i == at {
                ring(&p, r, 10.0);
            }
            p.text(r.left_center() + vec2(18.0, 0.0), Align2::LEFT_CENTER, name, bold(15.0), TEXT);
            let value = setting_value(&self.settings, name);
            let (value, color) = if i == at { (format!("‹  {value}  ›"), ACCENT) } else { (value, TEXT_2) };
            p.text(r.right_center() - vec2(18.0, 0.0), Align2::RIGHT_CENTER, value, plain(15.0), color);
            if ui.interact(r, Id::new(("setting", i)), Sense::click()).clicked() {
                at = i;
                change(&mut self.settings, name, true, true);
            }
        }
        if was != self.settings {
            self.settings.apply();
            if let Err(e) = self.settings.store(&self.data) {
                self.say(format!("Couldn't keep that: {e}"));
            }
            if let (Some(t), Some(f)) = (&mut s.picture, s.player.shown()) {
                t.set(f, filter(&self.settings));
            }
            ctx.request_repaint();
        }
        self.foot(&p, full, &[["LS", "← →", "Change"], ["B", "Esc", "Back"]]);
        s.menu = Some(Menu::Settings(at));
    }

    fn list_controls(&mut self, s: &mut Session, acts: Vec<Act>, p: &Painter, full: Rect, ctx: &Context) {
        let sys = s.game.system.as_str();
        let by_letter = lettered(sys) && !self.settings.swap;
        let mut rows = vec![("D-pad", "LS", "← ↑ ↓ →")];
        for (name, bit, key) in controls(sys) {
            rows.push((name, pad_name(if by_letter { across(*bit) } else { *bit }), key.name()));
        }
        rows.extend([
            ("Start", "Menu", "Enter"),
            ("Select", "View", "Shift"),
            ("Pause", "View Menu", "Esc"),
            ("Fast forward, while held", "RT", "Tab"),
        ]);
        let h = 38.0;
        let area = Rect::from_center_size(full.center(), vec2(560.0, rows.len() as f32 * h + 28.0));
        p.rect_filled(area, 14.0, SURFACE);
        for (i, (name, pad, key)) in rows.into_iter().enumerate() {
            let y = area.top() + 14.0 + (i as f32 + 0.5) * h;
            p.text(pos2(area.left() + 24.0, y), Align2::LEFT_CENTER, name, plain(15.0), TEXT);
            for (x, names, pad) in [(270.0, pad, true), (390.0, key, false)] {
                names.split(' ').fold(area.left() + x, |x, n| button(p, x, y, n, pad) + 4.0);
            }
        }
        self.foot(p, full, &[["B", "Esc", "Back"]]);
        s.menu = Some(Menu::Controls);
        if acts.iter().any(|a| matches!(a, Act::Back | Act::Ok)) {
            s.menu = Some(Menu::Main(4));
            ctx.request_repaint();
        }
    }
}
