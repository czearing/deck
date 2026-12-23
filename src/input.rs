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
/// libretro's joypad bits.
const GAME_PAD: [(Button, u32); 12] = [
    (Button::South, 0),
    (Button::West, 1),
    (Button::Select, 2),
    (Button::Start, 3),
    (Button::DPadUp, 4),
    (Button::DPadDown, 5),
    (Button::DPadLeft, 6),
    (Button::DPadRight, 7),
    (Button::East, 8),
    (Button::North, 9),
    (Button::LeftTrigger, 10),
    (Button::RightTrigger, 11),
];
/// The controllers as they stand, kept by a thread that sleeps until one moves.
#[derive(Default)]
struct Pads {
    connected: bool,
    held: Vec<Act>,
    /// Pressed since last looked at, so a tap between frames isn't lost.
    taps: Vec<Act>,
    game: u32,
    menu: bool,
    /// When Deck last came to the front.
    since: Option<Instant>,
}

/// Windows only shares controllers with those who keep asking, over a hundred times a second.
const POLLS: bool = cfg!(windows);

/// How long presses are ignored for after that: they were meant for the game that just closed.
const QUIET: Duration = Duration::from_millis(350);

/// What's held while a game runs. The controller's buttons go by where they are.
pub struct Held {
    pub pad: u32,
    pub keys: u32,
    pub fast: bool,
    /// The pause menu was asked for.
    pub menu: bool,
}

pub struct Input {
    pads: Arc<Mutex<Pads>>,
    focused: Arc<AtomicBool>,
    thread: std::thread::Thread,
    next: Option<(Act, Instant)>,
    /// How many times the held direction has repeated, so a long hold can speed up.
    pub run: u32,
    was_menu: bool,
    /// The controller was used last, so hints show its buttons rather than keys.
    pub pad: bool,
    was_connected: bool,
    /// Buttons and keys that were already down when the game took over; it doesn't see them until they're let go.
    stale: (u32, u32),
}

fn repeats(a: Act) -> bool {
    matches!(a, Up | Down | Left | Right | PrevLetter | NextLetter)
}

fn look(g: &Gilrs) -> Pads {
    let mut p = Pads::default();
    for (_, g) in g.gamepads() {
        p.add(|b| g.is_pressed(b), (g.value(Axis::LeftStickX), g.value(Axis::LeftStickY)));
    }
    p
}

impl Pads {
    /// One controller, by its buttons and left stick.
    fn add(&mut self, is: impl Fn(Button) -> bool, (x, y): (f32, f32)) {
        self.connected = true;
        self.held.extend(PAD.iter().filter(|(b, _)| is(*b)).map(|p| p.1));
        self.game |= GAME_PAD.iter().filter(|k| is(k.0)).fold(0, |b, k| b | 1 << k.1);
        for (on, act, bit) in [
            (is(Button::DPadLeft) || x < -0.55, Left, 6),
            (is(Button::DPadRight) || x > 0.55, Right, 7),
            (y > 0.55, Up, 4),
            (y < -0.55, Down, 5),
        ] {
            if on {
                self.game |= 1 << bit;
                if !self.held.contains(&act) {
                    self.held.push(act);
                }
            }
        }
        self.menu |= is(Button::Select) && is(Button::Start);
    }

    /// Takes in how the controllers stand now, and returns whether anything changed.
    fn turn(&mut self, mut new: Pads, awake: bool) -> bool {
        let moved = new.held != self.held || new.game != self.game || new.connected != self.connected;
        // Controllers can take a moment to be found again.
        new.connected |= self.connected && self.since.is_some_and(|t| t.elapsed() <= QUIET);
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

/// Follows Xbox-style controllers while Deck is in front, slowly when nobody touches them. Returns when that's over:
/// something was plugged in or taken out, or there's a controller only the general service can read.
#[cfg(windows)]
fn follow(pads: crate::xbox::Pads, share: &Mutex<Pads>, awake: &AtomicBool, moved: impl Fn()) {
    let (mut used, mut checked) = (Instant::now(), Instant::now());
    while awake.load(Relaxed) {
        let Some(now) = pads.read() else { return };
        let mut new = Pads::default();
        now.iter().for_each(|p| new.add(|b| p.is(b), p.stick()));
        if !new.held.is_empty() {
            used = Instant::now();
        }
        if share.lock().unwrap().turn(new, awake.load(Relaxed)) {
            moved();
        }
        if checked.elapsed() > Duration::from_secs(2) {
            if pads.stale() {
                return;
            }
            checked = Instant::now();
        }
        let rest = match used.elapsed().as_secs() {
            _ if pads.is_empty() => 1000,
            0..10 => 8,
            _ => 40,
        };
        std::thread::park_timeout(Duration::from_millis(rest));
    }
}

impl Input {
    pub fn new(ctx: &egui::Context) -> Self {
        let pads: Arc<Mutex<Pads>> = Default::default();
        let focused = Arc::new(AtomicBool::new(true));
        let (share, awake, ctx) = (pads.clone(), focused.clone(), ctx.clone());
        let thread = std::thread::spawn(move || {
            let mut g = Gilrs::new();
            #[cfg(windows)]
            let mut opened = Some(Instant::now());
            loop {
                // Nothing is looked at while another app is in front.
                if POLLS && !awake.load(Relaxed) {
                    drop(g);
                    share.lock().unwrap().held.clear();
                    while !awake.load(Relaxed) {
                        std::thread::park();
                    }
                    g = Gilrs::new();
                    #[cfg(windows)]
                    {
                        opened = Some(Instant::now());
                    }
                }
                // By now every controller has been found.
                #[cfg(windows)]
                if opened.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
                    let all = g.as_ref().map_or(0, |g| g.gamepads().count());
                    opened = None;
                    if let Some(pads) = crate::xbox::Pads::open(all) {
                        drop(g);
                        follow(pads, &share, &awake, || ctx.request_repaint());
                        g = Gilrs::new();
                        opened = Some(Instant::now());
                        continue;
                    }
                }
                let Result::Ok(g) = &mut g else {
                    if !POLLS {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                    g = Gilrs::new();
                    continue;
                };
                if share.lock().unwrap().turn(look(g), awake.load(Relaxed)) {
                    ctx.request_repaint();
                }
                g.next_event_blocking(POLLS.then_some(Duration::from_secs(1)));
            }
        });
        let thread = thread.thread().clone();
        Input { pads, focused, thread, next: None, run: 0, was_menu: false, pad: false, was_connected: false, stale: (0, 0) }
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

    fn used(&mut self, keys: bool, pad: bool, connected: bool) {
        if connected != self.was_connected {
            self.was_connected = connected;
            self.pad = connected;
        }
        if keys || pad {
            self.pad = pad;
        }
        if cfg!(feature = "script") && std::env::var_os("DECK_PAD").is_some() {
            self.pad = true;
        }
    }

    /// This frame's actions. `typing` leaves the keyboard to the search box.
    pub fn acts(&mut self, ctx: &egui::Context, typing: bool) -> Vec<Act> {
        let mut out = Vec::new();
        let mut keys = false;
        let quiet = self.pads.lock().unwrap().since.is_some_and(|t| t.elapsed() <= QUIET);
        ctx.input(|i| {
            for e in &i.events {
                if let (false, egui::Event::Key { key, pressed: true, repeat, .. }) = (quiet, e) {
                    keys = true;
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
        });
        let (taps, held, connected) = {
            let mut p = self.pads.lock().unwrap();
            (std::mem::take(&mut p.taps), p.held.clone(), p.connected)
        };
        self.used(keys, !taps.is_empty(), connected);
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

    pub fn game(&mut self, ctx: &egui::Context, buttons: &[(&str, u32, Key)]) -> Held {
        let ways = [(Key::ArrowUp, 4), (Key::ArrowDown, 5), (Key::ArrowLeft, 6), (Key::ArrowRight, 7), (Key::Enter, 3)];
        let (keys, fast, menu) = ctx.input(|i| {
            let all = ways.into_iter().chain(buttons.iter().map(|b| (b.2, b.1)));
            let keys = all.filter(|k| i.key_down(k.0)).fold(0, |b, k| b | 1 << k.1);
            let menu = i.key_pressed(Key::Escape) || i.key_pressed(Key::P);
            (keys | (i.modifiers.shift as u32) << 2, i.key_down(Key::Tab), menu)
        });
        let mut p = self.pads.lock().unwrap();
        p.taps.clear();
        let menu = menu || p.menu && !self.was_menu;
        self.was_menu = p.menu;
        let (pad, connected, faster) = (p.game, p.connected, p.held.contains(&NextLetter));
        drop(p);
        self.used(keys != 0 || fast, pad != 0 || faster, connected);
        self.stale = (self.stale.0 & pad, self.stale.1 & keys);
        let (pad, keys) = (pad & !self.stale.0, keys & !self.stale.1);
        Held { pad, keys, fast: fast || faster, menu }
    }

    /// Buttons still down from a game aren't presses in the menu it opened, nor the other way round.
    pub fn swallow(&mut self) {
        self.pads.lock().unwrap().taps.clear();
        self.next = None;
        self.stale = (u32::MAX, u32::MAX);
    }
}
