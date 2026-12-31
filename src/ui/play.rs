//! Deck's own player: a libretro core in a window of its own, with a pause menu and save states. It's a program apart
//! from Deck, so it's followed, frozen and closed like any other emulator.
use super::*;
use crate::input::Act;
use crate::pads::{self, Pads};
use crate::saves::{self, SLOTS};
use crate::setup::Setup;
use crate::libretro::{self, Core, Pad, Pixels, KEPT, PLAYERS};
use crate::speaker::Speaker;
use anyhow::{Context as _, Result};
use sha1::{Digest, Sha1};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::thread::JoinHandle;
use std::time::SystemTime;

const SELECT: u16 = 1 << 2;
const START: u16 = 1 << 3;
const R2: u16 = 1 << 13;
const THUMBS: u16 = 3 << 14;
/// Their A and B are the other way round from an Xbox controller's, and go by name rather than by place.
const NAMED: [&str; 7] = ["GB", "GBC", "GBA", "NES", "FDS", "SNES", "NDS"];
/// And only have two to press, which X and Z are for.
const PAIR: [&str; 5] = ["GB", "GBC", "GBA", "NES", "FDS"];

/// A setting only some systems have, which is one of their core's options.
struct Own {
    systems: &'static [&'static str],
    name: &'static str,
    /// What it's kept as.
    key: &'static str,
    option: &'static str,
    /// What to call each choice, and what the core does. The first is the usual one.
    picks: [(&'static str, &'static str); 2],
}

const OWN: [Own; 2] = [
    Own {
        systems: &["NDS"],
        name: "Screens",
        key: "wide",
        option: "melonds_screen_layout",
        // Side by side, one is large and the one that's touched is next to it.
        picks: [("Stacked", "Top/Bottom"), ("Side by side", "Hybrid Top")],
    },
    // Smooths the flicker some games use for transparency.
    Own {
        systems: &["GB", "GBC", "GBA"],
        name: "Frame blending",
        key: "blend",
        option: "mgba_interframe_blending",
        picks: [("Off", "OFF"), ("On", "mix")],
    },
];

fn own_of(system: &str) -> Option<usize> {
    OWN.iter().position(|o| o.systems.contains(&system))
}

const MARK: &[u8] = b"DECK1";
const EVERY: Duration = Duration::from_secs(60);

pub fn open(data: &Path, system: &str, core: &Path, bios: &Path, rom: &Path, window: bool) -> Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/deck.png"))?;
    let stem = rom.file_stem().context("That isn't a game")?.to_string_lossy().into_owned();
    let title = tag::split_name(&stem).0;
    let view = ViewportBuilder::default()
        .with_title(&title)
        .with_icon(icon)
        .with_inner_size([1280.0, 720.0]);
    let view = crate::full::plan(view, !window);
    let options = eframe::NativeOptions { viewport: view, ..Default::default() };
    let own = data.join("play").join(system);
    let _ = std::fs::remove_dir_all(own.join(libretro::OPEN));
    std::fs::create_dir_all(&own)?;
    // One that came with the console's own software uses that.
    let beside = Some(core.with_extension("")).filter(|d| d.is_dir());
    let (core, bios, rom) = (core.to_path_buf(), beside.unwrap_or_else(|| bios.into()), rom.to_path_buf());
    let (root, settings, system) = (data.to_path_buf(), data.join("play.txt"), system.to_string());
    let make = move |cc: &eframe::CreationContext| {
        theme(&cc.egui_ctx);
        if !window {
            crate::full::begin(cc);
        }
        let mut setup = Setup::read(&root, &system, &core, &stem);
        if let Some(i) = own_of(&system) {
            let on = Settings::read(&settings).own[i];
            setup.options.insert(OWN[i].option.into(), OWN[i].picks[on as usize].1.into());
        }
        let game = setup.bios(&bios, &own).and_then(|bios| Playing::open(&core, &rom, &bios, own, stem, setup, cc.gl.clone()));
        if let (Ok(g), false) = (&game, window) {
            crate::device::slow_screen(g.core.fps);
        }
        Ok(Box::new(Player::new(&cc.egui_ctx, title, system, settings, game)) as Box<dyn eframe::App>)
    };
    eframe::run_native("deck-player", options, Box::new(make)).map_err(|e| anyhow::anyhow!("{e}"))
}

/// The game, and what's kept of it.
struct Playing {
    core: Core,
    setup: Setup,
    own: PathBuf,
    stem: String,
    /// What each kind of the cartridge's memory held when it was last written.
    was: [Vec<u8>; KEPT.len()],
    /// What to tell the player as it opens.
    told: Option<String>,
    /// States are packed and written off the game's time, in order.
    write: Option<Sender<Box<dyn FnOnce() + Send>>>,
    writer: Option<JoinHandle<()>>,
}

/// The newest of the slots, if it's newer than the game's save and the place it was left.
fn latest(main: Option<SystemTime>, slots: &[Option<SystemTime>]) -> Option<usize> {
    let newest = slots.iter().enumerate().filter_map(|(i, t)| Some(((*t)?, i))).max()?;
    (Some(newest.0) > main).then_some(newest.1)
}

/// What to call a place that can't be opened, so the next one kept doesn't replace it: a free slot, or else a file of its own.
fn spare(own: &Path, stem: &str) -> Result<String> {
    let names = (1..=SLOTS).map(|i| i.to_string()).chain((1..1000).map(|i| format!("old{i}")));
    let mut free = names.filter(|n| !own.join(format!("{stem}.{n}")).exists());
    free.next().context("There are too many saves of this game")
}

fn store(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let part = path.with_extension("part");
    std::fs::write(&part, bytes)?;
    std::fs::rename(part, path)
}

impl Playing {
    fn open(core: &Path, rom: &Path, bios: &Path, own: PathBuf, stem: String, mut setup: Setup, gl: Option<Arc<eframe::glow::Context>>) -> Result<Self> {
        let core = Core::open(core, rom, bios, &own, &mut setup, gl)?;
        let (write, jobs) = channel::<Box<dyn FnOnce() + Send>>();
        let writer = std::thread::spawn(move || jobs.into_iter().for_each(|j| j()));
        let mut g = Playing { core, setup, own, stem, was: Default::default(), told: None, write: Some(write), writer: Some(writer) };
        g.fill();
        // Some cores can only take a state once they've run.
        // melonDS crashes on one in its first moments, and loses the ground's picture a little later.
        for _ in 0..if g.core.file.is_some() { 60 } else { 1 } {
            g.core.run(true, false);
        }
        // One saved by hand after all else, here or on another device, is where the player was last.
        let time = |ext: &str| std::fs::metadata(g.file(ext)).ok()?.modified().ok();
        let slots: Vec<_> = (1..=SLOTS).map(|i| time(&i.to_string())).collect();
        let mut back = false;
        if let Some(i) = latest(time(KEPT[0].1).max(time("auto")), &slots) {
            if let Ok((_, disc, state)) = g.read(&(i + 1).to_string()) {
                back = g.take(disc, &state);
                if !back {
                    g.told = Some(format!("Slot {} is from another version and can't be opened", i + 1));
                    g.over();
                }
            }
        }
        if let (false, Ok((sum, disc, state))) = (back, g.read("auto")) {
            // A save from elsewhere is newer than where this device left off.
            if sum == g.sum() {
                back = g.take(disc, &state);
                if !back {
                    let to = spare(&g.own, &g.stem)?;
                    std::fs::rename(g.file("auto"), g.file(&to)).context("The place you left off couldn't be kept")?;
                    let at = if to.len() == 1 { format!("in slot {to}") } else { "beside the game's save".into() };
                    g.told = Some(format!("Where you left off is from another version and can't be opened. It's kept {at}"));
                    g.over();
                }
            }
        }
        if !back {
            g.skip();
        }
        Ok(g)
    }

    /// Puts back what the cartridge kept.
    fn fill(&mut self) {
        for (i, (kind, ext)) in KEPT.iter().enumerate() {
            let have = std::fs::read(self.file(ext)).unwrap_or_default();
            let memory = self.core.kept(*kind);
            let n = have.len().min(memory.len());
            memory[..n].copy_from_slice(&have[..n]);
            self.was[i] = memory.to_vec();
        }
    }

    /// Starts from the game's own save, after a state that wouldn't open.
    fn over(&mut self) {
        self.fill();
        self.core.reset();
        self.core.run(true, false);
    }

    /// Hurries through the dark, silent start some games have, which looks like they're stuck.
    fn skip(&mut self) {
        let from = Instant::now();
        for _ in 0..(self.core.fps * 20.0) as u32 {
            let dark = libretro::with(|h| h.frame.dark() && std::mem::take(&mut h.sound).iter().all(|s| s.abs() < 64));
            if !dark || from.elapsed() > Duration::from_secs(3) {
                return;
            }
            self.core.run(true, true);
        }
    }

    fn file(&self, ext: &str) -> PathBuf {
        self.own.join(format!("{}.{ext}", self.stem))
    }

    /// Writes the game's own save if it has changed.
    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(f) = &self.core.file {
            let now = std::fs::read(f).unwrap_or_default();
            if !now.is_empty() && now != self.was[0] {
                store(&self.file(KEPT[0].1), &now)?;
                self.was[0] = now;
            }
            return Ok(());
        }
        for (i, (kind, ext)) in KEPT.iter().enumerate() {
            let to = self.file(ext);
            let memory = self.core.kept(*kind);
            if *memory != self.was[i][..] {
                store(&to, memory)?;
                self.was[i] = memory.to_vec();
            }
        }
        Ok(())
    }

    fn sum(&self) -> [u8; 20] {
        std::fs::read(self.file(KEPT[0].1)).map(|b| Sha1::digest(b).into()).unwrap_or_default()
    }

    fn read(&self, name: &str) -> Result<([u8; 20], u32, Vec<u8>)> {
        saves::unfold(&std::fs::read(self.file(name))?)
    }

    fn take(&mut self, disc: u32, state: &[u8]) -> bool {
        if self.core.disc().is_some_and(|d| d.0 != disc && disc < d.1) {
            self.core.put_disc(disc);
        }
        self.core.restore(state)
    }

    /// Keeps where the game is now, with a picture of it for all but the automatic one.
    fn keep(&mut self, name: &str) -> Result<()> {
        let state = self.core.state().context("This game can't be saved this way")?;
        self.write_state(name, state)
    }

    fn write_state(&mut self, name: &str, state: Vec<u8>) -> Result<()> {
        self.flush().context("The game's save couldn't be written")?;
        let mut out = MARK.to_vec();
        out.extend(self.sum());
        out.extend(self.core.disc().map_or(0, |d| d.0).to_le_bytes());
        let (to, png) = (self.file(name), self.file(&format!("{name}.png")));
        let shot = (name != "auto").then(|| libretro::with(|h| (h.frame.rgba(), h.frame.size)));
        let job = move || {
            // The picture first, as the save can be sent as soon as it's there.
            if let Some((px, [w, h])) = shot {
                let _ = image::save_buffer(png, &px, w as u32, h as u32, image::ColorType::Rgba8);
            }
            let mut z = flate2::write::DeflateEncoder::new(out, flate2::Compression::fast());
            let done = z.write_all(&state).and_then(|()| z.finish()).and_then(|b| store(&to, &b));
            if let Err(e) = done {
                eprintln!("{}: {e}", to.display());
            }
        };
        let _ = self.write.as_ref().context("closing")?.send(Box::new(job));
        Ok(())
    }

    fn close(&mut self) {
        if self.core.file.is_some() {
            // It writes the last of its save as it closes, and the state has to go with that.
            let state = self.core.state();
            self.core.close();
            let _ = state.map(|s| self.write_state("auto", s));
        } else {
            let _ = self.keep("auto");
            self.core.close();
        }
        self.write = None;
        self.writer.take().map(JoinHandle::join);
        let _ = std::fs::remove_dir_all(self.own.join(libretro::OPEN));
    }
}

#[derive(Clone, Copy)]
struct Settings {
    speed: usize,
    exact: bool,
    smooth: bool,
    volume: usize,
    swap: bool,
    /// Whether each of `OWN` is on its second choice.
    own: [bool; OWN.len()],
}

impl Settings {
    fn read(at: &Path) -> Self {
        let text = std::fs::read_to_string(at).unwrap_or_default();
        let get = |name: &str, usual: usize| {
            let v = text.lines().find_map(|l| l.split_once('=').filter(|l| l.0 == name)?.1.parse().ok());
            v.unwrap_or(usual)
        };
        Settings {
            speed: get("speed", 3).clamp(2, 4),
            exact: get("exact", 0) == 1,
            smooth: get("smooth", 0) == 1,
            volume: get("volume", 80).min(100),
            swap: get("swap", 0) == 1,
            own: OWN.map(|o| get(o.key, 0) == 1),
        }
    }

    fn write(&self, at: &Path) -> std::io::Result<()> {
        let Settings { speed, exact, smooth, volume, swap, own } = *self;
        let (exact, smooth, swap) = (exact as u8, smooth as u8, swap as u8);
        let own: String = OWN.iter().zip(own).map(|(o, on)| format!("{}={}\n", o.key, on as u8)).collect();
        store(at, format!("speed={speed}\nexact={exact}\nsmooth={smooth}\nvolume={volume}\nswap={swap}\n{own}").as_bytes())
    }

    fn rows(&self, system: &str) -> Vec<(&'static str, String)> {
        let pick = |on: bool, a: &str, b: &str| if on { a } else { b }.to_string();
        let mut rows = vec![
            ("Fast forward", format!("{}×", self.speed)),
            ("Screen size", pick(self.exact, "Pixel perfect", "Fit")),
            ("Picture", pick(self.smooth, "Smooth", "Pixelated")),
            ("Volume", format!("{}%", self.volume)),
            (if NAMED.contains(&system) { "Xbox button layout" } else { "Swap A and B" }, pick(self.swap, "On", "Off")),
        ];
        if let Some(i) = own_of(system) {
            rows.push((OWN[i].name, OWN[i].picks[self.own[i] as usize].0.into()));
        }
        rows
    }

    fn turn(&mut self, system: &str, row: usize, up: bool) {
        match row {
            0 => self.speed = if up { (self.speed + 1).min(4) } else { (self.speed - 1).max(2) },
            1 => self.exact = !self.exact,
            2 => self.smooth = !self.smooth,
            3 => self.volume = if up { (self.volume + 5).min(100) } else { self.volume.saturating_sub(5) },
            4 => self.swap = !self.swap,
            _ => {
                let Some(i) = own_of(system) else { return };
                self.own[i] = !self.own[i];
                libretro::with(|h| h.choose(OWN[i].option, OWN[i].picks[self.own[i] as usize].1));
            }
        }
    }
}

/// A controller as the game sees it.
fn pad(p: &pads::Pad) -> Pad {
    let to = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0) as i16;
    Pad { held: p.held, sticks: [to(p.left.0), to(-p.left.1), to(p.right.0), to(-p.right.1)] }
}

/// Keeps the processor slow for a game that needs little of it, and lets it go as soon as that isn't enough.
#[derive(Default)]
struct Cool {
    on: bool,
    /// How often it wasn't enough.
    failed: u8,
    spent: Duration,
    frames: u32,
}

impl Cool {
    const WINDOW: u32 = 120;

    /// Takes in how long the game took over a picture, out of the time there is for one.
    fn took(&mut self, t: Duration, period: Duration) {
        if self.on && t > period.mul_f32(0.7) {
            self.failed += 1;
            return self.set(false);
        }
        self.spent += t;
        self.frames += 1;
        if self.frames == Self::WINDOW {
            let mean = self.spent / self.frames;
            (self.spent, self.frames) = Default::default();
            if !self.on && self.failed < 3 && mean < period / 4 {
                self.set(true);
            }
        }
    }

    fn set(&mut self, on: bool) {
        if self.on != on {
            crate::device::cool(on);
        }
        *self = Cool { on, failed: self.failed, ..Default::default() };
    }
}

struct Slot {
    at: i64,
    shot: Option<TextureHandle>,
}

enum Screen {
    Game,
    Menu(usize),
    /// The save picked, whether Save rather than Restore is, and whether to write over it was asked.
    States(usize, bool, bool),
    Discs(usize),
    Settings(usize),
}

struct Player {
    title: String,
    system: String,
    file: PathBuf,
    settings: Settings,
    game: Result<Playing, String>,
    input: Input,
    /// Let go of while paused, when the menu reads them instead.
    controls: Option<Pads>,
    screen: Screen,
    slots: Vec<Option<Slot>>,
    picture: Option<TextureHandle>,
    /// The picture made small, which looks blurred behind the menu.
    blur: Option<TextureHandle>,
    speaker: Option<Speaker>,
    heard: Instant,
    sound: Vec<i16>,
    due: Instant,
    lag: Duration,
    cool: Cool,
    fast: bool,
    /// Asked to fill the screen, or not to.
    resize: bool,
    combo: bool,
    /// Buttons that were down when the game came back, until they're let go.
    mute: [u16; PLAYERS],
    kept: Instant,
    note: Option<(String, Instant)>,
    /// Where the picture is, for touching what's in it.
    at: Rect,
    /// Where the right stick points in it, from 0 to 1, and when that or the mouse last moved.
    spot: Vec2,
    pointed: [Option<Instant>; 2],
    focused: bool,
    /// Paused because something else came to the front.
    away: bool,
    #[cfg(feature = "script")]
    script: crate::script::Script,
}

fn picture(ctx: &Context, name: &str, size: [usize; 2], rgba: &[u8]) -> TextureHandle {
    ctx.load_texture(name, ColorImage::from_rgba_unmultiplied(size, rgba), TextureOptions::LINEAR)
}

/// Asked to close from outside, as Deck does where windows can't be told to.
static CLOSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Everything is kept already, so closing can be at once.
static KEPT_ALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
fn heed() {
    extern "C" fn asked(_: libc::c_int) {
        if KEPT_ALL.load(Relaxed) {
            // SAFETY: allowed in a signal handler.
            unsafe { libc::_exit(0) }
        }
        CLOSE.store(true, Relaxed);
    }
    // SAFETY: the handler only touches atomics.
    unsafe { libc::signal(libc::SIGTERM, asked as extern "C" fn(libc::c_int) as libc::sighandler_t) };
}

/// Keeps the screen on while a game plays: a controller doesn't count as being there.
fn stay_on(on: bool) {
    #[cfg(windows)]
    // SAFETY: a plain call.
    unsafe {
        use windows_sys::Win32::System::Power::*;
        SetThreadExecutionState(if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS });
    }
    #[cfg(not(windows))]
    let _ = on;
}

impl Player {
    fn new(ctx: &Context, title: String, system: String, file: PathBuf, game: Result<Playing>) -> Self {
        let mut input = Input::new(ctx);
        input.focus(game.is_err());
        let mut p = Player {
            title,
            system,
            settings: Settings::read(&file),
            file,
            game: game.map_err(|e| format!("{e:#}")),
            input,
            controls: None,
            screen: Screen::Game,
            slots: vec![],
            picture: None,
            blur: None,
            speaker: None,
            heard: Instant::now() - Duration::from_secs(9),
            sound: vec![],
            due: Instant::now(),
            lag: Duration::ZERO,
            cool: Cool::default(),
            fast: false,
            resize: false,
            combo: false,
            mute: [u16::MAX; PLAYERS],
            kept: Instant::now(),
            note: None,
            at: Rect::NOTHING,
            spot: vec2(0.85, 0.75),
            pointed: [None; 2],
            focused: false,
            away: false,
            #[cfg(feature = "script")]
            script: Default::default(),
        };
        if let Ok(g) = &p.game {
            let slot = |i: usize| {
                let at = std::fs::metadata(g.file(&i.to_string())).ok()?.modified().ok()?;
                let at = at.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
                let shot = image::open(g.file(&format!("{i}.png"))).ok().map(|i| i.into_rgba8());
                let shot = shot.map(|s| picture(ctx, "slot", [s.width() as usize, s.height() as usize], &s));
                Some(Slot { at, shot })
            };
            p.slots = (1..=SLOTS).map(slot).collect();
            let pad = !p.controls.get_or_insert_with(Pads::new).read().is_empty();
            let told = p.game.as_mut().ok().and_then(|g| g.told.take());
            p.say(told.unwrap_or_else(|| if pad { "View + Menu pauses" } else { "Esc pauses" }.into()));
            stay_on(true);
            #[cfg(unix)]
            heed();
        }
        p
    }

    fn say(&mut self, text: impl Into<String>) {
        self.note = Some((text.into(), Instant::now()));
    }

    fn pause(&mut self, ctx: &Context, away: bool) {
        let Ok(g) = &mut self.game else { return };
        if let Err(e) = g.keep("auto") {
            self.note = Some((format!("{e:#}"), Instant::now()));
        } else {
            self.note = None;
        }
        (self.screen, self.away, self.fast, self.speaker) = (Screen::Menu(0), away, false, None);
        self.controls = None;
        let (size, px) = libretro::with(|h| (h.frame.size, h.frame.rgba()));
        if size[0] > 0 {
            let small = image::RgbaImage::from_raw(size[0] as u32, size[1] as u32, px).map(|i| image::imageops::thumbnail(&i, 24, 14));
            self.blur = small.map(|s| picture(ctx, "blur", [24, 14], &s));
        }
        self.input.focus(!away);
        if let Some(w) = self.game.as_ref().ok().and_then(|g| g.write.as_ref()) {
            let _ = w.send(Box::new(|| KEPT_ALL.store(true, Relaxed)));
        }
        stay_on(false);
    }

    fn resume(&mut self) {
        (self.screen, self.away) = (Screen::Game, false);
        (self.due, self.lag, self.mute) = (Instant::now(), Duration::ZERO, [u16::MAX; PLAYERS]);
        self.kept = Instant::now();
        KEPT_ALL.store(false, Relaxed);
        self.input.focus(false);
        stay_on(true);
    }

    fn save(&mut self, i: usize, ctx: &Context) {
        let Ok(g) = &mut self.game else { return };
        KEPT_ALL.store(false, Relaxed);
        match g.keep(&(i + 1).to_string()) {
            Ok(()) => {
                let shot = libretro::with(|h| picture(ctx, "slot", h.frame.size, &h.frame.rgba()));
                if let Some(w) = &g.write {
                    let _ = w.send(Box::new(|| KEPT_ALL.store(true, Relaxed)));
                }
                self.slots[i] = Some(Slot { at: chrono::Utc::now().timestamp(), shot: Some(shot) });
                self.say(if i == 0 { "Saved to main save".into() } else { format!("Saved to slot {}", i + 1) });
            }
            Err(e) => self.say(format!("{e:#}")),
        }
    }

    fn restore(&mut self, i: usize) {
        let Ok(g) = &mut self.game else { return };
        // One just saved may still be on its way to the disk.
        let (done, wait) = channel();
        if let Some(w) = &g.write {
            let _ = w.send(Box::new(move || _ = done.send(())));
            let _ = wait.recv();
        }
        match g.read(&(i + 1).to_string()).map(|(_, disc, state)| g.take(disc, &state)) {
            Ok(true) => self.resume(),
            Ok(false) => self.say("That save is from another version and can't be opened"),
            Err(e) => self.say(format!("{e:#}")),
        }
    }

    fn items(&self) -> Vec<(char, &'static str)> {
        let mut v = vec![(icon::PLAY, "Resume"), (icon::SAVE, "Save"), (icon::HISTORY, "Save states")];
        if self.game.as_ref().is_ok_and(|g| g.core.disc().is_some()) {
            v.push((icon::DISC, "Change disc"));
        }
        v.extend([(icon::TUNE, "Settings"), (icon::EXIT, "Save & exit")]);
        v
    }

    fn act(&mut self, a: Act, ctx: &Context) {
        if self.game.is_err() {
            if matches!(a, Act::Ok | Act::Back) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            return;
        }
        let (items, discs) = (self.items(), self.game.as_ref().ok().and_then(|g| g.core.disc()));
        match (&mut self.screen, a) {
            (Screen::Game, _) => {}
            (Screen::Menu(_), Act::Back | Act::Power) => self.resume(),
            (Screen::Menu(at), Act::Up) => *at = at.saturating_sub(1),
            (Screen::Menu(at), Act::Down) => *at = (*at + 1).min(items.len() - 1),
            (Screen::Menu(at), Act::Ok) => match items[*at].1 {
                "Resume" => self.resume(),
                "Save" => self.save(0, ctx),
                "Save states" => self.screen = Screen::States(0, self.slots[0].is_none(), false),
                "Change disc" => self.screen = Screen::Discs(discs.map_or(0, |d| d.0 as usize)),
                "Settings" => self.screen = Screen::Settings(0),
                _ => ctx.send_viewport_cmd(ViewportCommand::Close),
            },
            (_, Act::Power) => self.resume(),
            (Screen::States(..), Act::Back) => self.screen = Screen::Menu(2),
            (Screen::States(i, save, sure), Act::Left | Act::Right) => {
                *i = if a == Act::Left { i.saturating_sub(1) } else { (*i + 1).min(SLOTS - 1) };
                (*save, *sure) = (*save || self.slots[*i].is_none(), false);
            }
            (Screen::States(i, save, sure), Act::Up | Act::Down) => {
                (*save, *sure) = (a == Act::Down || self.slots[*i].is_none(), false);
            }
            (Screen::States(i, save, sure), Act::Ok) => {
                let i = *i;
                if !*save {
                    self.restore(i);
                } else if self.slots[i].is_some() && !*sure {
                    *sure = true;
                } else {
                    *sure = false;
                    self.save(i, ctx);
                }
            }
            (Screen::Discs(_), Act::Back) => self.screen = Screen::Menu(3),
            (Screen::Discs(at), Act::Up) => *at = at.saturating_sub(1),
            (Screen::Discs(at), Act::Down) => *at = (*at + 1).min(discs.map_or(0, |d| d.1 as usize - 1)),
            (Screen::Discs(at), Act::Ok) => {
                let at = *at as u32;
                if let Ok(g) = &mut self.game {
                    g.core.put_disc(at);
                }
                self.resume();
            }
            (Screen::Settings(_), Act::Back) => self.screen = Screen::Menu(items.len() - 2),
            (Screen::Settings(at), Act::Up) => *at = at.saturating_sub(1),
            (Screen::Settings(at), Act::Down) => *at = (*at + 1).min(self.settings.rows(&self.system).len() - 1),
            (Screen::Settings(at), Act::Left | Act::Right | Act::Ok) => {
                self.settings.turn(&self.system, *at, a != Act::Left);
                self.picture = None;
                if let Err(e) = self.settings.write(&self.file) {
                    self.say(e.to_string());
                }
            }
            _ => {}
        }
    }

    /// The buttons held now, or none if the game was paused.
    fn hold(&mut self, ctx: &Context) -> bool {
        let controls = self.controls.get_or_insert_with(Pads::new);
        let mut pads: Vec<Pad> = controls.read().iter().map(pad).collect();
        controls.check();
        pads.truncate(PLAYERS);
        pads.resize(PLAYERS, Pad::default());
        let held = pads.iter().fold(0, |n, p| n | p.held);
        for (p, mute) in pads.iter_mut().zip(&mut self.mute) {
            *mute &= p.held;
            p.held &= !*mute;
        }
        let first = pads[0].held;
        if first & (SELECT | START) == SELECT | START || first & THUMBS == THUMBS {
            self.pause(ctx, false);
            return false;
        }
        let combo = held & (SELECT | R2) == SELECT | R2;
        if combo && !self.combo {
            self.fast = !self.fast;
        }
        self.combo = combo;
        let stick = !libretro::with(|h| h.sticks);
        let named = NAMED.contains(&&*self.system) != self.settings.swap;
        for p in &mut pads {
            if stick {
                let [x, y, ..] = p.sticks;
                for (on, bit) in [(y < -16000, 4), (y > 16000, 5), (x < -16000, 6), (x > 16000, 7)] {
                    p.held |= (on as u16) << bit;
                }
            }
            if named {
                // B and A, then Y and X.
                p.held = p.held & !0x303 | (p.held & 3) << 8 | p.held >> 8 & 3;
            }
        }
        let pair = PAIR.contains(&&*self.system);
        let (pause, full, tab) = ctx.input(|i| {
            let face = if pair { [Key::Z, Key::S, Key::X, Key::A] } else { [Key::X, Key::Z, Key::S, Key::A] };
            let keys = [
                (face[0], 0), (face[1], 1), (Key::Enter, 3), (Key::ArrowUp, 4), (Key::ArrowDown, 5), (Key::ArrowLeft, 6),
                (Key::ArrowRight, 7), (face[2], 8), (face[3], 9), (Key::Q, 10), (Key::W, 11), (Key::E, 12), (Key::R, 13),
            ];
            pads[0].held |= keys.iter().filter(|k| i.key_down(k.0)).fold(0, |n, k| n | 1 << k.1);
            pads[0].held |= (i.modifiers.shift as u16) << 2;
            (i.key_pressed(Key::Escape) || i.key_pressed(Key::P), i.key_pressed(Key::F), i.key_down(Key::Tab))
        });
        if full {
            self.resize = true;
        }
        if pause {
            self.pause(ctx, false);
            return false;
        }
        if let (Ok(g), false) = (&self.game, NAMED.contains(&&*self.system)) {
            pads.iter_mut().for_each(|p| g.setup.press(p));
        }
        self.touch(ctx, &mut pads[0]);
        libretro::with(|h| h.pads.copy_from_slice(&pads));
        self.speed(tab);
        true
    }

    /// Touches a game's own screen: with a finger or the mouse, or with the right stick, pressed for a tap.
    fn touch(&mut self, ctx: &Context, pad: &mut Pad) {
        const R3: u16 = 1 << 15;
        if !libretro::with(|h| h.touch) || !self.at.is_positive() {
            return;
        }
        let (at, down, moved, dt) = ctx.input(|i| (i.pointer.interact_pos(), i.pointer.primary_down(), i.pointer.delta() != Vec2::ZERO, i.stable_dt.min(0.05)));
        let stick = vec2(pad.sticks[2] as f32, pad.sticks[3] as f32) / 32767.0;
        let tap = pad.held & R3 != 0;
        pad.held &= !R3;
        if stick.length() > 0.2 || tap {
            let shape = vec2(self.at.height() / self.at.width(), 1.0);
            self.spot = (self.spot + stick * stick.length() * shape * dt * 1.2).clamp(Vec2::ZERO, Vec2::splat(1.0));
            self.pointed[0] = Some(Instant::now());
        }
        if moved || down {
            self.pointed[1] = Some(Instant::now());
        }
        let finger = at.filter(|p| down && self.at.contains(*p)).map(|p| (p - self.at.min) / self.at.size());
        let spot = finger.unwrap_or(self.spot);
        let to = |v: f32| ((v * 2.0 - 1.0) * 32767.0) as i16;
        libretro::with(|h| (h.point, h.press) = ([to(spot.x), to(spot.y)], finger.is_some() || tap));
    }

    /// Runs the game past the frames that aren't shown.
    fn speed(&mut self, tab: bool) {
        let Ok(g) = &mut self.game else { return };
        let period = Duration::from_secs_f64(1.0 / g.core.fps);
        let mut skip = if self.fast || tab { self.settings.speed - 1 } else { 0 };
        if skip == 0 && self.lag >= period && self.speaker.as_ref().is_none_or(Speaker::low) {
            // The screen is a little slower than the game, and the sound is about to run out.
            (skip, self.lag) = (1, self.lag - period);
        }
        let quiet = self.fast || tab;
        if quiet {
            self.cool.set(false);
        }
        let from = Instant::now();
        for _ in 0..skip {
            g.core.run(false, !quiet);
        }
        g.core.run(true, !quiet);
        if !quiet {
            self.cool.took(from.elapsed(), period);
        }
    }

    /// Plays until there's a new picture.
    fn play(&mut self, ctx: &Context) {
        if self.kept.elapsed() > EVERY {
            self.kept = Instant::now();
            if let Some(e) = self.game.as_mut().ok().and_then(|g| g.keep("auto").err()) {
                self.say(format!("{e:#}"));
            }
        }
        if self.speaker.as_ref().is_none_or(Speaker::broken) && self.heard.elapsed() > Duration::from_secs(2) {
            (self.speaker, self.heard) = (Speaker::open().ok(), Instant::now());
        }
        // Games that draw every other frame needn't be shown twice.
        for _ in 0..3 {
            let now = Instant::now();
            let Ok(g) = &self.game else { return };
            let period = Duration::from_secs_f64(1.0 / g.core.fps);
            if now < self.due {
                std::thread::sleep(self.due - now);
            } else {
                self.lag = (self.lag + (now - self.due)).min(period * 2);
                self.due = now;
            }
            self.due += period;
            if !self.hold(ctx) {
                return;
            }
            self.sound.clear();
            let (over, fresh) = libretro::with(|h| {
                std::mem::swap(&mut h.sound, &mut self.sound);
                (h.over, h.fresh)
            });
            if let (Some(s), Ok(g)) = (&mut self.speaker, &self.game) {
                s.play(&self.sound, g.core.rate, (self.settings.volume as f32 / 100.0).powi(2));
            }
            if over || CLOSE.load(Relaxed) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            if fresh || over {
                break;
            }
        }
        ctx.request_repaint();
    }

    fn draw(&mut self, ctx: &Context, p: &Painter, full: Rect) {
        let Ok(g) = &self.game else { return };
        let options = if self.settings.smooth { TextureOptions::LINEAR } else { TextureOptions::NEAREST };
        let (size, turns) = libretro::with(|h| {
            if h.frame.size[0] > 0 && (std::mem::take(&mut h.fresh) || self.picture.is_none()) {
                let px = colors(&h.frame);
                let image = ColorImage { size: h.frame.size, pixels: px };
                match &mut self.picture {
                    Some(t) => t.set(image, options),
                    None => self.picture = Some(ctx.load_texture("game", image, options)),
                }
            }
            (h.frame.size, h.turns)
        });
        let Some(t) = &self.picture else { return };
        let aspect = g.core.aspect();
        let mut r = fit(full, vec2(aspect, 1.0));
        if self.settings.exact {
            let dot = 1.0 / ctx.pixels_per_point();
            let lines = size[if turns % 2 == 1 { 0 } else { 1 }] as f32 * dot;
            let h = (r.height() / lines).floor().max(1.0) * lines;
            r = Rect::from_center_size(full.center(), vec2(h * aspect, h));
            // On whole pixels, or every line would blur or double.
            r = r.translate(((r.min / dot).round() * dot) - r.min);
        }
        self.at = r;
        let mut mesh = Mesh::with_texture(t.id());
        let uv = [pos2(0.0, 0.0), pos2(1.0, 0.0), pos2(1.0, 1.0), pos2(0.0, 1.0)];
        for (i, at) in [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].into_iter().enumerate() {
            mesh.vertices.push(epaint::Vertex { pos: at, uv: uv[(i + turns as usize) % 4], color: Color32::WHITE });
        }
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        p.add(mesh);
        if self.pointed[0].is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            let at = r.min + self.spot * r.size();
            p.circle(at, 7.0, Color32::from_white_alpha(170), Stroke::new(2.0, Color32::from_black_alpha(200)));
        }
    }

    fn paused(&mut self, ui: &mut Ui, full: Rect) -> Option<Act> {
        let p = ui.painter().clone();
        if let Some(b) = &self.blur {
            image(&p, b, full, 0.0);
        }
        p.rect_filled(full, 0.0, Color32::from_black_alpha(199));
        let mid = full.center().x;
        let wide = full.width() - 80.0;
        let g = p.layout_no_wrap(self.title.clone(), bold(24.0), TEXT).size().x.min(wide);
        line(&p, pos2(mid - g / 2.0, full.top() + 36.0), &self.title, bold(24.0), TEXT, wide);
        let what = match self.screen {
            Screen::States(..) => "Save states",
            Screen::Discs(_) => "Change disc",
            Screen::Settings(_) => "Settings",
            _ => "Paused",
        };
        p.text(pos2(mid, full.top() + 70.0), Align2::CENTER_TOP, what, plain(15.0), TEXT_2);
        let mut hit = None;
        let click = |ui: &Ui, r: Rect, id: (&str, usize)| ui.interact(r, Id::new(id), Sense::click()).clicked();
        let area = Rect::from_min_max(pos2(full.left(), full.top() + 100.0), pos2(full.right(), full.bottom() - FOOT));
        let row = |n: usize, i: usize, w: f32| {
            let h = ((area.height() - 10.0) / n as f32 - 10.0).min(52.0);
            let top = area.center().y - (n as f32 * (h + 10.0) - 10.0) / 2.0;
            Rect::from_min_size(pos2(mid - w / 2.0, top + i as f32 * (h + 10.0)), vec2(w, h))
        };
        match &mut self.screen {
            Screen::Game => {}
            Screen::Menu(_) | Screen::Discs(_) => {
                let menu = matches!(self.screen, Screen::Menu(_));
                let names: Vec<(char, String)> = match self.screen {
                    Screen::Menu(_) => self.items().into_iter().map(|(i, n)| (i, n.into())).collect(),
                    _ => {
                        let n = self.game.as_ref().ok().and_then(|g| g.core.disc()).map_or(0, |d| d.1);
                        (1..=n).map(|i| (icon::DISC, format!("Disc {i}"))).collect()
                    }
                };
                let (Screen::Menu(at) | Screen::Discs(at)) = &mut self.screen else { return None };
                for (i, (pic, name)) in names.iter().enumerate() {
                    let r = row(names.len(), i, 320.0);
                    // Leaving is set apart from the rest.
                    let (on, last) = (i == *at, menu && i + 1 == names.len());
                    let color = if on { BG } else if last { TEXT_2 } else { TEXT };
                    if on || !last {
                        p.rect_filled(r, 10.0, if on { ACCENT } else { SURFACE_3 });
                    }
                    let g = p.layout_no_wrap(name.clone(), bold(16.0), color);
                    let left = r.center().x - (g.size().x + 26.0) / 2.0;
                    menu::icon(&p, pos2(left + 9.0, r.center().y), *pic, 18.0, color);
                    p.galley(pos2(left + 26.0, r.center().y - g.size().y / 2.0), g, color);
                    if click(ui, r, ("menu", i)) {
                        (*at, hit) = (i, Some(Act::Ok));
                    }
                }
            }
            Screen::Settings(at) => {
                let rows = self.settings.rows(&self.system);
                for (i, (name, value)) in rows.iter().enumerate() {
                    let r = row(rows.len(), i, 460.0);
                    let on = i == *at;
                    p.rect_filled(r, 10.0, if on { ACCENT } else { SURFACE_3 });
                    let color = if on { BG } else { TEXT };
                    p.text(r.left_center() + vec2(18.0, 0.0), Align2::LEFT_CENTER, name, bold(16.0), color);
                    let value = if on { format!("‹  {value}  ›") } else { value.clone() };
                    p.text(r.right_center() - vec2(18.0, 0.0), Align2::RIGHT_CENTER, value, plain(16.0), color);
                    let tap = ui.interact(r, Id::new(("set", i)), Sense::click());
                    if let (true, Some(to)) = (tap.clicked(), tap.interact_pointer_pos()) {
                        (*at, hit) = (i, Some(if to.x > r.right() - 60.0 || to.x < r.center().x { Act::Right } else { Act::Left }));
                    }
                }
            }
            Screen::States(at, save, sure) => {
                let gap = 16.0;
                let w = ((full.width() - GUTTER * 2.0 - gap * 4.0) / 5.0).min(240.0);
                let (left, h) = (mid - (w * 5.0 + gap * 4.0) / 2.0, w / 1.5);
                let top = area.center().y - (h + 160.0) / 2.0;
                let hint = "Your place is also kept automatically every minute and whenever you pause.";
                p.text(pos2(mid, area.top() + 4.0), Align2::CENTER_TOP, hint, plain(14.0), TEXT_3);
                for (i, s) in self.slots.iter().enumerate() {
                    let r = Rect::from_min_size(pos2(left + i as f32 * (w + gap), top), vec2(w, h));
                    p.rect_filled(r, 10.0, SURFACE_2);
                    match s.as_ref().map(|s| &s.shot) {
                        Some(Some(t)) => image(&p, t, fit(r, t.size_vec2()), 4.0),
                        Some(None) => centered(&p, r, "No preview", plain(14.0), TEXT_3),
                        None => centered(&p, r, "Empty", plain(14.0), TEXT_3),
                    }
                    if i == *at {
                        ring(&p, r, 10.0);
                    }
                    let name = if i == 0 { "Main save".into() } else { format!("Slot {}", i + 1) };
                    line(&p, r.left_bottom() + vec2(0.0, 12.0), &name, bold(15.0), TEXT, w);
                    let when = s.as_ref().map_or(String::new(), |s| crate::cloud::ago(s.at));
                    line(&p, r.left_bottom() + vec2(0.0, 33.0), &when, plain(13.0), TEXT_3, w);
                    if click(ui, r, ("slot", i)) {
                        (*at, *save, *sure) = (i, s.is_none(), false);
                    }
                }
                let full_one = self.slots[*at].is_some();
                for (i, name) in ["Restore save", if *sure { "Overwrite?" } else { "Save" }].into_iter().enumerate() {
                    let r = Rect::from_min_size(pos2(mid - 160.0, top + h + 68.0 + i as f32 * 54.0), vec2(320.0, 46.0));
                    let (on, can) = (*save == (i == 1), i == 1 || full_one);
                    p.rect_filled(r, 10.0, if on { ACCENT } else { SURFACE_3 });
                    centered(&p, r, name, bold(16.0), if on { BG } else if can { TEXT } else { TEXT_3.gamma_multiply(0.5) });
                    if can && click(ui, r, ("do", i)) {
                        if !on {
                            (*save, *sure) = (i == 1, false);
                        }
                        hit = Some(Act::Ok);
                    }
                }
            }
        }
        let keys: &[[&str; 3]] = match self.screen {
            Screen::Menu(_) => &[["A", "Enter", "Select"], ["B", "Esc", "Resume"]],
            Screen::Settings(_) => &[["LS", "← →", "Change"], ["B", "Esc", "Back"]],
            _ => &[["A", "Enter", "Select"], ["B", "Esc", "Back"]],
        };
        foot(&p, full, keys, self.input.pad, self.note.as_ref().map(|n| &*n.0));
        hit
    }
}

fn colors(f: &libretro::Frame) -> Vec<Color32> {
    let pair = |p: &[u8]| u16::from_ne_bytes([p[0], p[1]]);
    // Five or six bits stretched to eight, so white stays white.
    let five = |v: u16| ((v & 31) << 3 | (v & 31) >> 2) as u8;
    let six = |v: u16| ((v & 63) << 2 | (v & 63) >> 4) as u8;
    match f.pixels {
        Pixels::Xrgb8888 => f.data.chunks_exact(4).map(|p| Color32::from_rgb(p[2], p[1], p[0])).collect(),
        Pixels::Rgb565 => f.data.chunks_exact(2).map(pair).map(|v| Color32::from_rgb(five(v >> 11), six(v >> 5), five(v))).collect(),
        Pixels::Rgb1555 => f.data.chunks_exact(2).map(pair).map(|v| Color32::from_rgb(five(v >> 10), five(v >> 5), five(v))).collect(),
    }
}

impl eframe::App for Player {
    #[cfg(feature = "script")]
    fn raw_input_hook(&mut self, _: &Context, raw: &mut RawInput) {
        raw.events.extend(self.script.pressed());
    }

    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        #[cfg(feature = "script")]
        for a in self.script.step(ctx) {
            self.act(a, ctx);
        }
        let focused = ctx.input(|i| i.focused);
        if focused != self.focused {
            self.focused = focused;
            match self.screen {
                Screen::Game if !focused && !cfg!(feature = "script") => self.pause(ctx, true),
                Screen::Game => {}
                _ if focused && self.away => self.resume(),
                _ => self.input.focus(focused),
            }
        }
        let playing = matches!(self.screen, Screen::Game) && self.game.is_ok();
        if playing {
            self.play(ctx);
        } else {
            for a in self.input.acts(ctx, false) {
                self.act(a, ctx);
            }
            if matches!(self.screen, Screen::Game) && self.game.is_ok() {
                ctx.request_repaint();
            }
        }
        if self.note.as_ref().is_some_and(|n| n.1.elapsed() > Duration::from_secs(4)) {
            self.note = None;
        } else if let Some(n) = &self.note {
            ctx.request_repaint_after(Duration::from_secs(4).saturating_sub(n.1.elapsed()) + Duration::from_millis(20));
        }
        if std::mem::take(&mut self.resize) {
            crate::full::toggle(ctx, frame);
        }
        crate::full::margin(ctx);
        CentralPanel::default().frame(Frame::NONE.fill(Color32::BLACK)).show(ctx, |ui| {
            let full = ui.max_rect();
            let p = ui.painter().clone();
            if let Err(e) = &self.game {
                p.text(full.center(), Align2::CENTER_BOTTOM, format!("{} couldn't start", self.title), bold(20.0), TEXT);
                let g = p.layout(e.clone(), plain(15.0), TEXT_2, full.width() * 0.7);
                p.galley(full.center() + vec2(-g.size().x / 2.0, 12.0), g, TEXT_2);
                foot(&p, full, &[["B", "Esc", "Back"]], self.input.pad, None);
                if ui.interact(full, Id::new("back"), Sense::click()).clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                return;
            }
            if !matches!(self.screen, Screen::Game) {
                if let Some(a) = self.paused(ui, full) {
                    self.act(a, ctx);
                    ctx.request_repaint();
                }
                return;
            }
            let mouse = self.pointed[1].is_some_and(|t| t.elapsed() < Duration::from_secs(3));
            ctx.set_cursor_icon(if mouse { CursorIcon::Default } else { CursorIcon::None });
            self.draw(ctx, &p, full);
            let chip = |text: &str, at: Pos2, side: Align2| {
                let g = p.layout_no_wrap(text.into(), bold(14.0), TEXT);
                let r = side.anchor_size(at, g.size() + vec2(24.0, 14.0));
                p.rect_filled(r, 10.0, Color32::from_black_alpha(190));
                p.galley(r.center() - g.size() / 2.0, g, TEXT);
            };
            if self.fast || ctx.input(|i| i.key_down(Key::Tab)) {
                chip(&format!("{}×", self.settings.speed), full.right_top() + vec2(-16.0, 16.0), Align2::RIGHT_TOP);
            }
            if let Some((n, _)) = &self.note {
                chip(n, full.center_bottom() - vec2(0.0, 24.0), Align2::CENTER_BOTTOM);
            }
        });
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        crate::running::hide();
        self.speaker = None;
        if let Ok(g) = &mut self.game {
            g.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_of_all_saves_is_the_one_to_go_on_from() {
        let at = |s: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(s));
        assert_eq!(latest(at(5), &[None, None]), None);
        assert_eq!(latest(at(5), &[at(4), at(5)]), None);
        assert_eq!(latest(at(5), &[at(9), at(7), None]), Some(0));
        assert_eq!(latest(None, &[None, at(1)]), Some(1));
    }

    #[test]
    fn a_place_that_does_not_open_never_replaces_another() {
        let dir = std::env::temp_dir().join(format!("deck-spare-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut seen = Vec::new();
        for _ in 0..SLOTS + 2 {
            seen.push(spare(&dir, "game").unwrap());
            std::fs::write(dir.join(format!("game.{}", seen.last().unwrap())), "").unwrap();
        }
        assert_eq!((&seen[0][..], &seen[SLOTS][..], &seen[SLOTS + 1][..]), ("1", "old1", "old2"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
