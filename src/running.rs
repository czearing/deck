//! Which Steam game is running, and moving between it and Deck. A game is known by its programs' folder, so it doesn't
//! matter whether Deck, Steam or a shortcut started it.
use crate::{db, steam};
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
    app: u32,
    /// Empty when only Steam knows it's running.
    pids: Vec<u32>,
}

impl Found {
    fn alive(&self) -> bool {
        if self.pids.is_empty() { os::steam_says() == Some(self.app) } else { self.pids.iter().any(|p| os::alive(*p)) }
    }
}

fn plain(p: &Path) -> String {
    let s = p.to_string_lossy().to_lowercase();
    if cfg!(windows) { s.replace('/', "\\") } else { s }
}

/// Running games, one entry each.
fn find(homes: &[(u32, PathBuf)]) -> Vec<Found> {
    // Programs are known by where they really are, and a library can be reached through a link.
    let homes: Vec<(u32, String)> = homes
        .iter()
        .flat_map(|(a, p)| [(*a, p.clone()), (*a, p.canonicalize().unwrap_or_default())])
        .filter(|h| h.1.is_absolute())
        .map(|(a, p)| (a, format!("{}{}", plain(&p).trim_start_matches("\\\\?\\"), std::path::MAIN_SEPARATOR)))
        .collect();
    let mut out: Vec<Found> = Vec::new();
    for (pid, path) in os::programs() {
        let path = plain(&path);
        let Some((app, home)) = homes.iter().find(|h| path.starts_with(&h.1)) else { continue };
        // Crash reporters can outlive the game they came with.
        if path[home.len()..].contains("crash") {
            continue;
        }
        match out.iter_mut().find(|f| f.app == *app) {
            Some(f) => f.pids.push(pid),
            None => out.push(Found { app: *app, pids: vec![pid] }),
        }
    }
    if let Some(app) = os::steam_says().filter(|a| homes.iter().any(|h| h.0 == *a)) {
        if !out.iter().any(|f| f.app == app) {
            out.push(Found { app, pids: vec![] });
        }
    }
    out
}

/// Installed games in the library. Steam's own tools are installed the same way but aren't in it.
fn homes(data: &Path) -> Vec<(u32, PathBuf)> {
    let ids = || -> anyhow::Result<Vec<u32>> {
        let c = db::open(data)?;
        let mut q = c.prepare("SELECT CAST(substr(path,7) AS INTEGER) FROM game WHERE system='STEAM' AND local=1")?;
        let ids = q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        Ok(ids)
    };
    let ids = ids().unwrap_or_default();
    steam::homes().into_iter().filter(|h| ids.contains(&h.0)).collect()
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

/// Whether a game carries on behind Deck, as online ones may need to.
pub fn awake(data: &Path, app: u32) -> bool {
    std::fs::read_to_string(data.join("awake.txt")).unwrap_or_default().lines().any(|l| l.trim().parse() == Ok(app))
}

pub fn set_awake(data: &Path, app: u32, on: bool) -> std::io::Result<()> {
    let file = data.join("awake.txt");
    let was = std::fs::read_to_string(&file).unwrap_or_default();
    let mut all: Vec<String> = was.lines().filter(|l| l.trim().parse() != Ok(app)).map(str::to_string).collect();
    if on {
        all.push(app.to_string());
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
        recover(&data);
        let me = std::process::id();
        // The game has been in front, or was running before Deck looked: it isn't still opening.
        let mut met = false;
        let mut front: Option<Instant> = None;
        let mut now: Option<Found> = None;
        let mut ours: Option<u32> = None;
        let mut until: Option<Instant> = None;
        let mut games = Vec::new();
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
                Ok(Watch::Ours(app)) => {
                    thaw();
                    (ours, away, met, front) = (Some(app), 0, false, None);
                    until = now.as_ref().is_none_or(|n| n.app != app).then(|| Instant::now() + STARTS);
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
                    let app = now.as_ref().map_or(0, |n| n.app);
                    if met && since.elapsed() >= LEAVES && FROZEN.lock().unwrap().is_empty() && !awake(&data, app) {
                        // Asked for again, as a game can have started more programs since.
                        let all = find(&games).into_iter().find(|f| f.app == app).map(|f| f.pids);
                        freeze(&data, all.unwrap_or_default());
                    }
                } else {
                    thaw();
                    (met, front) = (true, None);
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
                let i = ours.and_then(|o| all.iter().position(|f| f.app == o)).unwrap_or(0);
                (i < all.len()).then(|| all.swap_remove(i))
            };
            let mut new = pick(find(&games));
            if new.is_none() && now.is_some() {
                // A launcher can close a moment before the game it opens.
                std::thread::sleep(Duration::from_millis(1200));
                new = pick(find(&games));
            }
            if new.as_ref().is_some_and(|n| Some(n.app) == ours) {
                until = None;
            }
            let (was, is) = (now.as_ref().map(|f| f.app), new.as_ref().map(|f| f.app));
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

fn pids(app: u32) -> Vec<u32> {
    let home: Vec<_> = steam::homes().into_iter().filter(|h| h.0 == app).collect();
    find(&home).into_iter().next().map(|f| f.pids).unwrap_or_default()
}

/// Brings a running game to the front; false if it has no window to show.
pub fn show(app: u32) -> bool {
    thaw();
    os::raise(&pids(app))
}

/// Lets the game about to start take the front.
pub fn give_way() {
    os::give_way();
}

/// Asks a game to close, and ends it if it hasn't after a while.
pub fn quit(app: u32) {
    std::thread::spawn(move || {
        thaw();
        let all = pids(app);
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
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_MENU};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn path(pid: u32) -> Option<PathBuf> {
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

    pub fn alive(pid: u32) -> bool {
        // SAFETY: plain calls on a handle that's closed after.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return false;
            }
            let on = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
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

    fn path(pid: i32) -> Option<PathBuf> {
        let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer and its length go together.
        let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned().into())
    }

    pub fn programs() -> Vec<(u32, PathBuf)> {
        let mut pids = vec![0i32; 8192];
        // SAFETY: the buffer and its size in bytes go together.
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
        pids.truncate(n.max(0) as usize);
        pids.into_iter().filter_map(|p| Some((p as u32, path(p)?))).collect()
    }

    pub fn alive(pid: u32) -> bool {
        path(pid as i32).is_some()
    }

    pub fn steam_says() -> Option<u32> {
        None
    }

    pub fn front() -> Option<(u32, PathBuf)> {
        // SAFETY: both may be called from any thread.
        let pid = unsafe { NSWorkspace::sharedWorkspace().frontmostApplication()?.processIdentifier() };
        Some((pid as u32, path(pid)?))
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

    pub fn alive(pid: u32) -> bool {
        std::fs::read_link(format!("/proc/{pid}/exe")).is_ok()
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
