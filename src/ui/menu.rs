//! Lists of things to do, and the ones for the device and for Deck itself.
use super::*;
use crate::device::Power;

pub(super) enum Picked {
    No,
    One(usize),
    Close,
}

enum End {
    None,
    Text(String),
    Switch(bool),
    Opens,
}

pub(super) struct Row {
    icon: char,
    name: String,
    end: End,
}

impl Row {
    pub fn new(icon: char, name: impl Into<String>) -> Self {
        Row { icon, name: name.into(), end: End::None }
    }

    /// Says how it's set.
    pub fn says(self, text: impl Into<String>) -> Self {
        Row { end: End::Text(text.into()), ..self }
    }

    pub fn switch(self, on: bool) -> Self {
        Row { end: End::Switch(on), ..self }
    }

    /// Leads to more to pick from.
    pub fn opens(self) -> Self {
        Row { end: End::Opens, ..self }
    }
}

pub(super) fn icon(p: &Painter, c: Pos2, icon: char, size: f32, color: Color32) {
    p.text(c, Align2::CENTER_CENTER, icon, FontId::new(size, FontFamily::Name("icon".into())), color);
}

/// A short list of things to do, in the middle of the screen.
pub(super) fn menu(ui: &mut Ui, full: Rect, title: &str, rows: &[Row], at: usize) -> Picked {
    const H: f32 = 52.0;
    const SIDE: f32 = 18.0;
    const NAME: f32 = 52.0;
    let p = ui.painter().clone();
    let shade = ui.interact(full, Id::new("shade"), Sense::click_and_drag());
    p.rect_filled(full, 0.0, Color32::from_black_alpha(130));
    let size = |text: &str, font| p.layout_no_wrap(text.to_string(), font, TEXT).size().x;
    let end = |r: &Row| match &r.end {
        End::None => 0.0,
        End::Text(t) => size(t, plain(14.0)).min(260.0) + 24.0,
        End::Switch(_) => 60.0,
        End::Opens => 34.0,
    };
    // As wide as its longest row, and no taller than the screen: past that it moves with the selection or a finger.
    let widest = rows.iter().map(|r| NAME + size(&r.name, bold(15.0)) + end(r) + SIDE).fold(size(title, bold(17.0)) + SIDE * 2.0, f32::max);
    let wide = (widest.ceil() + 1.0).clamp(360.0, (full.width() - 120.0).clamp(360.0, 720.0));
    let head = if title.is_empty() { 0.0 } else { 46.0 };
    let fits = (((full.height() - 100.0 - head) / H) as usize).clamp(1, rows.len().max(1));
    let from = at.saturating_sub(fits / 2).min(rows.len().saturating_sub(fits));
    let panel = Rect::from_center_size(full.center(), vec2(wide + 20.0, fits as f32 * H + head + 20.0));
    frost::frost(&p, panel, 18.0, 1.0);
    p.rect(panel, 18.0, SURFACE.gamma_multiply(0.8), Stroke::new(1.0, Color32::from_white_alpha(24)), StrokeKind::Inside);
    if !title.is_empty() {
        line(&p, panel.min + vec2(10.0 + SIDE, 20.0), title, bold(17.0), TEXT, wide - SIDE * 2.0 + 1.0);
    }
    // Where a finger left it, until something else is selected or it's closed.
    let (key, pass) = (Id::new(("list", title, rows.len())), ui.ctx().cumulative_pass_nr());
    let left = ui.data(|d| d.get_temp::<(usize, f32, u64)>(key)).filter(|l| l.0 == at && l.2 + 1 >= pass);
    let mut y = left.map_or(from as f32 * H, |l| l.1);
    let list = Rect::from_min_size(panel.min + vec2(10.0, 10.0 + head), vec2(wide, fits as f32 * H));
    let (pan, wheel) = (touch::pan(ui.ctx(), &shade, |_| Some(touch::NONE)), ui.input(|i| i.smooth_scroll_delta.y));
    pan.push(ui.ctx(), None, &mut y, wheel, rows.len().saturating_sub(fits) as f32 * H);
    if wheel + pan.by(None) != 0.0 || left.is_some() {
        ui.data_mut(|d| d.insert_temp(key, (at, y, pass)));
    }
    let down = home::whole(y, ui);
    let p = p.with_clip_rect(list);
    let mut hit = Picked::No;
    for (i, row) in rows.iter().enumerate().skip((y / H) as usize).take(fits + 1) {
        let r = Rect::from_min_size(list.min + vec2(0.0, i as f32 * H - if y > 0.0 { down } else { 0.0 }), vec2(wide, H));
        if !r.intersects(list) {
            continue;
        }
        let on = i == at;
        let (color, dim) = if on { (BG, BG.gamma_multiply(0.75)) } else { (TEXT, TEXT_2) };
        if on {
            p.rect_filled(r, 10.0, ACCENT);
        }
        let y = r.center().y;
        icon(&p, pos2(r.left() + SIDE + 10.0, y), row.icon, 20.0, dim);
        line(&p, pos2(r.left() + NAME, y - 9.0), &row.name, bold(15.0), color, wide - NAME - end(row) - SIDE + 1.0);
        let right = r.right() - SIDE;
        match &row.end {
            End::None => {}
            End::Text(t) => {
                let w = size(t, plain(14.0)).min(260.0);
                line(&p, pos2(right - w, y - 8.5), t, plain(14.0), dim, w + 1.0);
            }
            End::Switch(set) => {
                let s = Rect::from_center_size(pos2(right - 19.0, y), vec2(38.0, 22.0));
                let (back, knob) = match (on, *set) {
                    (true, true) => (BG, ACCENT),
                    (true, false) => (BG.gamma_multiply(0.3), BG),
                    (false, true) => (ACCENT, BG),
                    (false, false) => (Color32::from_white_alpha(28), TEXT_2),
                };
                p.rect_filled(s, 11.0, back);
                p.circle_filled(pos2(if *set { s.right() - 11.0 } else { s.left() + 11.0 }, y), 8.0, knob);
            }
            End::Opens => icon(&p, pos2(right - 8.0, y), icon::NEXT, 18.0, dim),
        }
        if ui.interact(r.intersect(list), Id::new(("item", i)), Sense::click()).clicked() && !touch::caught(ui.ctx()) {
            hit = Picked::One(i);
        }
    }
    if shade.clicked() && shade.interact_pointer_pos().is_some_and(|c| !panel.contains(c)) {
        return Picked::Close;
    }
    hit
}

#[derive(Clone, Copy, PartialEq)]
enum Do {
    Resume,
    Quit,
    Update,
    Settings,
    Sleep,
    Restart,
    Off,
    Exit,
}

#[derive(Clone, Copy)]
enum Set {
    Server,
    Folders,
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Unfit,
    Sounds,
    #[cfg_attr(not(windows), allow(dead_code))]
    Saver,
    #[cfg_attr(not(windows), allow(dead_code))]
    Boot,
}

/// Deck's settings as they were when opened, since looking takes a moment.
pub struct Settings {
    pub at: usize,
    boots: bool,
    unfit: bool,
    server: Option<String>,
}

const SETS: &[Set] = if device::CAN_BOOT {
    &[Set::Server, Set::Folders, Set::Unfit, Set::Sounds, Set::Saver, Set::Boot]
} else if cfg!(target_os = "linux") {
    &[Set::Server, Set::Folders, Set::Sounds]
} else {
    &[Set::Server, Set::Folders, Set::Unfit, Set::Sounds]
};

impl App {
    fn powers(&self) -> Vec<Do> {
        let mut all = if self.running.is_some() { vec![Do::Resume, Do::Quit] } else { vec![] };
        if self.updated.is_some() {
            all.push(Do::Update);
        }
        all.extend([Do::Settings, Do::Sleep, Do::Restart, Do::Off, Do::Exit]);
        all
    }

    pub(super) fn act_power(&mut self, a: Act, at: usize, ctx: &Context) {
        match a {
            Act::Up => self.view = View::Power(at.saturating_sub(1)),
            Act::Down => self.view = View::Power((at + 1).min(self.powers().len() - 1)),
            Act::Ok => self.do_power(at, ctx),
            Act::Back | Act::Power => self.view = View::Grid,
            _ => {}
        }
    }

    fn do_power(&mut self, i: usize, ctx: &Context) {
        let Some(what) = self.powers().get(i).copied() else { return };
        self.view = View::Grid;
        let done = match what {
            Do::Resume => return self.back_to(),
            Do::Quit => {
                let id = self.running.as_ref().map(|r| r.id);
                if let Some(g) = id.and_then(|id| db::games(&self.db, &[id]).ok()?.pop()) {
                    self.open(g);
                    if let View::Game(page) = &mut self.view {
                        page.over = Over::More(0);
                    }
                }
                return;
            }
            Do::Update => return self.restart(ctx),
            Do::Settings => return self.settings(0),
            Do::Sleep => device::power(Power::Sleep),
            Do::Restart => device::power(Power::Restart),
            Do::Off => device::power(Power::Off),
            Do::Exit => {
                device::desktop();
                return ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        };
        if let Err(e) = done {
            self.say(e.to_string());
        }
    }

    pub(super) fn power(&mut self, ui: &mut Ui, full: Rect, at: usize, ctx: &Context) {
        let row = |d: &Do| match d {
            Do::Resume => Row::new(icon::PLAY, "Resume game"),
            Do::Quit => Row::new(icon::STOP, "Quit game"),
            Do::Update => Row::new(icon::GET, "Restart Deck to update"),
            Do::Settings => Row::new(icon::SETTINGS, "Settings").opens(),
            Do::Sleep => Row::new(icon::SLEEP, "Sleep"),
            Do::Restart => Row::new(icon::RESTART, "Restart"),
            Do::Off => Row::new(icon::OFF, "Shut down"),
            Do::Exit => Row::new(icon::EXIT, "Exit Deck"),
        };
        let rows: Vec<Row> = self.powers().iter().map(row).collect();
        match menu(ui, full, "", &rows, at) {
            Picked::One(i) => self.do_power(i, ctx),
            Picked::Close => self.view = View::Grid,
            Picked::No => {}
        }
    }

    pub(super) fn settings(&mut self, at: usize) {
        self.look_again();
        let server = crate::server::get(&self.data).map(|s| s.door.name);
        self.view = View::Settings(Settings { at, boots: device::boots(), unfit: db::shows_unfit(&self.db), server });
    }

    pub(super) fn act_settings(&mut self, a: Act) {
        let View::Settings(s) = &mut self.view else { return };
        match a {
            Act::Up => s.at = s.at.saturating_sub(1),
            Act::Down => s.at = (s.at + 1).min(SETS.len() - 1),
            Act::Ok => {
                let at = s.at;
                self.set(at);
            }
            Act::Back => self.view = View::Power(self.powers().iter().position(|d| *d == Do::Settings).unwrap_or(0)),
            Act::Power => self.view = View::Grid,
            _ => {}
        }
    }

    fn set(&mut self, i: usize) {
        let View::Settings(s) = &mut self.view else { return };
        s.at = i;
        let done = match SETS[i] {
            Set::Server => return self.server(),
            Set::Folders => return self.folders(),
            Set::Unfit => {
                s.unfit = !s.unfit;
                let on = s.unfit;
                return self.write(
                    move |db| {
                        if on {
                            crate::cloud::keep(db, "unfit", "shown")?;
                        } else {
                            db.execute("DELETE FROM kept WHERE name='unfit'", [])?;
                        }
                        db::hide_unfit(db)
                    },
                    |app, _| {
                        app.facets.clear();
                        app.relist();
                    },
                );
            }
            Set::Sounds => self.sounds.turn().map_err(Into::into),
            Set::Saver => self.saver.turn().map_err(Into::into),
            Set::Boot => {
                let done = device::boot(if s.boots { "off" } else { "on" });
                s.boots = device::boots();
                done
            }
        };
        if let Err(e) = done {
            self.say(e.to_string());
        }
    }

    pub(super) fn draw_settings(&mut self, ui: &mut Ui, full: Rect) {
        let View::Settings(s) = &self.view else { return };
        let row = |what: &Set| match what {
            Set::Server => Row::new(icon::SERVER, "Server").says(s.server.as_deref().unwrap_or("Not connected")),
            Set::Folders => Row::new(icon::FOLDER, "Game folders").opens(),
            Set::Unfit => Row::new(icon::SHOW, "Show unsupported games").switch(s.unfit),
            Set::Sounds => Row::new(icon::SOUND, "Sounds").switch(self.sounds.on),
            Set::Saver => Row::new(icon::TUNE, "Save battery in menus").switch(self.saver.on),
            Set::Boot => Row::new(icon::START, "Open when device starts").switch(s.boots),
        };
        match menu(ui, full, "Settings", &SETS.iter().map(row).collect::<Vec<_>>(), s.at) {
            Picked::One(i) => self.set(i),
            Picked::Close => self.view = View::Grid,
            Picked::No => {}
        }
    }
}
