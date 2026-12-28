//! Connecting to the player's own server, with a controller and a phone or a keyboard.
use super::page::{titled, Picked};
use super::*;
use crate::cloud;
use crate::server::{self, Fail, Server};
use std::sync::Weak;

/// Letters an address has.
const LETTERS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl/", "zxcvbnm-.:"];
const SYNC: &str = "Sync saves now";
const AGAIN: &str = "Sign in again";
const OUT: &str = "Sign out";

pub enum Step {
    Type { text: String, row: usize, col: usize },
    /// Looking for the server. Whoever does stops once this is dropped.
    Look(Arc<()>),
    /// Waiting for the player to allow it on the server's page.
    Allow { _live: Arc<()>, name: String, code: String, url: String, qr: Option<qrcodegen::QrCode> },
    On { title: String, items: Vec<&'static str>, at: usize },
}
use Step::*;

pub enum News {
    Code { name: String, code: String, url: String },
    In(Box<Server>),
    Failed(String),
}

impl Step {
    pub fn place(&self) -> [usize; 4] {
        match self {
            Type { row, col, .. } => [6, 0, *row, *col],
            Look(_) => [6, 1, 0, 0],
            Allow { .. } => [6, 2, 0, 0],
            On { at, .. } => [6, 3, 0, *at],
        }
    }

    pub fn hints(&self, pad: bool) -> &'static [[&'static str; 3]] {
        match self {
            Type { .. } if pad => &[["A", "", "Type"], ["X", "", "Delete"], ["B", "", "Close"]],
            Type { .. } => &[["", "Enter", "Connect"], ["", "Esc", "Close"]],
            Look(_) => &[["B", "Esc", "Cancel"]],
            Allow { .. } => &[["A", "Enter", "Open in browser"], ["B", "Esc", "Cancel"]],
            On { .. } => &[["A", "Enter", "Select"], ["B", "Esc", "Close"]],
        }
    }
}

impl App {
    pub(super) fn server(&mut self) {
        self.view = View::Server(match server::get(&self.data) {
            Some(s) => {
                let first = if server::shut() { AGAIN } else { SYNC };
                On { title: format!("{} · {}", s.door.name, s.user), items: vec![first, OUT], at: 0 }
            }
            None => Type { text: String::new(), row: 1, col: 0 },
        });
    }

    fn connect(&mut self, address: String) {
        let live = Arc::new(());
        let (still, tell, ctx) = (Arc::downgrade(&live), self.tell.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let say = |n| {
                let _ = tell.send(Told::Server(n));
                ctx.request_repaint();
            };
            match sign_in(&address, &still, &say) {
                Ok(Some(new)) => say(News::In(Box::new(new))),
                Err(e) if still.strong_count() > 0 => say(News::Failed(e.to_string())),
                _ => {}
            }
        });
        self.view = View::Server(Look(live));
    }

    pub(super) fn heard(&mut self, news: News) {
        match (news, &mut self.view) {
            (News::Code { name, code, url }, View::Server(step)) => {
                if let Look(live) = step {
                    let qr = qrcodegen::QrCode::encode_text(&url, qrcodegen::QrCodeEcc::Medium).ok();
                    *step = Allow { _live: live.clone(), name, code, url, qr };
                }
            }
            (News::In(new), _) => {
                let data = self.data.clone();
                self.write(move |db| server::join(&data, db, &new).map(|()| new.door.name), |app, name| {
                    if matches!(app.view, View::Server(_)) {
                        app.view = View::Grid;
                    }
                    app.say(format!("Connected to {name}. Your saves and games are on their way."));
                    cloud::retry();
                    let _ = app.check.send(Check::Files);
                });
            }
            (News::Failed(e), View::Server(Look(_) | Allow { .. })) => {
                self.server();
                self.say(e);
            }
            _ => {}
        }
    }

    pub(super) fn act_server(&mut self, a: Act) {
        let hands = self.input.pad || cfg!(feature = "script");
        let View::Server(step) = &mut self.view else { return };
        match step {
            _ if a == Act::Back => self.view = View::Grid,
            Type { text, row, col } => match a {
                Act::Up => *row = row.saturating_sub(1),
                Act::Down => *row = (*row + 1).min(LETTERS.len()),
                Act::Left => *col = (*col + 9) % 10,
                Act::Right => *col = (*col + 1) % 10,
                Act::Search => drop(text.pop()),
                Act::Ok => {
                    let at = if hands { (*row, *col) } else { (LETTERS.len(), 9) };
                    self.server_key(at);
                }
                _ => {}
            },
            Allow { url, .. } if a == Act::Ok => {
                if device::open(url).is_err() {
                    self.say("Your browser couldn't be opened");
                }
            }
            On { items, at, .. } => match a {
                Act::Up => *at = at.saturating_sub(1),
                Act::Down => *at = (*at + 1).min(items.len() - 1),
                Act::Ok => {
                    let what = items[*at];
                    self.do_server(what);
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn server_key(&mut self, (row, col): (usize, usize)) {
        let View::Server(Type { text, .. }) = &mut self.view else { return };
        match LETTERS.get(row).and_then(|k| k.chars().nth(col)) {
            Some(c) => text.push(c),
            None if col < 4 => text.push_str(".com"),
            None if col < 7 => drop(text.pop()),
            None if text.trim().is_empty() => self.say("Type your server's address first"),
            None => {
                let address = text.clone();
                self.connect(address);
            }
        }
    }

    fn do_server(&mut self, what: &str) {
        let Some(server) = server::get(&self.data) else { return self.server() };
        let data = self.data.clone();
        match what {
            AGAIN => self.connect(server.door.address),
            OUT => {
                self.view = View::Grid;
                self.say("Signing out…");
                stream::forget(&self.data, &server);
                self.write(move |db| server::leave(&data, db), |app, ()| {
                    app.say("Signed out. Downloaded games and saves are still here.");
                    let _ = app.tell.send(Told::Changed);
                });
            }
            _ => {
                self.view = View::Grid;
                self.say("Syncing your saves…");
                let (tell, ctx) = (self.tell.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    cloud::retry();
                    let how = cloud::check(&server).and_then(|()| cloud::catch_up(&data, &db::open(&data)?));
                    let note = match how {
                        Ok(0) => "All your saves are synced".into(),
                        Ok(n) => format!("Saved both here and there: {n}. Pick a save when you next play each."),
                        Err(Fail::Away) => "Your server is away. Saves go up once it's back.".into(),
                        Err(Fail::Other(e)) => format!("Your saves couldn't be synced: {e}"),
                        Err(e) => server::lost(&e).into(),
                    };
                    let _ = tell.send(Told::Note(note));
                    ctx.request_repaint();
                });
            }
        }
    }

    pub(super) fn draw_server(&mut self, ui: &mut Ui, full: Rect) {
        let View::Server(step) = &mut self.view else { return };
        let p = ui.painter().clone();
        match step {
            Type { text, row, col } => {
                typed(ui, text);
                let shade = ui.interact(full, Id::new("shade"), Sense::click());
                p.rect_filled(full, 0.0, Color32::from_black_alpha(220));
                let r = keyboard(full);
                let field = Rect::from_min_size(r.min - vec2(0.0, 68.0), vec2(r.width(), 52.0));
                line(&p, field.min - vec2(0.0, 66.0), "Your server's address", bold(20.0), TEXT, r.width());
                let what = "It keeps your saves in step on every device, and can have games to download.";
                line(&p, field.min - vec2(0.0, 34.0), what, plain(14.0), TEXT_2, r.width());
                p.rect(field, 10.0, SURFACE, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
                line(&p, field.min + vec2(16.0, 16.0), &format!("{text}|"), plain(17.0), TEXT, r.width() - 32.0);
                let at = (*row, *col);
                if let Some(k) = keys(ui, full, &LETTERS, [".com", "Delete", "Connect"], at) {
                    self.server_key(k);
                } else if shade.clicked() && shade.interact_pointer_pos().is_some_and(|c| c.y < field.top() - 80.0) {
                    self.view = View::Grid;
                }
            }
            Look(_) => {
                p.rect_filled(full, 0.0, Color32::from_black_alpha(170));
                ui.interact(full, Id::new("shade"), Sense::click());
                centered(&p, full, "Looking for your server…", bold(18.0), TEXT);
            }
            Allow { name, code, url, qr, .. } => {
                p.rect_filled(full, 0.0, Color32::from_black_alpha(170));
                ui.interact(full, Id::new("shade"), Sense::click());
                let panel = Rect::from_center_size(full.center(), vec2((full.width() - 40.0).min(720.0), 304.0));
                p.rect(panel, 16.0, SURFACE, Stroke::new(1.0, SURFACE_3), StrokeKind::Inside);
                let white = Rect::from_min_size(panel.min + Vec2::splat(28.0), Vec2::splat(248.0));
                if let Some(qr) = qr {
                    p.rect_filled(white, 10.0, Color32::WHITE);
                    squares(&p, white, qr);
                }
                let (left, wide) = (white.right() + 32.0, panel.right() - white.right() - 60.0);
                let title = format!("Sign in to {name}");
                let mut y = line(&p, pos2(left, white.top()), &title, bold(20.0), TEXT, wide).bottom() + 8.0;
                let how = "Scan this with your phone, or open it in this device's browser. Allow it there if it shows this code:";
                y = wrapped(&p, pos2(left, y), how, plain(14.0), TEXT_2, wide, 4).bottom() + 14.0;
                line(&p, pos2(left, y), code, bold(32.0), ACCENT, wide);
                let b = Rect::from_min_size(pos2(left, white.bottom() - 48.0), vec2(wide.min(240.0), 48.0));
                p.rect_filled(b, 10.0, ACCENT);
                centered(&p, b, "Open in browser", bold(15.0), BG);
                if ui.interact(b, Id::new("open"), Sense::click()).clicked() && device::open(url).is_err() {
                    self.say("Your browser couldn't be opened");
                }
            }
            On { title, items, at } => match titled(ui, full, title, items, *at) {
                Picked::One(i) => {
                    let what = items[i];
                    self.do_server(what);
                }
                Picked::Close => self.view = View::Grid,
                Picked::No => {}
            },
        }
    }
}

/// Finds the server and waits for the player to allow it, for as long as they're looking at this.
fn sign_in(address: &str, still: &Weak<()>, say: &impl Fn(News)) -> anyhow::Result<Option<Server>> {
    let door = server::find(address)?;
    if still.strong_count() == 0 {
        return Ok(None);
    }
    let wait = door.knock()?;
    say(News::Code { name: door.name.clone(), code: wait.code.clone(), url: wait.url.clone() });
    loop {
        std::thread::sleep(wait.every);
        if still.strong_count() == 0 {
            return Ok(None);
        }
        if let Some(new) = door.answer(&wait)? {
            if still.strong_count() == 0 {
                // Called off at the last moment.
                let _ = new.call("DELETE", "/signin", &[], None, 8);
                return Ok(None);
            }
            return Ok(Some(new));
        }
    }
}

fn squares(p: &Painter, r: Rect, qr: &qrcodegen::QrCode) {
    let n = qr.size();
    // Four squares of white around it are part of a QR code.
    let one = r.width() / (n + 8) as f32;
    let from = r.center() - Vec2::splat(one * n as f32 / 2.0);
    let mut mesh = Mesh::default();
    for y in 0..n {
        for x in (0..n).filter(|x| qr.get_module(*x, y)) {
            mesh.add_colored_rect(Rect::from_min_size(from + vec2(x as f32, y as f32) * one, Vec2::splat(one)), Color32::BLACK);
        }
    }
    p.add(mesh);
}
