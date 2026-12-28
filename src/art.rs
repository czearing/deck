//! Box art, loaded for what's on screen by a few threads, newest request first. Textures and downloaded files are both
//! capped, so neither memory nor disk grows with the library.
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex};

const MEMORY: usize = 40 << 20;
const DISK: u64 = 512 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Size {
    Card,
    Shot,
    Full,
}

impl Size {
    /// The longest side in pixels, no more than the screen can show.
    fn pixels(self, ctx: &Context) -> u32 {
        let points = match self {
            Size::Card => 192.0,
            Size::Shot => 352.0,
            Size::Full => return 1600,
        };
        ((points * ctx.pixels_per_point() / 64.0).ceil() as u32 * 64).clamp(256, 1024)
    }
}

type Key = (String, Size);
type Queue = Arc<(Mutex<Vec<Key>>, Condvar)>;

pub struct Art {
    queue: Queue,
    done: mpsc::Receiver<(Key, Option<TextureHandle>)>,
    held: HashMap<Key, (Option<TextureHandle>, u64)>,
    asked: HashSet<Key>,
    frame: u64,
}

impl Art {
    pub fn new(ctx: &Context, data: &Path) -> Self {
        let queue: Queue = Default::default();
        let (tx, done) = mpsc::channel();
        let cache = data.join("cache");
        let _ = std::fs::create_dir_all(&cache);
        let trim_dir = cache.clone();
        std::thread::spawn(move || trim(&trim_dir));
        for _ in 0..8 {
            let (queue, tx, ctx, data) = (queue.clone(), tx.clone(), ctx.clone(), data.to_path_buf());
            std::thread::spawn(move || loop {
                let key = {
                    let mut q = queue.0.lock().unwrap();
                    loop {
                        match q.pop() {
                            Some(k) => break k,
                            None => q = queue.1.wait(q).unwrap(),
                        }
                    }
                };
                let tex = load(&data, &key.0, key.1, key.1.pixels(&ctx))
                    .map(|img| ctx.load_texture(&key.0, img, TextureOptions::LINEAR));
                if tx.send((key, tex)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
        Art { queue, done, held: HashMap::new(), asked: HashSet::new(), frame: 0 }
    }

    /// Takes in what has loaded and drops art long off screen. Called once a frame.
    pub fn tick(&mut self) {
        self.frame += 1;
        while let Ok((key, tex)) = self.done.try_recv() {
            self.asked.remove(&key);
            self.held.insert(key, (tex, self.frame));
        }
        let size = |t: &Option<TextureHandle>| t.as_ref().map_or(1024, |t| t.byte_size());
        let mut total: usize = self.held.values().map(|v| size(&v.0)).sum();
        if total > MEMORY {
            let mut ages: Vec<_> = self.held.values().map(|v| (v.1, size(&v.0))).collect();
            ages.sort_unstable();
            let mut old = 0;
            for (age, size) in ages {
                if total <= MEMORY * 3 / 4 || age + 1 >= self.frame {
                    break;
                }
                old = age;
                total -= size;
            }
            self.held.retain(|_, v| v.1 > old);
        }
        // Requests scrolled past before they were started are dropped.
        let mut q = self.queue.0.lock().unwrap();
        if q.len() > 90 {
            let extra = q.len() - 60;
            for k in q.drain(..extra) {
                self.asked.remove(&k);
            }
        }
    }

    /// Keeps only what was just on screen, leaving the memory to the app in front.
    pub fn rest(&mut self) {
        let last = self.frame.saturating_sub(1);
        self.held.retain(|_, v| v.0.is_none() || v.1 >= last);
        for k in self.queue.0.lock().unwrap().drain(..) {
            self.asked.remove(&k);
        }
    }

    /// Whether this was looked for and isn't there.
    pub fn missing(&self, art: &str) -> bool {
        let gone = |size| self.held.get(&(art.to_string(), size)).is_some_and(|v| v.0.is_none());
        gone(Size::Shot) || gone(Size::Full)
    }

    pub fn get(&mut self, art: &str, size: Size) -> Option<TextureHandle> {
        let key = (art.to_string(), size);
        if let Some(v) = self.held.get_mut(&key) {
            v.1 = self.frame;
            return v.0.clone();
        }
        if self.asked.insert(key.clone()) {
            self.queue.0.lock().unwrap().push(key);
            self.queue.1.notify_one();
        }
        None
    }
}

/// A picture at the size it's shown. Shrunk ones are kept, so the original is only worked through once.
fn load(data: &Path, art: &str, size: Size, max: u32) -> Option<ColorImage> {
    if let Some((id, art)) = art.strip_prefix("cover:").and_then(|c| c.split_once('|')) {
        let img = cover(data, id).and_then(|b| image::load_from_memory(&b).ok());
        let Some(img) = img else { return load(data, Some(art).filter(|a| !a.is_empty())?, size, max) };
        let img = if img.width().max(img.height()) > max { img.thumbnail(max, max) } else { img }.to_rgba8();
        return Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img));
    }
    let small = data.join("cache").join(format!("{}.{max}.jpg", plain(art)));
    let made = |p: &Path| p.metadata().and_then(|m| m.modified()).ok();
    if let Some(at) = made(&small).filter(|_| size != Size::Full) {
        let stale = here(data, art).and_then(|p| made(&p)).is_some_and(|from| from > at);
        if let Some(img) = std::fs::read(&small).ok().filter(|_| !stale).and_then(|b| image::load_from_memory(&b).ok()) {
            let img = img.to_rgb8();
            return Some(ColorImage::from_rgb([img.width() as usize, img.height() as usize], &img));
        }
    }
    let img = image::load_from_memory(&read(data, art)?).ok()?;
    let shrink = img.width().max(img.height()) > max;
    let img = if shrink { img.thumbnail(max, max) } else { img }.to_rgba8();
    if shrink && size != Size::Full && img.pixels().all(|p| p.0[3] == 255) {
        let mut out = Vec::new();
        let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
        if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(&rgb).is_ok() {
            let _ = std::fs::write(&small, out);
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img))
}

/// Where a picture already on this device is.
fn here(data: &Path, art: &str) -> Option<PathBuf> {
    match art.strip_prefix("file:") {
        Some(f) => Some(data.join("art").join(f)),
        None => crate::steam::picture(art.strip_prefix("steam:")?),
    }
}

/// Reads art by its key: `system:` for a console, `file:` in the data folder, `steam:<app>/<file>`, a web address, or a libretro
/// `<system>/<name>`, which is box art unless `Named_Snaps:` or `Named_Titles:` comes first.
fn read(data: &Path, art: &str) -> Option<Vec<u8>> {
    let bytes = if let Some(id) = art.strip_prefix("system:") {
        crate::icons::of(id).to_vec()
    } else if art.starts_with("file:") {
        std::fs::read(here(data, art)?).ok()?
    } else if let Some(s) = art.strip_prefix("steam:") {
        match here(data, art) {
            Some(p) => std::fs::read(p).ok()?,
            None => {
                let base = "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps";
                // Older games have no upright cover, only the store's banner.
                let (id, file) = s.split_once('/')?;
                let banner = || match file.contains("600x900") {
                    true => cached(data, &format!("{art}.banner"), &format!("{base}/{id}/header.jpg")),
                    false => None,
                };
                cached(data, art, &format!("{base}/{s}")).or_else(banner)?
            }
        }
    } else if art.starts_with("https://") {
        cached(data, art, art)?
    } else {
        let (kind, rest) = art.split_once(':').unwrap_or(("Named_Boxarts", art));
        let (system, title) = rest.split_once('/')?;
        let at = |file: &str| {
            let repo = escape(&system.replace(' ', "_"));
            format!("https://raw.githubusercontent.com/libretro-thumbnails/{repo}/master/{kind}/{}", escape(file))
        };
        let b = cached(data, art, &at(&format!("{title}.png")))?;
        // A release that shares another's picture holds only that file's name.
        match std::str::from_utf8(&b).ok().filter(|t| t.trim_end().ends_with(".png")) {
            Some(same) => cached(data, &format!("{kind}:{system}/{same}"), &at(same.trim()))?,
            None => b,
        }
    };
    Some(bytes)
}

/// The server's own cover of a game. An empty file notes that it has none, for an hour, as a server may get them later.
fn cover(data: &Path, id: &str) -> Option<Vec<u8>> {
    let file = data.join("cache").join(format!("cover_{}.webp", plain(id)));
    if let Ok(b) = std::fs::read(&file) {
        let old = || file.metadata().ok()?.modified().ok()?.elapsed().ok().map(|t| t.as_secs() > 3600);
        if !b.is_empty() || old() != Some(true) {
            return Some(b).filter(|b| !b.is_empty());
        }
    }
    if !crate::net::online() {
        return None;
    }
    let got = match crate::server::get(data)?.cover(id) {
        Ok(b) => b,
        Err(crate::server::Fail::Never) => vec![],
        Err(_) => return None,
    };
    let _ = std::fs::write(&file, &got);
    Some(got).filter(|b| !b.is_empty())
}

fn plain(key: &str) -> String {
    key.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect()
}

fn cached(data: &Path, key: &str, url: &str) -> Option<Vec<u8>> {
    let file: PathBuf = data.join("cache").join(plain(key) + ".png");
    std::fs::read(&file).ok().or_else(|| {
        let b = crate::web::fetch(url).ok()?;
        let _ = std::fs::write(&file, &b);
        Some(b)
    })
}

pub fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn trim(dir: &Path) {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<_> = files.filter_map(|f| f.metadata().ok().map(|m| (m.modified().ok(), m.len(), f.path()))).collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, size, path) in files {
        if total <= DISK {
            break;
        }
        let _ = std::fs::remove_file(path);
        total -= size;
    }
}
