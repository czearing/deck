//! One set of actions from the controller and the keyboard, with hold-to-repeat.
use eframe::egui::{self, Key};
use gilrs::{Axis, Button, Gilrs};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Search,
    Filter,
    PrevShelf,
    NextShelf,
    PrevLetter,
    NextLetter,
    Favorite,
    Power,
}
use Act::*;

const PAD: [(Button, Act); 12] = [
    (Button::South, Ok),
    (Button::East, Back),
    (Button::West, Search),
    (Button::North, Filter),
    (Button::LeftTrigger, PrevShelf),
    (Button::RightTrigger, NextShelf),
    (Button::LeftTrigger2, PrevLetter),
    (Button::RightTrigger2, NextLetter),
    (Button::Start, Favorite),
    (Button::Select, Power),
    (Button::DPadUp, Up),
    (Button::DPadDown, Down),
];
const KEYS: [(Key, Act); 12] = [
    (Key::ArrowUp, Up),
    (Key::ArrowDown, Down),
    (Key::ArrowLeft, Left),
    (Key::ArrowRight, Right),
    (Key::Enter, Ok),
    (Key::Escape, Back),
    (Key::Slash, Search),
    (Key::Tab, Filter),
    (Key::OpenBracket, PrevShelf),
    (Key::CloseBracket, NextShelf),
    (Key::PageUp, PrevLetter),
    (Key::PageDown, NextLetter),
];
/// The controllers as they stand, kept by a thread that sleeps until one moves.
#[derive(Default)]
struct Pads {
    connected: bool,
    held: Vec<Act>,
    /// Held the last time they were looked at.
    was: Vec<Act>,
    /// Pressed since last looked at, so a tap between frames isn't lost.
    taps: Vec<Act>,
    /// When Deck last came to the front.
    since: Option<Instant>,
}

/// How long a controller's presses are ignored for after that: they were meant for the game that just closed. Keys only
/// ever come to the app in front.
const QUIET: Duration = Duration::from_millis(350);

/// Seconds before a held direction repeats, and between repeats.
const WAIT: f64 = 0.34;
const EVERY: f64 = 0.075;
/// How long after the next repeat a moving page still has to go, so it never stops between them.
const SLACK: f64 = 0.04;

/// Keys and mouse moves this soon after a button come from a program that turns the controller into them.
const ECHO: Duration = Duration::from_millis(150);
/// Windows moves the mouse to where a finger was, some time after it lifts, and clicks there after a long press.
const WAKE: Duration = Duration::from_millis(1500);

pub struct Input {
    pads: Arc<Mutex<Pads>>,
    focused: Arc<AtomicBool>,
    thread: std::thread::Thread,
    /// What is held and when it next repeats, on the clock frames go by.
    next: Option<(Act, f64)>,
    /// When what the last repeat moved should get there.
    until: f64,
    /// How many times the held direction has repeated, so a long hold can speed up.
    pub run: u32,
    /// The controller was used last, so hints show its buttons rather than keys.
    pub pad: bool,
    /// Something has been used, so a controller being there no longer decides the hints.
    chosen: bool,
    pressed: Option<Instant>,
    /// A controller has been there, even if it's gone quiet.
    seen: bool,
    touched: Option<Instant>,
    /// Held by a script, as if by a controller.
    #[cfg(feature = "script")]
    pub fake: (Option<Act>, Option<Act>),
}

fn repeats(a: Act) -> bool {
    matches!(a, Up | Down | Left | Right | PrevLetter | NextLetter)
}

fn look(p: &mut Pads, g: &Gilrs) {
    for (_, g) in g.gamepads() {
        p.add(|b| g.is_pressed(b), (g.value(Axis::LeftStickX), g.value(Axis::LeftStickY)));
    }
}

impl Pads {
    /// Empty, to be filled in with how the controllers stand now.
    fn after(share: &Mutex<Pads>) -> Self {
        Pads { was: share.lock().unwrap().held.clone(), ..Default::default() }
    }

    /// One controller, by its buttons and left stick.
    fn add(&mut self, is: impl Fn(Button) -> bool, (x, y): (f32, f32)) {
        self.connected = true;
        // A stick has to come well back before it lets go, or one resting near the edge would move again and again.
        let far = |v: f32, a| v > if self.was.contains(&a) { 0.35 } else { 0.55 };
        let sides = [
            (is(Button::DPadLeft) || far(-x, Left), Left),
            (is(Button::DPadRight) || far(x, Right), Right),
            (far(y, Up), Up),
            (far(-y, Down), Down),
        ];
        for (on, act) in PAD.iter().map(|(b, a)| (is(*b), *a)).chain(sides) {
            if on && !self.held.contains(&act) {
                self.held.push(act);
            }
        }
    }

    /// Takes in how the controllers stand now, and returns whether anything changed.
    fn turn(&mut self, mut new: Pads, awake: bool) -> bool {
        let moved = new.held != self.held || new.connected != self.connected;
        new.taps = std::mem::take(&mut self.taps);
        new.since = self.since;
        // Another app in front, such as a Steam game, has the controller to itself.
        if awake && self.since.is_none_or(|t| t.elapsed() > QUIET) {
            new.taps.extend(new.held.iter().copied().filter(|a| !self.held.contains(a)));
        }
        *self = new;
        moved && awake
    }
}

/// Follows the controllers while Deck is in front. Windows only shares them with those who keep asking.
///
/// Xbox-style ones are read straight away, at almost no cost. The general service is slow to start and costs more, so
/// it only runs once a controller of another make is plugged in, and stays only if it finds it.
#[cfg(windows)]
fn follow(share: &Mutex<Pads>, awake: &AtomicBool, moved: impl Fn()) {
    crate::device::unhurried();
    let mut xbox = crate::xbox::Pads::open();
    let mut other: Option<(Gilrs, Instant)> = None;
    let mut fresh = true;
    let (mut used, mut checked) = (Instant::now(), Instant::now());
    loop {
        if !awake.load(Relaxed) {
            // A game in front has them to itself.
            fresh |= other.take().is_some();
            share.lock().unwrap().held.clear();
            while !awake.load(Relaxed) {
                std::thread::park();
            }
            fresh |= xbox.changed();
            xbox.find();
            used = Instant::now();
        }
        let mut new = Pads::after(share);
        match xbox.read() {
            Some(now) => now.iter().for_each(|p| new.add(|b| p.is(b), p.stick())),
            None => xbox.find(),
        }
        if let Some((g, _)) = &mut other {
            while g.next_event().is_some() {}
            look(&mut new, g);
        }
        if !new.held.is_empty() {
            used = Instant::now();
        }
        if share.lock().unwrap().turn(new, awake.load(Relaxed)) {
            moved();
        }
        // After the first look, so an Xbox-style controller never waits for the service.
        if fresh {
            other = crate::xbox::other().then(Gilrs::new).and_then(Result::ok).map(|g| (g, Instant::now()));
            fresh = false;
        }
        if checked.elapsed() > Duration::from_secs(2) {
            checked = Instant::now();
            fresh |= xbox.changed();
            if fresh || xbox.count() == 0 {
                xbox.find();
            }
            // By now it has found every controller.
            other = other.filter(|(g, t)| t.elapsed() < Duration::from_secs(2) || g.gamepads().count() > xbox.count());
        }
        std::thread::park_timeout(Duration::from_millis(match used.elapsed().as_secs() {
            _ if xbox.count() == 0 && other.is_none() => 500,
            0..5 => 8,
            5..60 => 15,
            // Still shorter than the quickest tap.
            _ => 30,
        }));
    }
}

/// Follows the controllers, asleep until one moves.
#[cfg(not(windows))]
fn follow(share: &Mutex<Pads>, awake: &AtomicBool, moved: impl Fn()) {
    let Result::Ok(mut g) = Gilrs::new() else { return };
    loop {
        let mut new = Pads::after(share);
        look(&mut new, &g);
        if share.lock().unwrap().turn(new, awake.load(Relaxed)) {
            moved();
        }
        g.next_event_blocking(None);
    }
}

impl Input {
    pub fn new(ctx: &egui::Context) -> Self {
        let pads: Arc<Mutex<Pads>> = Default::default();
        let focused = Arc::new(AtomicBool::new(true));
        let (share, awake, ctx) = (pads.clone(), focused.clone(), ctx.clone());
        let thread = std::thread::spawn(move || follow(&share, &awake, || ctx.request_repaint()));
        let thread = thread.thread().clone();
        Input { pads, focused, thread, next: None, until: 0.0, run: 0, pad: false, chosen: false, pressed: None, seen: false, touched: None, #[cfg(feature = "script")] fake: (None, None) }
    }

    pub fn focus(&mut self, on: bool) {
        if self.focused.swap(on, Relaxed) != on {
            self.swallow();
            if on {
                self.pads.lock().unwrap().since = Some(Instant::now());
                self.thread.unpark();
            }
        }
    }

    /// Shows hints for what was used last, from this frame on.
    fn used(&mut self, desk: bool, pad: bool, touch: bool, connected: bool) {
        self.seen |= connected || pad;
        if touch {
            self.touched = Some(Instant::now());
        }
        if pad || touch && self.seen {
            (self.pad, self.chosen) = (true, true);
            if pad {
                self.pressed = Some(Instant::now());
            }
        } else if desk && self.pressed.is_none_or(|t| t.elapsed() > ECHO) {
            (self.pad, self.chosen) = (false, true);
        } else if !self.chosen {
            self.pad = connected;
        }
        if cfg!(feature = "script") && std::env::var_os("DECK_PAD").is_some() {
            self.pad = true;
        }
    }

    /// This frame's actions. `typing` leaves the letters of a keyboard to what's being written, and lets a held X go on
    /// deleting.
    pub fn acts(&mut self, ctx: &egui::Context, typing: bool) -> Vec<Act> {
        let mut out = Vec::new();
        let (mut desk, mut touch) = (false, false);
        let wake = self.touched.is_some_and(|t| t.elapsed() < WAKE);
        ctx.input(|i| {
            for e in &i.events {
                if let egui::Event::Key { key, pressed: true, repeat, .. } = e {
                    let act = KEYS.iter().find(|k| k.0 == *key).map(|k| k.1);
                    // A handheld's own buttons can come as arrows, Enter and the like.
                    desk |= act.is_none() || !(self.seen && self.touched.is_some());
                    // Held keys repeat here as buttons do: the system's own repeats come unevenly.
                    if *repeat {
                        continue;
                    }
                    out.extend(act.filter(|a| !typing || *a != Search));
                    match key {
                        Key::F if !typing => out.push(Favorite),
                        Key::P if !typing => out.push(Power),
                        _ => {}
                    }
                }
            }
            // Touches also move the pointer. They're how a handheld is held, so they go with its buttons.
            touch = i.any_touches() || i.events.iter().any(|e| matches!(e, egui::Event::Touch { .. }));
            desk |= !touch && !wake && (i.pointer.delta().length() > 2.0 || i.pointer.any_pressed() || i.raw_scroll_delta != egui::Vec2::ZERO);
        });
        #[allow(unused_mut)]
        let (mut taps, mut held, connected) = {
            let mut p = self.pads.lock().unwrap();
            (std::mem::take(&mut p.taps), p.held.clone(), p.connected)
        };
        #[cfg(feature = "script")]
        {
            let (now, was) = self.fake;
            taps.extend(now.filter(|_| now != was));
            held.extend(now);
            self.fake.1 = now;
        }
        let keys = |a: &Act| KEYS.iter().any(|k| k.1 == *a && ctx.input(|i| i.key_down(k.0)));
        self.used(desk, !taps.is_empty() || (self.pad && !held.is_empty()), touch, connected);
        let now = ctx.input(|i| i.time);
        let pads = out.len();
        out.extend(taps);
        for (i, a) in out.iter().enumerate() {
            self.run = 0;
            self.until = 0.0;
            // The search button deletes while typing, but its key is a letter.
            let again = repeats(*a) || (typing && *a == Search && i >= pads);
            self.next = again.then_some((*a, now + WAIT));
        }
        if let Some((a, at)) = self.next {
            if !held.contains(&a) && !keys(&a) {
                self.next = None;
                self.run = 0;
            } else if now >= at {
                out.push(a);
                self.run += 1;
                // Kept to the beat, or a late frame would put off every one after it.
                let next = if at + EVERY > now { at + EVERY } else { now + EVERY };
                self.next = Some((a, next));
                self.until = next + SLACK;
            }
        }
        if let Some((_, at)) = self.next {
            ctx.request_repaint_after(Duration::from_secs_f64((at - now).max(0.0)));
        }
        out
    }

    /// How much of the way to what's selected to move in this frame. One press is nearly there in three frames. While
    /// a direction is held it's an even speed, as hurrying to each stop and waiting there shakes.
    pub fn pace(&self, ctx: &egui::Context) -> f32 {
        let (now, dt) = ctx.input(|i| (i.time, i.stable_dt.min(0.05)));
        pace(self.until, now, dt)
    }

    /// Buttons still down from a game aren't presses here.
    fn swallow(&mut self) {
        self.pads.lock().unwrap().taps.clear();
        self.next = None;
    }
}

fn pace(until: f64, now: f64, dt: f32) -> f32 {
    let left = (until - now) as f32 + dt;
    if left > 0.0 {
        (dt / left).min(1.0)
    } else {
        1.0 - (-dt * 60.0).exp()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_key_scrolls_evenly() {
        for dt in [1.0 / 60.0, 1.0 / 90.0, 1.0 / 144.0] {
            let ctx = egui::Context::default();
            let mut input = Input::new(&ctx);
            let (mut y, mut to, mut steps) = (0.0, 0.0, vec![]);
            for n in 0..(2.0 / dt) as usize {
                let key = |pressed| egui::Event::Key { key: Key::ArrowDown, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
                let events = if n == 0 { vec![key(true)] } else { vec![] };
                let _ = ctx.run(egui::RawInput { time: Some(n as f64 * dt), events, ..Default::default() }, |ctx| {
                    to += input.acts(ctx, false).len() as f32 * 240.0;
                    ctx.request_repaint();
                    let by = (to - y) * input.pace(ctx);
                    y += by;
                    steps.push(by);
                });
            }
            let even = 240.0 * (dt / EVERY) as f32;
            for by in &steps[(1.0 / dt) as usize..] {
                assert!((by - even).abs() < even * 0.03, "{by} is not {even}");
            }
        }
    }

    #[test]
    fn a_stick_resting_near_the_edge_moves_once() {
        let share = Mutex::new(Pads::default());
        for y in [-0.5, -0.56, -0.54, -0.57, -0.4, -0.6, -0.1, -0.9] {
            let mut new = Pads::after(&share);
            new.add(|_| false, (0.0, y));
            share.lock().unwrap().turn(new, true);
        }
        assert_eq!(share.lock().unwrap().taps, [Down, Down]);
    }
}
