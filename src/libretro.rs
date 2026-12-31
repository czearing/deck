//! Runs a libretro core: an emulator without a window, menus or settings of its own. No system needs code
//! here. One core runs per process.
use crate::gpu::{Ask, Gpu};
use crate::setup::Setup;
use anyhow::{bail, ensure, Context, Result};
use libloading::Library;
use std::collections::HashMap;
use std::ffi::{c_char, c_uint, c_void, CStr, CString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Geometry {
    size: [c_uint; 2],
    most: [c_uint; 2],
    aspect: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Av {
    geometry: Geometry,
    fps: f64,
    rate: f64,
}

#[repr(C)]
struct Info {
    name: *const c_char,
    version: *const c_char,
    exts: *const c_char,
    by_path: bool,
    keeps_zip: bool,
}

#[repr(C)]
struct Content {
    path: *const c_char,
    data: *const c_void,
    size: usize,
    meta: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Discs {
    eject: Option<unsafe extern "C" fn(bool) -> bool>,
    ejected: Option<unsafe extern "C" fn() -> bool>,
    at: Option<unsafe extern "C" fn() -> c_uint>,
    put: Option<unsafe extern "C" fn(c_uint) -> bool>,
    count: Option<unsafe extern "C" fn() -> c_uint>,
    replace: *const c_void,
    add: *const c_void,
}
// SAFETY: these point at code in the core, which is never unloaded.
unsafe impl Send for Discs {}

#[repr(C)]
struct Variable {
    key: *const c_char,
    value: *const c_char,
}

/// How a frame's pixels are laid out.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Pixels {
    #[default]
    Rgb1555,
    Xrgb8888,
    Rgb565,
}

impl Pixels {
    pub fn bytes(self) -> usize {
        if self == Pixels::Xrgb8888 { 4 } else { 2 }
    }
}

/// The picture as the core last drew it, without gaps between rows.
#[derive(Default)]
pub struct Frame {
    pub data: Vec<u8>,
    pub size: [usize; 2],
    pub pixels: Pixels,
}

impl Frame {
    /// Nothing but black.
    pub fn dark(&self) -> bool {
        match self.pixels {
            // The fourth byte is unused, and can hold anything.
            Pixels::Xrgb8888 => self.data.chunks_exact(4).all(|p| p[..3] == [0; 3]),
            _ => self.data.iter().all(|b| *b == 0),
        }
    }

    pub fn rgba(&self) -> Vec<u8> {
        let wide = |v: u16, n: u32| (v as u32 * 255 / ((1 << n) - 1)) as u8;
        match self.pixels {
            Pixels::Xrgb8888 => self.data.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect(),
            kind => {
                let one = |p: &[u8]| {
                    let v = u16::from_ne_bytes([p[0], p[1]]);
                    match kind {
                        Pixels::Rgb565 => [wide(v >> 11, 5), wide(v >> 5 & 63, 6), wide(v & 31, 5), 255],
                        _ => [wide(v >> 10 & 31, 5), wide(v >> 5 & 31, 5), wide(v & 31, 5), 255],
                    }
                };
                self.data.chunks_exact(2).flat_map(one).collect()
            }
        }
    }
}

/// One player's controller: a bit for each button, in libretro's order, and both sticks.
#[derive(Clone, Copy, Default)]
pub struct Pad {
    pub held: u16,
    pub sticks: [i16; 4],
}

/// Where a zip is unpacked to while its game is open.
pub const OPEN: &str = "open";

pub const PLAYERS: usize = 4;

/// What the core asks for and hands over while it runs.
#[derive(Default)]
pub struct Host {
    pub frame: Frame,
    /// The picture has changed since this was last cleared.
    pub fresh: bool,
    pub sound: Vec<i16>,
    pub pads: [Pad; PLAYERS],
    /// The core reads the left stick, so it isn't a second D-pad.
    pub sticks: bool,
    /// Where the screen is touched, from -32767 to 32767 across the whole picture, and whether it is.
    pub point: [i16; 2],
    pub press: bool,
    /// The core has a screen to touch.
    pub touch: bool,
    /// Whether the next frame's picture and sound are wanted.
    pub wants: [bool; 2],
    /// Quarter turns to the left.
    pub turns: u32,
    pub over: bool,
    pub said: String,
    av: Av,
    retimed: bool,
    pixels: Pixels,
    options: HashMap<CString, CString>,
    /// What to choose instead of the core's defaults, where it has that choice.
    set: HashMap<String, String>,
    changed: bool,
    discs: Option<Discs>,
    gpu: Option<Gpu>,
    /// It asked for a way to draw that isn't here.
    refused: bool,
    folders: [CString; 2],
}

impl Host {
    /// Changes one of the core's options while it runs.
    pub fn choose(&mut self, key: &str, value: &str) {
        let (Ok(key), Ok(value)) = (CString::new(key), CString::new(value)) else { return };
        // The core may still hold on to the old one.
        std::mem::forget(self.options.insert(key, value));
        self.changed = true;
    }
}

static HOST: Mutex<Option<Host>> = Mutex::new(None);

fn host<T>(f: impl FnOnce(&mut Host) -> T) -> T {
    let mut h: MutexGuard<Option<Host>> = HOST.lock().unwrap_or_else(|e| e.into_inner());
    f(h.get_or_insert_with(Default::default))
}

unsafe extern "C" fn environment(what: c_uint, data: *mut c_void) -> bool {
    unsafe fn put<T>(data: *mut c_void, v: T) -> bool {
        if !data.is_null() {
            data.cast::<T>().write(v);
        }
        true
    }
    let text = |p: *const c_char| CStr::from_ptr(p).to_owned();
    match what & 0xffff {
        1 => host(|h| h.turns = *data.cast::<c_uint>() % 4),
        3 | 51 => return what & 0xffff == 51 || put(data, true),
        6 => host(|h| h.said = text(*data.cast::<*const c_char>()).to_string_lossy().into_owned()),
        7 => host(|h| h.over = true),
        9 => return put(data, host(|h| h.folders[0].as_ptr())),
        30 | 31 => return put(data, host(|h| h.folders[1].as_ptr())),
        10 => {
            let kind = match *data.cast::<c_uint>() {
                0 => Pixels::Rgb1555,
                1 => Pixels::Xrgb8888,
                2 => Pixels::Rgb565,
                _ => return false,
            };
            host(|h| h.pixels = kind);
        }
        13 => host(|h| h.discs = (!data.is_null()).then(|| *data.cast::<Discs>())),
        14 => {
            return host(|h| {
                let fits = h.gpu.as_mut().is_some_and(|g| g.take(&mut *data.cast::<Ask>()));
                h.refused |= !fits;
                fits
            })
        }
        15 => {
            let v = &mut *data.cast::<Variable>();
            let key = text(v.key);
            // What's kept is never changed or dropped, so the core can hold on to it.
            v.value = host(|h| h.options.get(&key).map_or(std::ptr::null(), |v| v.as_ptr()));
            return !v.value.is_null();
        }
        16 => {
            let mut at = data.cast::<Variable>();
            while !at.is_null() && !(*at).key.is_null() {
                // "What it's called; usual|other|other"
                let (key, all) = (text((*at).key), text((*at).value).to_string_lossy().into_owned());
                let all: Vec<&str> = all.split_once("; ").map_or("", |v| v.1).split('|').collect();
                host(|h| {
                    let set = h.set.get(&*key.to_string_lossy()).map(String::as_str).filter(|v| all.contains(v));
                    let value = CString::new(set.unwrap_or(all[0])).unwrap_or_default();
                    h.options.entry(key).or_insert(value);
                });
                at = at.add(1);
            }
        }
        17 => return put(data, host(|h| std::mem::take(&mut h.changed))),
        27 => return put(data, log as unsafe extern "C" fn(c_uint, *const c_char)),
        32 => host(|h| (h.av, h.retimed) = (*data.cast::<Av>(), true)),
        37 => host(|h| h.av.geometry = *data.cast::<Geometry>()),
        39 => return put(data, 0 as c_uint),
        47 => return put(data, host(|h| h.wants[0] as i32 | (h.wants[1] as i32) << 1)),
        49 => return put(data, host(|h| !h.wants[1])),
        8 | 11 | 18 | 34 | 35 | 36 => {}
        _ => return false,
    }
    true
}

unsafe extern "C" fn video(data: *const c_void, w: c_uint, h: c_uint, pitch: usize) {
    // Nothing given means the same picture again.
    if data.is_null() || w == 0 || h == 0 {
        return;
    }
    let (w, h) = (w as usize, h as usize);
    host(|host| {
        if !host.wants[0] {
            return;
        }
        // This is how it says that it drew with the graphics chip.
        let (data, pitch, pixels, upward) = if data as isize == -1 {
            let Some((read, upward)) = host.gpu.as_mut().and_then(|g| g.picture([w, h])) else { return };
            (read.as_ptr(), w * 4, Pixels::Xrgb8888, upward)
        } else {
            (data.cast::<u8>(), pitch, host.pixels, false)
        };
        let row = w * pixels.bytes();
        let f = &mut host.frame;
        if f.size != [w, h] || f.pixels != pixels {
            (f.size, f.pixels) = ([w, h], pixels);
            f.data = vec![0; row * h];
            host.fresh = true;
        }
        for (y, to) in f.data.chunks_exact_mut(row).enumerate() {
            let y = if upward { h - 1 - y } else { y };
            let from = std::slice::from_raw_parts(data.add(y * pitch), row);
            if from != to {
                to.copy_from_slice(from);
                host.fresh = true;
            }
        }
    });
}

unsafe extern "C" fn sample(left: i16, right: i16) {
    host(|h| h.sound.extend([left, right]));
}

unsafe extern "C" fn samples(data: *const i16, frames: usize) -> usize {
    if !data.is_null() {
        host(|h| h.sound.extend_from_slice(std::slice::from_raw_parts(data, frames * 2)));
    }
    frames
}

unsafe extern "C" fn poll() {}

/// Some cores can't do without. What they print has more to it, which is left alone.
unsafe extern "C" fn log(_: c_uint, _: *const c_char) {}

unsafe extern "C" fn state(port: c_uint, device: c_uint, index: c_uint, id: c_uint) -> i16 {
    host(|h| {
        let Some(pad) = h.pads.get(port as usize).copied() else { return 0 };
        match (device & 0xff, index, id) {
            (1, _, 256) => pad.held as i16,
            (1, _, 0..16) => (pad.held >> id & 1) as i16,
            (5, 0 | 1, 0 | 1) => {
                h.sticks |= index == 0;
                pad.sticks[(index * 2 + id) as usize]
            }
            (5, 2, 0..16) => (pad.held >> id & 1) as i16 * i16::MAX,
            (6, 0, 0..4) if port == 0 => {
                h.touch = true;
                [h.point[0], h.point[1], h.press as i16, h.press as i16][id as usize]
            }
            _ => 0,
        }
    })
}

type Call = unsafe extern "C" fn();

/// Lets the core draw with the graphics chip for as long as `f` takes. Some do when a state is kept or put back too.
fn drawing<T>(f: impl FnOnce() -> T) -> T {
    let swap = |to: fn(&mut Gpu)| host(|h| h.gpu.as_mut().map(to));
    swap(Gpu::begin);
    let t = f();
    swap(Gpu::end);
    t
}

/// The kinds of memory a cartridge keeps, and the file each goes in.
pub const KEPT: [(c_uint, &str); 2] = [(0, "srm"), (1, "rtc")];

pub struct Core {
    run: Call,
    reset: Call,
    unload: Call,
    end: Call,
    size: unsafe extern "C" fn() -> usize,
    save: unsafe extern "C" fn(*mut c_void, usize) -> bool,
    load: unsafe extern "C" fn(*const c_void, usize) -> bool,
    memory: unsafe extern "C" fn(c_uint) -> *mut u8,
    memory_size: unsafe extern "C" fn(c_uint) -> usize,
    pub fps: f64,
    pub rate: f64,
    /// Only takes states of its own size.
    exact: bool,
    mupen: bool,
    melon: bool,
    /// Where it keeps the game's own save, for one that doesn't hand that over.
    pub file: Option<PathBuf>,
    /// Cores may go on reading the game from where they were given it.
    _game: (CString, Vec<u8>),
}

impl Core {
    /// Opens a game. `system` is where BIOS files are, and `own` where a core puts files of its own.
    pub fn open(core: &Path, game: &Path, system: &Path, own: &Path, setup: &mut Setup, gl: Option<Arc<eframe::glow::Context>>) -> Result<Core> {
        let path = |p: &Path| CString::new(p.to_string_lossy().as_bytes()).context("That name can't be used");
        let (folders, mut set) = ([path(system)?, path(own)?], std::mem::take(&mut setup.options));
        // A frame around the game only makes it smaller.
        set.insert("mgba_sgb_borders".into(), "OFF".into());
        set.entry("melonds_touch_mode".into()).or_insert("Touch".into());
        host(|h| (h.wants, h.folders, h.set, h.gpu) = ([true; 2], folders, set, gl.map(Gpu::new)));
        // SAFETY: these are libretro's functions with their documented types, in the order it asks for.
        unsafe {
            // Never unloaded: it ends with the process.
            let lib: &'static Library = Box::leak(Box::new(Library::new(core).context("The emulator couldn't be opened")?));
            macro_rules! get {
                ($name:literal) => {
                    *lib.get(concat!("retro_", $name, "\0").as_bytes()).context("That isn't a libretro core")?
                };
            }
            let set: unsafe extern "C" fn(unsafe extern "C" fn(c_uint, *mut c_void) -> bool) = get!("set_environment");
            set(environment);
            let set: unsafe extern "C" fn(unsafe extern "C" fn(*const c_void, c_uint, c_uint, usize)) = get!("set_video_refresh");
            set(video);
            let set: unsafe extern "C" fn(unsafe extern "C" fn(i16, i16)) = get!("set_audio_sample");
            set(sample);
            let set: unsafe extern "C" fn(unsafe extern "C" fn(*const i16, usize) -> usize) = get!("set_audio_sample_batch");
            set(samples);
            let set: unsafe extern "C" fn(Call) = get!("set_input_poll");
            set(poll);
            let set: unsafe extern "C" fn(unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint) -> i16) = get!("set_input_state");
            set(state);
            let init: Call = get!("init");
            init();
            let about: unsafe extern "C" fn(*mut Info) = get!("get_system_info");
            let mut info = Info { name: std::ptr::null(), version: std::ptr::null(), exts: std::ptr::null(), by_path: false, keeps_zip: false };
            about(&mut info);
            let exts = if info.exts.is_null() { "".into() } else { CStr::from_ptr(info.exts).to_string_lossy().to_lowercase() };
            let exts: Vec<&str> = exts.split('|').collect();

            let mut at = game.to_path_buf();
            let mut data = Vec::new();
            let zip = game.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
            if zip && !info.keeps_zip && !exts.contains(&"zip") {
                (at, data) = unzip(game, &exts, info.by_path.then_some(&*own.join(OPEN)))?;
            } else if !info.by_path {
                data = std::fs::read(game).context("The game's file couldn't be read")?;
            }
            if let Some(rom) = setup.rom.take().filter(|_| !info.by_path) {
                data = rom;
            }
            let ds = core.to_string_lossy().contains("melonds_");
            let ending = setup.save.as_deref().or(ds.then_some("sav"));
            let file = ending.map(|e| own.join(format!("{}.{e}", at.file_stem().unwrap_or_default().to_string_lossy())));
            if let Some(f) = &file {
                let srm = own.join(format!("{}.{}", game.file_stem().unwrap_or_default().to_string_lossy(), KEPT[0].1));
                if srm.exists() {
                    std::fs::copy(srm, f).context("The game's save couldn't be read")?;
                } else if ds && f.exists() {
                    std::fs::remove_file(f)?;
                }
            }
            let name = path(&at)?;
            let content = Content {
                path: name.as_ptr(),
                data: if data.is_empty() { std::ptr::null() } else { data.as_ptr().cast() },
                size: data.len(),
                meta: std::ptr::null(),
            };
            let load: unsafe extern "C" fn(*const Content) -> bool = get!("load_game");
            let opened = load(&content);
            let (refused, said) = host(|h| (h.refused, std::mem::take(&mut h.said)));
            if !opened {
                ensure!(!refused, "This one needs an emulator of its own");
                bail!(if said.is_empty() { "The game couldn't be opened. It may need a BIOS file, or be damaged.".into() } else { said });
            }
            if let Some(device) = setup.device {
                let plug: unsafe extern "C" fn(c_uint, c_uint) = get!("set_controller_port_device");
                plug(0, device);
            }
            let timing: unsafe extern "C" fn(*mut Av) = get!("get_system_av_info");
            let mut av = Av::default();
            timing(&mut av);
            let ready = host(|h| {
                h.av = av;
                h.gpu.as_mut().and_then(|g| g.make(av.geometry.most.map(|v| v as usize)))
            });
            if let Some(ready) = ready {
                drawing(|| ready());
            }
            Ok(Core {
                run: get!("run"),
                reset: get!("reset"),
                unload: get!("unload_game"),
                end: get!("deinit"),
                size: get!("serialize_size"),
                save: get!("serialize"),
                load: get!("unserialize"),
                memory: get!("get_memory_data"),
                memory_size: get!("get_memory_size"),
                fps: if av.fps > 1.0 { av.fps } else { 60.0 },
                rate: if av.rate > 1.0 { av.rate } else { 44100.0 },
                exact: core.to_string_lossy().contains("fbneo"),
                mupen: core.to_string_lossy().contains("mupen64plus_next"),
                melon: core.to_string_lossy().contains("melonds"),
                file,
                _game: (name, data),
            })
        }
    }

    /// Plays one frame.
    pub fn run(&mut self, picture: bool, sound: bool) {
        host(|h| h.wants = [picture, sound]);
        // SAFETY: a game is loaded, and this is the thread that loaded it.
        drawing(|| unsafe { (self.run)() });
        host(|h| {
            if !sound {
                h.sound.clear();
            }
            if std::mem::take(&mut h.retimed) && h.av.fps > 1.0 && h.av.rate > 1.0 {
                (self.fps, self.rate) = (h.av.fps, h.av.rate);
            }
        });
    }

    /// Starts the game over, as a state it couldn't take may have been half read.
    pub fn reset(&mut self) {
        // SAFETY: a game is loaded, and this is the thread that loaded it.
        drawing(|| unsafe { (self.reset)() });
    }

    pub fn state(&self) -> Option<Vec<u8>> {
        // SAFETY: the buffer is as big as the core asked for.
        unsafe {
            let mut b = vec![0u8; (self.size)()];
            (!b.is_empty() && drawing(|| (self.save)(b.as_mut_ptr().cast(), b.len()))).then_some(b)
        }
    }

    pub fn restore(&mut self, state: &[u8]) -> bool {
        // FinalBurn Neo doesn't check, and can hang on one from another version.
        // SAFETY: a plain call.
        if self.exact && state.len() != unsafe { (self.size)() } {
            return false;
        }
        if self.mupen && !mupen_takes(state) {
            return false;
        }
        if self.melon && !self.state().is_some_and(|own| melon_takes(state, &own)) {
            return false;
        }
        // SAFETY: the core checks what it's given, and is told how long it is.
        drawing(|| unsafe { (self.load)(state.as_ptr().cast(), state.len()) })
    }

    /// What the cartridge or memory card holds now.
    pub fn kept(&mut self, kind: c_uint) -> &mut [u8] {
        // SAFETY: the core owns this much memory there while the game is loaded.
        unsafe {
            let (at, size) = ((self.memory)(kind), (self.memory_size)(kind));
            if at.is_null() || size == 0 { &mut [] } else { std::slice::from_raw_parts_mut(at, size) }
        }
    }

    pub fn aspect(&self) -> f32 {
        host(|h| {
            let [w, y] = h.frame.size.map(|v| v.max(1) as f32);
            match h.av.geometry.aspect {
                a if a > 0.0 => a,
                _ if h.turns % 2 == 1 => y / w,
                _ => w / y,
            }
        })
    }

    /// Which disc is in, out of how many.
    pub fn disc(&self) -> Option<(u32, u32)> {
        let d = host(|h| h.discs)?;
        // SAFETY: the core gave these to be called between frames.
        unsafe { Some((d.at?(), d.count?())).filter(|d| d.1 > 1) }
    }

    pub fn put_disc(&mut self, at: u32) {
        let Some(Discs { eject: Some(eject), put: Some(put), .. }) = host(|h| h.discs) else { return };
        // SAFETY: as above.
        unsafe {
            eject(true);
            put(at);
            eject(false);
        }
    }

    /// Lets the core write what it keeps in files of its own.
    pub fn close(&mut self) {
        // SAFETY: nothing of the core's is used after this.
        unsafe {
            (self.unload)();
            (self.end)();
        }
    }
}

/// Everything shared with the core, for as long as `f` takes. The core mustn't be run meanwhile.
pub fn with<T>(f: impl FnOnce(&mut Host) -> T) -> T {
    host(f)
}

/// Whether Mupen64Plus-Next can read this place. It crashes on those of ParaLLEl N64, which only counts up in the last byte.
fn mupen_takes(state: &[u8]) -> bool {
    let version = state.strip_prefix(b"M64+SAVE").and_then(|v| v.first_chunk::<4>()).map(|v| u32::from_be_bytes(*v));
    version.is_some_and(|v| v > 0x10000 && v & 0xff == 0)
}

/// Whether melonDS can read this place: whole, and of the version it writes itself. It says it loaded any other too, and
/// starts the game over.
fn melon_takes(state: &[u8], own: &[u8]) -> bool {
    let size = |b: &[u8]| b.get(8..12).and_then(|v| v.try_into().ok()).map(u32::from_le_bytes);
    state.starts_with(b"MELN") && state.get(..8) == own.get(..8) && size(state).is_some_and(|n| n as usize == state.len())
}

/// The game inside a zip, unpacked to `to` with everything beside it when the core reads it from disk by itself.
fn unzip(path: &Path, exts: &[&str], to: Option<&Path>) -> Result<(PathBuf, Vec<u8>)> {
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(path)?))?;
    // A disc's list of tracks says more than the tracks do.
    let rank = |name: &str| {
        let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
        let first = ["m3u", "cue", "ccd"].iter().position(|e| *e == ext).unwrap_or(3);
        exts.contains(&ext.as_str()).then_some(first)
    };
    let name = zip.file_names().filter_map(|n| Some((rank(n)?, n))).min().context("There's no game in that zip")?.1.to_string();
    if let Some(to) = to {
        zip.extract(to)?;
        return Ok((to.join(name), Vec::new()));
    }
    let mut f = zip.by_name(&name)?;
    let mut b = Vec::with_capacity(f.size() as usize);
    f.read_to_end(&mut b)?;
    Ok((path.with_file_name(name.rsplit('/').next().unwrap_or(&name)), b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mupen_is_kept_from_the_places_that_crash_it() {
        let place = |version: [u8; 4]| [&b"M64+SAVE"[..], &version, &[0; 64]].concat();
        assert!(mupen_takes(&place([0, 1, 1, 0])));
        assert!(mupen_takes(&place([0, 1, 9, 0])));
        assert!(!mupen_takes(&place([0, 1, 0, 0])));
        assert!(!mupen_takes(&place([0, 1, 0, 2])));
        assert!(!mupen_takes(b"M64+SAVE"));
        assert!(!mupen_takes(b"something else entirely"));
    }

    #[test]
    fn melon_is_only_given_whole_places_of_its_own_version() {
        let place = |version: u8, size: u8| [&b"MELN"[..], &[version, 0, 0, 0, size, 0, 0, 0], &[0; 8]].concat();
        let own = place(9, 20);
        assert!(melon_takes(&place(9, 20), &own));
        assert!(!melon_takes(&place(10, 20), &own));
        assert!(!melon_takes(&place(9, 20)[..16], &own));
        assert!(!melon_takes(b"something else entirely", &own));
        assert!(!melon_takes(b"", b""));
    }
}
