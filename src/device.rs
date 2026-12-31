//! The device under the app: battery, clock, sleep and power, and starting along with it.
use anyhow::{ensure, Result};
use std::process::Command;

/// A command that doesn't flash a console window.
pub fn quiet(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// What files that can still be got back are in.
pub const BIN: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// Moves files and folders there. Windows asks first when one is too big for it.
pub fn discard(all: &[std::path::PathBuf]) -> Result<()> {
    ensure!(all.iter().all(|p| p.is_absolute()), "That isn't a whole path");
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        // It only takes paths with its own separators.
        let whole = |p: &std::path::PathBuf| p.components().collect::<std::path::PathBuf>();
        let mut from: Vec<u16> = all.iter().flat_map(|p| whole(p).as_os_str().encode_wide().chain([0]).collect::<Vec<_>>()).collect();
        from.push(0);
        // SAFETY: the names outlive the call, and end as it wants them to.
        let how = unsafe {
            let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
            op.hwnd = GetForegroundWindow();
            op.wFunc = FO_DELETE;
            op.pFrom = from.as_ptr();
            op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_NOERRORUI | FOF_SILENT) as u16;
            SHFileOperationW(&mut op)
        };
        ensure!(how == 0, "Windows couldn't move it to the Recycle Bin. Is it still open?");
    }
    #[cfg(target_os = "macos")]
    for p in all {
        let how = quiet("osascript").args(["-e", "on run argv", "-e", "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)", "-e", "end run"]).arg(p).output()?;
        ensure!(how.status.success(), "It couldn't be moved to the Trash");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    for p in all {
        ensure!(quiet("gio").arg("trash").arg(p).output()?.status.success(), "It couldn't be moved to the Trash");
    }
    ensure!(all.iter().all(|p| p.symlink_metadata().is_err()), "It wasn't moved to the {BIN}");
    Ok(())
}

/// What the player calls this device.
pub fn name() -> String {
    let asked = || Some(String::from_utf8_lossy(&quiet("hostname").output().ok()?.stdout).trim().trim_end_matches(".local").to_string());
    std::env::var("COMPUTERNAME").ok().or_else(asked).filter(|n| !n.is_empty()).unwrap_or("this device".into())
}

pub fn clock() -> String {
    chrono::Local::now().format("%-I:%M %p").to_string()
}

/// How long until the clock changes.
pub fn minute() -> std::time::Duration {
    let ms = chrono::Local::now().timestamp_millis().rem_euclid(60_000) as u64;
    std::time::Duration::from_millis(60_050 - ms)
}

/// Asks Windows to run Deck as cheaply as it can, for while something else is in front.
pub fn spare(on: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::*;
        const HOW: u32 = PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
        let s = PROCESS_POWER_THROTTLING_STATE { Version: 1, ControlMask: HOW, StateMask: if on { HOW } else { 0 } };
        let size = std::mem::size_of_val(&s) as u32;
        // SAFETY: the state and its size go together.
        unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, (&raw const s).cast(), size) };
    }
    #[cfg(not(windows))]
    let _ = on;
}

/// Asks Windows for a slower, cooler processor, for a game that needs little of it. Timers stay exact.
pub fn cool(on: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::*;
        const HOW: u32 = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        let how = if on { HOW } else { 0 };
        let s = PROCESS_POWER_THROTTLING_STATE { Version: 1, ControlMask: how, StateMask: how };
        let size = std::mem::size_of_val(&s) as u32;
        // SAFETY: the state and its size go together.
        unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, (&raw const s).cast(), size) };
    }
    #[cfg(not(windows))]
    let _ = on;
}

/// The same for this thread alone, for work nobody waits for.
pub fn unhurried() {
    ease(true);
}

/// The same for this thread, or as Windows sees fit again.
pub fn ease(on: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::*;
        const HOW: u32 = THREAD_POWER_THROTTLING_EXECUTION_SPEED;
        let how = if on { HOW } else { 0 };
        let s = THREAD_POWER_THROTTLING_STATE { Version: 1, ControlMask: how, StateMask: how };
        let size = std::mem::size_of_val(&s) as u32;
        // SAFETY: as above.
        unsafe { SetThreadInformation(GetCurrentThread(), ThreadPowerThrottling, (&raw const s).cast(), size) };
    }
    #[cfg(not(windows))]
    let _ = on;
}

/// On battery, has the screen draw 60 times a second for a game that makes no more pictures than that. Windows puts it
/// back when this program ends, however that goes.
pub fn slow_screen(fps: f64) {
    #[cfg(windows)]
    if (59.0..60.6).contains(&fps) && !mains() {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Graphics::Gdi::*;
        // SAFETY: Windows fills in the mode, whose size it's told, and takes it back with only the rate changed.
        unsafe {
            let mut mode: DEVMODEW = std::mem::zeroed();
            mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(null(), ENUM_CURRENT_SETTINGS, &mut mode) == 0 || mode.dmDisplayFrequency <= 61 {
                return;
            }
            (mode.dmDisplayFrequency, mode.dmFields) = (60, DM_DISPLAYFREQUENCY);
            let set = |how| ChangeDisplaySettingsExW(null(), &mode, null_mut(), how, null());
            if set(CDS_TEST) == DISP_CHANGE_SUCCESSFUL {
                set(CDS_FULLSCREEN);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = fps;
}

/// How many of the screen's refreshes to show each picture for: one, unless it's on battery and faster than 60 needs.
pub fn refreshes() -> i32 {
    #[cfg(windows)]
    if !mains() {
        use windows_sys::Win32::Graphics::Gdi::*;
        // SAFETY: Windows fills in the mode, whose size it's told.
        unsafe {
            let mut mode: DEVMODEW = std::mem::zeroed();
            mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) != 0 {
                // Some screens say 119 for 120.
                return ((mode.dmDisplayFrequency + 2) / 60).clamp(1, 4) as i32;
            }
        }
    }
    1
}

/// Whether it's on the charger, which a battery that's kept from filling up doesn't tell.
#[cfg(windows)]
fn mains() -> bool {
    use windows_sys::Win32::System::Power::*;
    // SAFETY: Windows fills it in.
    unsafe {
        let mut s: SYSTEM_POWER_STATUS = std::mem::zeroed();
        GetSystemPowerStatus(&mut s) == 0 || s.ACLineStatus != 0
    }
}

/// Charge out of 100, and whether it's plugged in.
pub fn battery() -> Option<(u8, bool)> {
    use starship_battery::{units::ratio::percent, Manager, State};
    let b = Manager::new().ok()?.batteries().ok()?.next()?.ok()?;
    let full = matches!(b.state(), State::Charging | State::Full);
    #[cfg(windows)]
    let full = full || mains();
    Some((b.state_of_charge().get::<percent>().round() as u8, full))
}

/// Opens a link such as `steam://run/1` in whatever handles it.
pub fn open(url: &str) -> Result<()> {
    // A scripted run mustn't reach the real Steam.
    if cfg!(feature = "script") {
        println!("open {url}");
        return Ok(());
    }
    let mut c = match std::env::consts::OS {
        "windows" => {
            let mut c = quiet("rundll32");
            c.arg("url.dll,FileProtocolHandler");
            c
        }
        "macos" => quiet("open"),
        _ => quiet("xdg-open"),
    };
    c.arg(url).spawn()?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Power {
    Sleep,
    Restart,
    Off,
}

pub fn power(p: Power) -> Result<()> {
    if cfg!(feature = "script") {
        return Ok(());
    }
    #[cfg(windows)]
    if p == Power::Sleep {
        return sleep();
    }
    let (cmd, args): (&str, &[&str]) = match (std::env::consts::OS, p) {
        ("windows", Power::Restart) => ("shutdown", &["/r", "/t", "0"]),
        ("windows", _) => ("shutdown", &["/s", "/t", "0"]),
        ("macos", Power::Sleep) => ("pmset", &["sleepnow"]),
        ("macos", Power::Restart) => ("osascript", &["-e", "tell application \"System Events\" to restart"]),
        ("macos", Power::Off) => ("osascript", &["-e", "tell application \"System Events\" to shut down"]),
        (_, Power::Sleep) => ("systemctl", &["suspend"]),
        (_, Power::Restart) => ("systemctl", &["reboot"]),
        (_, Power::Off) => ("systemctl", &["poweroff"]),
    };
    quiet(cmd).args(args).spawn()?;
    Ok(())
}

#[cfg(windows)]
fn sleep() -> Result<()> {
    #[link(name = "powrprof")]
    extern "system" {
        fn GetPwrCapabilities(out: *mut u8) -> u8;
        fn SetSuspendState(hibernate: u8, force: u8, no_wake: u8) -> u8;
    }
    #[link(name = "user32")]
    extern "system" {
        fn PostMessageW(window: isize, message: u32, w: usize, l: isize) -> i32;
    }
    // SAFETY: documented calls. The buffer is larger than SYSTEM_POWER_CAPABILITIES (76 bytes).
    unsafe {
        let mut caps = [0u8; 256];
        // Handhelds use Modern Standby (the AoAc flag), which starts when the screen turns off.
        if GetPwrCapabilities(caps.as_mut_ptr()) != 0 && caps[20] != 0 {
            PostMessageW(0xffff, 0x0112, 0xf170, 2);
        } else {
            SetSuspendState(0, 0, 0);
        }
    }
    Ok(())
}

pub const CAN_BOOT: bool = cfg!(windows);
const RUN: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const LOGON: &str = "HKCU\\Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon";

/// Whether Deck opens when the device is signed in.
pub fn boots() -> bool {
    let has = |key, name| quiet("reg").args(["query", key, "/v", name]).output().is_ok_and(|o| o.status.success());
    CAN_BOOT && (has(RUN, "Deck") || has(LOGON, "Shell"))
}

/// `on` opens Deck at sign-in; `shell` opens it instead of the Windows desktop; `off` undoes both.
pub fn boot(how: &str) -> Result<()> {
    ensure!(CAN_BOOT, "Starting with the device is only set up for Windows");
    let exe = format!("\"{}\"", crate::update::exe()?.display());
    let set = |key: &str, name: &str| -> Result<()> {
        let ok = quiet("reg").args(["add", key, "/v", name, "/t", "REG_SZ", "/d", &exe, "/f"]).status()?.success();
        ensure!(ok, "Windows didn't allow the change");
        Ok(())
    };
    let _ = quiet("reg").args(["delete", RUN, "/v", "Deck", "/f"]).output();
    let _ = quiet("reg").args(["delete", LOGON, "/v", "Shell", "/f"]).output();
    match how {
        "on" => set(RUN, "Deck"),
        "shell" => set(LOGON, "Shell"),
        _ => Ok(()),
    }
}

/// Brings the Windows desktop up when Deck was started in its place.
pub fn desktop() {
    if cfg!(windows) {
        let shell = quiet("reg").args(["query", LOGON, "/v", "Shell"]).output();
        if shell.is_ok_and(|o| o.status.success()) {
            let _ = quiet("explorer").spawn();
        }
    }
}
