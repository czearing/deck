//! The player's own server: finding it, signing in to it, and asking it for saves and games. Any server that answers as
//! `docs/server.md` says will do.
use crate::delta::{Sum, Summed, Sums};
use crate::{tag, whole};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const FILE: &str = "server.json";
const MOST: u64 = 64 << 20;
/// How many pieces of a game to fetch at once. One connection rarely gets all of the speed there is.
pub const PIECES: usize = 8;
pub const AGAIN: &str = "Sign in to your server again in Settings → Server";

/// The server stopped taking the token.
static SHUT: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub enum Fail {
    /// The server can't be reached.
    Away,
    /// It doesn't take the token.
    Key,
    /// This player may not use it.
    Barred,
    /// It hasn't got that.
    Never,
    /// The save there changed in the meantime.
    Stale,
    Other(String),
}

impl<E: Into<anyhow::Error>> From<E> for Fail {
    fn from(e: E) -> Self {
        Fail::Other(format!("{:#}", e.into()))
    }
}

/// A server that was found, before anyone signed in.
#[derive(Clone, PartialEq)]
pub struct Door {
    pub address: String,
    api: String,
    pub name: String,
}

pub struct Server {
    pub door: Door,
    pub user: String,
    token: String,
}

/// A sign-in the player has yet to allow.
pub struct Wait {
    device: String,
    pub code: String,
    pub url: String,
    pub every: Duration,
    until: Instant,
}

/// What a game that's a whole folder is made of, in the order its bytes come.
pub struct Made {
    pub files: Vec<(String, u64)>,
    /// Where in it its saves go.
    pub saves: Option<String>,
    pub version: Option<String>,
}

/// A game the server offers.
pub struct Offer {
    pub id: String,
    pub file: String,
    pub size: i64,
    /// The folder it's in and its own, when it's a whole folder. `file` is then the one in there to start.
    pub whole: Option<(String, String)>,
    /// Another one once anything in that folder changes.
    pub version: Option<String>,
    /// Where on the server it plays in a browser.
    pub cloud: Option<String>,
}

pub struct Offers {
    pub games: Vec<Offer>,
    pub next: Option<String>,
    pub tag: Option<String>,
}

pub struct Part {
    /// Whether it's only what was asked for.
    pub some: bool,
    pub from: u64,
    /// The whole file's.
    pub size: Option<u64>,
    pub body: Box<dyn Read + Send + Sync>,
}

/// Connections for a download, kept open between its pieces. One that goes quiet is soon given up for a new one.
pub fn line() -> ureq::Agent {
    web().timeout_read(Duration::from_secs(4)).max_idle_connections_per_host(PIECES).redirects(0).build()
}

/// Connections for sending a game.
pub fn up() -> ureq::Agent {
    web().timeout_read(Duration::from_secs(120)).max_idle_connections_per_host(PIECES).redirects(0).build()
}

/// How long a connection nobody used is still trusted.
const IDLE: Duration = Duration::from_secs(45);

fn web() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).timeout_read(Duration::from_secs(30)).user_agent("deck")
}

pub fn read(res: ureq::Response) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    res.into_reader().take(MOST).read_to_end(&mut out)?;
    Ok(out)
}

fn text(v: &Value, name: &str) -> Result<String> {
    Ok(v[name].as_str().with_context(|| format!("The server left out \"{name}\""))?.to_string())
}

/// An address on the player's own network, where servers rarely have a certificate.
fn near(host: &str) -> bool {
    let bare = host.rsplit_once(':').filter(|p| p.1.bytes().all(|b| b.is_ascii_digit())).map_or(host, |p| p.0);
    match bare.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            let [a, b, ..] = ip.octets();
            // The last is what private networks such as Tailscale use.
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || (a == 100 && (64..128).contains(&b))
        }
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.segments()[0] & 0xfe00 == 0xfc00,
        Err(_) => !bare.contains('.') || bare.ends_with(".local") || bare.ends_with(".lan"),
    }
}

/// `https://host` of an address.
fn origin(url: &str) -> Option<&str> {
    let from = url.find("://")? + 3;
    Some(&url[..url[from..].find('/').map_or(url.len(), |i| from + i)])
}

/// Looks for a server at what the player typed.
pub fn find(typed: &str) -> Result<Door> {
    let typed = typed.trim().trim_end_matches('/');
    let bare = typed.strip_prefix("https://").or(typed.strip_prefix("http://")).unwrap_or(typed);
    let host = bare.split('/').next().unwrap_or("");
    ensure!(!host.is_empty() && !host.contains(char::is_whitespace), "Type your server's address");
    let mut tries = if typed.starts_with("http://") { vec![] } else { vec!["https"] };
    if near(host) {
        tries.push("http");
    }
    ensure!(!tries.is_empty(), "That address needs to start with https://");
    let mut met = false;
    for kind in tries {
        let res = match web().build().get(&format!("{kind}://{host}/.well-known/deck")).timeout(Duration::from_secs(12)).call() {
            Ok(r) => r,
            Err(e) => {
                met |= matches!(e, ureq::Error::Status(..));
                continue;
            }
        };
        met = true;
        // It may have sent us on, such as to its www.
        let at = origin(res.get_url()).unwrap_or("").to_string();
        if !at.starts_with("https://") && !near(at.trim_start_matches("http://")) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&read(res)?) else { continue };
        if let (Some(name), Some(api)) = (v["name"].as_str(), v["api"].as_str().filter(|a| a.starts_with('/'))) {
            let name = name.trim().chars().take(40).collect();
            return Ok(Door { address: at, api: api.trim_end_matches('/').into(), name });
        }
    }
    bail!(if met { "That server doesn't work with Deck, or needs an update" } else { "There's no answer from that address" })
}

impl Door {
    /// Asks to be let in, which the player then allows on the server's own page.
    pub fn knock(&self) -> Result<Wait> {
        let ask = json!({ "client": format!("Deck on {}", crate::device::name()) });
        let res = web().redirects(0).build().post(&format!("{}{}/signin", self.address, self.api));
        let res = res.timeout(Duration::from_secs(15)).set("content-type", "application/json").send_string(&ask.to_string());
        let v: Value = serde_json::from_slice(&read(res.context("The server couldn't start a sign-in")?)?)?;
        let url = text(&v, "url")?;
        ensure!(url.starts_with('/'), "The server sent a page that isn't its own");
        Ok(Wait {
            device: text(&v, "device")?,
            code: text(&v, "code")?,
            url: format!("{}{url}", self.address),
            every: Duration::from_secs(v["every"].as_u64().unwrap_or(2).clamp(1, 30)),
            until: Instant::now() + Duration::from_secs(v["expires"].as_u64().unwrap_or(600).min(3600)),
        })
    }

    /// Whether the player has allowed it yet.
    pub fn answer(&self, wait: &Wait) -> Result<Option<Server>> {
        ensure!(wait.until > Instant::now(), "That code ran out. Try again.");
        let ask = json!({ "device": wait.device }).to_string();
        let res = web().redirects(0).build().post(&format!("{}{}/signin/poll", self.address, self.api));
        match res.timeout(Duration::from_secs(15)).set("content-type", "application/json").send_string(&ask) {
            Ok(r) if r.status() == 200 => {
                let v: Value = serde_json::from_slice(&read(r)?)?;
                Ok(Some(Server { door: self.clone(), user: text(&v, "user")?, token: text(&v, "token")? }))
            }
            Err(ureq::Error::Status(403, _)) => bail!("The server was told not to connect this device"),
            Err(ureq::Error::Status(404 | 410, _)) => bail!("That code ran out. Try again."),
            // Still waiting, or out of reach for a moment.
            _ => Ok(None),
        }
    }
}

/// The server that's signed in to.
pub fn get(data: &Path) -> Option<Server> {
    let v: Value = serde_json::from_slice(&std::fs::read(data.join(FILE)).ok()?).ok()?;
    let s = |k| text(&v, k).ok();
    let door = Door { address: s("address")?, api: s("api")?, name: s("name")? };
    Some(Server { door, user: s("user")?, token: s("token")? })
}

/// Whether it wants the player to sign in again.
pub fn shut() -> bool {
    SHUT.load(Relaxed)
}

/// Keeps a sign-in, and lets go of any other server.
pub fn join(data: &Path, db: &Connection, new: &Server) -> Result<()> {
    if get(data).is_some_and(|old| old.door.address != new.door.address || old.user != new.user) {
        leave(data, db)?;
    }
    let Server { door: Door { address, api, name }, user, token } = new;
    let all = json!({ "address": address, "api": api, "name": name, "user": user, "token": token });
    let (at, part): (PathBuf, PathBuf) = (data.join(FILE), data.join("server.part"));
    let _ = std::fs::remove_file(&part);
    let mut how = std::fs::OpenOptions::new();
    how.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    std::io::Write::write_all(&mut how.open(&part)?, all.to_string().as_bytes())?;
    std::fs::rename(&part, &at)?;
    SHUT.store(false, Relaxed);
    Ok(())
}

/// Signs out. Its games leave the library, except the ones on this device.
pub fn leave(data: &Path, db: &Connection) -> Result<()> {
    let Some(old) = get(data) else { return Ok(()) };
    // If it's away, the player can still end this sign-in from the server's own settings.
    let _ = old.call("DELETE", "/signin", &[], None, 8);
    std::fs::remove_file(data.join(FILE))?;
    SHUT.store(false, Relaxed);
    forget(db, &old.door.address)
}

/// Takes a server's games out of the library.
pub fn forget(db: &Connection, address: &str) -> Result<()> {
    tag::remove_folder(db, Path::new(address))?;
    db.execute("UPDATE game SET origin=NULL WHERE origin>? AND origin<?", params![format!("{address}/"), format!("{address}0")])?;
    db.execute("UPDATE game SET cloud=NULL WHERE cloud IS NOT NULL", [])?;
    // What was the same here and there means nothing to another server.
    db.execute("DELETE FROM kept WHERE name IN ('offers','states','slots','played') OR name GLOB 'save:*' OR name GLOB 'slots:*' OR name GLOB 'twin:*' OR name GLOB 'off:*' OR name GLOB 'got:*' OR name GLOB 'new:*'", [])?;
    Ok(())
}

/// Whether this is a plain path to a page on the server, as anything else could lead the browser elsewhere.
fn page(path: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_/?=&".contains(&b);
    path.len() <= 200 && path.starts_with('/') && !path.starts_with("//") && path.bytes().all(plain)
}

/// The id in a game's place in the library, `https://host/<id>/…`, if it's on a server.
pub fn id_in(path: &str) -> Option<&str> {
    path.split_once("://")?.1.split('/').nth(1).filter(|id| id.contains('-'))
}

impl Server {
    /// What signs a request in. For this address only.
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    pub fn call(&self, method: &str, path: &str, heads: &[(&str, &str)], body: Option<&[u8]>, wait: u64) -> Result<ureq::Response, Fail> {
        // Kept open between requests, as greeting the server again takes longer than most of its answers. After a while,
        // which the device may have slept through, or once it fails, a new one is surer.
        static LINE: Mutex<Option<(ureq::Agent, Instant)>> = Mutex::new(None);
        let line = {
            let mut kept = LINE.lock().unwrap_or_else(|e| e.into_inner());
            let line = kept.take().filter(|l| l.1.elapsed() < IDLE).map_or_else(|| web().redirects(0).build(), |l| l.0);
            *kept = Some((line.clone(), Instant::now()));
            line
        };
        let how = self.call_on(&line, method, path, heads, body, wait);
        *LINE.lock().unwrap_or_else(|e| e.into_inner()) = (!matches!(how, Err(Fail::Away))).then(|| (line, Instant::now()));
        how
    }

    /// Opens the connection a game's save is about to be asked for on. What's asked for isn't there.
    pub fn warm(&self) {
        let _ = self.call("HEAD", "/saves/none", &[], None, 10);
    }

    fn call_on(&self, line: &ureq::Agent, method: &str, path: &str, heads: &[(&str, &str)], body: Option<&[u8]>, wait: u64) -> Result<ureq::Response, Fail> {
        // The token goes nowhere but to this address.
        let mut ask = line.request(method, &format!("{}{}{path}", self.door.address, self.door.api));
        ask = ask.set("authorization", &self.bearer());
        // A download takes as long as it takes.
        if wait > 0 {
            ask = ask.timeout(Duration::from_secs(wait));
        }
        for (k, v) in heads {
            ask = ask.set(k, v);
        }
        let res = match body {
            Some(b) => ask.set("content-type", "application/octet-stream").send_bytes(b),
            None => ask.call(),
        };
        match res {
            Ok(r) if r.status() < 300 || r.status() == 304 => {
                SHUT.store(false, Relaxed);
                Ok(r)
            }
            Ok(r) => Err(Fail::Other(format!("the server answered {}", r.status()))),
            Err(ureq::Error::Status(401, _)) => {
                SHUT.store(true, Relaxed);
                Err(Fail::Key)
            }
            Err(ureq::Error::Status(403, _)) => Err(Fail::Barred),
            Err(ureq::Error::Status(404 | 410, _)) => Err(Fail::Never),
            Err(ureq::Error::Status(409 | 412, _)) => Err(Fail::Stale),
            Err(ureq::Error::Status(413, _)) => Err(Fail::Other("it's bigger than your server takes".into())),
            Err(ureq::Error::Status(n, _)) if n < 500 => Err(Fail::Other(format!("the server answered {n}"))),
            Err(_) => Err(Fail::Away),
        }
    }

    /// Some of the games it offers, or nothing if the list is still the one `tag` stands for.
    pub fn offers(&self, next: Option<&str>, tag: Option<&str>) -> Result<Option<Offers>, Fail> {
        // A connection can stall where a new one goes right through.
        match self.offers_once(next, tag) {
            Err(Fail::Away | Fail::Other(_)) => self.offers_once(next, tag),
            how => how,
        }
    }

    fn offers_once(&self, next: Option<&str>, tag: Option<&str>) -> Result<Option<Offers>, Fail> {
        let path = match next {
            Some(n) => n.strip_prefix(&self.door.api).context("The next page isn't on this server")?,
            None => "/games",
        };
        let heads: Vec<(&str, &str)> = tag.map(|t| ("if-none-match", t)).into_iter().collect();
        let res = self.call("GET", path, &heads, None, 30)?;
        if res.status() == 304 {
            return Ok(None);
        }
        let tag = res.header("etag").map(str::to_string);
        let v: Value = serde_json::from_slice(&read(res)?)?;
        let one = |g: &Value| {
            let s = |k: &str| g[k].as_str().map(str::to_string);
            Some(Offer { id: s("id")?, file: s("file")?, size: g["size"].as_i64()?, whole: s("in").zip(s("folder")), version: s("version"), cloud: s("cloud").filter(|p| page(p)) })
        };
        let games = v["games"].as_array().context("The server's list has no games in it")?.iter().filter_map(one).collect();
        Ok(Some(Offers { games, next: v["next"].as_str().map(Into::into), tag }))
    }

    /// A game's file from `from` up to `to`. A server that can't send part of one starts from the beginning.
    pub fn part(&self, line: &ureq::Agent, id: &str, from: u64, to: u64) -> Result<Part, Fail> {
        let range = format!("bytes={from}-{}", to - 1);
        let res = self.call_on(line, "GET", &format!("/games/{id}"), &[("range", &range)], None, 0)?;
        let some = res.status() == 206;
        let size = if some { res.header("content-range").and_then(|r| r.rsplit('/').next()) } else { res.header("content-length") };
        let size = size.and_then(|n| n.parse().ok());
        Ok(Part { some, from: if some { from } else { 0 }, size, body: res.into_reader() })
    }

    /// What a game that's a whole folder is made of. Nothing in it can land elsewhere.
    pub fn files(&self, id: &str) -> Result<Made> {
        let res = self.call("GET", &format!("/games/{id}/files"), &[], None, 60).map_err(|e| anyhow::anyhow!(lost(&e)))?;
        let v: Value = serde_json::from_slice(&read(res)?)?;
        let one = |f: &Value| Some((f["path"].as_str()?.to_string(), f["size"].as_u64()?));
        let all: Option<Vec<_>> = v["files"].as_array().and_then(|l| l.iter().map(one).collect());
        let all = all.context("The server left out what's in this game")?;
        whole::check(&all)?;
        let saves = v["saves"].as_str().filter(|s| whole::inside(s)).map(Into::into);
        Ok(Made { files: all, saves, version: v["version"].as_str().map(Into::into) })
    }

    /// The same down to what each block of them adds up to, which a server can take minutes to find out. Nothing if `step`
    /// stopped the wait.
    pub fn sums(&self, id: &str, mut step: impl FnMut(f32) -> bool) -> Result<Option<Sums>, Fail> {
        let mut tries = 0;
        let v: Value = loop {
            match self.call("GET", &format!("/games/{id}/sums"), &[], None, 60) {
                Ok(r) if r.status() == 202 => {
                    tries = 0;
                    let v: Value = serde_json::from_slice(&read(r)?)?;
                    if !step(v["done"].as_f64().unwrap_or(0.0) as f32) {
                        return Ok(None);
                    }
                }
                Ok(r) => break serde_json::from_slice(&read(r)?)?,
                Err(Fail::Away) if tries < 6 => tries += 1,
                Err(e) => return Err(e),
            }
            std::thread::sleep(Duration::from_secs(1));
        };
        let block = v["block"].as_u64().filter(|n| (1 << 16..=64 << 20).contains(n)).context("The server left out how it adds files up")?;
        let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        let sum = |s: &[u8]| {
            let mut out: Sum = [0; 20];
            for (o, d) in out.iter_mut().zip(s.chunks(2)) {
                *o = digit(d[0])? << 4 | digit(d[1])?;
            }
            Some(out)
        };
        let one = |f: &Value| {
            let (path, size, all) = (f["path"].as_str()?.to_string(), f["size"].as_u64()?, f["sums"].as_str()?.as_bytes());
            let sums = all.chunks_exact(40).map(sum).collect::<Option<Vec<_>>>()?;
            Some(Summed { path, size, sums }).filter(|_| all.len() as u64 == size.div_ceil(block) * 40)
        };
        let files: Option<Vec<_>> = v["files"].as_array().and_then(|l| l.iter().map(one).collect());
        let files = files.context("The server left out what's in this game")?;
        whole::check(&files.iter().map(|f| (f.path.clone(), f.size)).collect::<Vec<_>>())?;
        let run = text(&v, "run")?;
        if !files.iter().any(|f| f.path == run) {
            return Err(Fail::Other("the server's answer made no sense".into()));
        }
        let saves = v["saves"].as_str().filter(|s| whole::inside(s)).map(Into::into);
        Ok(Some(Sums { version: text(&v, "version")?, run, saves, block, files }))
    }

    /// The small cover it has for a game.
    pub fn cover(&self, id: &str) -> Result<Vec<u8>, Fail> {
        static LINE: OnceLock<ureq::Agent> = OnceLock::new();
        let line = LINE.get_or_init(|| web().max_idle_connections_per_host(PIECES).redirects(0).build());
        Ok(read(self.call_on(line, "GET", &format!("/games/{id}/cover"), &[], None, 15)?)?)
    }

    /// The files a game needs beside its own, in the order they're numbered.
    pub fn needs(&self, id: &str) -> Result<Vec<(String, u64)>> {
        let res = match self.call("GET", &format!("/games/{id}/needs"), &[], None, 30) {
            Err(Fail::Never) => return Ok(vec![]),
            how => how.map_err(|e| anyhow::anyhow!(lost(&e)))?,
        };
        let v: Value = serde_json::from_slice(&read(res)?)?;
        let one = |f: &Value| Some((f["file"].as_str().filter(|n| tag::plain_name(n))?.to_string(), f["size"].as_u64().filter(|n| *n > 0)?));
        let all: Option<Vec<_>> = v["files"].as_array().and_then(|l| l.iter().map(one).collect());
        all.context("The server left out what this game needs")
    }

    /// Starts sending a folder, or goes on with it: the upload's id, how big its pieces are, and the ones already there.
    pub fn begin(&self, line: &ureq::Agent, plan: &Value) -> Result<(String, u64, HashSet<u64>), Fail> {
        let v: Value = serde_json::from_slice(&read(self.call_on(line, "POST", "/uploads", &[], Some(plan.to_string().as_bytes()), 0)?)?)?;
        let id = text(&v, "id")?;
        let piece = v["piece"].as_u64().filter(|n| (1 << 16..=64 << 20).contains(n)).context("The server left out how to send it")?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Fail::Other("the server's answer made no sense".into()));
        }
        Ok((id, piece, v["have"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect()))
    }

    pub fn put(&self, line: &ureq::Agent, id: &str, n: u64, body: &[u8]) -> Result<(), Fail> {
        self.call_on(line, "PUT", &format!("/uploads/{id}/{n}"), &[], Some(body), 0).map(drop)
    }

    /// Puts what was sent in the library, and answers what it's called there and its version.
    pub fn finish(&self, line: &ureq::Agent, id: &str) -> Result<Option<(String, Option<String>)>, Fail> {
        let res = self.call_on(line, "POST", &format!("/uploads/{id}"), &[], Some(b"{}"), 0)?;
        let v: Option<Value> = read(res).ok().and_then(|b| serde_json::from_slice(&b).ok());
        Ok(v.and_then(|v| Some((v["id"].as_str()?.to_string(), v["version"].as_str().map(Into::into)))))
    }

    pub fn has(&self, id: &str) -> Result<()> {
        self.call("HEAD", &format!("/games/{id}"), &[], None, 10).map(drop).map_err(|e| anyhow::anyhow!(lost(&e)))
    }
}

pub fn lost(e: &Fail) -> &'static str {
    match e {
        Fail::Away => "Your server is away",
        Fail::Key => AGAIN,
        Fail::Barred => "Your account can't play games on this server",
        _ => "Your server doesn't have this game any more",
    }
}
