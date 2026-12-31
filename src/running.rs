//! Which game is running, and moving between it and Deck. A Steam game is known by its programs' folder, so it doesn't
//! matter whether Deck, Steam or a shortcut started it. So is a program with
//! a folder of its own. An emulated one is known by the emulator Deck started.
use crate::{db, pc, steam};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub enum Watch {
    /// Deck came to the front, so see what's running.
    Look,
    /// Deck left the front.
    Away,
    /// Deck started this game, or went back to it, and takes over again when it ends.
    Ours(u32),
    /// The one being started isn't wanted any more.
    Never,
}

#[derive(Clone, PartialEq)]
struct Found {
    id: u32,
    /// Its Steam number, or 0.
    app: u32,
    /// Empty when only Steam knows it's running.
    pids: Vec<u32>,
}

impl Found {
    fn alive(&self) -> bool {
        if self.pids.is_empty() { os::steam_says() == Some(self.app) } else { self.pids.iter().any(|p| os::alive(*p)) }
    }

    fn awake(&self, data: &Path) -> bool {
        if let Some(h) = HOMES.lock().unwrap().iter().find(|h| h.id == self.id) {
            return awake(data, &h.key);
        }
        EMULATED.lock().unwrap().as_ref().is_some_and(|e| awake(data, &e.rom))
    }
}

fn plain(p: &Path) -> String {
    let s = p.to_string_lossy().to_lowercase();
    if cfg!(windows) { s.replace('/', "\\") } else { s }
}

/// A game with a folder of its own: one of Steam's, or a program.
#[derive(Clone)]
struct Home {
    id: u32,
    /// Its Steam number, or 0.
    app: u32,
    /// What `awake` knows it by.
    key: String,
    path: PathBuf,
}

static HOMES: Mutex<Vec<Home>> = Mutex::new(Vec::new());

/// The emulator Deck started last, and the game in it.
struct Emulated {
    id: u32,
    rom: String,
    pid: u32,
}

static EMULATED: Mutex<Option<Emulated>> = Mutex::new(None);

/// Takes note of an emulator just started. It's kept on disk too, for a Deck that opens while it's still running.
pub fn emulating(data: &Path, id: u32, rom: &str, pid: u32) {
    let _ = std::fs::write(data.join("emulating"), format!("{pid}\n{}\n{rom}", program(pid)));
    *EMULATED.lock().unwrap() = Some(Emulated { id, rom: rom.into(), pid });
}

/// Whether a program whose name starts like this is open.
pub fn open(name: &str) -> bool {
    os::programs().iter().any(|p| p.1.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with(name)))
}

/// Waits for a program Deck started to end. One that Windows can't finish closing has ended too.
pub fn over(child: &mut std::process::Child) {
    while matches!(child.try_wait(), Ok(None)) && os::alive(child.id()) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Takes this program's windows off the screen as it closes, so none is left there if that takes long.
pub fn hide() {
    #[cfg(windows)]
    os::hide(std::process::id());
}

fn program(pid: u32) -> String {
    os::path(pid).unwrap_or_default().to_string_lossy().into_owned()
}

/// Picks up an emulator that a Deck that's gone had started.
fn resume(data: &Path) {
    let note = std::fs::read_to_string(data.join("emulating")).unwrap_or_default();
    let mut lines = note.splitn(3, '\n');
    let (Some(Ok(pid)), Some(was), Some(rom)) = (lines.next().map(str::parse), lines.next(), lines.next()) else { return };
    let id = db::open(data).ok().and_then(|c| c.query_row("SELECT id FROM game WHERE path=?", [rom], |r| r.get(0)).ok());
    // The number may be another program's by now.
    if let Some(id) = id.filter(|_| !was.is_empty() && program(pid) == was) {
        EMULATED.lock().unwrap().get_or_insert(Emulated { id, rom: rom.into(), pid });
    }
}

/// Running games, one entry each.
fn find(games: &[Home]) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let emulator = EMULATED.lock().unwrap().as_ref().filter(|e| os::alive(e.pid)).map(|e| (e.id, e.pid));
    if let Some((id, pid)) = emulator {
        out.push(Found { id, app: 0, pids: vec![pid] });
    }
    if games.is_empty() {
        return out;
    }
    // Programs are known by where they really are, and a library can be reached through a link.
    let homes: Vec<(&Home, String)> = games
        .iter()
        .flat_map(|h| [(h, h.path.clone()), (h, h.path.canonicalize().unwrap_or_default())])
        .filter(|h| h.1.is_absolute())
        .map(|(h, p)| (h, format!("{}{}", plain(&p).trim_start_matches("\\\\?\\"), std::path::MAIN_SEPARATOR)))
        .collect();
    for (pid, path) in os::programs() {
        let path = plain(&path);
        let Some((game, _)) = homes.iter().find(|h| path.starts_with(&h.1)) else { continue };
        // Crash reporters can outlive the game they came with. An emulator can be one of Steam's games itself.
        if pc::crash(Path::new(&path)) || emulator.is_some_and(|e| e.1 == pid) {
            continue;
        }
        match out.iter_mut().find(|f| f.id == game.id) {
            Some(f) => f.pids.push(pid),
            None => out.push(Found { id: game.id, app: game.app, pids: vec![pid] }),
        }
    }
    if let Some(game) = os::steam_says().and_then(|a| games.iter().find(|h| h.app == a && a > 0)) {
        if !out.iter().any(|f| f.id == game.id) {
            out.push(Found { id: game.id, app: game.app, pids: vec![] });
        }
    }
    out
}

/// Installed games in the library. Steam's own tools are installed the same way but aren't in it.
fn homes(data: &Path) -> Vec<Home> {
    let Ok(db) = db::open(data) else { return Vec::new() };
    let id = |app: u32| {
        let mut q = db.prepare_cached("SELECT id FROM game WHERE path='steam:'||? AND local=1").ok()?;
        q.query_row([app], |r| r.get(0)).ok()
    };
    let mut all: Vec<Home> = steam::homes().into_iter().filter_map(|(app, path)| Some(Home { id: id(app)?, app, key: app.to_string(), path })).collect();
    let programs = db.prepare("SELECT id,path FROM game WHERE system=? AND local=1").and_then(|mut q| {
        q.query_map([pc::ID], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<(u32, String)>, _>>()
    });
    let programs = programs.unwrap_or_default().into_iter();
    all.extend(programs.filter_map(|(id, key)| Some(Home { id, app: 0, path: pc::home(data, &key)?, key })));
    HOMES.lock().unwrap().clone_from(&all);
    all
}

/// Games read the controller whatever is in front, so the running one stands still while Deck is.
static FROZEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static DONE: AtomicBool = AtomicBool::new(false);

fn freeze(data: &Path, pids: Vec<u32>) {
    let mut all = FROZEN.lock().unwrap();
    if all.is_empty() && !pids.is_empty() && !DONE.load(Relaxed) {
        // Written first, so the next start can undo it if this Deck never gets to.
        let list: Vec<String> = pids.iter().map(u32::to_string).collect();
        if std::fs::write(data.join("frozen"), list.join("\n")).is_ok() {
            pids.iter().for_each(|p| os::freeze(*p, true));
            *all = pids;
        }
    }
}

/// Whether Deck may freeze games. Not once it's closing, as nothing would free them.
pub fn holds(on: bool) {
    let all = FROZEN.lock().unwrap();
    DONE.store(!on, Relaxed);
    drop(all);
    if !on {
        thaw();
    }
}

pub fn thaw() {
    FROZEN.lock().unwrap().drain(..).for_each(|p| os::freeze(p, false));
}

/// Frees what a Deck that crashed left standing still.
fn recover(data: &Path) {
    let note = data.join("frozen");
    let list = std::fs::read_to_string(&note).unwrap_or_default();
    list.lines().filter_map(|l| l.parse().ok()).for_each(|p| os::freeze(p, false));
    let _ = std::fs::remove_file(note);
}

/// Whether a game carries on behind Deck, as online ones may need to. It goes by its Steam number or its file.
pub fn awake(data: &Path, game: &str) -> bool {
    std::fs::read_to_string(data.join("awake.txt")).unwrap_or_default().lines().any(|l| l.trim() == game)
}

pub fn set_awake(data: &Path, game: &str, on: bool) -> std::io::Result<()> {
    let file = data.join("awake.txt");
    let was = std::fs::read_to_string(&file).unwrap_or_default();
    let mut all: Vec<String> = was.lines().filter(|l| l.trim() != game).map(str::to_string).collect();
    if on {
        all.push(game.to_string());
        thaw();
    }
    std::fs::write(file, all.join("\n"))
}

/// Tells of each change in what's running. Sleeps until asked while nothing is.
pub fn watch(data: PathBuf, asks: Receiver<Watch>, tell: impl Fn(Option<u32>) + Send + 'static) {
    const STARTS: Duration = Duration::from_secs(180);
    const AWAY: u32 = 5;
    // Time for a full-screen game to get out of the way first.
    const LEAVES: Duration = Duration::from_millis(400);
    std::thread::spawn(move || {
        crate::device::unhurried();
        recover(&data);
        resume(&data);
        let me = std::process::id();
        // The game has been in front, or was running before Deck looked: it isn't still opening.
        let mut met = false;
        let mut front: Option<Instant> = None;
        let mut now: Option<Found> = None;
        let mut ours: Option<u32> = None;
        let mut until: Option<Instant> = None;
        let mut games = Vec::new();
        // Since when a game Deck started may still need to be made full screen.
        #[cfg(windows)]
        let mut opening: Option<Instant> = None;
        #[cfg(windows)]
        let mut fill = os::Fill::default();
        // How many looks in a row something else has been in front of the game.
        let mut away = 0;
        loop {
            let ask = match (&now, until) {
                (None, None) => asks.recv().map_err(|_| RecvTimeoutError::Disconnected),
                _ if front.is_some_and(|t| t.elapsed() < LEAVES * 2) => asks.recv_timeout(Duration::from_millis(250)),
                _ => asks.recv_timeout(Duration::from_millis(if until.is_some() { 500 } else { 1000 })),
            };
            match ask {
                Ok(Watch::Look) => {}
                Ok(Watch::Away) => {
                    thaw();
                    (met, front) = (true, None);
                    continue;
                }
                Ok(Watch::Ours(id)) => {
                    thaw();
                    (ours, away, met, front) = (Some(id), 0, false, None);
                    until = now.as_ref().is_none_or(|n| n.id != id).then(|| Instant::now() + STARTS);
                    #[cfg(windows)]
                    {
                        opening = until.map(|_| Instant::now());
                    }
                }
                Ok(Watch::Never) => (ours, until) = (None, None),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let asked = ask.is_ok();
            if until.is_some_and(|t| t < Instant::now()) {
                until = None;
            }
            if now.is_some() {
                if os::front_is(me) {
                    let since = *front.get_or_insert_with(Instant::now);
                    if met && since.elapsed() >= LEAVES && FROZEN.lock().unwrap().is_empty() && !now.as_ref().is_some_and(|n| n.awake(&data)) {
                        // Asked for again, as a game can have started more programs since.
                        freeze(&data, now.as_ref().map(|n| pids(n.id)).unwrap_or_default());
                    }
                } else {
                    thaw();
                    (met, front) = (true, None);
                }
            }
            #[cfg(windows)]
            if let Some(n) = now.as_ref().filter(|n| Some(n.id) == ours && opening.is_some()) {
                let its = |pid: u32| pid != me && (n.pids.contains(&pid) || pids(n.id).contains(&pid));
                if fill.look(its) || opening.is_some_and(|t| t.elapsed() > STARTS) {
                    opening = None;
                }
            }
            if !asked && until.is_none() && now.as_ref().is_some_and(Found::alive) {
                away = if elsewhere(now.as_ref()) { away + 1 } else { 0 };
                continue;
            }
            if asked {
                games = homes(&data);
            }
            let pick = |mut all: Vec<Found>| {
                let i = ours.and_then(|o| all.iter().position(|f| f.id == o)).unwrap_or(0);
                (i < all.len()).then(|| all.swap_remove(i))
            };
            let mut new = pick(find(&games));
            if new.is_none() && now.is_some() {
                // A launcher can close a moment before the game it opens.
                std::thread::sleep(Duration::from_millis(1200));
                new = pick(find(&games));
            }
            if new.as_ref().is_some_and(|n| Some(n.id) == ours) {
                until = None;
            }
            let (was, is) = (now.as_ref().map(|f| f.id), new.as_ref().map(|f| f.id));
            now = new;
            if was != is {
                thaw();
                (met, front) = (is.is_some() && is != ours, None);
                tell(is);
                if was.is_some() && was == ours {
                    if is.is_none() && away < AWAY {
                        os::raise(&[std::process::id()]);
                    }
                    ours = None;
                }
                away = 0;
            }
        }
    });
}

/// Whether something that's neither the game nor Deck nor Steam is in front.
fn elsewhere(game: Option<&Found>) -> bool {
    let Some((pid, path)) = os::front() else { return false };
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let known = ["steam", "explorer.exe", "finder", "gameoverlayui"].iter().any(|n| name.starts_with(n));
    pid != std::process::id() && !known && game.is_some_and(|g| !g.pids.is_empty() && !g.pids.contains(&pid))
}

fn pids(id: u32) -> Vec<u32> {
    let home: Vec<Home> = HOMES.lock().unwrap().iter().filter(|h| h.id == id).cloned().collect();
    find(&home).into_iter().find(|f| f.id == id).map(|f| f.pids).unwrap_or_default()
}

/// Brings a running game to the front; false if it has no window to show.
pub fn show(id: u32) -> bool {
    thaw();
    os::raise(&pids(id))
}

/// Lets the game about to start take the front.
pub fn give_way() {
    os::give_way();
}

/// Asks a game to close, and ends it if it hasn't after a while.
pub fn quit(id: u32) {
    std::thread::spawn(move || {
        thaw();
        let all = pids(id);
        os::close(&all);
        let since = Instant::now();
        while all.iter().any(|p| os::alive(*p)) {
            if since.elapsed() > Duration::from_secs(8) {
                all.iter().for_each(|p| os::end(*p));
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

/// Set for the copy an update starts, which opens while the old one is still closing.
pub const NEXT: &str = "DECK_NEXT";

/// Makes this the only Deck. If one is open already it's brought to the front instead, and this returns false.
pub fn only(data: &Path) -> bool {
    let _ = std::fs::create_dir_all(data);
    let (lock, note) = (data.join("open.lock"), data.join("open.pid"));
    #[cfg(unix)]
    let bell = data.join("open.sock");
    #[cfg(unix)]
    let ring = bell.clone();
    let Ok(f) = File::create(lock) else { return true };
    let mine = move |f: File| {
        let _ = std::fs::write(&note, std::process::id().to_string());
        #[cfg(unix)]
        listen(&bell);
        // Held until Deck closes.
        std::mem::forget(f);
    };
    if f.try_lock().is_ok() {
        mine(f);
        return true;
    }
    if std::env::var_os(NEXT).is_none() {
        // It may be only just opening, or just closing.
        for _ in 0..12 {
            let pid = std::fs::read_to_string(data.join("open.pid")).ok().and_then(|s| s.trim().parse().ok());
            #[cfg(unix)]
            if std::os::unix::net::UnixStream::connect(&ring).is_ok() {
                return false;
            }
            if pid.is_some_and(|p| os::alive(p) && os::raise(&[p])) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(250));
            if f.try_lock().is_ok() {
                mine(f);
                return true;
            }
        }
    }
    std::thread::spawn(move || {
        if f.lock().is_ok() {
            mine(f);
        }
    });
    true
}

/// A Mac only lets a program bring itself forward, so a second copy asks the first to.
#[cfg(unix)]
fn listen(bell: &Path) {
    let _ = std::fs::remove_file(bell);
    if let Ok(l) = std::os::unix::net::UnixListener::bind(bell) {
        std::thread::spawn(move || l.incoming().flatten().for_each(|_| _ = os::raise(&[std::process::id()])));
    }
}

#[cfg(windows)]
mod os {
    use std::path::PathBuf;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT, STILL_ACTIVE, WAIT_TIMEOUT};
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_MENU};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    pub fn path(pid: u32) -> Option<PathBuf> {
        // SAFETY: the buffer and its length go together, and the handle is closed.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n);
            CloseHandle(h);
            (ok != 0).then(|| String::from_utf16_lossy(&buf[..n as usize]).into())
        }
    }

    fn all() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        // SAFETY: the entry's size is set, as the calls require.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snap, &mut e);
            while more != 0 {
                let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
                more = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);
        }
        out
    }

    pub fn programs() -> Vec<(u32, PathBuf)> {
        all().into_iter().filter_map(|(p, _)| Some((p, path(p)?))).collect()
    }

    /// One that has ended may stay around, stuck on a driver, but has its exit code by then.
    pub fn alive(pid: u32) -> bool {
        // SAFETY: plain calls on a handle that's closed after.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0;
            let ended = GetExitCodeProcess(h, &mut code) != 0 && code != STILL_ACTIVE as u32;
            let on = !ended && WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
            CloseHandle(h);
            on
        }
    }

    /// The game Steam has down as running. The note outlives a Steam that crashed.
    pub fn steam_says() -> Option<u32> {
        let (key, name) = (wide("Software\\Valve\\Steam"), wide("RunningAppID"));
        let (mut app, mut n) = (0u32, 4u32);
        // SAFETY: the value is read into a u32 whose size is given.
        let ok = unsafe {
            let to = (&mut app as *mut u32).cast();
            RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), to, &mut n)
        };
        (ok == 0 && app != 0 && all().iter().any(|p| p.1.eq_ignore_ascii_case("steam.exe"))).then_some(app)
    }

    struct Seek<'a> {
        pids: &'a [u32],
        found: Vec<HWND>,
    }

    unsafe extern "system" fn each(w: HWND, seek: LPARAM) -> i32 {
        let seek = &mut *(seek as *mut Seek);
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        if seek.pids.contains(&pid) && IsWindowVisible(w) != 0 && GetWindow(w, GW_OWNER).is_null() {
            seek.found.push(w);
        }
        1
    }

    fn windows(pids: &[u32]) -> Vec<HWND> {
        let mut seek = Seek { pids, found: vec![] };
        // SAFETY: `seek` outlives the call, which only runs `each` before it returns.
        unsafe { EnumWindows(Some(each), &mut seek as *mut Seek as LPARAM) };
        seek.found
    }

    pub fn front() -> Option<(u32, PathBuf)> {
        let mut pid = 0;
        // SAFETY: a null window gives pid 0.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) };
        Some((pid, path(pid)?))
    }

    pub fn front_is(pid: u32) -> bool {
        let mut at = 0;
        // SAFETY: a null window gives pid 0.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut at) };
        at == pid
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtSuspendProcess(process: HANDLE) -> i32;
        fn NtResumeProcess(process: HANDLE) -> i32;
    }

    /// A game protected against tampering refuses, and carries on.
    pub fn freeze(pid: u32, on: bool) {
        // SAFETY: plain calls on a handle that's closed after.
        unsafe {
            let h = OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid);
            if !h.is_null() {
                if on { NtSuspendProcess(h) } else { NtResumeProcess(h) };
                CloseHandle(h);
            }
        }
    }

    pub fn raise(pids: &[u32]) -> bool {
        // The frontmost of its windows comes first.
        let Some(w) = windows(pids).into_iter().next() else { return false };
        // SAFETY: plain calls on a window that may have closed, which they allow.
        unsafe {
            if IsIconic(w) != 0 {
                ShowWindowAsync(w, SW_RESTORE);
            }
            if SetForegroundWindow(w) == 0 || GetForegroundWindow() != w {
                // Windows only lets the app last used change what's in front, and a key press makes that this one.
                keybd_event(VK_MENU as u8, 0, 0, 0);
                keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
                SetForegroundWindow(w);
            }
        }
        true
    }

    /// Makes a game that opened in a window fill the screen, once it has had time to do so itself.
    #[derive(Default)]
    pub struct Fill {
        /// The window in front, where it is, and for how many looks it has been there.
        at: (isize, [i32; 4], u32),
        /// Only once each, so one put back in a window stays in it.
        done: Vec<isize>,
    }

    impl Fill {
        /// True once the game is full screen by itself.
        pub fn look(&mut self, its: impl Fn(u32) -> bool) -> bool {
            const LOOKS: u32 = 3;
            // SAFETY: plain calls on a window that may have closed, which they allow, into structs of the size given.
            unsafe {
                let w = GetForegroundWindow();
                let mut pid = 0;
                GetWindowThreadProcessId(w, &mut pid);
                if w.is_null() || self.done.contains(&(w as isize)) || !its(pid) || IsIconic(w) != 0 {
                    return false;
                }
                let mut r: RECT = std::mem::zeroed();
                let mut m: MONITORINFO = std::mem::zeroed();
                m.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetWindowRect(w, &mut r) == 0 || GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut m) == 0 {
                    return false;
                }
                let (s, style) = (m.rcMonitor, GetWindowLongPtrW(w, GWL_STYLE) as u32);
                let framed = style & WS_CAPTION == WS_CAPTION;
                let covers = r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom;
                if covers && !(framed && IsZoomed(w) != 0) {
                    return true;
                }
                // Launchers and messages mostly have no frame or a fixed size, and look wrong when stretched.
                if !framed || style & (WS_THICKFRAME | WS_MAXIMIZEBOX) == 0 || !GetWindow(w, GW_OWNER).is_null() {
                    return false;
                }
                let now = [r.left, r.top, r.right, r.bottom];
                let looks = if (self.at.0, self.at.1) == (w as isize, now) { self.at.2 + 1 } else { 1 };
                self.at = (w as isize, now, looks);
                if looks < LOOKS {
                    return false;
                }
                self.done.push(w as isize);
                if IsZoomed(w) != 0 {
                    ShowWindowAsync(w, SW_RESTORE);
                }
                SetWindowLongPtrW(w, GWL_STYLE, (style & !(WS_CAPTION | WS_THICKFRAME | WS_MAXIMIZE)) as isize);
                let how = SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
                SetWindowPos(w, std::ptr::null_mut(), s.left, s.top, s.right - s.left, s.bottom - s.top, how);
            }
            false
        }
    }

    pub fn hide(pid: u32) {
        for w in windows(&[pid]) {
            // SAFETY: a plain call on a window that may have closed, which it allows.
            unsafe { ShowWindow(w, SW_HIDE) };
        }
    }

    pub fn give_way() {
        // SAFETY: a plain call.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }

    pub fn close(pids: &[u32]) {
        for w in windows(pids) {
            // SAFETY: a plain call on a window that may have closed, which it allows.
            unsafe { PostMessageW(w, WM_CLOSE, 0, 0) };
        }
    }

    pub fn end(pid: u32) {
        // SAFETY: plain calls on a handle that's closed after.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
    use std::path::PathBuf;

    pub fn path(pid: u32) -> Option<PathBuf> {
        let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer and its length go together.
        let n = unsafe { libc::proc_pidpath(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned().into())
    }

    pub fn programs() -> Vec<(u32, PathBuf)> {
        let mut pids = vec![0i32; 8192];
        // SAFETY: the buffer and its size in bytes go together.
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
        pids.truncate(n.max(0) as usize);
        pids.into_iter().filter_map(|p| Some((p as u32, path(p as u32)?))).collect()
    }

    pub fn alive(pid: u32) -> bool {
        path(pid).is_some()
    }

    pub fn steam_says() -> Option<u32> {
        None
    }

    pub fn front() -> Option<(u32, PathBuf)> {
        // SAFETY: both may be called from any thread.
        let pid = unsafe { NSWorkspace::sharedWorkspace().frontmostApplication()?.processIdentifier() };
        Some((pid as u32, path(pid as u32)?))
    }

    pub fn front_is(pid: u32) -> bool {
        // SAFETY: both may be called from any thread.
        let at = unsafe { NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier()) };
        at == Some(pid as i32)
    }

    pub fn freeze(pid: u32, on: bool) {
        // SAFETY: a plain call.
        unsafe { libc::kill(pid as i32, if on { libc::SIGSTOP } else { libc::SIGCONT }) };
    }

    pub fn raise(pids: &[u32]) -> bool {
        // SAFETY: these may be called from any thread.
        pids.iter().any(|p| unsafe {
            let app = NSRunningApplication::runningApplicationWithProcessIdentifier(*p as i32);
            #[allow(deprecated)]
            let how = NSApplicationActivationOptions::NSApplicationActivateAllWindows
                | NSApplicationActivationOptions::NSApplicationActivateIgnoringOtherApps;
            app.is_some_and(|a| {
                a.unhide();
                a.activateWithOptions(how)
            })
        })
    }

    pub fn give_way() {}

    pub fn close(pids: &[u32]) {
        for p in pids {
            // SAFETY: these may be called from any thread, and the signal goes to a game the user asked to close.
            unsafe {
                match NSRunningApplication::runningApplicationWithProcessIdentifier(*p as i32) {
                    Some(a) => drop(a.terminate()),
                    None => drop(libc::kill(*p as i32, libc::SIGTERM)),
                }
            }
        }
    }

    pub fn end(pid: u32) {
        // SAFETY: a plain call.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod os {
    use std::path::PathBuf;

    pub fn programs() -> Vec<(u32, PathBuf)> {
        let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
        all.filter_map(|d| Some((d.file_name().to_str()?.parse().ok()?, std::fs::read_link(d.path().join("exe")).ok()?))).collect()
    }

    pub fn path(pid: u32) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    pub fn alive(pid: u32) -> bool {
        path(pid).is_some()
    }

    pub fn steam_says() -> Option<u32> {
        None
    }

    pub fn front() -> Option<(u32, PathBuf)> {
        None
    }

    pub fn front_is(_: u32) -> bool {
        false
    }

    pub fn freeze(_: u32, _: bool) {}

    pub fn raise(_: &[u32]) -> bool {
        false
    }

    pub fn give_way() {}

    pub fn close(pids: &[u32]) {
        pids.iter().for_each(|p| drop(std::process::Command::new("kill").arg(p.to_string()).status()));
    }

    pub fn end(pid: u32) {
        let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
}
