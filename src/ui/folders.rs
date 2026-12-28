//! Where games are kept: adding, choosing and removing folders with nothing but a controller.
use super::keyboard::{Entry, FOLDER};
use super::menu::{menu, Picked, Row};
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
    Typed(Entry),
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
        self.saving = None;
        self.view = View::Folders(List(tag::folders(&self.db).unwrap_or_default()), 0);
    }

    /// Looks for where a game keeps its saves.
    pub(super) fn seek_saves(&mut self, g: Game) {
        self.saving = Some(g);
        self.seek(None);
    }

    /// Goes back to where looking for a folder began.
    fn sought_enough(&mut self) {
        match self.saving.take() {
            Some(g) => self.open(g),
            None => self.folders(),
        }
    }

    fn found(&mut self, p: PathBuf) {
        match self.saving.take() {
            Some(g) => self.saves_in(g, p),
            None => self.view = View::Folders(Kind(p), 0),
        }
    }

    pub(super) fn seek(&mut self, at: Option<PathBuf>) {
        let (saving, data) = (self.saving.clone(), self.data.clone());
        let (to, tell, ctx) = (at.clone(), self.tell.clone(), self.ctx.clone());
        // A sleeping drive or a network that's away can take a while to answer.
        std::thread::spawn(move || {
            let its = || saving.map_or(vec![], |g| crate::saves::starts(&data, &g.system, &g.path));
            let mut seen = HashSet::new();
            let all = to.as_deref().map_or_else(|| its().into_iter().chain(starts()).filter(|p| seen.insert(p.clone())).collect(), inside);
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
                List(_) => self.settings(1),
                Seek(Some(p), _) => {
                    let up = p.parent().map(PathBuf::from);
                    self.seek(up);
                }
                Kind(_) => self.seek(None),
                _ => self.sought_enough(),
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
                Some(None) => return self.view = View::Folders(Typed(Entry::new(&FOLDER)), 0),
                None => return,
            },
            Seek(Some(p), Some(_)) if i == 0 => {
                let p = p.clone();
                return self.found(p);
            }
            Seek(_, all) => match all.as_ref().and_then(|a| a.get(i.wrapping_sub(1))) {
                Some(p) => return self.seek(Some(p.clone())),
                None => return,
            },
            Typed(_) => return,
            Kind(p) => (0, p.clone(), "Added. Looking for games there"),
            One(p, true) if i == 0 => (1, p.clone(), "Downloads go there from now on"),
            One(p, _) => (2, p.clone(), "Removed. Its files are untouched"),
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

    pub(super) fn folder_entered(&mut self) {
        let View::Folders(Typed(entry), _) = &self.view else { return };
        let p = PathBuf::from(entry.text.trim());
        if !p.is_absolute() || !p.is_dir() {
            return self.say("There's no folder there, or it isn't connected");
        }
        self.found(p);
    }

    pub(super) fn draw_folders(&mut self, ui: &mut Ui, full: Rect) {
        let View::Folders(place, at) = &self.view else { return };
        let title = match place {
            List(_) => "Game folders".to_string(),
            One(p, _) | Kind(p) | Seek(Some(p), _) => p.display().to_string(),
            Seek(None, _) => self.saving.as_ref().map_or("Where are your games?".into(), |g| format!("Where are {}'s saves?", g.title)),
            Typed(_) => {
                let like = if cfg!(windows) { r"\\server\games or D:\Games" } else { "/mnt/games" };
                return self.draw_entry(ui, full, "The folder's address", &format!("Such as {like}."));
            }
        };
        let (rows, at) = (items(place), *at);
        let picked = menu(ui, full, &title, &rows, at);
        match picked {
            Picked::One(i) => self.pick_folder(i),
            Picked::Close if self.saving.is_some() => self.sought_enough(),
            Picked::Close => self.view = View::Grid,
            Picked::No => {}
        }
    }
}

/// What there is to pick from.
fn items(place: &Place) -> Vec<Row> {
    let folder = |p: &PathBuf| Row::new(icon::FOLDER, named(p));
    match place {
        List(all) => {
            let several = all.iter().filter(|f| f.1).count() > 1;
            let one = |(i, (p, local)): (usize, &(PathBuf, bool))| {
                let row = Row::new(icon::FOLDER, p.display().to_string());
                match local {
                    // The ones to play from come first.
                    true if i == 0 && several => row.says("Downloads go here"),
                    true => row,
                    false => row.says("Download only"),
                }
            };
            all.iter().enumerate().map(one).chain([Row::new(icon::ADD, "Add a folder")]).collect()
        }
        One(_, true) => vec![Row::new(icon::GET, "Put downloads here"), Row::new(icon::REMOVE, "Remove")],
        One(_, false) => vec![Row::new(icon::REMOVE, "Remove")],
        Seek(_, None) => vec![Row::new(icon::WAIT, "Looking…")],
        Seek(None, Some(all)) => all.iter().map(folder).chain([Row::new(icon::TYPE, "Type an address")]).collect(),
        Seek(_, Some(all)) => [Row::new(icon::CHECK, "Use this folder")].into_iter().chain(all.iter().map(folder)).collect(),
        Kind(_) => vec![Row::new(icon::PLAY, "Play games from here"), Row::new(icon::GET, "Only download games from here")],
        Typed(_) => vec![],
    }
}
