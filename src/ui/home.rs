//! The home screen: rows of picks under the selected game's picture and description.
use super::*;

const TOP: f32 = 78.0;
const HERO: f32 = 188.0;
const TILE: f32 = 172.0;
const ROW: f32 = TILE + 62.0;

#[derive(Default)]
pub struct Home {
    rows: Vec<Row>,
    pub at: usize,
    pub y: f32,
    follow: bool,
    /// How much of the rows is in sight.
    size: Vec2,
    heard: bool,
    /// The selected game's details, and when it was selected.
    pub more: Option<(u32, Detail, Instant)>,
    /// The last game looked up online, so each is asked for once.
    sought: Option<u32>,
    /// The picture behind it, kept until the next one is ready.
    picture: Option<String>,
}

struct Row {
    rail: Rail,
    at: usize,
    x: f32,
    /// It was scrolled by hand, so what's selected in it may be out of sight.
    loose: bool,
}

fn games(n: u32) -> String {
    match n {
        1 => "1 game".into(),
        _ => format!("{} games", commas(n as usize)),
    }
}

/// Moves `pace` of the way to what's selected, without creeping up to it at the end.
pub fn glide(from: &mut f32, to: f32, pace: f32, ctx: &Context) {
    const LEAST: f32 = 4.0;
    let d = to - *from;
    if d.abs() <= LEAST {
        *from = to;
    } else {
        *from += d.signum() * (d.abs() * pace).max(LEAST);
        ctx.request_repaint();
    }
}

/// How far to draw something scrolled, in whole pixels. Between them, text and pictures round differently and shake.
pub fn whole(y: f32, ui: &Ui) -> f32 {
    pixels(y, ui.ctx().pixels_per_point())
}

/// A touch short of the pixel, as what's laid out half way between two would round either way from frame to frame.
fn pixels(y: f32, n: f32) -> f32 {
    ((y * n).round() - 0.1) / n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolls_everything_by_the_same_pixels() {
        for n in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let drawn = |at: f32, y: f32| ((at - pixels(y, n)) * n).round();
            for step in 0..2000 {
                let y = step as f32 * 0.7;
                let moved = (y * n).round();
                for at in [78.0, 266.0, 277.0, 511.0, 745.0, 1213.0] {
                    assert_eq!(drawn(at, 0.0) - drawn(at, y), moved, "{at} down {y} at {n}");
                }
            }
        }
    }
}

impl Row {
    /// The last place in it. After games comes the way to all of them.
    fn last(&self) -> usize {
        self.rail.ids.len().max(self.rail.systems.len().saturating_sub(1))
    }
}

impl Home {
    /// The row and place in it that's selected.
    pub fn place(&self) -> (usize, usize) {
        (self.at, self.rows.get(self.at).map_or(0, |r| r.at))
    }

    /// Selects something in sight after scrolling by hand. True if that wasn't so already.
    pub(super) fn near(&mut self) -> bool {
        let was = self.place();
        if !self.follow {
            self.at = touch::near(self.at, self.rows.len().saturating_sub(1), ROW, ROW - TILE - 36.0, self.y, self.size.y);
        }
        self.follow = true;
        self.settle();
        self.place() != was
    }

    /// Selects something in sight in the selected row.
    fn settle(&mut self) {
        let Some(r) = self.rows.get_mut(self.at).filter(|r| r.loose) else { return };
        r.at = touch::near(r.at, r.last(), TILE + GAP, GAP, r.x, self.size.x);
        r.loose = false;
    }

    /// Takes new rows, leaving the selection where it was.
    pub fn hear(&mut self, rails: Vec<Rail>) {
        let was = std::mem::take(&mut self.rows);
        let title = was.get(self.at).filter(|_| self.at > 0).map(|r| r.rail.title.clone());
        self.rows = rails
            .into_iter()
            .map(|rail| {
                let old = was.iter().find(|r| r.rail.title == rail.title);
                let mut row = Row { at: old.map_or(0, |r| r.at), x: old.map_or(0.0, |r| r.x), loose: old.is_some_and(|r| r.loose), rail };
                row.at = row.at.min(row.last());
                row
            })
            .collect();
        self.at = title.and_then(|t| self.rows.iter().position(|r| r.rail.title == t)).unwrap_or(0);
        (self.heard, self.follow) = (true, true);
    }
}

impl App {
    pub(super) fn at_home(&self) -> bool {
        self.query.shelf == Shelf::Home
    }

    pub(super) fn home_game(&mut self) -> Option<Game> {
        let r = self.home.rows.get(self.home.at)?;
        let id = *r.rail.ids.get(r.at)?;
        self.need(&[id]);
        self.rows.get(&id).cloned()
    }

    fn home_system(&self) -> Option<(String, u32)> {
        let r = self.home.rows.get(self.home.at)?;
        r.rail.systems.get(r.at).cloned()
    }

    pub(super) fn act_home(&mut self, a: Act) {
        self.home.follow = true;
        let last = self.home.rows.len().saturating_sub(1);
        match a {
            Act::Up => self.home.at = self.home.at.saturating_sub(1),
            Act::Down => self.home.at = (self.home.at + 1).min(last),
            Act::Left | Act::Right | Act::PrevLetter | Act::NextLetter => {
                if let Some(r) = self.home.rows.get_mut(self.home.at) {
                    let by = if matches!(a, Act::Left | Act::Right) { 1 } else { 5 };
                    let back = matches!(a, Act::Left | Act::PrevLetter);
                    r.at = if back { r.at.saturating_sub(by) } else { (r.at + by).min(r.last()) };
                }
            }
            Act::Ok => {
                if let Some(g) = self.home_game() {
                    self.open(g);
                } else if let Some(r) = self.home.rows.get(self.home.at) {
                    let mut all = r.rail.all.clone();
                    all.tags.extend(self.home_system().map(|s| (Facet::System, s.0)));
                    self.trail.push((self.query.clone(), None));
                    self.show(all);
                }
            }
            _ => {}
        }
        self.home.settle();
    }

    pub(super) fn home(&mut self, ui: &mut Ui, full: Rect) {
        let area = Rect::from_min_max(full.min + vec2(0.0, TOP + HERO), full.max - vec2(0.0, FOOT));
        if self.home.rows.is_empty() {
            if self.home.heard {
                self.empty(ui.painter(), Rect::from_min_max(full.min + vec2(0.0, TOP), area.max));
            }
            return;
        }
        self.hero(ui, Rect::from_min_size(full.min + vec2(0.0, TOP), vec2(full.width(), HERO)));

        let p = ui.painter().with_clip_rect(area);
        let step = TILE + GAP;
        let width = area.width() - GUTTER * 2.0;
        let touch = ui.interact(area, Id::new("home"), Sense::click_and_drag());
        let pointer = touch.hover_pos().or(touch.interact_pointer_pos());
        let wheel = if touch.hovered() { ui.input(|i| i.smooth_scroll_delta) } else { Vec2::ZERO };
        let (y, browsing) = (self.home.y, matches!(self.view, View::Grid));
        let row = |at: Pos2| ((at.y - area.top() + y) / ROW) as usize;
        let pan = touch::pan(ui.ctx(), &touch, |at| browsing.then(|| row(at)));
        let max = (self.home.rows.len() as f32 * ROW - area.height()).max(0.0);
        self.home.size = vec2(width, area.height());
        if wheel != Vec2::ZERO || pan.moved() {
            self.home.follow = false;
            let (down, aside) = if wheel.y.abs() >= wheel.x.abs() { (wheel.y, None) } else { (0.0, pointer.map(row)) };
            pan.push(ui.ctx(), None, &mut self.home.y, down, max);
            for i in pan.rows().chain(aside) {
                if let Some(r) = self.home.rows.get_mut(i) {
                    let end = ((r.last() + 1) as f32 * step - GAP - width).max(0.0);
                    r.loose = true;
                    pan.push(ui.ctx(), Some(i), &mut r.x, if aside == Some(i) { wheel.x } else { 0.0 }, end);
                }
            }
        }
        let mut end_y = (self.home.at as f32 * ROW).min(max);
        if self.home.follow {
            glide(&mut self.home.y, end_y, self.pace, ui.ctx());
        }
        self.home.y = self.home.y.clamp(0.0, max);
        if !self.home.follow {
            end_y = self.home.y;
        }
        let mut mark = None;
        let down = whole(self.home.y, ui);

        let first = (self.home.y / ROW) as usize;
        let last = (((self.home.y + area.height()) / ROW) as usize + 1).min(self.home.rows.len());
        let mut hit = None;
        for i in first..last {
            let on = i == self.home.at;
            let follow = self.home.follow;
            let r = &mut self.home.rows[i];
            let all = r.last();
            let end = ((all + 1) as f32 * step - GAP - width).max(0.0);
            let mut end_x = r.x;
            if follow && on {
                let x = r.at as f32 * step;
                let to = r.x.max(x + step + 40.0 - width).min(x).clamp(0.0, end);
                glide(&mut r.x, to, self.pace, ui.ctx());
                end_x = to;
            }
            r.x = r.x.clamp(0.0, end);
            if !follow {
                end_x = r.x;
            }
            if on {
                let min = pos2(GUTTER + r.at as f32 * step - whole(end_x, ui), 36.0 + i as f32 * ROW - whole(end_y, ui));
                mark = Some(Rect::from_min_size(area.min + min.to_vec2(), Vec2::splat(TILE)));
            }
            let (x, at) = (whole(r.x, ui), r.at);
            let from = ((x - GUTTER).max(0.0) / step) as usize;
            let to = ((x + width + GUTTER) / step) as usize + 1;
            let ids: Vec<u32> = r.rail.ids.iter().copied().skip(from).take(to - from).collect();
            let systems: Vec<_> = r.rail.systems.iter().skip(from).take(to - from).cloned().collect();
            let y = area.top() + i as f32 * ROW - down;
            let color = if on { TEXT } else { TEXT_2 };
            line(&p, pos2(area.left() + GUTTER, y + 4.0), &r.rail.title, bold(17.0), color, width);
            self.need(&ids);
            let place = |n: usize| pos2(area.left() + GUTTER + n as f32 * step - x, y + 36.0);
            for (n, id) in ids.iter().enumerate() {
                if let Some(g) = self.rows.get(id).cloned() {
                    self.tile(&p, &g, place(from + n), TILE, false);
                }
            }
            for (n, (id, count)) in systems.iter().enumerate() {
                self.console(&p, id, *count, place(from + n), on && browsing && at == from + n);
            }
            if to > all && systems.is_empty() {
                let r = Rect::from_min_size(place(all), vec2(TILE, TILE));
                p.rect(r, 8.0, SURFACE_2, Stroke::new(1.0, BORDER), StrokeKind::Inside);
                centered(&p, r, "See all", bold(15.0), TEXT_2);
            }
            if let (true, Some(c)) = (touch.clicked() && !touch::caught(ui.ctx()), touch.interact_pointer_pos()) {
                let n = ((c.x - area.left() - GUTTER + x) / step).floor();
                if (y..y + ROW).contains(&c.y) && n >= 0.0 && n as usize <= all {
                    hit = Some((i, n as usize));
                }
            }
        }
        if let Some(r) = mark.filter(|_| browsing) {
            self.point(&p, ("home", 0), r, 8.0, self.home.follow);
        }
        if let Some((i, n)) = hit {
            self.home.at = i;
            (self.home.rows[i].at, self.home.rows[i].loose) = (n, false);
            self.act_home(Act::Ok);
        }
    }

    /// A system's tile: its console, name and how many games it has.
    fn console(&mut self, p: &Painter, id: &str, count: u32, min: Pos2, on: bool) {
        let r = Rect::from_min_size(min, vec2(TILE, TILE));
        p.rect(r, 8.0, if on { SURFACE_3 } else { SURFACE_2 }, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        if let Some(t) = self.art.get(&format!("system:{id}"), Size::Card) {
            let room = Rect::from_min_max(r.min + vec2(22.0, 8.0), r.max - vec2(22.0, 48.0));
            image(p, &t, fit(room, t.size_vec2()), 0.0);
        }
        line(p, r.left_bottom() + vec2(14.0, -44.0), tag::platform(id), bold(14.0), TEXT, TILE - 28.0);
        line(p, r.left_bottom() + vec2(14.0, -25.0), &games(count), plain(12.0), TEXT_3, TILE - 28.0);
    }

    fn hero(&mut self, ui: &mut Ui, r: Rect) {
        const REST: Duration = Duration::from_millis(250);
        const SEEK: Duration = Duration::from_millis(900);
        if let Some((id, count)) = self.home_system() {
            let p = ui.painter().with_clip_rect(r);
            let left = r.left() + GUTTER;
            let y = line(&p, pos2(left, r.top() + 14.0), tag::platform(&id), bold(30.0), TEXT, r.width() * 0.56).bottom() + 8.0;
            let year = tag::by_age().find(|s| s.0 == id && s.0 != crate::pc::ID).map_or(String::new(), |s| format!("{} · ", s.1));
            line(&p, pos2(left, y), &(year + &games(count)), plain(15.0), TEXT_2, 300.0);
            if let Some(t) = self.art.get(&format!("system:{id}"), Size::Card) {
                let room = Rect::from_center_size(pos2(r.left() + r.width() * 0.76, r.center().y), vec2(300.0, HERO - 12.0));
                image(&p, &t, fit(room, t.size_vec2()), 0.0);
            }
            return;
        }
        let Some(g) = self.home_game() else { return };
        if self.home.more.as_ref().is_none_or(|m| m.0 != g.id) {
            let more = db::detail(&self.db, &g).unwrap_or_default();
            self.home.more = Some((g.id, more, Instant::now()));
        }
        let Some((_, more, since)) = &self.home.more else { return };
        let waited = since.elapsed();
        if self.home.sought != Some(g.id) && crate::look::due(more.looked) {
            if waited < SEEK {
                ui.ctx().request_repaint_after(SEEK - waited);
            } else {
                self.home.sought = Some(g.id);
                let _ = self.find.send(g.id);
            }
        }
        let p = ui.painter().with_clip_rect(r);
        // Moving along a row doesn't fetch every game's picture, only the one it stops on.
        if waited < REST {
            ui.ctx().request_repaint_after(REST - waited);
        } else {
            let shot = more.shots.iter().find(|s| !self.art.missing(s));
            if shot.is_none_or(|s| self.art.get(s, Size::Shot).is_some()) {
                self.home.picture = shot.cloned();
            }
        }
        if let Some(t) = self.home.picture.as_ref().and_then(|s| self.art.get(s, Size::Shot)) {
            let b = Rect::from_min_max(pos2(r.left() + r.width() * 0.45, r.top()), r.max);
            let shape = epaint::RectShape::filled(b, 0.0, Color32::from_gray(150));
            p.add(shape.with_texture(t.id(), page::crop(t.size_vec2(), b)));
            const NONE: Color32 = Color32::TRANSPARENT;
            let left = Rect::from_min_max(b.min, pos2(b.left() + b.width() * 0.6, b.bottom()));
            let low = Rect::from_min_max(pos2(b.left(), b.center().y), b.max);
            for (r, colors) in [(left, [BG, NONE, BG, NONE]), (low, [NONE, NONE, BG, BG])] {
                let mut m = Mesh::default();
                for (at, c) in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()].into_iter().zip(colors) {
                    m.colored_vertex(at, c);
                }
                m.add_triangle(0, 1, 2);
                m.add_triangle(1, 2, 3);
                p.add(m);
            }
        }
        let w = (r.width() * 0.56).min(760.0);
        let left = r.left() + GUTTER;
        let mut y = line(&p, pos2(left, r.top() + 14.0), &g.title, bold(30.0), TEXT, w).bottom() + 8.0;
        let mut x = left;
        if let Some(s) = g.score {
            x = chip(&p, pos2(x, y), s, 13.0).right() + 10.0;
            x = line(&p, pos2(x, y + 2.0), db::TIERS[db::tier(s)].0, bold(14.0), TEXT, w).right() + 14.0;
        }
        let year = g.year.filter(|y| *y > 0).map(|y| y.to_string());
        let place = if g.local || stream::streams(&g) { None } else { Some("To download".to_string()) };
        let facts = [Some(system(&g.system).to_string()), year, g.genre.clone(), g.developer.clone(), place];
        let facts = facts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        y = line(&p, pos2(x, y + 2.0), &facts, plain(14.0), TEXT_2, left + w - x).bottom() + 12.0;
        if let Some(s) = &more.summary {
            let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
            wrapped(&p, pos2(left, y), &s, plain(15.0), TEXT_2, w, 3);
        }
    }
}
