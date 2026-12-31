mod folders;
mod home;
mod frost;
mod icon;
mod keyboard;
mod menu;
mod page;
pub mod play;
mod running;
mod server;
mod stream;
mod touch;
mod work;

use crate::art::{Art, Size};
use crate::sound::{Sound, Sounds};
use crate::db::{self, Catalog, Detail, Facet, Game, Query, Rail, Review, Shelf};
use crate::device;
use crate::input::{Act, Input};
use crate::tag::{self, named as system};
use eframe::egui::{self, *};
use home::Home;
use page::{Over, Page};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// The dark theme.
const BG: Color32 = Color32::from_rgb(0x0d, 0x0d, 0x0f);
const SURFACE: Color32 = Color32::from_rgb(0x14, 0x14, 0x17);
const SURFACE_2: Color32 = Color32::from_rgb(0x1a, 0x1a, 0x1e);
const SURFACE_3: Color32 = Color32::from_rgb(0x22, 0x22, 0x27);
const BORDER: Color32 = Color32::from_rgb(0x1e, 0x1e, 0x20);
const TEXT: Color32 = Color32::from_rgb(0xec, 0xec, 0xee);
const TEXT_2: Color32 = Color32::from_rgb(0xa1, 0xa1, 0xaa);
const TEXT_3: Color32 = Color32::from_rgb(0x8a, 0x8a, 0x94);
const ACCENT: Color32 = Color32::from_rgb(0xa9, 0x9c, 0xf5);
const STAR: Color32 = Color32::from_rgb(0xf5, 0xc4, 0x51);

/// How a score is colored, best first.
const TIER: [Color32; 4] = [
    Color32::from_rgb(0x23, 0x91, 0x5f),
    Color32::from_rgb(0x5d, 0x8a, 0x2c),
    Color32::from_rgb(0xa8, 0x6b, 0x12),
    Color32::from_rgb(0xc0, 0x47, 0x3f),
];

const GUTTER: f32 = 36.0;
const HEAD: f32 = 116.0;
const FOOT: f32 = 44.0;
const GAP: f32 = 20.0;
/// A, B, X and Y as they're colored on an Xbox controller.
const FACE: [(&str, Color32); 4] = [
    ("A", Color32::from_rgb(0x6c, 0xc2, 0x4a)),
    ("B", Color32::from_rgb(0xf0, 0x5a, 0x50)),
    ("X", Color32::from_rgb(0x4a, 0xa3, 0xf0)),
    ("Y", Color32::from_rgb(0xf5, 0xc4, 0x51)),
];

enum Ask {
    List(u64, Query),
    /// The home screen's rows, for this day.
    Home(u64),
    Facet(Facet),
    /// Games like one.
    Like(u32),
}

enum Check {
    Files,
    Steam,
}

/// How much may be done in the background: nothing beside a game or while Deck is out of sight.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Default)]
pub enum Ease {
    #[default]
    Busy,
    Front,
    Plugged,
}

type Calm = std::sync::Arc<(std::sync::Mutex<Ease>, std::sync::Condvar)>;

/// Downloads asked to stop.
type Stop = Arc<Mutex<HashSet<u32>>>;

enum Told {
    /// A change the user made is in the library, and this follows it.
    Wrote(Box<dyn FnOnce(&mut App) + Send>),
    List(u64, Vec<u32>),
    Home(Vec<Rail>),
    Facet(Facet, Vec<(String, u32)>),
    Like(u32, Vec<u32>),
    Changed,
    /// The internet came or went.
    Net,
    /// How connecting to a server goes.
    Server(server::News),
    /// The folders in one, or the places to start from.
    Folders(Option<PathBuf>, Vec<PathBuf>),
    Tagging(u32),
    Getting(u32, f32),
    /// A download ended: finished, stopped, or failed.
    Got(u32, Result<bool, String>),
    Looked(u32),
    /// The game that's running, when that changes.
    Running(Option<u32>),
    /// The emulator for a game that was asked for, or what else could play it.
    Emulator(Box<Game>, Result<Result<crate::emu::Ready, Vec<crate::emu::Choice>>, String>),
    /// A game was saved both here and on the server, at these times.
    Clash(Box<Game>, (Option<i64>, i64)),
    Note(String),
    /// What could play a game.
    Choices(u32, Vec<crate::emu::Choice>),
    /// Where a game's saves are and could be.
    Saves(u32, Vec<(String, crate::saves::Pick)>),
    /// This newer build is in place for the next start.
    Updated(u64),
}

const SHELVES: [Shelf; 4] = [Shelf::Home, Shelf::All, Shelf::Recent, Shelf::Favorites];

enum View {
    Grid,
    Game(Box<Page>),
    Filter { facet: usize, at: usize, top: f32, follow: bool },
    Search(keyboard::Board),
    Power(usize),
    Settings(menu::Settings),
    /// The folders games are in, and the item selected.
    Folders(folders::Place, usize),
    Server(server::Step),
}

pub struct App {
    ctx: Context,
    db: Connection,
    data: PathBuf,
    ask: Sender<Ask>,
    check: Sender<Check>,
    /// Changes the user makes, written apart since a scan may be holding the library.
    write: Option<Sender<work::Write>>,
    writer: Option<std::thread::JoinHandle<()>>,
    /// Favorites on their way there.
    favs: HashMap<u32, bool>,
    get: Sender<u32>,
    find: Sender<u32>,
    nudge: Sender<()>,
    nudged: Option<Instant>,
    /// A newer build waiting for a restart, and that restart once it's begun.
    updated: Option<u64>,
    leaving: Option<(std::process::Child, Instant)>,
    watch: Sender<crate::running::Watch>,
    running: Option<running::Running>,
    starting: Option<running::Starting>,
    /// The game being played on the server.
    web: Option<stream::Web>,
    /// Pages of games just left, still sending their saves.
    parting: Vec<stream::Web>,
    /// The game whose saves are being looked for among the folders.
    saving: Option<Game>,
    /// When the running game was asked to close, and what to play after it.
    quitting: Option<Instant>,
    next: Option<Game>,
    calm: Calm,
    plugged: bool,
    /// Whether Deck draws on a slow processor, and how many pictures came too late that way.
    eased: (bool, u8),
    /// When anything was last pressed.
    touched: Option<Instant>,
    stop: Stop,
    getting: HashMap<u32, f32>,
    told: Receiver<Told>,
    tell: Sender<Told>,
    art: Art,
    icon: TextureHandle,
    input: Input,
    sounds: Sounds,
    query: Query,
    asked: u64,
    ids: Vec<u32>,
    listed: bool,
    rows: HashMap<u32, Game>,
    facets: HashMap<Facet, Vec<(String, u32)>>,
    at: usize,
    /// The selected game, kept through a library change.
    on: Option<u32>,
    cols: usize,
    top: f32,
    follow: bool,
    /// How tall a row of the grid is, and how much of them is in sight.
    sight: (f32, f32),
    /// How much of the way to what's selected things move in this frame.
    pace: f32,
    mark: Option<Mark>,
    trail: Vec<(Query, Option<u32>)>,
    view: View,
    home: Home,
    /// How many games a screen of the grid holds.
    screen: usize,
    tagging: u32,
    note: Option<(String, Instant)>,
    focused: bool,
    /// When games were last looked for.
    scanned: Instant,
    /// Clock and charge, and when they're next read.
    status: String,
    read: Option<Instant>,
    #[cfg(feature = "script")]
    script: crate::script::Script,
}

/// The highlight as drawn, on its way to what's selected.
struct Mark {
    /// The list it's in. In another it starts afresh.
    list: (&'static str, u64),
    r: Rect,
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn plain(size: f32) -> FontId {
    FontId::proportional(size)
}

/// One line of text, cut to `width`; returns the space it took.
fn line(p: &Painter, at: Pos2, text: &str, font: FontId, color: Color32, width: f32) -> Rect {
    wrapped(p, at, text, font, color, width, 1)
}

fn wrapped(p: &Painter, at: Pos2, text: &str, font: FontId, color: Color32, width: f32, rows: usize) -> Rect {
    let mut job = text::LayoutJob::simple(text.to_string(), font, color, width);
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    let g = p.layout_job(job);
    let r = Rect::from_min_size(at, g.size());
    p.galley(at, g, color);
    r
}

fn centered(p: &Painter, r: Rect, text: &str, font: FontId, color: Color32) {
    p.text(r.center(), Align2::CENTER_CENTER, text, font, color);
}

fn ring(p: &Painter, r: Rect, radius: f32) {
    p.rect_stroke(r.expand(3.0), radius + 3.0, Stroke::new(3.0, ACCENT), StrokeKind::Outside);
}

/// The largest rect of `size`'s shape inside `r`.
fn fit(r: Rect, size: Vec2) -> Rect {
    Rect::from_center_size(r.center(), size * (r.width() / size.x).min(r.height() / size.y))
}

fn image(p: &Painter, t: &TextureHandle, r: Rect, radius: f32) {
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    p.add(epaint::RectShape::filled(r, radius, Color32::WHITE).with_texture(t.id(), uv));
}

fn commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Marks a cover whose game also plays in a browser.
fn cloud(p: &Painter, c: Pos2) {
    p.circle_filled(c, 11.0, BG);
    for (x, y, r) in [(-3.4, 1.4, 2.8), (0.2, -1.0, 3.9), (3.8, 1.6, 2.6)] {
        p.circle_filled(c + vec2(x, y), r, TEXT);
    }
    p.rect_filled(Rect::from_min_max(c + vec2(-3.4, 0.5), c + vec2(3.8, 4.2)), 0.0, TEXT);
}

/// Wi-Fi, struck through.
fn offline(p: &Painter, c: Pos2) {
    let foot = c + vec2(0.0, 6.0);
    p.circle_filled(foot, 1.6, TEXT_2);
    for r in [5.5, 10.0] {
        let arc = (-4..=4).map(|i| foot + r * Vec2::angled((i as f32 * 11.0 - 90.0).to_radians()));
        p.add(Shape::line(arc.collect(), Stroke::new(1.7, TEXT_2)));
    }
    let (a, b) = (c + vec2(-7.0, -6.5), c + vec2(6.0, 7.5));
    p.line_segment([a + vec2(1.4, -1.4), b + vec2(1.4, -1.4)], Stroke::new(2.0, BG));
    p.line_segment([a, b], Stroke::new(1.7, TEXT_2));
}

/// A score out of 100 on its color.
fn chip(p: &Painter, at: Pos2, score: i64, size: f32) -> Rect {
    let g = p.layout_no_wrap(score.to_string(), bold(size), Color32::WHITE);
    let r = Rect::from_min_size(at, g.size() + vec2(size, size * 0.4));
    p.rect_filled(r, 6.0, TIER[db::tier(score)]);
    p.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
    r
}

/// One controller button or key, `x` on its left and `y` through its middle; returns its right edge.
fn button(p: &Painter, x: f32, y: f32, name: &str, pad: bool) -> f32 {
    const H: f32 = 22.0;
    let round = |w: f32| Rect::from_min_size(pos2(x, y - H / 2.0), vec2(w, H));
    let face = FACE.iter().find(|f| pad && f.0 == name);
    if let Some((_, color)) = face {
        let r = round(H);
        p.circle(r.center(), H / 2.0 - 0.75, SURFACE_2, Stroke::new(1.5, *color));
        centered(p, r, name, bold(12.0), *color);
        return r.right();
    }
    if pad && (name == "View" || name == "Menu") {
        let r = round(H);
        let (c, pen) = (r.center(), Stroke::new(1.3, TEXT));
        p.circle_filled(c, H / 2.0, SURFACE_3);
        if name == "Menu" {
            for dy in [-3.5, 0.0, 3.5] {
                p.line_segment([c + vec2(-4.5, dy), c + vec2(4.5, dy)], pen);
            }
        } else {
            let back = Rect::from_min_size(c - vec2(5.0, 5.0), vec2(7.0, 6.0));
            p.rect_stroke(back, 1.0, pen, StrokeKind::Middle);
            p.rect(back.translate(vec2(3.0, 4.0)), 1.0, SURFACE_3, pen, StrokeKind::Middle);
        }
        return r.right();
    }
    let g = p.layout_no_wrap(name.to_string(), bold(11.0), TEXT);
    let r = round((g.size().x + 14.0).max(H));
    p.rect(r, if pad { 8.0 } else { 5.0 }, SURFACE_3, Stroke::new(1.0, TEXT_3.gamma_multiply(0.4)), StrokeKind::Inside);
    p.galley(r.center() - g.size() / 2.0, g, TEXT);
    r.right()
}

/// A row of hints, each its controller buttons, its keys and what they do.
fn hints(p: &Painter, mut x: f32, y: f32, all: &[[&str; 3]], pad: bool) {
    for [buttons, keys, what] in all {
        for name in (if pad { buttons } else { keys }).split(' ') {
            x = button(p, x, y, name, pad) + 4.0;
        }
        x = line(p, pos2(x + 3.0, y - 8.0), what, plain(13.0), TEXT_2, 160.0).right() + 20.0;
    }
}

/// The bar at the bottom: what each button does, and what there is to say.
fn foot(p: &Painter, full: Rect, all: &[[&str; 3]], pad: bool, note: Option<&str>) {
    let r = Rect::from_min_max(pos2(full.left(), full.bottom() - FOOT), full.max);
    p.rect_filled(r, 0.0, BG);
    p.hline(r.x_range(), r.top(), Stroke::new(1.0, BORDER));
    hints(p, r.left() + GUTTER, r.center().y, all, pad);
    if let Some(n) = note {
        let g = p.layout_no_wrap(n.to_string(), bold(13.0), ACCENT);
        let at = pos2(r.right() - GUTTER - g.size().x, r.center().y - g.size().y / 2.0);
        p.rect_filled(Rect::from_min_size(at, g.size()).expand2(vec2(16.0, 8.0)), 0.0, BG);
        p.galley(at, g, ACCENT);
    }
}

fn theme(ctx: &Context) {
    let mut fonts = FontDefinitions::empty();
    for (name, bytes) in [
        ("inter", &include_bytes!("../assets/Inter-Regular.ttf")[..]),
        ("bold", &include_bytes!("../assets/Inter-SemiBold.ttf")[..]),
        ("icon", &include_bytes!("../assets/Lucide.ttf")[..]),
    ] {
        fonts.font_data.insert(name.into(), std::sync::Arc::new(FontData::from_static(bytes)));
    }
    for (family, font) in [
        (FontFamily::Proportional, "inter"),
        (FontFamily::Monospace, "inter"),
        (FontFamily::Name("bold".into()), "bold"),
        (FontFamily::Name("icon".into()), "icon"),
    ] {
        fonts.families.insert(family, vec![font.into()]);
    }
    ctx.set_fonts(fonts);
    ctx.set_visuals(Visuals { panel_fill: BG, ..Visuals::dark() });
}

/// Finds the home screen's games while the window is still opening.
pub fn early(data: &std::path::Path) -> anyhow::Result<Early> {
    crate::net::begin();
    let db = db::open(data)?;
    Ok(std::thread::spawn(move || db::home(&db, today()).unwrap_or_default()))
}

type Early = std::thread::JoinHandle<Vec<db::Rail>>;

fn today() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs() / 86400)
}

impl App {
    pub fn new(cc: &eframe::CreationContext, data: PathBuf, icon: &IconData, home: Early) -> anyhow::Result<Self> {
        theme(&cc.egui_ctx);
        let size = [icon.width as usize, icon.height as usize];
        let mark = ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
        let filter = TextureOptions::LINEAR.with_mipmap_mode(Some(TextureFilter::Linear));
        let icon = cc.egui_ctx.load_texture("Deck", mark, filter);

        let db = db::open(&data)?;
        let (ask, asks) = channel();
        let (tell, told) = channel();
        let (check, checks) = channel();
        let (get, gets) = channel();
        let (find, finds) = channel();
        let (nudge, nudges) = channel();
        let stop = Stop::default();
        let (write, writes) = channel();
        let writer = work::writes(data.clone(), writes, tell.clone(), cc.egui_ctx.clone());
        work::lists(data.clone(), home, asks, tell.clone(), cc.egui_ctx.clone());
        work::watch(data.clone(), checks, tell.clone(), cc.egui_ctx.clone());
        work::downloads(data.clone(), gets, stop.clone(), tell.clone(), cc.egui_ctx.clone());
        work::finder(data.clone(), finds, tell.clone(), cc.egui_ctx.clone());
        let calm = Calm::default();
        work::filler(data.clone(), calm.clone(), tell.clone(), cc.egui_ctx.clone());
        let (watch, looks) = channel();
        let (say, ctx) = (tell.clone(), cc.egui_ctx.clone());
        crate::running::watch(data.clone(), looks, move |id| {
            let _ = say.send(Told::Running(id));
            ctx.request_repaint();
        });
        let _ = watch.send(crate::running::Watch::Look);
        let (say, ctx) = (Mutex::new(tell.clone()), cc.egui_ctx.clone());
        crate::net::watch(move || {
            let _ = say.lock().unwrap().send(Told::Net);
            ctx.request_repaint();
        });
        work::updates(data.clone(), nudges, tell.clone(), cc.egui_ctx.clone());
        let mut app = App {
            ctx: cc.egui_ctx.clone(),
            art: Art::new(&cc.egui_ctx, &data),
            icon,
            db,
            sounds: Sounds::new(&data),
            data,
            ask,
            check,
            write: Some(write),
            writer: Some(writer),
            favs: HashMap::new(),
            get,
            find,
            nudge,
            nudged: None,
            updated: None,
            leaving: None,
            watch,
            running: None,
            starting: None,
            web: None,
            parting: Vec::new(),
            saving: None,
            quitting: None,
            next: None,
            calm,
            plugged: false,
            eased: (false, 0),
            touched: None,
            stop,
            getting: HashMap::new(),
            told,
            tell,
            input: Input::new(&cc.egui_ctx),
            query: Query::default(),
            asked: 0,
            ids: Vec::new(),
            listed: false,
            rows: HashMap::new(),
            facets: HashMap::new(),
            at: 0,
            on: None,
            cols: 1,
            top: 0.0,
            follow: true,
            sight: (1.0, 0.0),
            pace: 1.0,
            mark: None,
            trail: Vec::new(),
            view: View::Grid,
            home: Home::default(),
            screen: 1,
            tagging: 0,
            note: None,
            focused: true,
            scanned: Instant::now(),
            status: String::new(),
            read: None,
            #[cfg(feature = "script")]
            script: Default::default(),
        };
        app.relist();
        Ok(app)
    }

    /// Draws nothing while another app is in front, and otherwise only for input, news and the clock.
    fn rest(&mut self, ctx: &Context) {
        let focused = cfg!(feature = "script") && std::env::var_os("DECK_FOCUS").is_none() || ctx.input(|i| i.focused);
        let focused = focused && !self.streaming();
        if focused != self.focused {
            self.focused = focused;
            self.input.focus(focused);
            device::spare(!focused);
            if focused {
                let _ = self.check.send(Check::Steam);
                self.look_again();
                let _ = self.watch.send(crate::running::Watch::Look);
                self.read = None;
            } else {
                let _ = self.watch.send(crate::running::Watch::Away);
                self.art.rest();
            }
        }
        if self.leaving.is_some() {
            self.leave(ctx);
        }
        self.usher(focused, ctx);
        self.settle(focused);
        if !focused {
            return;
        }
        self.renew(ctx);
        if self.read.is_none_or(|t| t <= Instant::now()) {
            self.read = Some(Instant::now() + device::minute());
            let battery = device::battery();
            self.plugged = battery.is_none_or(|b| b.1);
            self.status = match battery {
                Some((n, true)) => format!("{n}% charging   {}", device::clock()),
                Some((n, false)) => format!("{n}%   {}", device::clock()),
                None => device::clock(),
            };
        }
        if let Some(t) = self.read {
            ctx.request_repaint_after(t.saturating_duration_since(Instant::now()));
        }
        if let Some(left) = self.note.as_ref().and_then(|n| Duration::from_secs(4).checked_sub(n.1.elapsed())) {
            ctx.request_repaint_after(left);
        }
    }

    /// Draws on a slow, cool processor on battery, unless that turns out too slow to scroll smoothly.
    fn ease(&mut self, took: Option<f32>) {
        const LATE: f32 = 0.007;
        const ENOUGH: u8 = 10;
        let (on, late) = &mut self.eased;
        if *on && took.is_some_and(|t| t > LATE) {
            *late += 1;
        }
        let want = !self.plugged && *late < ENOUGH;
        if *on != want {
            *on = want;
            device::ease(want);
        }
    }

    /// Looks for new games, here and on the server, unless it just did.
    fn look_again(&mut self) {
        if self.scanned.elapsed() > Duration::from_secs(600) {
            self.scanned = Instant::now();
            let _ = self.check.send(Check::Files);
        }
    }

    /// The library is looked up while Deck is in front and plugged in: on battery it would keep the Wi-Fi awake.
    fn settle(&mut self, focused: bool) {
        let calm = match focused && self.alone() {
            true if self.plugged => Ease::Plugged,
            true => Ease::Front,
            false => Ease::Busy,
        };
        let mut on = self.calm.0.lock().unwrap();
        if *on != calm {
            *on = calm;
            self.calm.1.notify_all();
        }
    }

    /// Looks for a newer build now and then, and moves to it when nobody would notice: on the home screen, left alone.
    fn renew(&mut self, ctx: &Context) {
        const EVERY: Duration = Duration::from_secs(600);
        const ALONE: Duration = Duration::from_secs(30);
        if self.leaving.is_some() || !self.alone() {
            return;
        }
        if self.nudged.is_none_or(|t| t.elapsed() > EVERY) {
            self.nudged = Some(Instant::now());
            let _ = self.nudge.send(());
        }
        let idle = self.at_home() && matches!(self.view, View::Grid) && self.getting.is_empty() && self.tagging == 0;
        if self.updated.is_some() && idle {
            match self.touched.and_then(|t| ALONE.checked_sub(t.elapsed())) {
                Some(left) => ctx.request_repaint_after(left),
                None => self.restart(ctx),
            }
        }
    }

    fn restart(&mut self, ctx: &Context) {
        match crate::update::restart() {
            Ok(new) => {
                // The new one holds the game from here.
                crate::running::holds(false);
                self.leaving = Some((new, Instant::now()));
            }
            Err(e) => {
                self.updated = None;
                self.say(format!("Couldn't restart: {e}"));
            }
        }
        ctx.request_repaint();
    }

    /// Stays until the new build's window has opened over this one, or for good if it fails.
    fn leave(&mut self, ctx: &Context) {
        const OPENS: Duration = Duration::from_millis(1500);
        let Some((new, since)) = &mut self.leaving else { return };
        if matches!(new.try_wait(), Ok(Some(_))) {
            self.leaving = None;
            crate::running::holds(true);
            if let Some(n) = self.updated.take() {
                if let Err(e) = crate::update::undo(&self.data, n) {
                    eprintln!("undo: {e:#}");
                }
            }
        } else if since.elapsed() >= OPENS {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn relist(&mut self) {
        self.asked += 1;
        if self.at_home() {
            let _ = self.ask.send(Ask::Home(today()));
            return;
        }
        let _ = self.ask.send(Ask::List(self.asked, self.query.clone()));
    }

    fn show(&mut self, mut query: Query) {
        if query.shelf == Shelf::Home && !(query.text.is_empty() && query.tags.is_empty()) {
            query.shelf = Shelf::All;
        }
        if query.shelf == Shelf::Home {
            self.trail.clear();
        }
        self.query = query;
        (self.at, self.on, self.follow) = (0, None, true);
        self.relist();
    }

    fn want_facet(&mut self, i: usize) {
        if !self.facets.contains_key(&Facet::ALL[i]) {
            let _ = self.ask.send(Ask::Facet(Facet::ALL[i]));
        }
    }

    /// Counts what's in the filters again, right away for one that's open.
    fn recount(&mut self) {
        self.facets.clear();
        if let View::Filter { facet, .. } = self.view {
            self.want_facet(facet);
        }
    }

    fn hear(&mut self) {
        while let Ok(t) = self.told.try_recv() {
            match t {
                Told::List(n, ids) if n == self.asked => {
                    if let Some(i) = self.on.and_then(|on| ids.iter().position(|id| *id == on)) {
                        self.at = i;
                    }
                    self.at = self.at.min(ids.len().saturating_sub(1));
                    self.ids = ids;
                    self.listed = true;
                }
                Told::List(..) => {}
                Told::Wrote(then) => then(self),
                Told::Home(rails) => self.home.hear(rails),
                Told::Facet(f, v) => {
                    self.facets.insert(f, v);
                }
                Told::Like(id, all) => self.alike(id, &all),
                Told::Server(news) => self.heard(news),
                Told::Folders(at, all) => self.sought(at, all),
                Told::Changed => {
                    self.rows.clear();
                    self.recount();
                    if let View::Game(page) = &self.view {
                        self.refresh(page.g.id);
                    }
                    self.relist();
                }
                Told::Net => {
                    self.recount();
                    self.listed = false;
                    self.relist();
                    if let View::Game(page) = &self.view {
                        self.refresh(page.g.id);
                    }
                    // What was played meanwhile goes up.
                    if crate::net::online() {
                        let _ = self.check.send(Check::Steam);
                    }
                }
                Told::Tagging(n) => self.tagging = n,
                Told::Getting(id, f) => {
                    self.getting.insert(id, f);
                }
                Told::Got(id, how) => {
                    self.getting.remove(&id);
                    self.refresh(id);
                    match how {
                        Ok(true) => {
                            let name = db::games(&self.db, &[id]).ok().and_then(|mut v| v.pop()).map(|g| g.title);
                            self.say(format!("{} is ready to play", name.unwrap_or_default()));
                            self.recount();
                            self.relist();
                        }
                        Ok(false) => self.say("Download stopped"),
                        Err(e) => {
                            self.say(e);
                            // It may have changed on the server.
                            let _ = self.check.send(Check::Files);
                        }
                    }
                }
                Told::Running(id) => self.changed(id),
                Told::Emulator(g, how) => self.emulate(*g, how),
                Told::Clash(g, times) => self.clash(*g, times),
                Told::Note(s) => self.say(s),
                Told::Choices(id, all) => self.offer(id, all),
                Told::Saves(id, all) => self.offer_saves(id, all),
                Told::Updated(n) => self.updated = Some(n),
                Told::Looked(id) => {
                    let shown = self.rows.contains_key(&id) || self.home.more.as_ref().is_some_and(|m| m.0 == id);
                    self.refresh(id);
                    if shown {
                        self.need(&[id]);
                    }
                    if let (Some(m), Some(g)) = (&mut self.home.more, self.rows.get(&id)) {
                        if m.0 == id {
                            m.1 = db::detail(&self.db, g).unwrap_or_default();
                        }
                    }
                    // One being looked at stays until its new counts come.
                    if matches!(self.view, View::Filter { facet, .. } if Facet::ALL[facet] == Facet::Rating) {
                        let _ = self.ask.send(Ask::Facet(Facet::Rating));
                    } else {
                        self.facets.remove(&Facet::Rating);
                    }
                }
            }
        }
    }

    /// Reads the games in `ids` that aren't held yet. A screenful takes well under a millisecond.
    fn need(&mut self, ids: &[u32]) {
        if self.rows.len() > 3000 {
            self.rows.clear();
        }
        let want: Vec<u32> = ids.iter().copied().filter(|id| !self.rows.contains_key(id)).collect();
        if !want.is_empty() {
            for g in self.games(&want) {
                self.rows.insert(g.id, g);
            }
        }
    }

    fn row(&mut self, i: usize) -> Option<Game> {
        let id = *self.ids.get(i)?;
        self.need(&[id]);
        self.rows.get(&id).cloned()
    }

    fn select(&mut self, i: usize) {
        self.at = i.min(self.ids.len().saturating_sub(1));
        self.on = self.ids.get(self.at).copied();
        self.follow = true;
    }

    fn say(&mut self, text: impl Into<String>) {
        self.note = Some((text.into(), Instant::now()));
    }

    fn first_letter(&mut self, i: usize) -> char {
        let key = self.row(i).map(|g| db::sort_key(&g.title)).unwrap_or_default();
        key.chars().next().filter(|c| c.is_alphabetic()).unwrap_or('0')
    }

    /// Where the letters from `c` on begin, or those after it, found by halving the A–Z list.
    fn letter_start(&mut self, c: char, after: bool) -> usize {
        let (mut lo, mut hi) = (0, self.ids.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            let m = self.first_letter(mid);
            if if after { m > c } else { m >= c } {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo
    }

    /// Letters only follow each other when the list is A–Z.
    fn by_letter(&self) -> bool {
        self.query.sort() == 3 && !matches!(self.query.shelf, Shelf::Home | Shelf::Recent | Shelf::Like(_)) && self.query.text.is_empty()
    }

    fn letter(&mut self, forward: bool) {
        if self.ids.is_empty() {
            return;
        }
        if !self.by_letter() {
            return self.select(if forward { self.at + self.screen } else { self.at.saturating_sub(self.screen) });
        }
        let here = self.first_letter(self.at);
        let mut to = self.letter_start(here, forward);
        if !forward && to >= self.at && to > 0 {
            let before = self.first_letter(to - 1);
            to = self.letter_start(before, false);
        }
        if to < self.ids.len() {
            self.select(to);
        }
    }

    fn favorite(&mut self, g: &Game) {
        let (id, fav) = (g.id, !g.fav);
        self.favs.insert(id, fav);
        if let Some(g) = self.rows.get_mut(&id) {
            g.fav = fav;
        }
        self.say(if fav { "Added to favorites" } else { "Removed from favorites" });
        let sql = move |db: &Connection| Ok(db.execute("UPDATE game SET fav=? WHERE id=?", rusqlite::params![fav, id])?);
        self.write(sql, move |app, _| {
            // It may have been pressed again since.
            if app.favs.get(&id) == Some(&fav) {
                app.favs.remove(&id);
            }
            if app.query.shelf == Shelf::Favorites {
                app.relist();
            }
        });
    }

    /// Changes the library without waiting for it. `then` follows, unless it failed, which is said.
    fn write<T: Send + 'static>(
        &mut self,
        what: impl FnOnce(&Connection) -> anyhow::Result<T> + Send + 'static,
        then: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let job: work::Write = Box::new(move |db| {
            let how = what(db);
            Box::new(move |app| match how {
                Ok(v) => then(app, v),
                Err(e) => app.say(e.to_string()),
            })
        });
        if let Some(w) = &self.write {
            let _ = w.send(job);
        }
    }

    fn games(&self, ids: &[u32]) -> Vec<Game> {
        let mut all = db::games(&self.db, ids).unwrap_or_default();
        all.iter_mut().for_each(|g| g.fav = self.favs.get(&g.id).copied().unwrap_or(g.fav));
        all
    }

    /// What's selected, to tell whether a press moved anything.
    fn place(&self) -> [usize; 4] {
        match &self.view {
            View::Grid => {
                let shelf = SHELVES.iter().position(|s| *s == self.query.shelf).unwrap_or(SHELVES.len());
                let (row, at) = if self.at_home() { self.home.place() } else { (0, self.at) };
                [0, shelf, row, at]
            }
            View::Game(p) => p.place(),
            View::Filter { facet, at, .. } => [2, 0, *facet, *at],
            View::Search(_) => [3, 0, 0, 0],
            View::Power(at) => [4, 0, 0, *at],
            View::Settings(s) => [4, 1, 0, s.at],
            View::Folders(_, at) => [5, 0, 0, *at],
            View::Server(step) => step.place(),
        }
    }

    fn act(&mut self, a: Act, ctx: &Context) {
        if self.act_board(a) {
            return;
        }
        let was = self.place();
        self.react(a, ctx);
        let sound = match a {
            Act::Ok | Act::Search | Act::Filter | Act::Power | Act::Favorite => Sound::Ok,
            Act::Back => Sound::Back,
            _ if self.place() == was => return,
            _ if self.input.run > 0 => Sound::Glide,
            _ => Sound::Move,
        };
        self.sounds.play(sound);
    }

    fn react(&mut self, a: Act, ctx: &Context) {
        match self.view {
            View::Search(_) => {}
            View::Folders(..) => self.act_folders(a),
            View::Server(_) => self.act_server(a),
            View::Settings(_) => self.act_settings(a),
            _ if a == Act::Search && !matches!(self.view, View::Power(_)) => self.search(),
            View::Power(at) => self.act_power(a, at, ctx),
            _ if a == Act::Power => self.view = View::Power(0),
            View::Grid => self.act_grid(a),
            View::Game(ref page) => {
                let page = page.clone();
                self.act_game(a, page);
            }
            View::Filter { facet, at, top, .. } => self.act_filter(a, facet, at, top),
        }
    }

    fn act_filter(&mut self, a: Act, mut facet: usize, mut at: usize, top: f32) {
        let f = Facet::ALL[facet];
        let len = self.facets.get(&f).map_or(0, Vec::len);
        let step = 1 + self.input.run as usize / 12;
        match a {
            Act::Up => at = at.saturating_sub(step),
            Act::Down => at = (at + step).min(len.saturating_sub(1)),
            Act::Left | Act::Right | Act::PrevShelf | Act::NextShelf => {
                let n = Facet::ALL.len();
                facet = (facet + if matches!(a, Act::Left | Act::PrevShelf) { n - 1 } else { 1 }) % n;
                at = if facet == 0 { self.query.sort() } else { 0 };
                self.want_facet(facet);
            }
            Act::Ok => {
                if let Some((v, _)) = self.facets.get(&f).and_then(|v| v.get(at)).cloned() {
                    return self.tagged((f, v));
                }
            }
            Act::Back | Act::Filter => return self.view = View::Grid,
            _ => {}
        }
        self.view = View::Filter { facet, at, top, follow: true };
    }

    /// Narrows to a tag, replacing any of its kind. From a game's page it starts afresh.
    fn tagged(&mut self, t: (Facet, String)) {
        self.trail.push((self.query.clone(), self.on));
        let mut q = if matches!(self.view, View::Game(..)) { Query::default() } else { self.query.clone() };
        q.tags.retain(|(f, _)| *f != t.0);
        q.tags.push(t);
        self.view = View::Grid;
        self.show(q);
    }

    /// Selects something in sight after scrolling by hand. True if that wasn't so already.
    fn near(&mut self) -> bool {
        if self.at_home() {
            return self.home.near();
        }
        if self.follow || self.ids.is_empty() {
            return false;
        }
        let (row, (h, long)) = (self.at / self.cols, self.sight);
        let to = touch::near(row, (self.ids.len() - 1) / self.cols, h, 12.0, self.top, long);
        self.select(to * self.cols + self.at % self.cols);
        to != row
    }

    fn act_grid(&mut self, a: Act) {
        let (cols, last) = (self.cols, self.ids.len().saturating_sub(1));
        let step = 1 + self.input.run as usize / 14;
        if matches!(a, Act::Up | Act::Down | Act::Left | Act::Right | Act::PrevLetter | Act::NextLetter | Act::Ok | Act::Favorite) && self.near() {
            return;
        }
        match a {
            Act::Up | Act::Down | Act::Left | Act::Right | Act::PrevLetter | Act::NextLetter | Act::Ok if self.at_home() => {
                self.act_home(a)
            }
            Act::Up => self.select(self.at - step.min(self.at / cols) * cols),
            Act::Down => self.select(self.at + step.min(last / cols - self.at / cols) * cols),
            Act::Left => self.select(self.at.saturating_sub(1)),
            Act::Right => self.select(self.at + 1),
            Act::PrevLetter | Act::NextLetter => self.letter(a == Act::NextLetter),
            Act::Ok => {
                if let Some(g) = self.row(self.at) {
                    self.open(g);
                }
            }
            Act::Favorite => {
                let g = if self.at_home() { self.home_game() } else { self.row(self.at) };
                if let Some(g) = g {
                    self.favorite(&g);
                }
            }
            Act::Filter => {
                self.view = View::Filter { facet: 0, at: self.query.sort(), top: 0.0, follow: true };
                self.want_facet(0);
            }
            Act::PrevShelf | Act::NextShelf => {
                let i = SHELVES.iter().position(|s| *s == self.query.shelf).unwrap_or(0);
                let shelf = SHELVES[(i + if a == Act::NextShelf { 1 } else { 3 }) % 4];
                self.trail.clear();
                self.show(Query { shelf, ..Default::default() });
            }
            Act::Back => {
                if let Some((q, on)) = self.trail.pop() {
                    self.show(q);
                    self.on = on;
                } else if !self.query.text.is_empty() || !self.query.tags.is_empty() {
                    let shelf = self.query.shelf;
                    self.show(Query { shelf, ..Default::default() });
                } else if !self.at_home() {
                    self.show(Query::default());
                } else if self.home.at > 0 {
                    self.home.at = 0;
                    self.act_home(Act::Up);
                } else {
                    self.view = View::Power(0);
                }
            }
            _ => {}
        }
    }

    fn browse(&mut self, ui: &mut Ui, ctx: &Context) {
        self.typed(ctx);
        touch::begin(ctx);
        let typing = self.view.board().is_some() || matches!(self.view, View::Server(_));
        #[cfg(feature = "script")]
        {
            self.input.fake.0 = self.script.held();
        }
        #[allow(unused_mut)]
        let mut acts = self.input.acts(ctx, typing);
        #[cfg(feature = "script")]
        acts.extend(self.script.step(ctx));
        if self.leaving.is_some() {
            acts.clear();
        }
        self.wait(&mut acts);
        if !acts.is_empty() || ctx.input(|i| i.pointer.any_down() || i.smooth_scroll_delta != Vec2::ZERO) {
            self.touched = Some(Instant::now());
        }
        if !acts.is_empty() {
            touch::stop(ctx);
        }
        for a in acts {
            self.act(a, ctx);
        }

        self.pace = self.input.pace(ctx);

        let full = ui.max_rect();
        let p = ui.painter().clone();
        p.rect_filled(full, 0.0, BG);
        // A game's page covers all of it.
        if !matches!(self.view, View::Game(_)) {
            if self.at_home() {
                self.home(ui, full);
            } else {
                self.grid(ui, full);
            }
            self.header(ui, full);
        }
        match self.view {
            View::Grid => {}
            View::Game(..) => self.game(ui, full),
            View::Filter { .. } => self.filter(ui, full),
            View::Search(_) => self.draw_board(ui, full),
            View::Power(at) => self.power(ui, full, at, ctx),
            View::Settings(_) => self.draw_settings(ui, full),
            View::Folders(..) => self.draw_folders(ui, full),
            View::Server(_) => self.draw_server(ui, full),
        }
        self.footer(&p, full);
        self.waiting(ui, full);
        #[cfg(feature = "script")]
        {
            let y = match &self.view {
                View::Game(p) => p.y,
                _ if self.at_home() => self.home.y,
                _ => self.top,
            };
            self.script.track.push([y, self.mark.as_ref().map_or(0.0, |m| m.r.min.y)]);
        }
    }

    fn header(&mut self, ui: &mut Ui, full: Rect) {
        let p = ui.painter().clone();
        let h = if self.at_home() { 78.0 } else { HEAD };
        p.rect_filled(Rect::from_min_size(full.min, vec2(full.width(), h)), 0.0, BG);
        let left = full.left() + GUTTER;
        let size = (full.width() / 48.0).round().clamp(16.0, 24.0);
        let gap = size + 4.0;
        let mut at = pos2(left, full.top() + 36.0 - size / 2.0);
        let (pad, browsing) = (self.input.pad, matches!(self.view, View::Grid));
        if full.width() >= 960.0 {
            let mark = Rect::from_min_size(pos2(left, full.top() + 22.0), Vec2::splat(36.0));
            image(&p, &self.icon, mark, 0.0);
            at.x += 56.0;
        }
        if browsing {
            at.x = button(&p, at.x, full.top() + 40.0, if pad { "LB" } else { "[" }, pad) + 16.0;
        }
        for (s, name) in [
            (Shelf::Home, "Home"),
            (Shelf::All, "Games"),
            (Shelf::Recent, "Continue"),
            (Shelf::Favorites, "Favorites"),
        ] {
            let on = self.query.shelf == s;
            let t = line(&p, at, name, bold(size), if on { TEXT } else { TEXT_3 }, 300.0);
            if on {
                let under = Rect::from_min_size(t.left_bottom() + vec2(0.0, 5.0), vec2(t.width(), 3.0));
                p.rect_filled(under, 2.0, ACCENT);
            }
            if ui.interact(t.expand(10.0), Id::new(name), Sense::click()).clicked() {
                self.trail.clear();
                self.view = View::Grid;
                self.show(Query { shelf: s, ..Default::default() });
            }
            at.x = t.right() + gap;
        }
        let mut nav_end = at.x - gap;
        if browsing {
            nav_end = button(&p, nav_end + 16.0, full.top() + 40.0, if pad { "RB" } else { "]" }, pad);
        }
        let end = pos2(full.right() - GUTTER, full.top() + 40.0);
        let status = p.text(end, Align2::RIGHT_CENTER, &self.status, bold(14.0), TEXT_2);
        if ui.interact(status.expand(12.0), Id::new("status"), Sense::click()).clicked() {
            self.view = View::Power(0);
        }
        let mut right = status.left() - 24.0;
        if !crate::net::online() {
            offline(&p, pos2(status.left() - 20.0, end.y));
            right -= 24.0;
        }
        let width = (right - nav_end - 24.0).clamp(110.0, 260.0);
        let find = Rect::from_min_size(pos2(right - width, full.top() + 22.0), vec2(width, 36.0));
        let typing = matches!(self.view, View::Search(_));
        p.rect(find, 8.0, SURFACE, Stroke::new(1.0, if typing { ACCENT } else { BORDER }), StrokeKind::Inside);
        let (text, color) = if self.query.text.is_empty() && !typing {
            ("Search".to_string(), TEXT_3)
        } else {
            (format!("{}{}", self.query.text, if typing { "|" } else { "" }), TEXT)
        };
        line(&p, find.min + vec2(14.0, 9.0), &text, plain(14.0), color, width - 60.0);
        if browsing {
            button(&p, find.right() - 30.0, find.center().y, if pad { "X" } else { "/" }, pad);
        }
        if ui.interact(find, Id::new("find"), Sense::click()).clicked() {
            self.sounds.play(Sound::Ok);
            self.search();
        }

        let count = match self.ids.len() {
            _ if !self.listed || self.at_home() => String::new(),
            1 => "1 game".into(),
            n => format!("{} games", commas(n)),
        };
        let mut x = line(&p, pos2(left, full.top() + 78.0), &count, plain(14.0), TEXT_2, 300.0).right() + 14.0;
        if let Shelf::Like(id) = self.query.shelf {
            self.need(&[id]);
            if let Some(g) = self.rows.get(&id) {
                x = line(&p, pos2(x, full.top() + 78.0), &format!("Like {}", g.title), plain(14.0), TEXT_2, 400.0).right() + 14.0;
            }
        }
        for (f, v) in self.query.tags.clone() {
            let name = if f == Facet::System { tag::platform(&v).to_string() } else { v };
            let g = p.layout_no_wrap(name, plain(13.0), ACCENT);
            let r = Rect::from_min_size(pos2(x, full.top() + 73.0), g.size() + vec2(22.0, 10.0));
            p.rect_filled(r, 12.0, ACCENT.gamma_multiply(0.14));
            p.galley(r.min + vec2(11.0, 5.0), g, ACCENT);
            if ui.interact(r, Id::new(("tag", f.label())), Sense::click()).clicked() {
                let mut q = self.query.clone();
                q.tags.retain(|t| t.0 != f);
                self.show(q);
            }
            x = r.right() + 8.0;
        }
        let busy = match self.getting.len() {
            0 if self.tagging == 0 => self.running.as_ref().map(|r| format!("{} is running", r.title)),
            0 => Some(format!("Tagging {} new games", commas(self.tagging as usize))),
            n => {
                let done = self.getting.values().fold(0.0f32, |a, b| a.max(*b)) * 100.0;
                let more = if n > 1 { format!(", {} waiting", n - 1) } else { String::new() };
                Some(format!("Downloading {done:.0}%{more}"))
            }
        };
        if let Some(s) = busy {
            let g = p.layout_no_wrap(s, plain(13.0), TEXT_2);
            let r = Align2::RIGHT_CENTER.anchor_size(pos2(full.right() - GUTTER, full.top() + 91.0), g.size() + vec2(22.0, 10.0));
            p.rect_filled(r, 12.0, Color32::from_black_alpha(170));
            p.galley(r.min + vec2(11.0, 5.0), g, TEXT_2);
        }
    }

    fn empty(&self, p: &Painter, area: Rect) {
        let at: Vec<_> = tag::roots(&self.data).iter().map(|r| r.display().to_string()).collect();
        let (a, b) = match self.query.shelf {
            _ if !self.query.text.is_empty() || !self.query.tags.is_empty() => {
                ("Nothing matches", "Try fewer letters or another tag.".to_string())
            }
            Shelf::Recent => ("Nothing played yet", "Games you play wait here, where you left them.".into()),
            Shelf::Favorites => ("No favorites yet", format!("Press {} on a game to keep it here.", if self.input.pad { "Menu" } else { "F" })),
            _ if !crate::net::online() => ("Nothing on this device yet", "Games you download play without internet.".into()),
            Shelf::Home | Shelf::All | Shelf::Like(_) => {
                let how = match at[..] {
                    [] => "Add a folder or your server in the Power menu, or sign in to Steam.".into(),
                    _ => format!("Put games in {}, or add folders or your server in the Power menu.", at.join(" or ")),
                };
                ("No games yet", how)
            }
        };
        p.text(area.center(), Align2::CENTER_BOTTOM, a, bold(20.0), TEXT);
        p.text(area.center() + vec2(0.0, 10.0), Align2::CENTER_TOP, b, plain(14.0), TEXT_2);
    }

    /// Draws the highlight on its way to `to`, where what's selected will be once the list has stopped. It keeps the
    /// list's pace, so at the edge of the screen it stays still while games pass under it.
    fn point(&mut self, p: &Painter, list: (&'static str, u64), to: Rect, radius: f32, follow: bool) {
        let mut r = self.mark.as_ref().filter(|m| follow && m.list == list).map_or(to, |m| m.r);
        for (from, to) in [(&mut r.min.x, to.min.x), (&mut r.min.y, to.min.y), (&mut r.max.x, to.max.x), (&mut r.max.y, to.max.y)] {
            home::glide(from, to, self.pace, p.ctx());
        }
        self.mark = Some(Mark { list, r });
        ring(p, r, radius);
    }

    fn grid(&mut self, ui: &mut Ui, full: Rect) {
        let typing = matches!(self.view, View::Search(_));
        let area = Rect::from_min_max(full.min + vec2(0.0, HEAD), pos2(full.right(), full.bottom() - FOOT));
        // The keyboard floats over the results. The selected one stays clear of it.
        let clear = if typing { area.with_max_y(keyboard::area(full).top() - 8.0) } else { area };
        let p = ui.painter().with_clip_rect(area);
        if self.ids.is_empty() {
            if self.listed {
                self.empty(&p, clear);
            }
            return;
        }
        let width = area.width() - GUTTER * 2.0;
        self.cols = ((width + GAP) / (176.0 + GAP)).floor().max(2.0) as usize;
        let w = (width - GAP * (self.cols - 1) as f32) / self.cols as f32;
        let h = w + 64.0;
        let rows = self.ids.len().div_ceil(self.cols);
        self.sight = (h, clear.height());
        let max = (rows as f32 * h - clear.height() + 12.0).max(0.0);

        let drag = ui.interact(area, Id::new("grid"), Sense::click_and_drag());
        let wheel = if drag.hovered() { ui.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
        let open = typing || matches!(self.view, View::Grid);
        let pan = touch::pan(ui.ctx(), &drag, |at| (open && clear.contains(at)).then_some(touch::NONE));
        if wheel + pan.by(None) != 0.0 {
            self.follow = false;
            pan.push(ui.ctx(), None, &mut self.top, wheel, max);
            if typing {
                self.view = View::Grid;
            }
        }
        let mut to = self.top;
        if self.follow {
            let y = (self.at / self.cols) as f32 * h;
            let low = (y + h - clear.height() + 12.0).min(y);
            to = self.top.clamp(low, y).clamp(0.0, max);
            // Glide to a near row; a far jump lands at once.
            if (to - self.top).abs() > area.height() * 3.0 {
                self.top = to;
            }
            home::glide(&mut self.top, to, self.pace, ui.ctx());
        }
        self.top = self.top.clamp(0.0, max);
        let to = if self.follow { to } else { self.top };
        let down = home::whole(self.top, ui);

        let first = (self.top / h) as usize;
        let last = ((self.top + area.height()) / h) as usize + 1;
        let range = (first * self.cols).min(self.ids.len())..(last * self.cols).min(self.ids.len());
        let ahead = range.end..(range.end + self.cols * 2).min(self.ids.len());
        let near = self.ids[range.start..ahead.end].to_vec();
        self.need(&near);
        self.screen = self.cols * ((clear.height() / h) as usize).max(1);
        // What's visible is asked for last, so it loads soonest.
        for i in ahead {
            if let Some(a) = self.rows.get(&self.ids[i]).and_then(|g| g.card.as_deref()) {
                self.art.get(a, Size::Card);
            }
        }
        for i in range.rev() {
            let Some(g) = self.rows.get(&self.ids[i]).cloned() else { continue };
            let (c, r) = (i % self.cols, i / self.cols);
            let min = pos2(area.left() + GUTTER + c as f32 * (w + GAP), area.top() + 12.0 + (r as f32 * h - down));
            self.tile(&p, &g, min, w, true);
        }
        if matches!(self.view, View::Grid) {
            let (c, r) = (self.at % self.cols, self.at / self.cols);
            let min = pos2(area.left() + GUTTER + c as f32 * (w + GAP), area.top() + 12.0 + (r as f32 * h - home::whole(to, ui)));
            self.point(&p, ("grid", self.asked), Rect::from_min_size(min, Vec2::splat(w)), 8.0, self.follow);
        }
        if let (true, Some(at)) = (drag.clicked() && !touch::caught(ui.ctx()), drag.interact_pointer_pos()) {
            if typing {
                self.view = View::Grid;
            }
            let c = ((at.x - area.left() - GUTTER) / (w + GAP)).floor();
            let i = ((at.y - area.top() - 12.0 + self.top) / h) as usize * self.cols + c.max(0.0) as usize;
            if c >= 0.0 && (c as usize) < self.cols && i < self.ids.len() {
                self.select(i);
                self.act_grid(Act::Ok);
            }
        }
        if max > 0.0 && !typing {
            let track = area.height() - 16.0;
            let size = (track * area.height() / (rows as f32 * h)).max(36.0);
            let y = area.top() + 8.0 + (track - size) * (self.top / max);
            p.rect_filled(Rect::from_min_size(pos2(area.right() - 9.0, y), vec2(4.0, size)), 2.0, SURFACE_3);
        }
    }

    fn tile(&mut self, p: &Painter, g: &Game, min: Pos2, w: f32, named: bool) {
        let cover = Rect::from_min_size(min, vec2(w, w));
        p.rect(cover, 8.0, SURFACE_2, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        match g.card.as_deref().and_then(|a| self.art.get(a, Size::Card)) {
            Some(t) => image(p, &t, fit(cover.shrink(1.0), t.size_vec2()), 7.0),
            None => {
                let y = if named && g.score.is_some() { 40.0 } else { 14.0 };
                wrapped(p, cover.min + vec2(14.0, y), &g.title, bold(15.0), TEXT_3, w - 28.0, 4);
            }
        }
        if g.fav {
            let at = cover.right_top() + vec2(-14.0, 14.0);
            p.circle_filled(at, 9.0, BG);
            p.circle_filled(at, 4.5, STAR);
        }
        if let Some(s) = g.score.filter(|_| named) {
            chip(p, cover.min + vec2(8.0, 8.0), s, 12.0);
        }
        if self.is_running(g.id) {
            let t = p.layout_no_wrap("Running".into(), bold(12.0), BG);
            let size = t.size() + vec2(16.0, 8.0);
            let r = Rect::from_min_size(cover.left_bottom() + vec2(8.0, -8.0 - size.y), size);
            p.rect_filled(r, 6.0, ACCENT);
            p.galley(r.min + vec2(8.0, 4.0), t, BG);
        } else if let Some(f) = self.getting.get(&g.id) {
            let bar = Rect::from_min_size(cover.left_bottom() + vec2(10.0, -14.0), vec2(w - 20.0, 5.0));
            p.rect_filled(bar, 2.5, BG);
            p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * f, 5.0)), 2.5, ACCENT);
        } else {
            if g.cloud.is_some() {
                cloud(p, cover.right_bottom() - vec2(if g.local { 44.0 } else { 18.0 }, 18.0));
            }
            if g.local {
                let c = cover.right_bottom() - vec2(18.0, 18.0);
                p.circle_filled(c, 11.0, BG);
                let pen = Stroke::new(1.8, TEXT);
                p.line_segment([c - vec2(0.0, 5.0), c + vec2(0.0, 3.0)], pen);
                p.line(vec![c + vec2(-3.5, -0.5), c + vec2(0.0, 3.0), c + vec2(3.5, -0.5)], pen);
                p.line_segment([c + vec2(-4.5, 6.0), c + vec2(4.5, 6.0)], pen);
            }
        }
        if !named {
            return;
        }
        line(p, cover.left_bottom() + vec2(0.0, 10.0), &g.title, bold(14.0), TEXT, w);
        let sub = match g.year {
            Some(y) => format!("{} · {y}", system(&g.system)),
            None => system(&g.system).to_string(),
        };
        line(p, cover.left_bottom() + vec2(0.0, 30.0), &sub, plain(12.0), TEXT_3, w);
    }

    fn filter(&mut self, ui: &mut Ui, full: Rect) {
        let View::Filter { mut facet, mut at, mut top, mut follow } = self.view else { return };
        let p = ui.painter().clone();
        let shade = ui.interact(full, Id::new("shade"), Sense::click_and_drag());
        p.rect_filled(full, 0.0, Color32::from_black_alpha(150));
        let panel = Rect::from_min_max(pos2(full.right() - 560.0, full.top()), full.max);
        p.rect_filled(panel, 0.0, SURFACE);
        let mut pick = None;
        for (i, f) in Facet::ALL.into_iter().enumerate() {
            let r = Rect::from_min_size(panel.min + vec2(14.0, 24.0 + i as f32 * 48.0), vec2(150.0, 42.0));
            if i == facet {
                p.rect_filled(r, 8.0, SURFACE_3);
            }
            line(&p, r.min + vec2(14.0, 11.0), f.label(), bold(15.0), if i == facet { TEXT } else { TEXT_2 }, 130.0);
            if ui.interact(r, Id::new(("facet", i)), Sense::click()).clicked() {
                (facet, at, top, follow) = (i, if i == 0 { self.query.sort() } else { 0 }, 0.0, true);
                self.want_facet(i);
            }
        }
        const H: f32 = 44.0;
        let list = Rect::from_min_max(panel.min + vec2(180.0, 16.0), panel.max - vec2(14.0, FOOT));
        let q = p.with_clip_rect(list);
        let f = Facet::ALL[facet];
        let end = (self.facets.get(&f).map_or(0, Vec::len) as f32 * H + 12.0 - list.height()).max(0.0);
        let pan = touch::pan(ui.ctx(), &shade, |at| list.contains(at).then_some(touch::NONE));
        let wheel = if ui.rect_contains_pointer(list) { ui.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
        if wheel + pan.by(None) != 0.0 {
            follow = false;
            pan.push(ui.ctx(), None, &mut top, wheel, end);
            let last = self.facets.get(&f).map_or(0, |v| v.len().saturating_sub(1));
            at = touch::near(at, last, H, 4.0, top - 8.0, list.height());
        }
        let y = at as f32 * H;
        let to = if !follow { top } else { top.clamp((y + H * 2.0 - list.height()).max(0.0), (y - H).max(0.0).max(y + H * 2.0 - list.height())) };
        top += (to - top) * 0.4;
        if (to - top).abs() > 0.5 {
            ui.ctx().request_repaint();
        }
        if let Some(values) = self.facets.get(&f) {
            let from = (top / H) as usize;
            for (i, (v, n)) in values.iter().enumerate().skip(from).take((list.height() / H) as usize + 2) {
                let min = list.min + vec2(4.0, 8.0 + i as f32 * H - top);
                let r = Rect::from_min_size(min, vec2(list.width() - 8.0, H - 4.0));
                if i == at {
                    q.rect(r, 8.0, ACCENT.gamma_multiply(0.14), Stroke::new(2.0, ACCENT), StrokeKind::Inside);
                }
                let name = if f == Facet::System { tag::platform(v) } else { v };
                line(&q, r.min + vec2(14.0, 11.0), name, plain(15.0), TEXT, r.width() - 110.0);
                let n = match f {
                    Facet::Sort if self.query.sort() == i => "Now".into(),
                    Facet::Sort => String::new(),
                    _ => commas(*n as usize),
                };
                q.text(r.right_center() - vec2(14.0, 0.0), Align2::RIGHT_CENTER, n, plain(13.0), TEXT_3);
                if ui.interact(r.intersect(list), Id::new(("value", i)), Sense::click()).clicked() && !touch::caught(ui.ctx()) {
                    pick = Some((f, v.clone()));
                }
            }
            if values.is_empty() {
                q.text(list.center(), Align2::CENTER_CENTER, "Nothing here yet", plain(14.0), TEXT_3);
            }
        }
        self.view = View::Filter { facet, at, top, follow };
        if let Some(t) = pick {
            self.tagged(t);
        } else if shade.clicked() && shade.interact_pointer_pos().is_some_and(|c| !panel.contains(c)) {
            self.view = View::Grid;
        }
    }

    fn footer(&self, p: &Painter, full: Rect) {
        if let Some(b) = self.view.board() {
            return self.foot(p, full, b.hints(self.input.pad));
        }
        let back = match () {
            _ if !self.at_home() => "Back",
            _ if self.home.at > 0 => "Top",
            _ => "Menu",
        };
        let jump = if self.by_letter() { "Letter" } else { "Skip" };
        let all: &[[&str; 3]] = match self.view {
            View::Grid if self.at_home() => &[
                ["A", "Enter", "Open"],
                ["B", "Esc", back],
                ["Y", "Tab", "Sort and filter"],
                ["Menu", "F", "Favorite"],
            ],
            View::Grid => &[
                ["A", "Enter", "Open"],
                ["B", "Esc", back],
                ["Y", "Tab", "Sort and filter"],
                ["LT RT", "PgUp PgDn", jump],
                ["Menu", "F", "Favorite"],
                ["View", "P", "Menu"],
            ],
            View::Power(_) => &[["A", "Enter", "Select"], ["B", "Esc", "Close"]],
            View::Settings(_) | View::Folders(..) => &[["A", "Enter", "Select"], ["B", "Esc", "Back"]],
            View::Server(ref step) => step.hints(),
            View::Game(ref page) if page.over != Over::No => match page.over {
                Over::Shot(_) => &[["LS", "← →", "Picture"], ["B", "Esc", "Close"]],
                Over::Advanced(_) => &[["A", "Enter", "Select"], ["B", "Esc", "Back"]],
                Over::More(_) | Over::Swap(_) | Over::With(..) | Over::Saves(..) | Over::Keep(..) | Over::Versions(_) => &[["A", "Enter", "Select"], ["B", "Esc", "Close"]],
                Over::Read(Some(_), _) => &[["LS", "↑ ↓", "Scroll"], ["LS", "← →", "Next review"], ["B", "Esc", "Close"]],
                _ => &[["LS", "↑ ↓", "Scroll"], ["B", "Esc", "Close"]],
            },
            View::Game(..) => &[["A", "Enter", "Select"], ["B", "Esc", "Back"], ["Menu", "F", "Favorite"]],
            View::Filter { .. } => &[["A", "Enter", "Show"], ["B", "Esc", "Close"], ["LB RB", "← →", "Tag"]],
            View::Search(_) => &[],
        };
        self.foot(p, full, all);
        if matches!(self.view, View::Settings(_)) {
            let at = pos2(full.right() - GUTTER, full.bottom() - FOOT / 2.0);
            p.text(at, Align2::RIGHT_CENTER, crate::update::version(), plain(13.0), TEXT_3);
        }
    }

    fn foot(&self, p: &Painter, full: Rect, all: &[[&str; 3]]) {
        let note = self.note.as_ref().filter(|n| n.1.elapsed() < Duration::from_secs(4)).map(|n| n.0.as_str());
        foot(p, full, all, self.input.pad, note);
    }
}

/// What a game can be browsed by.
fn tags(g: &Game) -> Vec<(Facet, String)> {
    [
        (Facet::System, Some(tag::platform_id(&g.system).to_string())),
        (Facet::Genre, g.genre.clone()),
        (Facet::Decade, g.year.filter(|y| *y > 0).map(|y| format!("{}s", y / 10 * 10))),
        (Facet::Series, g.series.clone().filter(|s| g.developer.as_ref() != Some(s))),
        (Facet::Developer, g.developer.clone()),
        (Facet::Publisher, g.publisher.clone().filter(|p| g.developer.as_ref() != Some(p))),
    ]
    .into_iter()
    .filter_map(|(f, v)| Some((f, v?)))
    .collect()
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        #[cfg(feature = "script")]
        self.script.work.extend(frame.info().cpu_usage);
        self.hear();
        self.art.tick();
        self.rest(ctx);
        self.ease(frame.info().cpu_usage);
        crate::full::margin(ctx);
        self.tend(ctx, frame);
        CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| self.browse(ui, ctx));
        if ctx.input(|i| i.key_pressed(Key::F11)) {
            crate::full::toggle(ctx, frame);
        }
    }

    #[cfg(feature = "script")]
    fn raw_input_hook(&mut self, _: &Context, raw: &mut RawInput) {
        raw.events.extend(self.script.pressed());
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        crate::running::holds(false);
        crate::running::hide();
        self.write = None;
        self.writer.take().map(std::thread::JoinHandle::join);
        if self.leaving.is_none() {
            crate::update::settle(&self.data);
        }
    }
}
