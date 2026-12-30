//! Scrolling with fingers. Each goes one way at a time and moves the list it landed on, so two can move two at once. Lists
//! keep going when let go, and stop where they're touched.
use super::*;

/// Seconds it takes a thrown list to lose most of its speed.
const EASE: f32 = 0.325;
/// Points a second below which a list is let go of rather than thrown, and the most one is thrown at.
const SLOW: f32 = 80.0;
const FAST: f32 = 7000.0;
/// How far a finger goes before it's clear which way it's scrolling.
const SURE: f32 = 6.0;
/// The row of a finger that isn't on one that goes sideways.
pub(super) const NONE: usize = usize::MAX;

#[derive(Clone, Copy, Default)]
struct Finger {
    /// None for a mouse.
    id: Option<TouchId>,
    /// The first one down is a mouse to egui too, which knows what's under it.
    first: bool,
    /// What it's scrolling: a page, and which of its rows if it goes sideways.
    on: Option<(Id, usize)>,
    landed: bool,
    lifted: bool,
    from: Pos2,
    at: Pos2,
    /// How far it went in this frame.
    by: Vec2,
    /// Whether it goes sideways, once that's clear.
    across: Option<bool>,
    /// When it last moved and where to.
    moves: [(f64, f32); 12],
}

/// Something let go of: a page going up or down, or one of its rows going sideways.
struct Throw {
    on: Id,
    row: Option<usize>,
    speed: f32,
    by: f32,
    /// Its page was drawn.
    seen: bool,
}

#[derive(Default)]
struct Touch {
    fingers: Vec<Finger>,
    throws: Vec<Throw>,
    /// The first finger landed on a list to stop it, so it isn't a tap.
    caught: bool,
}

/// What fingers do to a page and its rows in this frame.
#[derive(Default)]
pub(super) struct Pan {
    on: Option<Id>,
    down: f32,
    rows: Vec<(usize, f32)>,
    pub held: bool,
    /// The sideways speed it was just let go at.
    pub thrown: Option<f32>,
}

fn with<T>(ctx: &Context, f: impl FnOnce(&mut Touch) -> T) -> T {
    // Kept in place, as it's looked at several times a frame.
    let all = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Touch>>>(Id::new("fingers")).clone());
    let mut all = all.lock().unwrap();
    f(&mut all)
}

/// Takes in where the fingers went since the last frame, before anything is drawn.
pub(super) fn begin(ctx: &Context) {
    with(ctx, |t| {
        t.fingers.retain(|f| !f.lifted);
        for f in &mut t.fingers {
            (f.by, f.landed) = (Vec2::ZERO, false);
        }
        t.throws.retain_mut(|t| std::mem::take(&mut t.seen));
        ctx.input(|i| {
            let press = i.pointer.press_origin().filter(|_| i.pointer.any_pressed());
            let mut touched = i.any_touches();
            for e in &i.events {
                let Event::Touch { id, phase, pos, .. } = e else { continue };
                touched = true;
                let at = t.fingers.iter().position(|f| f.id == Some(*id) && !f.lifted);
                match (phase, at) {
                    (TouchPhase::Start, _) => {
                        t.fingers.retain(|f| f.id != Some(*id));
                        let first = press.is_some_and(|p| p.distance(*pos) < 1.0);
                        t.caught &= !first;
                        t.fingers.push(Finger { id: Some(*id), first, landed: true, from: *pos, at: *pos, ..Default::default() });
                    }
                    (TouchPhase::Move, Some(n)) => t.fingers[n].go(*pos),
                    (TouchPhase::End, Some(n)) => {
                        t.fingers[n].go(*pos);
                        t.fingers[n].lifted = true;
                    }
                    (TouchPhase::Cancel, Some(n)) => _ = t.fingers.remove(n),
                    _ => {}
                }
            }
            if touched {
                t.fingers.retain(|f| f.id.is_some());
            } else {
                t.fingers.retain(|f| f.id.is_none());
                if let Some(p) = press {
                    t.caught = false;
                    t.fingers = vec![Finger { first: true, landed: true, from: p, at: p, ..Default::default() }];
                }
                if let Some(f) = t.fingers.first_mut() {
                    f.go(i.pointer.interact_pos().unwrap_or(f.at));
                    f.lifted = !i.pointer.primary_down();
                }
            }
            for f in &mut t.fingers {
                f.turn(i.time);
            }
            for n in 0..t.fingers.len() {
                let f = t.fingers[n];
                let (true, Some((on, row)), Some(across)) = (f.lifted, f.on, f.across) else { continue };
                let row = across.then_some(row);
                let speed = speed(&f.moves, i.time);
                // Another finger may still have it.
                let kept = t.fingers.iter().any(|o| !o.lifted && o.moves(on) == Some(row));
                if speed != 0.0 && row != Some(NONE) && !kept {
                    t.throws.retain(|t| (t.on, t.row) != (on, row));
                    t.throws.push(Throw { on, row, speed, by: 0.0, seen: false });
                }
            }
            if i.smooth_scroll_delta != Vec2::ZERO {
                t.throws.clear();
            }
            let left = (-i.unstable_dt.min(0.05) / EASE).exp();
            for t in &mut t.throws {
                t.by = t.speed * EASE * (1.0 - left);
                t.speed *= left;
            }
            t.throws.retain(|t| t.speed.abs() > 20.0);
        });
        if !t.throws.is_empty() {
            ctx.request_repaint();
        }
    });
}

impl Finger {
    fn go(&mut self, to: Pos2) {
        self.by += to - self.at;
        self.at = to;
    }

    /// Settles which way it goes, and leaves only that.
    fn turn(&mut self, now: f64) {
        let gone = self.at - self.from;
        self.across = self.across.or_else(|| (gone.length() >= SURE).then(|| gone.x.abs() > gone.y.abs()));
        self.by = match self.across {
            Some(true) => vec2(self.by.x, 0.0),
            Some(false) => vec2(0.0, self.by.y),
            None => Vec2::ZERO,
        };
        if self.by != Vec2::ZERO {
            self.moves.rotate_right(1);
            self.moves[0] = (now, if self.by.x != 0.0 { self.at.x } else { self.at.y });
        }
    }

    /// What it moves of a page: all of it, or one row.
    fn moves(&self, page: Id) -> Option<Option<usize>> {
        let (on, row) = self.on?;
        self.across.filter(|_| on == page).map(|a| a.then_some(row))
    }
}

/// Stops what was thrown.
pub(super) fn stop(ctx: &Context) {
    with(ctx, |t| t.throws.clear());
}

/// Whether the last tap only stopped a list that was moving.
pub(super) fn caught(ctx: &Context) -> bool {
    with(ctx, |t| t.caught)
}

/// The place nearest to `at` that a scrolled list shows, of those `size` long with `gap` of that empty. One that's mostly
/// in sight stays.
pub(super) fn near(at: usize, last: usize, size: f32, gap: f32, from: f32, long: f32) -> usize {
    let mid = at as f32 * size + (size - gap) / 2.0;
    if (from..=from + long).contains(&mid) {
        return at;
    }
    let first = (from / size - 0.01).ceil().max(0.0);
    let end = ((from + long + gap) / size + 0.01 - 1.0).floor().max(first);
    at.clamp(first as usize, end as usize).min(last)
}

/// Follows the fingers on a page, which has to sense clicks and drags. `row` tells which of its rows is at a place, or
/// `NONE`, and nothing where it can't be scrolled.
pub(super) fn pan(ctx: &Context, page: &Response, row: impl Fn(Pos2) -> Option<usize>) -> Pan {
    let mut pan = Pan { on: Some(page.id), ..Default::default() };
    with(ctx, |t| {
        for f in t.fingers.iter_mut().filter(|f| f.landed) {
            if !page.interact_rect.contains(f.from) || f.first && !page.is_pointer_button_down_on() {
                continue;
            }
            let Some(row) = row(f.from) else { continue };
            f.on = Some((page.id, row));
            // It stops what it lands on, and leaves the other rows going.
            let under = |t: &Throw| t.on == page.id && t.row.is_none_or(|r| r == row);
            t.caught |= f.first && t.throws.iter().any(|t| under(t) && t.speed.abs() > 120.0);
            t.throws.retain(|t| !under(t));
        }
        for f in &t.fingers {
            pan.held |= !f.lifted && f.on.is_some_and(|o| o.0 == page.id);
            match f.moves(page.id) {
                // Two that go the same way move it once.
                Some(None) if f.by.y.abs() > pan.down.abs() => pan.down = f.by.y,
                Some(Some(row)) => {
                    if f.lifted {
                        pan.thrown = Some(speed(&f.moves, ctx.input(|i| i.time)));
                    }
                    match pan.rows.iter_mut().find(|r| r.0 == row) {
                        Some(r) if f.by.x.abs() > r.1.abs() => r.1 = f.by.x,
                        None if f.by.x != 0.0 => pan.rows.push((row, f.by.x)),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        for t in t.throws.iter_mut().filter(|t| t.on == page.id) {
            t.seen = true;
            match t.row {
                None => pan.down += t.by,
                Some(row) => match pan.rows.iter_mut().find(|r| r.0 == row) {
                    Some(r) => r.1 += t.by,
                    None => pan.rows.push((row, t.by)),
                },
            }
        }
    });
    pan
}

impl Pan {
    pub fn moved(&self) -> bool {
        self.down != 0.0 || !self.rows.is_empty()
    }

    pub fn rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().map(|r| r.0)
    }

    /// How far the page goes, or one of its rows.
    pub fn by(&self, row: Option<usize>) -> f32 {
        match row {
            None => self.down,
            Some(row) => self.rows.iter().find(|r| r.0 == row).map_or(0.0, |r| r.1),
        }
    }

    /// Moves the page or a row by that and by what a wheel does. It stops at its ends.
    pub fn push(&self, ctx: &Context, row: Option<usize>, at: &mut f32, wheel: f32, end: f32) {
        let by = wheel + self.by(row);
        if by == 0.0 {
            return;
        }
        *at -= by;
        if !(0.0..=end).contains(at) {
            *at = at.clamp(0.0, end);
            with(ctx, |t| t.throws.retain(|t| Some(t.on) != self.on || t.row != row));
        }
    }
}

/// How fast a finger was going when it lifted, from where it was over the last tenth of a second. One that rested first
/// has no speed.
fn speed(moves: &[(f64, f32)], now: f64) -> f32 {
    let last = moves[0];
    if now - last.0 > 0.06 {
        return 0.0;
    }
    let Some(first) = moves.iter().rfind(|m| m.0 > 0.0 && now - m.0 < 0.1) else { return 0.0 };
    let took = (last.0 - first.0) as f32;
    let v = if took > 0.005 { (last.1 - first.1) / took } else { 0.0 };
    if v.abs() < SLOW { 0.0 } else { v.clamp(-FAST, FAST) }
}
