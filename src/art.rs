//! Box art, loaded for what's on screen by a few threads, newest request first. Textures and downloaded files are both
//! capped, so neither memory nor disk grows with the library.
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex};

const TEXTURES: usize = 220;
const DISK: u64 = 512 << 20;
const CARD: u32 = 384;
const LARGE: u32 = 1600;

type Key = (String, bool);
type Queue = Arc<(Mutex<Vec<Key>>, Condvar)>;

pub struct Art {
    queue: Queue,
    done: mpsc::Receiver<(Key, Option<TextureHandle>)>,
    held: HashMap<Key, (Option<TextureHandle>, u64)>,
    asked: HashMap<Key, ()>,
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
        for _ in 0..4 {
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
                let tex = load(&data, &key.0, if key.1 { LARGE } else { CARD })
                    .map(|img| ctx.load_texture(&key.0, img, TextureOptions::LINEAR));
                if tx.send((key, tex)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
        Art { queue, done, held: HashMap::new(), asked: HashMap::new(), frame: 0 }
    }

    /// Takes in what has loaded and drops art long off screen. Called once a frame.
    pub fn tick(&mut self) {
        self.frame += 1;
        while let Ok((key, tex)) = self.done.try_recv() {
            self.asked.remove(&key);
            self.held.insert(key, (tex, self.frame));
        }
        if self.held.len() > TEXTURES {
            let mut ages: Vec<_> = self.held.values().map(|v| v.1).collect();
            ages.sort_unstable();
            let old = ages[ages.len() - TEXTURES * 3 / 4].min(self.frame - 1);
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

    /// Whether this was looked for and isn't there.
    pub fn missing(&self, art: &str) -> bool {
        self.held.get(&(art.to_string(), false)).is_some_and(|v| v.0.is_none())
    }

    pub fn get(&mut self, art: &str, large: bool) -> Option<TextureHandle> {
        let key = (art.to_string(), large);
        if let Some(v) = self.held.get_mut(&key) {
            v.1 = self.frame;
            return v.0.clone();
        }
        if self.asked.insert(key.clone(), ()).is_none() {
            self.queue.0.lock().unwrap().push(key);
            self.queue.1.notify_one();
        }
        None
    }
}

/// Reads art by its key: `file:` in the data folder, `steam:<app>/<file>`, a web address, or a libretro
/// `<system>/<name>`, which is box art unless `Named_Snaps:` or `Named_Titles:` comes first.
fn load(data: &Path, art: &str, max: u32) -> Option<ColorImage> {
    let bytes = if let Some(f) = art.strip_prefix("file:") {
        std::fs::read(data.join("art").join(f)).ok()?
    } else if let Some(s) = art.strip_prefix("steam:") {
        match crate::steam::picture(s) {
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
    let img = image::load_from_memory(&bytes).ok()?;
    let img = if img.width().max(img.height()) > max { img.thumbnail(max, max) } else { img }.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img))
}

fn cached(data: &Path, key: &str, url: &str) -> Option<Vec<u8>> {
    let name: String = key.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    let file: PathBuf = data.join("cache").join(name + ".png");
    std::fs::read(&file).ok().or_else(|| {
        let b = crate::play::fetch(url).ok()?;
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
