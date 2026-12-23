//! Runs a game in its libretro core, inside the app's own window. Cores are fetched the first time a system is played.
use anyhow::{bail, ensure, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use eframe::egui::{Color32, ColorImage};
use libloading::{Library, Symbol};
use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub fn fetch(url: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let res = ureq::get(url).set("User-Agent", "deck/0.1").timeout(std::time::Duration::from_secs(60)).call()?;
    res.into_reader().take(200 << 20).read_to_end(&mut out)?;
    Ok(out)
}

pub fn core(data: &Path, name: &str) -> Result<PathBuf> {
    let (os, ext) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", _) => ("windows/x86_64", "dll"),
        ("macos", "aarch64") => ("apple/osx/arm64", "dylib"),
        ("macos", _) => ("apple/osx/x86_64", "dylib"),
        _ => ("linux/x86_64", "so"),
    };
    let file = format!("{name}_libretro.{ext}");
    let dir = data.join("cores");
    let path = dir.join(&file);
    if !path.exists() {
        let zip = fetch(&format!("https://buildbot.libretro.com/nightly/{os}/latest/{file}.zip"))
            .context("Couldn't download this system's emulator. Check your connection.")?;
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip))?;
        let mut core = Vec::new();
        zip.by_name(&file)?.read_to_end(&mut core)?;
        std::fs::create_dir_all(&dir)?;
        write(&path, &core)?;
    }
    Ok(path)
}

/// Replaces a file whole, so a crash never leaves half a save.
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    Ok(std::fs::rename(tmp, path)?)
}

#[repr(C)]
struct Info {
    path: *const c_char,
    data: *const c_void,
    size: usize,
    meta: *const c_char,
}
#[repr(C)]
#[derive(Default)]
struct Av {
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
    aspect: f32,
    fps: f64,
    rate: f64,
}

/// How games play, kept for every game.
#[derive(Clone, PartialEq)]
pub struct Settings {
    pub speed: u32,
    pub volume: u32,
    /// Whole pixels rather than filling the screen.
    pub whole: bool,
    pub smooth: bool,
    pub blend: bool,
    pub swap: bool,
}

impl Settings {
    pub fn read(data: &Path) -> Self {
        let bytes = std::fs::read(data.join("player.json")).unwrap_or_default();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let on = |k: &str| v[k].as_bool().unwrap_or(false);
        Settings {
            speed: v["speed"].as_u64().map_or(3, |n| n.clamp(2, 4) as u32),
            volume: v["volume"].as_u64().map_or(80, |n| n.min(100) as u32),
            whole: on("whole"),
            smooth: on("smooth"),
            blend: on("blend"),
            swap: on("swap"),
        }
    }

    pub fn store(&self, data: &Path) -> Result<()> {
        let v = serde_json::json!({
            "speed": self.speed, "volume": self.volume, "whole": self.whole, "smooth": self.smooth,
            "blend": self.blend, "swap": self.swap,
        });
        write(&data.join("player.json"), v.to_string().as_bytes())
    }

    pub fn apply(&self) {
        VOLUME.store(self.volume, Relaxed);
        if BLEND.swap(self.blend, Relaxed) != self.blend {
            CHANGED.store(true, Relaxed);
        }
    }
}

/// Deletes everything kept for a game.
pub fn erase(save: &Path) -> Result<()> {
    let slots = (1..=9).flat_map(|n| [format!("{n}.state"), format!("{n}.png")]);
    for ext in ["srm".to_string(), "state".to_string()].into_iter().chain(slots) {
        match std::fs::remove_file(save.with_extension(ext)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

static VOLUME: AtomicU32 = AtomicU32::new(80);
static BLEND: AtomicBool = AtomicBool::new(false);
static CHANGED: AtomicBool = AtomicBool::new(false);
// Cores call back with no context of their own, and only one game runs at a time.
static PAD: AtomicU32 = AtomicU32::new(0);
static FORMAT: AtomicU32 = AtomicU32::new(0);
static ASPECT: AtomicU32 = AtomicU32::new(0);
static FRAME: Mutex<Option<ColorImage>> = Mutex::new(None);
static SOUND: Mutex<VecDeque<[f32; 2]>> = Mutex::new(VecDeque::new());
static DIR: Mutex<Option<CString>> = Mutex::new(None);

unsafe extern "C" fn environment(cmd: u32, data: *mut c_void) -> bool {
    match cmd & 0xffff {
        3 => *(data as *mut bool) = true,
        9 | 31 => match DIR.lock().unwrap().as_ref() {
            Some(d) => *(data as *mut *const c_char) = d.as_ptr(),
            None => return false,
        },
        10 => {
            let f = *(data as *const u32);
            if f > 2 {
                return false;
            }
            FORMAT.store(f, Relaxed)
        }
        15 => {
            let var = &mut *(data as *mut [*const c_char; 2]);
            let on = BLEND.load(Relaxed);
            var[1] = match CStr::from_ptr(var[0]).to_bytes() {
                b"mgba_interframe_blending" => if on { c"mix" } else { c"OFF" }.as_ptr(),
                b"gambatte_mix_frames" => if on { c"mix" } else { c"disabled" }.as_ptr(),
                _ => return false,
            }
        }
        17 => *(data as *mut bool) = CHANGED.swap(false, Relaxed),
        32 | 37 => ASPECT.store((*(data as *const Av)).aspect.to_bits(), Relaxed),
        _ => return false,
    }
    true
}

unsafe extern "C" fn video(data: *const c_void, w: u32, h: u32, pitch: usize) {
    if data.is_null() {
        return;
    }
    let (w, h) = (w as usize, h as usize);
    let format = FORMAT.load(Relaxed);
    let mut px = Vec::with_capacity(w * h);
    let wide = |v: u16, bits: u32| ((v as u32 * 255) / ((1 << bits) - 1)) as u8;
    for y in 0..h {
        let row = (data as *const u8).add(y * pitch);
        if format == 1 {
            let row = std::slice::from_raw_parts(row as *const u32, w);
            px.extend(row.iter().map(|p| Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, *p as u8)));
        } else {
            let row = std::slice::from_raw_parts(row as *const u16, w);
            px.extend(row.iter().map(|p| match format {
                2 => Color32::from_rgb(wide(p >> 11, 5), wide(p >> 5 & 63, 6), wide(p & 31, 5)),
                _ => Color32::from_rgb(wide(p >> 10 & 31, 5), wide(p >> 5 & 31, 5), wide(p & 31, 5)),
            }));
        }
    }
    *FRAME.lock().unwrap() = Some(ColorImage { size: [w, h], pixels: px });
}

unsafe extern "C" fn sample(l: i16, r: i16) {
    SOUND.lock().unwrap().push_back([l as f32 / 32768.0, r as f32 / 32768.0]);
}
unsafe extern "C" fn samples(data: *const i16, n: usize) -> usize {
    let data = std::slice::from_raw_parts(data, n * 2);
    SOUND.lock().unwrap().extend(data.chunks_exact(2).map(|s| [s[0] as f32 / 32768.0, s[1] as f32 / 32768.0]));
    n
}
unsafe extern "C" fn poll() {}
unsafe extern "C" fn input(port: u32, device: u32, _index: u32, id: u32) -> i16 {
    let pad = PAD.load(Relaxed);
    match (port, device & 0xff, id) {
        (0, 1, 256) => pad as i16,
        (0, 1, 0..=15) => (pad >> id & 1) as i16,
        _ => 0,
    }
}

pub struct Player {
    lib: Library,
    fps: f64,
    aspect: f32,
    owed: f64,
    last: Instant,
    save: PathBuf,
    shown: Option<Arc<ColorImage>>,
    _sound: Option<cpal::Stream>,
    _rom: Vec<u8>,
}

impl Player {
    /// Starts `rom`, picking up where it was left. `save` is its save files' path without an extension.
    pub fn start(core: &Path, rom: &Path, save: PathBuf) -> Result<Self> {
        let dir = save.parent().context("no save folder")?;
        std::fs::create_dir_all(dir)?;
        *DIR.lock().unwrap() = Some(CString::new(dir.to_string_lossy().as_bytes())?);
        *FRAME.lock().unwrap() = None;
        SOUND.lock().unwrap().clear();
        PAD.store(0, Relaxed);
        FORMAT.store(0, Relaxed);
        let bytes = std::fs::read(rom).context("This game's file is missing.")?;
        let path = CString::new(rom.to_string_lossy().as_bytes())?;
        let mut av = Av::default();
        // SAFETY: the signatures are libretro's stable C API, and `bytes` lives as long as the core.
        let lib = unsafe {
            let lib = Library::new(core)?;
            lib.get::<unsafe extern "C" fn(unsafe extern "C" fn(u32, *mut c_void) -> bool)>(b"retro_set_environment")?(environment);
            lib.get::<unsafe extern "C" fn(unsafe extern "C" fn(*const c_void, u32, u32, usize))>(b"retro_set_video_refresh")?(video);
            lib.get::<unsafe extern "C" fn(unsafe extern "C" fn(i16, i16))>(b"retro_set_audio_sample")?(sample);
            lib.get::<unsafe extern "C" fn(unsafe extern "C" fn(*const i16, usize) -> usize)>(b"retro_set_audio_sample_batch")?(samples);
            lib.get::<unsafe extern "C" fn(unsafe extern "C" fn())>(b"retro_set_input_poll")?(poll);
            lib.get::<unsafe extern "C" fn(unsafe extern "C" fn(u32, u32, u32, u32) -> i16)>(b"retro_set_input_state")?(input);
            lib.get::<unsafe extern "C" fn()>(b"retro_init")?();
            let info = Info { path: path.as_ptr(), data: bytes.as_ptr().cast(), size: bytes.len(), meta: std::ptr::null() };
            if !lib.get::<unsafe extern "C" fn(*const Info) -> bool>(b"retro_load_game")?(&info) {
                lib.get::<unsafe extern "C" fn()>(b"retro_deinit")?();
                bail!("The emulator couldn't open this game.");
            }
            lib.get::<unsafe extern "C" fn(*mut Av)>(b"retro_get_system_av_info")?(&mut av);
            lib
        };
        ensure!(av.fps > 1.0, "The emulator gave no frame rate.");
        ASPECT.store(av.aspect.to_bits(), Relaxed);
        let sound = sound(av.rate).ok();
        let mut p = Player {
            lib,
            fps: av.fps,
            aspect: av.aspect,
            owed: 1.0,
            last: Instant::now(),
            save,
            shown: None,
            _sound: sound,
            _rom: bytes,
        };
        p.restore();
        Ok(p)
    }

    /// The cartridge's own battery memory.
    fn memory(&self) -> Option<&mut [u8]> {
        // SAFETY: the core owns this block for as long as the game is loaded.
        unsafe {
            let size = self.lib.get::<unsafe extern "C" fn(u32) -> usize>(b"retro_get_memory_size").ok()?(0);
            let at = self.lib.get::<unsafe extern "C" fn(u32) -> *mut u8>(b"retro_get_memory_data").ok()?(0);
            (size > 0 && !at.is_null()).then(|| std::slice::from_raw_parts_mut(at, size))
        }
    }

    fn restore(&mut self) {
        if let (Some(m), Ok(s)) = (self.memory(), std::fs::read(self.save.with_extension("srm"))) {
            let n = m.len().min(s.len());
            m[..n].copy_from_slice(&s[..n]);
        }
        let _ = self.take("state");
    }

    fn take(&self, ext: &str) -> Result<()> {
        let s = std::fs::read(self.save.with_extension(ext))?;
        // SAFETY: the core checks the state it's given.
        let ok = unsafe {
            let f: Symbol<unsafe extern "C" fn(*const u8, usize) -> bool> = self.lib.get(b"retro_unserialize")?;
            f(s.as_ptr(), s.len())
        };
        ensure!(ok, "The emulator couldn't read this save.");
        Ok(())
    }

    fn state(&self, ext: &str) -> Result<()> {
        // SAFETY: the buffer is the size the core asked for.
        unsafe {
            let size = self.lib.get::<unsafe extern "C" fn() -> usize>(b"retro_serialize_size")?();
            let mut s = vec![0u8; size];
            let f: Symbol<unsafe extern "C" fn(*mut u8, usize) -> bool> = self.lib.get(b"retro_serialize")?;
            ensure!(size > 0 && f(s.as_mut_ptr(), size), "The emulator couldn't save here.");
            write(&self.save.with_extension(ext), &s)
        }
    }

    /// Keeps this moment, with its picture, in one of the player's slots.
    pub fn save(&self, slot: usize) -> Result<()> {
        self.state(&format!("{}.state", slot + 1))?;
        if let Some(f) = &self.shown {
            let px: Vec<u8> = f.pixels.iter().flat_map(|p| [p.r(), p.g(), p.b()]).collect();
            let (w, h) = (f.size[0] as u32, f.size[1] as u32);
            let to = self.save.with_extension(format!("{}.png", slot + 1));
            image::save_buffer(to, &px, w, h, image::ColorType::Rgb8)?;
        }
        Ok(())
    }

    pub fn load(&self, slot: usize) -> Result<()> {
        self.take(&format!("{}.state", slot + 1))
    }

    /// When a slot was saved, and its picture.
    pub fn slot(&self, slot: usize) -> (Option<i64>, Option<ColorImage>) {
        let file = |ext: &str| self.save.with_extension(format!("{}.{ext}", slot + 1));
        let saved = std::fs::metadata(file("state")).and_then(|m| m.modified()).ok();
        let saved = saved.and_then(|t| Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64));
        let shot = saved.and_then(|_| image::open(file("png")).ok()).map(|i| {
            let i = i.to_rgba8();
            ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw())
        });
        (saved, shot)
    }

    /// The last picture, for redrawing a paused game.
    pub fn shown(&self) -> Option<Arc<ColorImage>> {
        self.shown.clone()
    }

    pub fn store(&self) -> Result<()> {
        if let Some(m) = self.memory() {
            write(&self.save.with_extension("srm"), m)?;
        }
        // SAFETY: a plain libretro call. Without states, the cartridge's own memory is all there is to keep.
        let size = unsafe { self.lib.get::<unsafe extern "C" fn() -> usize>(b"retro_serialize_size")?() };
        if size > 0 { self.state("state") } else { Ok(()) }
    }

    pub fn reset(&self) {
        // SAFETY: a plain libretro call on a loaded game.
        unsafe {
            if let Ok(f) = self.lib.get::<unsafe extern "C" fn()>(b"retro_reset") {
                f();
            }
        }
    }

    /// Runs as many frames as real time calls for and returns the newest picture.
    pub fn run(&mut self, pad: u32, speed: u32) -> Option<Arc<ColorImage>> {
        PAD.store(pad, Relaxed);
        let speed = speed as f64;
        self.owed = (self.owed + self.last.elapsed().as_secs_f64() * self.fps * speed).min(4.0 * speed);
        self.last = Instant::now();
        while self.owed >= 1.0 {
            self.owed -= 1.0;
            // SAFETY: as above.
            unsafe {
                if let Ok(f) = self.lib.get::<unsafe extern "C" fn()>(b"retro_run") {
                    f();
                }
            }
        }
        let new = FRAME.lock().unwrap().take().map(Arc::new)?;
        self.shown = Some(new.clone());
        Some(new)
    }

    /// Time stood still while paused.
    pub fn resume(&mut self) {
        self.last = Instant::now();
    }

    pub fn aspect(&self, size: [usize; 2]) -> f32 {
        let a = f32::from_bits(ASPECT.load(Relaxed));
        [a, self.aspect].into_iter().find(|a| *a > 0.1).unwrap_or(size[0] as f32 / size[1].max(1) as f32)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.store();
        // SAFETY: the last calls the core gets.
        unsafe {
            for f in [&b"retro_unload_game"[..], b"retro_deinit"] {
                if let Ok(f) = self.lib.get::<unsafe extern "C" fn()>(f) {
                    f();
                }
            }
        }
        SOUND.lock().unwrap().clear();
    }
}

fn sound(rate: f64) -> Result<cpal::Stream> {
    let device = cpal::default_host().default_output_device().context("no sound output")?;
    let config: cpal::StreamConfig = device.default_output_config()?.into();
    let channels = config.channels as usize;
    let step = rate / config.sample_rate.0 as f64;
    let limit = (rate / 8.0) as usize;
    let mut at = 0.0;
    let mut now = [0.0f32; 2];
    let err = Arc::new(|_| {});
    let stream = device.build_output_stream(
        &config,
        move |out: &mut [f32], _: &_| {
            let volume = VOLUME.load(Relaxed) as f32 / 100.0;
            let mut q = SOUND.lock().unwrap();
            // Falling behind would build up a delay.
            let extra = q.len().saturating_sub(limit);
            q.drain(..extra);
            for frame in out.chunks_mut(channels) {
                at += step;
                while at >= 1.0 {
                    at -= 1.0;
                    now = q.pop_front().unwrap_or([now[0] * 0.98, now[1] * 0.98]);
                }
                let next = q.front().copied().unwrap_or(now);
                for (i, s) in frame.iter_mut().enumerate() {
                    let c = i.min(1);
                    *s = if i < 2 { (now[c] + (next[c] - now[c]) * at as f32) * volume } else { 0.0 };
                }
            }
        },
        move |e| err(e),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
