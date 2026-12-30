//! Scrolling with a finger: it goes one way at a time, keeps going when let go, and stops where it's touched.
use super::*;

/// Seconds it takes a thrown list to lose most of its speed.
const EASE: f32 = 0.325;
/// Points a second below which a list is let go of rather than thrown, and the most one is thrown at.
const SLOW: f32 = 80.0;
const FAST: f32 = 7000.0;
/// How far a finger goes before it's clear which way it's scrolling.
const SURE: f32 = 6.0;

#[derive(Clone, Copy, Default)]
struct Finger {
    /// What it's scrolling, and where on that it landed.
    on: Option<Id>,
    from: Pos2,
    /// Whether it goes sideways, once that's clear.
    across: Option<bool>,
    down: bool,
    /// The system took the finger away, which egui doesn't notice until the next one.
    lost: bool,
    /// It landed on a list to stop it, so it isn't a tap.
    caught: bool,
    speed: f32,
    /// When it last moved and where to. egui forgets as soon as a finger lifts.
    moves: [(f64, f32); 12],
    pass: u64,
}

/// What a finger does to a list in this frame.
#[derive(Clone, Copy, Default)]
pub(super) struct Pan {
    /// Only ever along one side.
    pub by: Vec2,
    /// Where the finger landed.
    pub from: Pos2,
    pub held: bool,
    /// The sideways speed it was just let go at.
    pub thrown: Option<f32>,
}

fn key() -> Id {
    Id::new("finger")
}

fn finger(ctx: &Context) -> Finger {
    ctx.data(|d| d.get_temp(key())).unwrap_or_default()
}

/// Stops what was thrown.
pub(super) fn stop(ctx: &Context) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Finger>(key()).speed = 0.0);
}

/// Whether the last tap only stopped a list that was moving.
pub(super) fn caught(ctx: &Context) -> bool {
    finger(ctx).caught
}

/// Moves a list, which stops at its ends.
pub(super) fn push(ctx: &Context, at: &mut f32, by: f32, end: f32) {
    *at -= by;
    if by != 0.0 && !(0.0..=end).contains(at) {
        *at = at.clamp(0.0, end);
        stop(ctx);
    }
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

/// Follows the finger on a list, which has to sense clicks and drags.
pub(super) fn pan(ctx: &Context, list: &Response) -> Pan {
    let mut f = finger(ctx);
    let (now, dt, wheel) = ctx.input(|i| (i.time, i.unstable_dt.min(0.05), i.smooth_scroll_delta != Vec2::ZERO));
    let (landed, lost) = ctx.input(|i| {
        let lost = i.events.iter().any(|e| matches!(e, Event::Touch { phase: TouchPhase::Cancel, .. }));
        (i.pointer.press_origin().filter(|_| i.pointer.any_pressed()), lost)
    });
    let pass = ctx.cumulative_pass_nr();
    let mine = f.on == Some(list.id);
    if wheel || mine && pass > f.pass + 1 {
        f.speed = 0.0;
    }
    if let Some(at) = landed.filter(|_| list.is_pointer_button_down_on()) {
        f = Finger { on: Some(list.id), from: at, caught: mine && f.speed.abs() > 120.0, ..Default::default() };
    }
    f.lost |= lost;
    let mut pan = Pan { from: f.from, ..Default::default() };
    if f.on == Some(list.id) {
        f.pass = pass;
        let at = ctx.input(|i| i.pointer.interact_pos()).unwrap_or(f.from);
        if list.dragged() && !f.lost {
            let gone = at - f.from;
            f.across = f.across.or_else(|| (gone.length() >= SURE).then(|| gone.x.abs() > gone.y.abs()));
            f.down = true;
            pan.held = true;
            if let Some(across) = f.across {
                let by = if across { vec2(list.drag_delta().x, 0.0) } else { vec2(0.0, list.drag_delta().y) };
                if by != Vec2::ZERO {
                    f.moves.rotate_right(1);
                    f.moves[0] = (now, if across { at.x } else { at.y });
                }
                pan.by = by;
            }
        } else if f.down {
            f.down = false;
            f.speed = if f.lost { 0.0 } else { speed(&f.moves, now) };
            pan.thrown = f.across.filter(|a| *a).map(|_| f.speed);
        }
        if !f.down && f.speed != 0.0 {
            let left = (-dt / EASE).exp();
            let by = f.speed * EASE * (1.0 - left);
            pan.by = if f.across == Some(true) { vec2(by, 0.0) } else { vec2(0.0, by) };
            f.speed *= left;
            if f.speed.abs() < 20.0 {
                f.speed = 0.0;
            }
            ctx.request_repaint();
        }
    }
    ctx.data_mut(|d| d.insert_temp(key(), f));
    pan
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
