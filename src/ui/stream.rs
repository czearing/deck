//! A game played on the server, whose page fills Deck's own window. The system's browser engine draws it, and is only
//! there while it's played.
use super::*;
use crate::server::{self, Server};

/// Until its page has come.
const PATIENCE: Duration = Duration::from_secs(20);
/// For a page left behind to finish sending its save.
const LINGER: Duration = Duration::from_secs(60);

pub struct Web {
    id: u32,
    title: String,
    page: String,
    server: Server,
    view: Option<os::View>,
    /// The page is there and has the keys.
    shown: bool,
    since: Instant,
    /// Deck says it's opening before anything that takes a moment.
    said: bool,
    tell: Sender<News>,
    news: Receiver<News>,
}

enum News {
    /// The page went to this path.
    At(String),
    Leave,
    /// Leave, but the page has something to finish.
    Hide,
    Done,
}

/// Whether playing it means playing it on the server.
pub(super) fn streams(g: &Game) -> bool {
    g.cloud.is_some() && !g.local && crate::net::online()
}

/// Tells Deck where the page is, and lets a controller leave it: View and Menu ask the page, which may save first, and
/// holding them leaves whatever it says.
#[cfg(any(windows, target_os = "macos"))]
const SCRIPT: &str = r#"(() => {
  const say = (m) => window.ipc.postMessage(m)
  const at = () => say('at:' + location.pathname)
  const done = () => say('done')
  window.deck = { close: (until) => {
    if (!until) return say('leave')
    say('hide')
    Promise.resolve(until).then(done, done)
  } }
  addEventListener('DOMContentLoaded', at)
  addEventListener('popstate', at)
  for (const k of ['pushState', 'replaceState']) {
    const was = history[k]
    history[k] = function () { was.apply(this, arguments); at() }
  }
  let held = 0
  setInterval(() => {
    const pads = navigator.getGamepads ? [...navigator.getGamepads()] : []
    if (!pads.some((p) => p && p.buttons[8]?.pressed && p.buttons[9]?.pressed)) return (held = 0)
    held++
    if ((held === 1 && dispatchEvent(new Event('deck:leave', { cancelable: true }))) || held === 30) say('leave')
  }, 100)
})()"#;

#[cfg(any(windows, target_os = "macos"))]
mod os {
    use super::*;
    use std::path::Path;
    use wry::dpi::{PhysicalPosition, PhysicalSize};
    use wry::http::{header::AUTHORIZATION, HeaderMap, HeaderValue};
    use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

    pub struct View {
        web: WebView,
        at: Rect,
        // Goes after the page that uses it.
        _place: WebContext,
    }

    /// Keeps what one sign-in's pages store apart from any other's.
    fn mark(s: &Server) -> [u8; 16] {
        use sha2::Digest;
        let all: [u8; 32] = sha2::Sha256::digest(format!("{}\n{}", s.door.address, s.user)).into();
        std::array::from_fn(|i| all[i])
    }

    #[cfg(windows)]
    fn folder(data: &Path, s: &Server) -> PathBuf {
        data.join("web").join(mark(s).iter().map(|b| format!("{b:02x}")).collect::<String>())
    }

    fn bounds(ctx: &Context, r: Rect) -> wry::Rect {
        let k = ctx.pixels_per_point();
        wry::Rect {
            position: PhysicalPosition::new((r.left() * k).round() as i32, (r.top() * k).round() as i32).into(),
            size: PhysicalSize::new((r.width() * k).round() as u32, (r.height() * k).round() as u32).into(),
        }
    }

    fn within(url: &str, address: &str) -> bool {
        url.strip_prefix(address).is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
    }

    pub fn open(w: &Web, data: &Path, ctx: &Context, frame: &eframe::Frame) -> anyhow::Result<View> {
        #[cfg(windows)]
        let mut place = WebContext::new(Some(folder(data, &w.server)));
        #[cfg(not(windows))]
        let (mut place, _) = (WebContext::new(None), data);
        let mut key: HeaderValue = w.server.bearer().parse()?;
        key.set_sensitive(true);
        let heads = HeaderMap::from_iter([(AUTHORIZATION, key)]);
        let at = ctx.available_rect();
        let own = w.server.door.address.clone();
        let (near, tell, wake) = (own.clone(), w.tell.clone(), ctx.clone());
        let view = WebViewBuilder::new_with_web_context(&mut place)
            .with_url_and_headers(format!("{own}{}", w.page), heads)
            .with_visible(false)
            .with_focused(false)
            .with_autoplay(true)
            .with_background_color((0, 0, 0, 255))
            .with_bounds(bounds(ctx, at))
            .with_initialization_script_for_main_only(SCRIPT, true)
            // The page stays on the server, and opens nothing else.
            .with_navigation_handler(move |url| within(&url, &near) || url.starts_with("about:") || url.starts_with("blob:"))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_ipc_handler(move |m| {
                if !within(&m.uri().to_string(), &own) {
                    return;
                }
                let news = match m.body().as_str() {
                    "leave" => News::Leave,
                    "hide" => News::Hide,
                    "done" => News::Done,
                    other => match other.strip_prefix("at:") {
                        Some(path) => News::At(path.into()),
                        None => return,
                    },
                };
                let _ = tell.send(news);
                wake.request_repaint();
            });
        #[cfg(target_os = "macos")]
        let view = wry::WebViewBuilderExtDarwin::with_data_store_identifier(view, mark(&w.server));
        #[cfg(windows)]
        let view = {
            use wry::WebViewBuilderExtWindows;
            view.with_browser_accelerator_keys(false).with_default_context_menus(false)
        };
        let web = view.build_as_child(frame)?;
        Ok(View { web, at, _place: place })
    }

    impl View {
        pub fn fit(&mut self, ctx: &Context) {
            let at = ctx.available_rect();
            if at != self.at && self.web.set_bounds(bounds(ctx, at)).is_ok() {
                self.at = at;
            }
        }

        pub fn show(&self) {
            let _ = self.web.set_visible(true);
            let _ = self.web.focus();
        }

        pub fn hide(&self) {
            let _ = self.web.set_visible(false);
            let _ = self.web.focus_parent();
        }
    }

    #[cfg(windows)]
    pub fn forget(data: &Path, s: &Server) {
        let _ = std::fs::remove_dir_all(folder(data, s));
    }

    #[cfg(target_os = "macos")]
    pub fn forget(_: &Path, s: &Server) {
        <WebView as wry::WebViewExtDarwin>::remove_data_store(&mark(s), |_| ());
    }
}

/// Elsewhere the player's own browser does it.
#[cfg(not(any(windows, target_os = "macos")))]
mod os {
    use super::*;
    use std::path::Path;

    pub struct View;

    pub fn open(w: &Web, _: &Path, _: &Context, _: &eframe::Frame) -> anyhow::Result<View> {
        let _ = (w.server.bearer(), &w.tell, News::Leave, News::Hide, News::Done, News::At(String::new()));
        anyhow::bail!("pages open in the browser here")
    }

    impl View {
        pub fn fit(&mut self, _: &Context) {}
        pub fn show(&self) {}
        pub fn hide(&self) {}
    }

    pub fn forget(_: &Path, _: &Server) {}
}

/// Drops what pages kept here for a sign-in that ends.
pub(super) use os::forget;

impl App {
    pub(super) fn stream(&mut self, g: &Game) {
        let (Some(page), Some(server)) = (g.cloud.clone(), server::get(&self.data)) else { return };
        let (tell, news) = channel();
        let (id, title) = (g.id, g.title.clone());
        self.web = Some(Web { id, title, page, server, view: None, shown: false, since: Instant::now(), said: false, tell, news });
        self.ctx.request_repaint();
    }

    pub(super) fn streaming(&self) -> bool {
        self.web.as_ref().is_some_and(|w| w.shown)
    }

    pub(super) fn opening(&self) -> Option<&str> {
        self.web.as_ref().map(|w| w.title.as_str())
    }

    /// Opens the page, shows it once it's there, and closes it when the player leaves.
    pub(super) fn tend(&mut self, ctx: &Context, frame: &eframe::Frame) {
        self.parting.retain(|w| w.since.elapsed() < LINGER && !w.news.try_iter().any(|n| matches!(n, News::Done)));
        if !self.parting.is_empty() {
            ctx.request_repaint_after(Duration::from_secs(5));
        }
        let Some(w) = &mut self.web else { return };
        if !std::mem::replace(&mut w.said, true) {
            return ctx.request_repaint();
        }
        if w.view.is_none() {
            // Its last page is still sending the save this one starts from.
            if self.parting.iter().any(|p| p.id == w.id) {
                return;
            }
            w.since = Instant::now();
            match os::open(w, &self.data, ctx, frame) {
                Ok(v) => w.view = Some(v),
                Err(e) => {
                    eprintln!("page: {e:#}");
                    let to = format!("{}{}", w.server.door.address, w.page);
                    self.web = None;
                    return self.say(match device::open(&to) {
                        Ok(()) => "Opening in your browser",
                        Err(_) => "Your browser couldn't be opened",
                    });
                }
            }
        }
        let Some(v) = &mut w.view else { return };
        v.fit(ctx);
        // Coming back to the window gives Deck the keys, which are the page's.
        if w.shown && ctx.input(|i| i.events.contains(&egui::Event::WindowFocused(true))) {
            v.show();
        }
        let own = w.page.split('?').next().unwrap_or_default();
        while let Ok(news) = w.news.try_recv() {
            match news {
                News::At(path) if path == own => {
                    if !std::mem::replace(&mut w.shown, true) {
                        v.show();
                    }
                }
                News::At(_) if !w.shown => {
                    self.unstream();
                    return self.say("Your server didn't open this game. Try signing in to it again.");
                }
                News::Hide => return self.part(true),
                _ => return self.unstream(),
            }
        }
        if !w.shown {
            match PATIENCE.checked_sub(w.since.elapsed()) {
                Some(left) => ctx.request_repaint_after(left),
                None => {
                    self.unstream();
                    self.say("Your server is away");
                }
            }
        }
    }

    pub(super) fn unstream(&mut self) {
        self.part(false);
    }

    /// Goes back to Deck. A page that's kept stays out of sight until it's done.
    fn part(&mut self, keep: bool) {
        let Some(mut w) = self.web.take() else { return };
        if let Some(v) = &w.view {
            v.hide();
        }
        if w.shown {
            let id = w.id;
            self.write(move |db| Ok(db.execute("UPDATE game SET played=unixepoch() WHERE id=?", [id])?), move |app, _| {
                app.refresh(id);
                app.relist();
                let _ = app.check.send(Check::Steam);
            });
        }
        if keep {
            w.since = Instant::now();
            self.parting.push(w);
        }
        self.ctx.request_repaint();
    }
}
