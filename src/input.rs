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
    /// Pressed since last looked at, so a tap between frames isn't lost.
    taps: Vec<Act>,
    /// When Deck last came to the front.
    since: Option<Instant>,
}

/// How long presses are ignored for after that: they were meant for the game that just closed.
const QUIET: Duration = Duration::from_millis(350);

/// Keys and mouse moves this soon after a button come from a program that turns the controller into them.
const ECHO: Duration = Duration::from_millis(150);

pub struct Input {
    pads: Arc<Mutex<Pads>>,
    focused: Arc<AtomicBool>,
    thread: std::thread::Thread,
    next: Option<(Act, Instant)>,
    /// How many times the held direction has repeated, so a long hold can speed up.
    pub run: u32,
    /// The controller was used last, so hints show its buttons rather than keys.
    pub pad: bool,
    /// Something has been used, so a controller being there no longer decides the hints.
    chosen: bool,
    pressed: Option<Instant>,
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
    /// One controller, by its buttons and left stick.
    fn add(&mut self, is: impl Fn(Button) -> bool, (x, y): (f32, f32)) {
        self.connected = true;
        let sides = [
            (is(Button::DPadLeft) || x < -0.55, Left),
            (is(Button::DPadRight) || x > 0.55, Right),
            (y > 0.55, Up),
            (y < -0.55, Down),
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
/// it only runs for a moment when something is plugged in, and stays only if it finds a controller of another make.
#[cfg(windows)]
fn follow(share: &Mutex<Pads>, awake: &AtomicBool, moved: impl Fn()) {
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
        let mut new = Pads::default();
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
            other = Gilrs::new().ok().map(|g| (g, Instant::now()));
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
            0..60 => 8,
            _ => 16,
        }));
    }
}

/// Follows the controllers, asleep until one moves.
#[cfg(not(windows))]
fn follow(share: &Mutex<Pads>, awake: &AtomicBool, moved: impl Fn()) {
    let Result::Ok(mut g) = Gilrs::new() else { return };
    loop {
        let mut new = Pads::default();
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
        Input { pads, focused, thread, next: None, run: 0, pad: false, chosen: false, pressed: None }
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
    fn used(&mut self, desk: bool, pad: bool, connected: bool) {
        if pad {
            (self.pad, self.chosen, self.pressed) = (true, true, Some(Instant::now()));
        } else if desk && self.pressed.is_none_or(|t| t.elapsed() > ECHO) {
            (self.pad, self.chosen) = (false, true);
        } else if !self.chosen {
            self.pad = connected;
        }
        if cfg!(feature = "script") && std::env::var_os("DECK_PAD").is_some() {
            self.pad = true;
        }
    }

    /// This frame's actions. `typing` leaves the keyboard to the search box.
    pub fn acts(&mut self, ctx: &egui::Context, typing: bool) -> Vec<Act> {
        let mut out = Vec::new();
        let mut desk = false;
        let quiet = self.pads.lock().unwrap().since.is_some_and(|t| t.elapsed() <= QUIET);
        ctx.input(|i| {
            for e in &i.events {
                if let (false, egui::Event::Key { key, pressed: true, repeat, .. }) = (quiet, e) {
                    desk = true;
                    let act = KEYS.iter().find(|k| k.0 == *key).map(|k| k.1);
                    if *repeat && !act.is_some_and(repeats) {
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
            // Touches also move the pointer, and say nothing about keys or buttons.
            let touch = i.any_touches() || i.events.iter().any(|e| matches!(e, egui::Event::Touch { .. }));
            desk |= !touch && (i.pointer.delta().length() > 2.0 || i.pointer.any_pressed() || i.raw_scroll_delta != egui::Vec2::ZERO);
        });
        let (taps, held, connected) = {
            let mut p = self.pads.lock().unwrap();
            (std::mem::take(&mut p.taps), p.held.clone(), p.connected)
        };
        self.used(desk, !taps.is_empty() || (self.pad && !held.is_empty()), connected);
        let now = Instant::now();
        for a in taps {
            out.push(a);
            self.run = 0;
            self.next = repeats(a).then_some((a, now + Duration::from_millis(340)));
        }
        if let Some((a, at)) = self.next {
            if !held.contains(&a) {
                self.next = None;
                self.run = 0;
            } else if now >= at {
                out.push(a);
                self.run += 1;
                self.next = Some((a, now + Duration::from_millis(75)));
            }
        }
        if let Some((_, at)) = self.next {
            ctx.request_repaint_after(at.saturating_duration_since(now));
        }
        out
    }

    /// Buttons still down from a game aren't presses here.
    fn swallow(&mut self) {
        self.pads.lock().unwrap().taps.clear();
        self.next = None;
    }
}
