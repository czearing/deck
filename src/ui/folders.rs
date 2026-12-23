//! Where games are kept: adding, choosing and removing folders with nothing but a controller.
use super::page::{menu, Picked};
use super::*;
use std::path::Path;

pub enum Place {
    /// Every folder in use, and whether games are played from it rather than only downloaded.
    List(Vec<(PathBuf, bool)>),
    One(PathBuf, bool),
    /// Looking for one: in this folder or, with none, among drives and the like. Its folders come a moment later.
    Seek(Option<PathBuf>, Option<Vec<PathBuf>>),
    /// What a new one is for.
    Kind(PathBuf),
    Typed(String),
}
use Place::*;

/// Where to start looking.
fn starts() -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = dirs::home_dir().into_iter().collect();
    if cfg!(windows) {
        all.extend((b'A'..=b'Z').map(|c| PathBuf::from(format!("{}:\\", c as char))).filter(|p| p.is_dir()));
        return all;
    }
    let user = std::env::var("USER").unwrap_or_default();
    let media = Path::new("/media");
    let mounts = ["/Volumes".into(), "/mnt".into(), media.into(), media.join(&user), Path::new("/run/media").join(&user)];
    all.extend(mounts.iter().flat_map(|m: &PathBuf| inside(m)));
    all.push("/".into());
    all
}

fn inside(dir: &Path) -> Vec<PathBuf> {
    let shown = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        !name.starts_with(['.', '$']) && name != "System Volume Information" && p.is_dir()
    };
    let found = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let mut all: Vec<PathBuf> = found.filter(shown).collect();
    all.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    all
}

fn named(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl App {
    pub(super) fn folders(&mut self) {
        self.view = View::Folders(List(tag::folders(&self.db).unwrap_or_default()), 0);
    }

    fn seek(&mut self, at: Option<PathBuf>) {
        let (to, tell, ctx) = (at.clone(), self.tell.clone(), self.ctx.clone());
        // A sleeping drive or a network that's away can take a while to answer.
        std::thread::spawn(move || {
            let all = to.as_deref().map_or_else(starts, inside);
            let _ = tell.send(Told::Folders(to, all));
            ctx.request_repaint();
        });
        self.view = View::Folders(Seek(at, None), 0);
    }

    pub(super) fn sought(&mut self, at: Option<PathBuf>, found: Vec<PathBuf>) {
        if let View::Folders(Seek(now, all), _) = &mut self.view {
            if *now == at {
                *all = Some(found);
            }
        }
    }

    pub(super) fn act_folders(&mut self, a: Act) {
        let View::Folders(place, at) = &mut self.view else { return };
        let len = items(place).len();
        match a {
            Act::Up => *at = at.saturating_sub(1),
            Act::Down => *at = (*at + 1).min(len - 1),
            Act::Ok => {
                let at = *at;
                self.pick_folder(at);
            }
            Act::Back => match place {
                List(_) => self.view = View::Grid,
                Seek(Some(p), _) => {
                    let up = p.parent().map(PathBuf::from);
                    self.seek(up);
                }
                Kind(_) | Typed(_) => self.seek(None),
                _ => self.folders(),
            },
            _ => {}
        }
    }

    fn pick_folder(&mut self, i: usize) {
        let View::Folders(place, _) = &self.view else { return };
        let (how, p, said) = match place {
            List(all) => match all.get(i) {
                Some((p, local)) => return self.view = View::Folders(One(p.clone(), *local), 0),
                None => return self.seek(None),
            },
            Seek(None, all) => match all.as_ref().map(|a| a.get(i)) {
                Some(Some(p)) => return self.seek(Some(p.clone())),
                Some(None) => return self.view = View::Folders(Typed(String::new()), 0),
                None => return,
            },
            Seek(Some(p), Some(_)) if i == 0 => return self.view = View::Folders(Kind(p.clone()), 0),
            Seek(_, all) => match all.as_ref().and_then(|a| a.get(i.wrapping_sub(1))) {
                Some(p) => return self.seek(Some(p.clone())),
                None => return,
            },
            Typed(t) => {
                let p = PathBuf::from(t.trim());
                if !p.is_absolute() || !p.is_dir() {
                    return self.say("There's no folder there, or it isn't connected");
                }
                return self.view = View::Folders(Kind(p), 0);
            }
            Kind(p) => (0, p.clone(), "Added. Looking for games there"),
            One(p, true) if i == 0 => (1, p.clone(), "Downloads go there from now on"),
            One(p, _) => (2, p.clone(), "Removed from Deck. Its files are untouched"),
        };
        let what = move |db: &rusqlite::Connection| match how {
            0 => tag::add_folder(db, &p, i == 0),
            1 => tag::prefer_folder(db, &p),
            _ => tag::remove_folder(db, &p),
        };
        self.write(what, move |app, ()| {
            app.say(said);
            let _ = app.check.send(Check::Files);
            let _ = app.tell.send(Told::Changed);
            if matches!(app.view, View::Folders(..)) {
                app.folders();
            }
        });
    }

    pub(super) fn draw_folders(&mut self, ui: &mut Ui, full: Rect) {
        let text = |e: &Event| match e {
            Event::Text(t) | Event::Paste(t) => Some(t.clone()),
            Event::Key { key: Key::Backspace, pressed: true, .. } => Some("\u{8}".to_string()),
            _ => None,
        };
        let typed: Vec<String> = ui.input(|i| i.events.iter().filter_map(text).collect());
        let View::Folders(place, at) = &mut self.view else { return };
        if let Typed(text) = place {
            for t in typed {
                if t == "\u{8}" {
                    text.pop();
                } else {
                    text.push_str(t.trim_matches(['\r', '\n']));
                }
            }
        }
        let title = match place {
            List(_) => "Game folders".to_string(),
            One(p, _) | Kind(p) | Seek(Some(p), _) => p.display().to_string(),
            Seek(None, _) => "Where are your games?".into(),
            Typed(_) if cfg!(windows) => r"Type a folder's address, such as \\server\games".into(),
            Typed(_) => "Type a folder's address".into(),
        };
        let (names, at) = (items(place), *at);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let picked = menu(ui, full, &names, at);
        let p = ui.painter().clone();
        let width = full.width() - 80.0;
        // Just above the menu, which shows as many as fit.
        let shown = (((full.height() - 100.0) / 56.0) as usize).clamp(1, names.len());
        let top = full.center().y - (shown as f32 * 56.0 + 36.0) / 2.0;
        let wide = p.layout_no_wrap(title.clone(), bold(18.0), TEXT).size().x.min(width);
        line(&p, pos2(full.center().x - wide / 2.0, top - 34.0), &title, bold(18.0), TEXT, width);
        match picked {
            Picked::One(i) => self.pick_folder(i),
            Picked::Close => self.view = View::Grid,
            Picked::No => {}
        }
    }
}

/// What there is to pick from.
fn items(place: &Place) -> Vec<String> {
    match place {
        List(all) => {
            let several = all.iter().filter(|f| f.1).count() > 1;
            let one = |(i, (p, local)): (usize, &(PathBuf, bool))| match local {
                // The ones to play from come first.
                true if i == 0 && several => format!("{} · downloads go here", p.display()),
                true => p.display().to_string(),
                false => format!("{} · to download from", p.display()),
            };
            all.iter().enumerate().map(one).chain(["Add a folder".into()]).collect()
        }
        One(_, true) => vec!["Put downloads here".into(), "Remove from Deck".into()],
        One(_, false) => vec!["Remove from Deck".into()],
        Seek(_, None) => vec!["Looking…".into()],
        Seek(None, Some(all)) => all.iter().map(|p| named(p)).chain(["Type an address".into()]).collect(),
        Seek(_, Some(all)) => ["Use this folder".into()].into_iter().chain(all.iter().map(|p| named(p))).collect(),
        Kind(_) => vec!["Play games from here".into(), "Only download games from here".into()],
        Typed(t) => vec![if t.is_empty() { "…".into() } else { t.clone() }],
    }
}
