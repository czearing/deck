//! A game's own page and the power menu.
use super::*;
use crate::device::{self, Power};
use crate::emu::{self, Choice, Does};
use crate::saves;
use crate::versions::{self, Version};
use crate::{look, tag};
use std::rc::Rc;

#[derive(Clone, PartialEq)]
pub enum Over {
    No,
    Shot(usize),
    /// The whole description, or one of the reviews, scrolled this far.
    Read(Option<usize>, f32),
    /// What's seldom done with a game.
    More(usize),
    /// Another game is running: quit it for this one, or go back to it.
    Swap(usize),
    /// What could play it, and where to get more.
    With(usize, Vec<Choice>),
    /// Where its saves are, and where else they could be.
    Saves(usize, Vec<(String, saves::Pick)>),
    /// Its other versions, to change to one.
    Versions(usize),
    /// It was saved in two places: this one's, or the server's.
    Keep(usize, [String; 2]),
}

#[derive(Clone)]
pub struct Page {
    pub g: Game,
    more: Detail,
    versions: Rc<Vec<Version>>,
    /// Games like it, which come a moment later.
    like: Rc<Vec<Game>>,
    /// The games gone through to get here.
    from: Vec<u32>,
    /// Row and place in it.
    at: (usize, usize),
    pub over: Over,
    running: bool,
    awake: bool,
    /// There's a server to sync its saves with.
    server: bool,
    /// Quitting was asked for once.
    sure: bool,
    /// How far down the page is, and how far along its reviews, pictures and games like it are.
    pub y: f32,
    /// How far down the text being read is drawn, on its way to where it was moved.
    read: f32,
    /// How far down it goes, from when it was last drawn.
    end: f32,
    x: [f32; 3],
    follow: bool,
}

#[derive(Clone, PartialEq)]
enum Spot {
    Main,
    /// Downloads a game that otherwise plays on the server.
    Get,
    Fav,
    /// Languages, revisions, hacks and so on.
    Versions,
    More,
    /// Closes the game, which is running.
    Quit,
    Remove,
    /// Takes it out of Continue; its save stays.
    Forget,
    /// Keeps it out of every list, or puts it back.
    Hide,
    /// Picks what plays its system.
    With,
    /// Picks where its saves are.
    Saves,
    /// Whether it stands still while Deck is in front.
    Awake,
    Text,
    Review(usize),
    Shot(usize),
    /// A game like it.
    Like(usize),
    Tag(Facet, String),
}

impl Page {
    /// What's selected here, or in what's open over it.
    pub fn place(&self) -> [usize; 4] {
        let (over, at) = match &self.over {
            Over::No => return [1, 0, self.at.0, self.at.1],
            Over::Shot(at) => (1, *at),
            Over::Read(_, y) => (2, *y as usize),
            Over::More(at) => (3, *at),
            Over::Swap(at) => (4, *at),
            Over::With(at, _) => (5, *at),
            Over::Versions(at) => (6, *at),
            Over::Keep(at, _) => (7, *at),
            Over::Saves(at, _) => (8, *at),
        };
        [1, over, 0, at]
    }

    /// Keeps the focus on something that's still there.
    fn clamp(&mut self) {
        let rows = self.spots();
        let row = self.at.0.min(rows.len() - 1);
        self.at = (row, self.at.1.min(rows[row].len() - 1));
    }

    fn spots(&self) -> Vec<Vec<Spot>> {
        let mut top = vec![Spot::Main];
        if stream::streams(&self.g) {
            top.push(Spot::Get);
        }
        top.push(Spot::Fav);
        if !self.versions.is_empty() {
            top.push(Spot::Versions);
        }
        if !self.extras().is_empty() {
            top.push(Spot::More);
        }
        let text = self.more.summary.iter().map(|_| Spot::Text).collect();
        let reviews = (0..self.more.reviews.len()).map(Spot::Review).collect();
        let shots = (0..self.more.shots.len()).map(Spot::Shot).collect();
        let tags = tags(&self.g).into_iter().map(|(f, v)| Spot::Tag(f, v)).collect();
        let like = (0..self.like.len()).map(Spot::Like).collect();
        [top, text, like, reviews, shots, tags].into_iter().filter(|r: &Vec<Spot>| !r.is_empty()).collect()
    }

    fn extras(&self) -> Vec<Spot> {
        let gone = self.g.steam().is_some() || self.more.origin.is_some();
        [
            (self.running, Spot::Quit),
            (self.g.local && !self.running && self.g.steam().is_none() && self.g.system != crate::pc::ID, Spot::With),
            (self.g.local && !self.running && self.g.steam().is_none() && self.server, Spot::Saves),
            (self.g.local, Spot::Awake),
            (self.g.played > 0 && !self.running, Spot::Forget),
            (!self.running, Spot::Hide),
            (self.g.local && !self.running && gone, Spot::Remove),
        ]
        .into_iter()
        .filter_map(|(has, s)| has.then_some(s))
        .collect()
    }

    fn spot(&self) -> Option<Spot> {
        self.spots().get(self.at.0)?.get(self.at.1).cloned()
    }
}

fn size(bytes: i64) -> String {
    let mb = bytes as f64 / 1048576.0;
    match mb {
        _ if mb >= 1024.0 => format!("{:.1} GB", mb / 1024.0),
        _ if mb >= 10.0 => format!("{mb:.0} MB"),
        _ if mb >= 1.0 => format!("{mb:.1} MB"),
        _ => format!("{} KB", (bytes / 1024).max(1)),
    }
}

/// The part of a picture that fills `r` without stretching.
pub(super) fn crop(size: Vec2, r: Rect) -> Rect {
    let k = (r.width() / size.x).max(r.height() / size.y);
    Rect::from_center_size(pos2(0.5, 0.5), vec2(r.width() / (size.x * k), r.height() / (size.y * k)))
}

const UPDATE: &str = "Restart Deck to update";

const RESUME: &str = "Resume game";
const QUIT: &str = "Quit game";

const SERVER: &str = "Your server";

const SOUND: &str = "Turn sounds on";
const QUIET: &str = "Turn sounds off";

fn power_menu(updated: bool, running: bool, sounds: bool) -> Vec<&'static str> {
    let mut v = if running { vec![RESUME, QUIT] } else { vec![] };
    if updated {
        v.push(UPDATE);
    }
    v.extend(["Sleep", "Restart", "Shut down", "Desktop", "Game folders", SERVER, "Look for new games", if sounds { QUIET } else { SOUND }, "Close Deck"]);
    if device::CAN_BOOT {
        v.push("Start with this device");
    }
    v
}

impl App {
    /// Reads a game again after it changed.
    pub(super) fn refresh(&mut self, id: u32) {
        self.rows.remove(&id);
        let running = self.is_running(id);
        let game = matches!(&self.view, View::Game(p) if p.g.id == id).then(|| self.games(&[id]).pop()).flatten();
        let View::Game(page) = &mut self.view else { return };
        if page.g.id != id {
            return;
        }
        if let Some(g) = game {
            let on = page.spot();
            page.more = db::detail(&self.db, &g).unwrap_or_default();
            page.versions = versions::of(&self.db, id).unwrap_or_default().into();
            if let Over::Versions(at) = page.over {
                page.over = if page.versions.is_empty() { Over::No } else { Over::Versions(at.min(page.versions.len() - 1)) };
            }
            if std::mem::replace(&mut page.running, running) != running && matches!(page.over, Over::More(_) | Over::Swap(_)) {
                page.over = Over::No;
            }
            page.sure = false;
            page.g = g;
            // What was just found can push rows down; the selection goes with its own.
            let rows = page.spots();
            let place = |r: usize, on: &Spot| Some((r, rows[r].iter().position(|s| s == on)?));
            if let Some(at) = on.as_ref().and_then(|on| (0..rows.len()).find_map(|r| place(r, on))) {
                page.at = at;
            } else if on == Some(Spot::Get) {
                page.at = (0, 0);
            }
            page.clamp();
        }
    }

    /// Games like the one that's open.
    pub(super) fn alike(&mut self, id: u32, all: &[u32]) {
        if !matches!(&self.view, View::Game(p) if p.g.id == id) {
            return;
        }
        let games = self.games(all);
        let View::Game(page) = &mut self.view else { return };
        let on = page.spot();
        page.like = games.into();
        // They push down the rows after them; the selection goes with its own.
        let rows = page.spots();
        let place = |r: usize, on: &Spot| Some((r, rows[r].iter().position(|s| s == on)?));
        if let Some(at) = on.and_then(|on| (0..rows.len()).find_map(|r| place(r, &on))) {
            page.at = at;
        }
        page.clamp();
    }

    /// Goes back to the game this one was opened from, or else to the list.
    fn back_from(&mut self, mut from: Vec<u32>) {
        let was = from.pop().and_then(|id| self.games(&[id]).pop());
        self.view = View::Grid;
        if let Some(g) = was {
            self.open_from(g, from);
        }
    }

    pub(super) fn open(&mut self, g: Game) {
        self.on = Some(g.id);
        self.open_from(g, Vec::new());
    }

    fn open_from(&mut self, g: Game, from: Vec<u32>) {
        let _ = self.ask.send(Ask::Like(g.id));
        let more = db::detail(&self.db, &g).unwrap_or_default();
        if look::due(more.looked) {
            let _ = self.find.send(g.id);
        }
        let awake = crate::running::awake(&self.data, g.steam().unwrap_or(&g.path));
        let versions = versions::of(&self.db, g.id).unwrap_or_default().into();
        self.view = View::Game(Box::new(Page { running: self.is_running(g.id), awake, server: crate::server::get(&self.data).is_some(), g, more, versions, like: Rc::default(), from, at: (0, 0), over: Over::No, sure: false, y: 0.0, read: 0.0, end: f32::INFINITY, x: [0.0; 3], follow: true }));
    }

    /// Plays a game that's here or on the server, and downloads any other.
    fn main(&mut self, g: Game) {
        if self.closing() {
            return;
        }
        if self.is_running(g.id) {
            return self.back_to();
        }
        let plays = g.local || stream::streams(&g);
        if plays && self.running.is_some() {
            if let View::Game(page) = &mut self.view {
                page.over = Over::Swap(0);
            }
        } else if plays {
            self.start(&g);
        } else if let Some(app) = g.steam() {
            match device::open(&format!("steam://install/{app}")) {
                Ok(()) => self.say("Steam is opening to install it"),
                Err(_) => self.say("Steam couldn't be opened"),
            }
        } else {
            self.fetch(&g);
        }
    }

    /// Downloads a game, or stops that.
    fn fetch(&mut self, g: &Game) {
        if self.getting.contains_key(&g.id) {
            self.stop.lock().unwrap().insert(g.id);
        } else {
            self.stop.lock().unwrap().remove(&g.id);
            self.getting.insert(g.id, 0.0);
            let _ = self.get.send(g.id);
        }
    }

    /// Shows what could play a game, if it's still the one open.
    pub(super) fn offer(&mut self, id: u32, all: Vec<Choice>) {
        if let View::Game(page) = &mut self.view {
            if page.g.id == id && page.over == Over::No && !all.is_empty() {
                page.over = Over::With(0, all);
            }
        }
    }

    pub(super) fn offer_saves(&mut self, id: u32, all: Vec<(String, saves::Pick)>) {
        if let View::Game(page) = &mut self.view {
            if page.g.id == id && page.over == Over::No && !all.is_empty() {
                page.over = Over::Saves(0, all);
            }
        }
    }

    /// Plays this game and the rest of its system with what was picked, or opens where to get it.
    fn take(&mut self, does: Does, g: Game) {
        match does {
            Does::Play(key) => {
                let system = g.system.clone();
                self.write(move |db| emu::choose(db, &system, &key), |app, ()| app.main(g));
            }
            Does::Get(site) if device::open(&site).is_err() => self.say("Your browser couldn't be opened"),
            Does::Get(_) => {}
        }
    }

    fn take_off(&mut self, g: &Game) {
        if let Some(app) = g.steam() {
            if device::open(&format!("steam://uninstall/{app}")).is_err() {
                self.say("Steam couldn't be opened");
            }
            return;
        }
        let id = g.id;
        self.write(move |db| tag::remove(db, id), move |app, ()| {
            app.say("Removed. Your save is kept.");
            app.refresh(id);
            app.facets.remove(&Facet::Place);
            app.relist();
        });
    }

    pub(super) fn act_game(&mut self, a: Act, mut page: Box<Page>) {
        let (shots, reviews) = (page.more.shots.len(), page.more.reviews.len());
        page.follow = true;
        if let Over::More(at) = page.over {
            let all = page.extras();
            match a {
                Act::Up => page.over = Over::More(at.saturating_sub(1)),
                Act::Down => page.over = Over::More((at + 1).min(all.len().saturating_sub(1))),
                Act::Ok => return self.press(all[at].clone(), page),
                Act::Back => page.over = Over::No,
                _ => {}
            }
            if a != Act::Ok {
                page.sure = false;
            }
            self.view = View::Game(page);
            return;
        }
        if let Over::Swap(at) = page.over {
            page.over = match a {
                Act::Up => Over::Swap(0),
                Act::Down => Over::Swap(1),
                Act::Ok | Act::Back => Over::No,
                _ => Over::Swap(at),
            };
            let g = page.g.clone();
            self.view = View::Game(page);
            if a == Act::Ok {
                self.swap(at, g);
            }
            return;
        }
        if let Over::Versions(at) = &mut page.over {
            match a {
                Act::Up => *at = at.saturating_sub(1),
                Act::Down => *at = (*at + 1).min(page.versions.len() - 1),
                Act::Ok => {
                    let id = page.versions[*at].id;
                    return self.change(page, id);
                }
                Act::Back => page.over = Over::No,
                _ => {}
            }
            self.view = View::Game(page);
            return;
        }
        if let Over::Keep(at, _) = &mut page.over {
            match a {
                Act::Up => *at = 0,
                Act::Down => *at = 1,
                Act::Back => page.over = Over::No,
                Act::Ok => {
                    let (at, g) = (*at, page.g.clone());
                    page.over = Over::No;
                    self.view = View::Game(page);
                    return self.keep(at, g);
                }
                _ => {}
            }
            self.view = View::Game(page);
            return;
        }
        if let Over::With(at, all) = &mut page.over {
            match a {
                Act::Up => *at = at.saturating_sub(1),
                Act::Down => *at = (*at + 1).min(all.len() - 1),
                Act::Ok => {
                    let does = all[*at].does.clone();
                    page.over = Over::No;
                    let g = page.g.clone();
                    self.view = View::Game(page);
                    return self.take(does, g);
                }
                Act::Back => page.over = Over::No,
                _ => {}
            }
            self.view = View::Game(page);
            return;
        }
        if let Over::Saves(at, all) = &mut page.over {
            match a {
                Act::Up => *at = at.saturating_sub(1),
                Act::Down => *at = (*at + 1).min(all.len() - 1),
                Act::Ok => {
                    let pick = all[*at].1.clone();
                    page.over = Over::No;
                    let g = page.g.clone();
                    self.view = View::Game(page);
                    return self.settle_saves(g, pick);
                }
                Act::Back => page.over = Over::No,
                _ => {}
            }
            self.view = View::Game(page);
            return;
        }
        if page.over != Over::No {
            match (&mut page.over, a) {
                (_, Act::Back | Act::Ok) => page.over = Over::No,
                (Over::Shot(i), Act::Left) => *i = (*i + shots - 1) % shots,
                (Over::Shot(i), Act::Right) => *i = (*i + 1) % shots,
                (Over::Read(Some(i), y), Act::Left) => (*i, *y, page.read) = ((*i + reviews - 1) % reviews, 0.0, 0.0),
                (Over::Read(Some(i), y), Act::Right) => (*i, *y, page.read) = ((*i + 1) % reviews, 0.0, 0.0),
                (Over::Read(_, y), Act::Up) => *y -= 90.0,
                (Over::Read(_, y), Act::Down) => *y += 90.0,
                _ => {}
            }
            if let Over::Shot(i) | Over::Read(Some(i), _) = page.over {
                page.at.1 = i;
            }
            self.view = View::Game(page);
            return;
        }
        let rows = page.spots();
        let (row, col) = page.at;
        match a {
            Act::Left => page.at.1 = col.saturating_sub(1),
            Act::Right => page.at.1 = (col + 1).min(rows[row].len() - 1),
            Act::Up if row > 0 => page.at = (row - 1, 0),
            Act::Down if row + 1 < rows.len() => page.at = (row + 1, 0),
            Act::Ok => return self.press(rows[row][col].clone(), page),
            Act::Favorite => return self.press(Spot::Fav, page),
            Act::Back => return self.back_from(page.from),
            _ => {}
        }
        self.view = View::Game(page);
    }

    /// Goes over to another version of the game, which stands for it from now on.
    fn change(&mut self, mut page: Box<Page>, id: u32) {
        page.over = Over::No;
        let (was, from) = (page.g.id, page.from.clone());
        self.view = View::Game(page);
        if id == was {
            return;
        }
        if let Some(g) = self.games(&[id]).pop() {
            if from.is_empty() {
                self.on = Some(id);
            }
            self.open_from(g, from);
        }
        self.write(move |db| versions::pick(db, id), move |app, ()| {
            app.rows.remove(&was);
            app.refresh(id);
            app.facets.clear();
            app.relist();
        });
    }

    fn swap(&mut self, at: usize, g: Game) {
        if at == 0 {
            self.quit(Some(g));
        } else {
            self.back_to();
        }
    }

    fn press(&mut self, spot: Spot, mut page: Box<Page>) {
        let g = page.g.clone();
        if matches!(spot, Spot::Remove | Spot::Forget | Spot::Hide | Spot::With | Spot::Saves) || spot == Spot::Quit && page.sure {
            page.over = Over::No;
            self.view = View::Game(page.clone());
        }
        match spot {
            Spot::More => {
                page.over = Over::More(0);
                self.view = View::Game(page);
            }
            Spot::Main => self.main(g),
            Spot::Get => self.fetch(&g),
            Spot::Versions => {
                page.over = Over::Versions(page.versions.iter().position(|v| v.id == g.id).unwrap_or(0));
                self.view = View::Game(page);
            }
            Spot::Fav => {
                self.favorite(&g);
                page.g.fav = !g.fav;
                self.view = View::Game(page);
            }
            Spot::With => self.play_with(g),
            Spot::Saves => self.saves_of(g),
            Spot::Remove => self.take_off(&g),
            Spot::Forget => {
                self.say("Removed from Continue. Your save is kept.");
                self.write(move |db| crate::history::forget(db, g.id), move |app, ()| {
                    let _ = app.check.send(Check::Steam);
                    app.refresh(g.id);
                    app.relist();
                });
            }
            Spot::Hide => {
                let hide = !page.more.hidden;
                self.say(if hide { "Hidden. It's in Sort and filter, under Where." } else { "Back in your games" });
                self.view = View::Grid;
                let sql = "UPDATE game SET hidden=? WHERE id=?";
                self.write(move |db| Ok(db.execute(sql, rusqlite::params![hide, g.id])?), |app, _| {
                    app.facets.clear();
                    app.relist();
                });
            }
            Spot::Awake => {
                page.awake = !page.awake;
                if let Err(e) = crate::running::set_awake(&self.data, g.steam().unwrap_or(&g.path), page.awake) {
                    self.say(format!("Couldn't keep that: {e}"));
                }
                self.view = View::Game(page);
            }
            Spot::Quit if page.sure => self.quit(None),
            Spot::Quit => {
                page.sure = true;
                self.view = View::Game(page);
            }
            Spot::Tag(f, v) => self.tagged((f, v)),
            Spot::Text => {
                (page.over, page.read) = (Over::Read(None, 0.0), 0.0);
                self.view = View::Game(page);
            }
            Spot::Review(i) => {
                (page.over, page.read) = (Over::Read(Some(i), 0.0), 0.0);
                self.view = View::Game(page);
            }
            Spot::Like(i) => {
                let mut from = page.from.clone();
                from.push(g.id);
                self.open_from(page.like[i].clone(), from);
            }
            Spot::Shot(i) => {
                page.over = Over::Shot(i);
                self.view = View::Game(page);
            }
        }
    }

    pub(super) fn game(&mut self, ui: &mut Ui, full: Rect) {
        const COVER: Vec2 = vec2(250.0, 330.0);
        const CARD: Vec2 = vec2(392.0, 172.0);
        const SHOT: Vec2 = vec2(272.0, 153.0);
        let View::Game(page) = &mut self.view else { return };
        if page.over == Over::No && page.more.shots.iter().any(|s| self.art.missing(s)) {
            page.more.shots.retain(|s| !self.art.missing(s));
            page.clamp();
        }
        let mut page = page.clone();
        let g = page.g.clone();
        let rows = page.spots();
        let on = page.spot().filter(|_| page.over == Over::No);
        let mut hit = None;
        // The selected spot and how round it is.
        let mut mark: Option<(Rect, f32)> = None;
        let view = Rect::from_min_max(full.min, full.max - vec2(0.0, FOOT));
        let p = ui.painter().with_clip_rect(view);
        let touch = ui.interact(view, Id::new("page"), Sense::click_and_drag());
        if page.over == Over::No {
            let by = ui.input(|i| i.smooth_scroll_delta.y) + if touch.dragged() { touch.drag_delta().y } else { 0.0 };
            if by != 0.0 {
                (page.follow, page.y) = (false, (page.y - by).clamp(0.0, page.end));
            }
        }
        p.rect_filled(full, 0.0, BG);
        let top = view.top() - home::whole(page.y, ui);
        // A picture from the game, faded into the page.
        if let Some(t) = page.more.shots.first().and_then(|s| self.art.get(s, Size::Full)) {
            let r = Rect::from_min_size(pos2(full.left(), top), vec2(full.width(), 430.0));
            let shape = epaint::RectShape::filled(r, 0.0, Color32::from_gray(48));
            p.add(shape.with_texture(t.id(), crop(t.size_vec2(), r)));
            let mut fade = Mesh::default();
            for (y, c) in [(r.top(), Color32::TRANSPARENT), (r.bottom() + 1.0, BG)] {
                fade.colored_vertex(pos2(r.left(), y), c);
                fade.colored_vertex(pos2(r.right(), y), c);
            }
            fade.add_triangle(0, 1, 2);
            fade.add_triangle(1, 2, 3);
            p.add(fade);
        }
        let cover = Rect::from_min_size(pos2(full.left() + GUTTER, top + 40.0), COVER);
        let small = g.card.as_deref().and_then(|a| self.art.get(a, Size::Card));
        let art = if let Some(t) = g.art.as_deref().and_then(|a| self.art.get(a, Size::Full)).or(small) {
            let r = fit(cover, t.size_vec2());
            let r = r.translate(cover.min - r.min);
            image(&p, &t, r, 10.0);
            r
        } else {
            let r = Rect::from_min_size(cover.min, Vec2::splat(COVER.x));
            p.rect(r, 10.0, SURFACE_2, Stroke::new(1.0, SURFACE_3), StrokeKind::Inside);
            wrapped(&p, r.min + vec2(24.0, 24.0), &g.title, bold(22.0), TEXT_3, r.width() - 48.0, 5);
            r
        };
        let left = art.right() + 36.0;
        let w = (full.right() - GUTTER - left).min(820.0);
        let mut y = wrapped(&p, pos2(left, cover.top() + 4.0), &g.title, bold(36.0), TEXT, w, 2).bottom() + 12.0;

        let mut x = left;
        if let Some(s) = g.score {
            x = chip(&p, pos2(x, y - 2.0), s, 15.0).right() + 10.0;
            let said = page.more.verdict.as_ref().map(|v| v.0.as_str()).filter(|v| *v != "Few reviews");
            x = line(&p, pos2(x, y + 1.0), said.unwrap_or(db::TIERS[db::tier(s)].0), bold(14.0), TEXT, w).right() + 14.0;
        }
        let players = g.players.as_ref().map(|n| match n.as_str() {
            "1" => "1 player".to_string(),
            _ => format!("1–{n} players"),
        });
        let year = g.year.filter(|y| *y > 0).map(|y| y.to_string());
        // Where its score is from. Steam's own is on its reviews.
        let rated = page.more.rates.clone().filter(|_| g.steam().is_none());
        let facts =
            [Some(system(&g.system).to_string()), year, players, page.more.pad.clone(), g.edition.clone(), rated];
        let facts = facts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        y = line(&p, pos2(x, y + 1.0), &facts, plain(14.0), TEXT_2, left + w - x).bottom() + 24.0;

        let get = self.getting.get(&g.id);
        let streams = stream::streams(&g);
        let gets = match get {
            Some(f) if *f > 0.0 => format!("Downloading {:.0}%", f * 100.0),
            Some(_) => "Waiting to download".into(),
            _ => format!("Download · {}", size(page.more.size)),
        };
        let main = match (g.steam(), g.local || streams) {
            _ if page.running && self.closing() => "Closing…".into(),
            _ if page.running => "Resume".into(),
            (Some(_), false) => "Install".into(),
            (None, false) => gets.clone(),
            (None, true) if g.played > 0 => "Continue".into(),
            _ => "Play".into(),
        };
        let many = format!("{} versions", page.versions.len());
        let mut x = left;
        for (i, s) in rows[0].iter().enumerate() {
            let (name, text, fill) = match s {
                Spot::Main => (main.as_str(), BG, ACCENT),
                Spot::Get => (gets.as_str(), TEXT, SURFACE_3),
                Spot::Fav if g.fav => ("In favorites", STAR, SURFACE_3),
                Spot::Fav => ("Favorite", TEXT, SURFACE_3),
                Spot::Versions => (many.as_str(), TEXT, SURFACE_3),
                _ => ("More", TEXT, SURFACE_3),
            };
            let t = p.layout_no_wrap(name.to_string(), bold(15.0), text);
            let wide = (t.size().x + 44.0).max(if *s == Spot::Main { 170.0 } else { 100.0 });
            let r = Rect::from_min_size(pos2(x, y), vec2(wide, 46.0));
            p.rect_filled(r, 10.0, fill);
            if let Some(f) = get.filter(|_| *s == if streams { Spot::Get } else { Spot::Main }) {
                let bar = Rect::from_min_size(r.left_bottom() + vec2(12.0, -8.0), vec2((r.width() - 24.0) * f, 3.0));
                p.rect_filled(bar, 1.5, text);
            }
            p.galley(r.center() - t.size() / 2.0, t, text);
            if on.as_ref() == Some(s) {
                mark = Some((r, 10.0));
            }
            if ui.interact(r, Id::new(("do", i)), Sense::click()).clicked() {
                hit = Some(s.clone());
            }
            x = r.right() + 12.0;
        }
        y += 46.0 + 24.0;
        if let Some(s) = &page.more.summary {
            let short = s.split_whitespace().collect::<Vec<_>>().join(" ");
            let lines = ((cover.bottom() - y) / 20.0).clamp(3.0, 5.0) as usize;
            let r = wrapped(&p, pos2(left, y), &short, plain(15.0), TEXT_2, w, lines);
            let r = Rect::from_min_size(r.min, vec2(w, r.height()));
            if on == Some(Spot::Text) {
                mark = Some((r.expand(6.0), 8.0));
            }
            if ui.interact(r, Id::new("text"), Sense::click()).clicked() {
                hit = Some(Spot::Text);
            }
            y = r.bottom();
        }
        y = y.max(art.bottom()) + 30.0;

        // Where the selected row is, down the page.
        let mut focus = (0.0, 0.0);
        let edge = full.left() + GUTTER;
        let across = full.width() - GUTTER * 2.0;
        let titled = |y: f32, name: &str, note: &str| {
            let r = line(&p, pos2(edge, y), name, bold(17.0), TEXT, 300.0);
            line(&p, pos2(r.right() + 12.0, y + 3.0), note, plain(14.0), TEXT_3, across - r.width() - 12.0);
            y + 34.0
        };
        let count = page.like.len();
        if count > 0 {
            const TILE: f32 = 172.0;
            let from = y;
            y = titled(y, "More like this", "");
            let at = if let Some(Spot::Like(i)) = on { Some(i) } else { None };
            let strip = Rect::from_min_size(pos2(full.left(), y), vec2(full.width(), TILE + 48.0));
            for (i, r, ends) in self.strip(ui, strip, count, TILE, at.filter(|_| page.follow), &mut page.x[2]) {
                self.tile(&p, &page.like[i], r.min, TILE, true);
                if at == Some(i) {
                    mark = Some((Rect::from_min_size(ends.min, Vec2::splat(TILE)), 8.0));
                }
                if ui.interact(r, Id::new(("like", i)), Sense::click()).clicked() {
                    hit = Some(Spot::Like(i));
                }
            }
            y = strip.bottom();
            if at.is_some() {
                focus = (from, y);
            }
            y += 30.0;
        }
        let count = page.more.reviews.len();
        if count > 0 {
            let from = y;
            let note = match &page.more.verdict {
                Some((_, n)) => format!("{} on Steam", commas(*n as usize)),
                None => "From Backloggd".into(),
            };
            y = titled(y, "Reviews", &note);
            let at = if let Some(Spot::Review(i)) = on { Some(i) } else { None };
            let strip = Rect::from_min_size(pos2(full.left(), y), vec2(full.width(), CARD.y));
            for (i, r, ends) in self.strip(ui, strip, count, CARD.x, at.filter(|_| page.follow), &mut page.x[0]) {
                self.review(&p, r, &page.more.reviews[i]);
                if at == Some(i) {
                    mark = Some((ends, 12.0));
                }
                if ui.interact(r, Id::new(("review", i)), Sense::click()).clicked() {
                    hit = Some(Spot::Review(i));
                }
            }
            y = strip.bottom();
            if at.is_some() {
                focus = (from, y);
            }
            y += 30.0;
        } else {
            let note = if page.more.looked > 0 { "No written reviews found" } else { "None yet. They're found while Deck is online." };
            y = titled(y, "Reviews", note) + 10.0;
        }
        let count = page.more.shots.len();
        if count > 0 {
            let from = y;
            y = titled(y, "Screenshots", "");
            let at = if let Some(Spot::Shot(i)) = on { Some(i) } else { None };
            let strip = Rect::from_min_size(pos2(full.left(), y), vec2(full.width(), SHOT.y));
            for (i, r, ends) in self.strip(ui, strip, count, SHOT.x, at.filter(|_| page.follow), &mut page.x[1]) {
                p.rect_filled(r, 8.0, SURFACE_2);
                if let Some(t) = self.art.get(&page.more.shots[i], Size::Shot) {
                    let shape = epaint::RectShape::filled(r, 8.0, Color32::WHITE);
                    p.add(shape.with_texture(t.id(), crop(t.size_vec2(), r)));
                }
                if at == Some(i) {
                    mark = Some((ends, 8.0));
                }
                if ui.interact(r, Id::new(("shot", i)), Sense::click()).clicked() {
                    hit = Some(Spot::Shot(i));
                }
            }
            y = strip.bottom();
            if at.is_some() {
                focus = (from, y);
            }
            y += 30.0;
        }
        let from = y;
        y = titled(y, "Browse", "");
        let mut x = edge;
        for (i, (f, v)) in tags(&g).into_iter().enumerate() {
            let name = if f == Facet::System { tag::platform(&v).to_string() } else { v.clone() };
            let t = p.layout_no_wrap(name, plain(14.0), TEXT);
            let size = t.size() + vec2(28.0, 16.0);
            if x + size.x > edge + across && x > edge {
                (x, y) = (edge, y + 44.0);
            }
            let r = Rect::from_min_size(pos2(x, y), size);
            p.rect_filled(r, r.height() / 2.0, SURFACE_3);
            p.galley(r.center() - t.size() / 2.0, t, TEXT);
            let s = Spot::Tag(f, v);
            if on.as_ref() == Some(&s) {
                mark = Some((r, r.height() / 2.0));
            }
            if ui.interact(r, Id::new(("tagged", i)), Sense::click()).clicked() {
                hit = Some(s);
            }
            x = r.right() + 10.0;
        }
        y += 34.0;
        if matches!(on, Some(Spot::Tag(..))) {
            focus = (from, y);
        }

        let end = (y + 28.0 - top - view.height()).max(0.0);
        let was = home::whole(page.y, ui);
        let mut stop = page.y.clamp(0.0, end);
        if page.follow && page.over == Over::No {
            let (from, to) = (focus.0 - top - 24.0, focus.1 - top + 28.0);
            let to = if focus.1 == 0.0 { 0.0 } else { page.y.max(to - view.height()).min(from.max(0.0)) };
            stop = to.clamp(0.0, end);
            home::glide(&mut page.y, stop, self.pace, ui.ctx());
        }
        if let Some((r, round)) = mark {
            let r = r.translate(vec2(0.0, was - home::whole(stop, ui)));
            self.point(&p, ("page", g.id as u64), r, round, page.follow);
        }
        (page.y, page.end) = (page.y.clamp(0.0, end), end);
        if let View::Game(p) = &mut self.view {
            (p.y, p.end, p.x, p.follow) = (page.y, page.end, page.x, page.follow);
        }
        if page.over != Over::No {
            hit = None;
            self.over(ui, full, &page);
        }
        if let Some(s) = hit {
            self.press(s, page);
        }
    }

    /// The places of a row's cards that are in sight, now and once it has stopped, keeping card `at` there.
    fn strip(&self, ui: &Ui, r: Rect, count: usize, w: f32, at: Option<usize>, x: &mut f32) -> Vec<(usize, Rect, Rect)> {
        const GAP: f32 = 16.0;
        let width = r.width() - GUTTER * 2.0;
        let end = (count as f32 * (w + GAP) - GAP - width).max(0.0);
        if ui.rect_contains_pointer(r) {
            *x -= ui.input(|i| i.smooth_scroll_delta.x);
        }
        *x = x.clamp(0.0, end);
        let mut stop = *x;
        if let Some(i) = at {
            let from = i as f32 * (w + GAP);
            stop = x.max(from + w - width).min(from).clamp(0.0, end);
            home::glide(x, stop, self.pace, ui.ctx());
        }
        let (along, stop) = (home::whole(*x, ui), home::whole(stop, ui));
        let place = |i: usize, along: f32| Rect::from_min_size(pos2(r.left() + GUTTER + i as f32 * (w + GAP) - along, r.top()), vec2(w, r.height()));
        (0..count)
            .map(|i| (i, place(i, along), place(i, stop)))
            .filter(|(i, c, _)| at == Some(*i) || c.right() > r.left() && c.left() < r.right())
            .collect()
    }

    /// Whether a review is for or against; returns its right edge.
    fn mark(&self, p: &Painter, at: Pos2, r: &Review) -> f32 {
        if let Some(n) = r.stars {
            for i in 0..5 {
                let c = at + vec2(8.0 + i as f32 * 18.0, 9.0);
                star(p, c, 8.0, 1.0, SURFACE_3);
                star(p, c, 8.0, ((n - i * 2) as f32 / 2.0).clamp(0.0, 1.0), STAR);
            }
            return at.x + 90.0;
        }
        let Some(good) = r.good else { return at.x };
        let (name, color) = if good { ("Recommended", TIER[0]) } else { ("Not recommended", TIER[3]) };
        let c = at + vec2(9.0, 9.0);
        p.circle_filled(c, 9.0, color);
        let pen = Stroke::new(1.8, Color32::WHITE);
        if good {
            p.line(vec![c + vec2(-4.0, 0.0), c + vec2(-1.0, 3.0), c + vec2(4.0, -3.0)], pen);
        } else {
            p.line_segment([c - vec2(3.0, 3.0), c + vec2(3.0, 3.0)], pen);
            p.line_segment([c + vec2(-3.0, 3.0), c + vec2(3.0, -3.0)], pen);
        }
        line(p, at + vec2(26.0, 0.0), name, bold(14.0), TEXT, 200.0).right()
    }

    fn review(&self, p: &Painter, r: Rect, said: &Review) {
        p.rect_filled(r, 12.0, SURFACE_2);
        let inner = r.shrink(18.0);
        self.mark(p, inner.min, said);
        if let Some(y) = said.year {
            p.text(inner.right_top() + vec2(0.0, 9.0), Align2::RIGHT_CENTER, y.to_string(), plain(12.0), TEXT_3);
        }
        let text = said.text.split_whitespace().collect::<Vec<_>>().join(" ");
        wrapped(p, inner.min + vec2(0.0, 30.0), &text, plain(14.0), TEXT_2, inner.width(), 4);
        line(p, inner.left_bottom() - vec2(0.0, 13.0), &by(said), plain(12.0), TEXT_3, inner.width());
    }

    /// What's open over the page.
    fn over(&mut self, ui: &mut Ui, full: Rect, page: &Page) {
        if let Over::More(at) = page.over {
            let all = page.extras();
            let names: Vec<&str> = all
                .iter()
                .map(|s| match s {
                    Spot::Quit if page.sure => "Quit without saving?",
                    Spot::Quit => "Quit game",
                    Spot::With => "Play with…",
                    Spot::Saves => "Saves…",
                    Spot::Awake if page.awake => "Behind Deck: keeps running",
                    Spot::Awake => "Behind Deck: paused",
                    Spot::Forget => "Remove from Continue",
                    Spot::Hide if page.more.hidden => "Show in Deck again",
                    Spot::Hide => "Hide from Deck",
                    _ => "Remove from device",
                })
                .collect();
            match menu(ui, full, &names, at) {
                Picked::One(i) => self.press(all[i].clone(), Box::new(page.clone())),
                Picked::Close => {
                    if let View::Game(p) = &mut self.view {
                        p.over = Over::No;
                    }
                }
                Picked::No => {}
            }
            return;
        }
        if let (Over::Swap(at), Some(r)) = (&page.over, &self.running) {
            let quit = if r.title.chars().count() > 22 { "Quit the running game first".into() } else { format!("Quit {} first", r.title) };
            let picked = menu(ui, full, &[&quit, "Go back to it"], *at);
            if !matches!(picked, Picked::No) {
                if let View::Game(p) = &mut self.view {
                    p.over = Over::No;
                }
            }
            if let Picked::One(i) = picked {
                self.swap(i, page.g.clone());
            }
            return;
        }
        if let Over::Versions(at) = page.over {
            let names: Vec<&str> = page.versions.iter().map(|v| v.name.as_str()).collect();
            match menu(ui, full, &names, at) {
                Picked::One(i) => self.change(Box::new(page.clone()), page.versions[i].id),
                Picked::Close => {
                    if let View::Game(p) = &mut self.view {
                        p.over = Over::No;
                    }
                }
                Picked::No => {}
            }
            return;
        }
        if let Over::Keep(at, names) = &page.over {
            let picked = menu(ui, full, &[&names[0], &names[1]], *at);
            if !matches!(picked, Picked::No) {
                if let View::Game(p) = &mut self.view {
                    p.over = Over::No;
                }
            }
            if let Picked::One(i) = picked {
                self.keep(i, page.g.clone());
            }
            return;
        }
        if let Over::With(at, all) = &page.over {
            let names: Vec<&str> = all.iter().map(|c| c.label.as_str()).collect();
            let picked = menu(ui, full, &names, *at);
            if !matches!(picked, Picked::No) {
                if let View::Game(p) = &mut self.view {
                    p.over = Over::No;
                }
            }
            if let Picked::One(i) = picked {
                self.take(all[i].does.clone(), page.g.clone());
            }
            return;
        }
        if let Over::Saves(at, all) = &page.over {
            let names: Vec<&str> = all.iter().map(|c| c.0.as_str()).collect();
            let picked = menu(ui, full, &names, *at);
            if !matches!(picked, Picked::No) {
                if let View::Game(p) = &mut self.view {
                    p.over = Over::No;
                }
            }
            if let Picked::One(i) = picked {
                self.settle_saves(page.g.clone(), all[i].1.clone());
            }
            return;
        }
        let p = ui.painter().clone();
        let (mut over, mut read) = (page.over.clone(), page.read);
        let tap = ui.interact(full, Id::new("over"), Sense::click_and_drag());
        p.rect_filled(full, 0.0, if matches!(over, Over::Shot(_)) { Color32::from_black_alpha(245) } else { BG });
        match &mut over {
            Over::Shot(i) => {
                let small = self.art.get(&page.more.shots[*i], Size::Shot);
                if let Some(t) = self.art.get(&page.more.shots[*i], Size::Full).or(small) {
                    let area = Rect::from_min_max(full.min + vec2(20.0, 20.0), full.max - vec2(20.0, FOOT + 14.0));
                    image(&p, &t, fit(area, t.size_vec2()), 6.0);
                }
            }
            Over::Read(which, y) => {
                let size = vec2((full.width() - 160.0).min(760.0), full.height() - FOOT - 150.0);
                let area = Rect::from_min_size(pos2(full.center().x - size.x / 2.0, full.top() + 110.0), size);
                let head = area.min - vec2(0.0, 64.0);
                let text = match which.and_then(|i| page.more.reviews.get(i)) {
                    Some(r) => {
                        self.mark(&p, head, r);
                        line(&p, head + vec2(0.0, 28.0), &by(r), plain(14.0), TEXT_3, size.x);
                        r.text.clone()
                    }
                    None => {
                        line(&p, head + vec2(0.0, 8.0), &page.g.title, bold(24.0), TEXT, size.x);
                        page.more.summary.clone().unwrap_or_default()
                    }
                };
                let g = p.layout(text, plain(17.0), TEXT, size.x);
                let by = ui.input(|i| i.smooth_scroll_delta.y) + if tap.dragged() { tap.drag_delta().y } else { 0.0 };
                let end = (g.size().y - size.y).max(0.0);
                *y = (*y - by).clamp(0.0, end);
                read = (read - by).clamp(0.0, end);
                home::glide(&mut read, *y, self.pace, ui.ctx());
                p.with_clip_rect(area).galley(area.min - vec2(0.0, home::whole(read, ui)), g, TEXT);
            }
            _ => {}
        }
        if tap.clicked() {
            over = Over::No;
        }
        if let View::Game(p) = &mut self.view {
            (p.over, p.read) = (over, read);
        }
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

    fn powers(&self) -> Vec<&'static str> {
        power_menu(self.updated.is_some(), self.running.is_some(), self.sounds.on)
    }

    fn do_power(&mut self, i: usize, ctx: &Context) {
        self.view = View::Grid;
        let done = match self.powers()[i] {
            RESUME => {
                self.back_to();
                Ok(())
            }
            QUIT => {
                let id = self.running.as_ref().map(|r| r.id);
                if let Some(g) = id.and_then(|id| db::games(&self.db, &[id]).ok()?.pop()) {
                    self.open(g);
                    if let View::Game(page) = &mut self.view {
                        page.over = Over::More(0);
                    }
                }
                Ok(())
            }
            UPDATE => {
                self.restart(ctx);
                Ok(())
            }
            "Sleep" => device::power(Power::Sleep),
            "Restart" => device::power(Power::Restart),
            "Shut down" => device::power(Power::Off),
            "Desktop" => {
                device::desktop();
                crate::full::step_aside(ctx);
                Ok(())
            }
            "Game folders" => {
                self.folders();
                Ok(())
            }
            "Look for new games" => {
                let _ = self.check.send(Check::Files);
                self.say("Looking for new games");
                Ok(())
            }
            SERVER => {
                self.server();
                Ok(())
            }
            SOUND | QUIET => self.sounds.turn().map_err(Into::into),
            "Close Deck" => {
                device::desktop();
                ctx.send_viewport_cmd(ViewportCommand::Close);
                Ok(())
            }
            _ => {
                let on = !device::boots();
                self.say(if on { "Deck will open when you sign in" } else { "Deck won't open by itself" });
                device::boot(if on { "on" } else { "off" })
            }
        };
        if let Err(e) = done {
            self.say(e.to_string());
        }
    }

    pub(super) fn power(&mut self, ui: &mut Ui, full: Rect, at: usize, ctx: &Context) {
        let items = self.powers();
        let picked = menu(ui, full, &items, at);
        match picked {
            Picked::One(i) => self.do_power(i, ctx),
            Picked::Close => self.view = View::Grid,
            Picked::No => {}
        }
    }
}

pub(super) enum Picked {
    No,
    One(usize),
    Close,
}

/// A short list of things to do, in the middle of the screen.
pub(super) fn menu(ui: &mut Ui, full: Rect, items: &[&str], at: usize) -> Picked {
    let p = ui.painter().clone();
    let shade = ui.interact(full, Id::new("shade"), Sense::click());
    p.rect_filled(full, 0.0, Color32::from_black_alpha(170));
    // As wide as its longest name, and no taller than the screen: past that it moves with the selection.
    let widest = items.iter().map(|n| p.layout_no_wrap(n.to_string(), bold(15.0), TEXT).size().x).fold(0.0, f32::max);
    let wide = (widest + 48.0).clamp(316.0, (full.width() - 120.0).min(720.0));
    let fits = (((full.height() - 100.0) / 56.0) as usize).clamp(1, items.len().max(1));
    let from = at.saturating_sub(fits / 2).min(items.len().saturating_sub(fits));
    let panel = Rect::from_center_size(full.center(), vec2(wide + 44.0, fits as f32 * 56.0 + 36.0));
    p.rect(panel, 16.0, SURFACE, Stroke::new(1.0, SURFACE_3), StrokeKind::Inside);
    let mut hit = Picked::No;
    for (i, name) in items.iter().enumerate().skip(from).take(fits) {
        let r = Rect::from_min_size(panel.min + vec2(22.0, 22.0 + (i - from) as f32 * 56.0), vec2(wide, 48.0));
        p.rect_filled(r, 10.0, if i == at { ACCENT } else { SURFACE_3 });
        let color = if i == at { BG } else { TEXT };
        let long = p.layout_no_wrap(name.to_string(), bold(15.0), color).size().x > wide - 24.0;
        if long {
            line(&p, r.min + vec2(12.0, 14.0), name, bold(15.0), color, wide - 24.0);
        } else {
            centered(&p, r, name, bold(15.0), color);
        }
        if ui.interact(r, Id::new(("item", i)), Sense::click()).clicked() {
            hit = Picked::One(i);
        }
    }
    if shade.clicked() && shade.interact_pointer_pos().is_some_and(|c| !panel.contains(c)) {
        return Picked::Close;
    }
    hit
}

/// A menu that says what it's about, just above it.
pub(super) fn titled(ui: &mut Ui, full: Rect, title: &str, items: &[&str], at: usize) -> Picked {
    let picked = menu(ui, full, items, at);
    let p = ui.painter();
    let width = full.width() - 80.0;
    let shown = (((full.height() - 100.0) / 56.0) as usize).clamp(1, items.len().max(1));
    let top = full.center().y - (shown as f32 * 56.0 + 36.0) / 2.0;
    let wide = p.layout_no_wrap(title.into(), bold(18.0), TEXT).size().x.min(width);
    line(p, pos2(full.center().x - wide / 2.0, top - 34.0), title, bold(18.0), TEXT, width);
    picked
}

/// Who wrote a review, and what they and others make of it.
fn by(r: &Review) -> String {
    let hours = r.hours.map(|h| match h {
        0 => "under an hour played".to_string(),
        1 => "1 hour played".into(),
        _ => format!("{} hours played", commas(h as usize)),
    });
    let likes = (r.likes > 0).then(|| match r.good {
        Some(_) => format!("{} found it helpful", commas(r.likes as usize)),
        None if r.likes == 1 => "1 like".into(),
        None => format!("{} likes", commas(r.likes as usize)),
    });
    [Some(r.who.clone()), hours, likes].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// A star filled from the left as far as `part`.
fn star(p: &Painter, c: Pos2, size: f32, part: f32, color: Color32) {
    if part <= 0.0 {
        return;
    }
    let r = Rect::from_min_max(c - Vec2::splat(size), pos2(c.x - size + size * 2.0 * part, c.y + size));
    let mut m = Mesh::default();
    m.colored_vertex(c, color);
    for i in 0..10u32 {
        let (s, k) = (std::f32::consts::PI / 5.0 * i as f32).sin_cos();
        let far = if i % 2 == 0 { size } else { size * 0.45 };
        m.colored_vertex(c + vec2(s, -k) * far, color);
        m.add_triangle(0, i + 1, (i + 1) % 10 + 1);
    }
    p.with_clip_rect(r.intersect(p.clip_rect())).add(m);
}
