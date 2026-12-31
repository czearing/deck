//! Xbox-style controllers read straight from Windows, which costs far less than its general controller service. That
//! service is still what reads other makes, so it's used whenever one is connected, and never otherwise: once the device
//! has slept, it can keep a program that loaded it from ever closing.
use super::{known, service, Pad};
use gilrs::{Button, Gilrs};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND};
use windows_sys::Win32::UI::Input::XboxController::*;
use windows_sys::Win32::UI::Input::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const BUTTONS: [(Button, u16); 14] = [
    (Button::South, XINPUT_GAMEPAD_A),
    (Button::East, XINPUT_GAMEPAD_B),
    (Button::West, XINPUT_GAMEPAD_X),
    (Button::North, XINPUT_GAMEPAD_Y),
    (Button::LeftTrigger, XINPUT_GAMEPAD_LEFT_SHOULDER),
    (Button::RightTrigger, XINPUT_GAMEPAD_RIGHT_SHOULDER),
    (Button::LeftThumb, XINPUT_GAMEPAD_LEFT_THUMB),
    (Button::RightThumb, XINPUT_GAMEPAD_RIGHT_THUMB),
    (Button::Start, XINPUT_GAMEPAD_START),
    (Button::Select, XINPUT_GAMEPAD_BACK),
    (Button::DPadUp, XINPUT_GAMEPAD_DPAD_UP),
    (Button::DPadDown, XINPUT_GAMEPAD_DPAD_DOWN),
    (Button::DPadLeft, XINPUT_GAMEPAD_DPAD_LEFT),
    (Button::DPadRight, XINPUT_GAMEPAD_DPAD_RIGHT),
];

/// How often to look for controllers plugged in or taken out.
const FINDS: Duration = Duration::from_secs(2);

/// The controllers as they stand.
pub struct Pads {
    /// Where the Xbox-style ones are.
    slots: Vec<u32>,
    /// Goes up whenever one of those moves at all.
    moves: u32,
    /// The general service, and when it was started.
    other: Option<(Gilrs, Instant)>,
    devices: u32,
    /// Something was plugged in or taken out, so the service may be needed.
    fresh: bool,
    /// A new one isn't always ready at once, so it's looked for a second time.
    again: bool,
    checked: Instant,
}

impl Pads {
    pub fn new() -> Self {
        let mut p =
            Pads { slots: vec![], moves: 0, other: None, devices: devices(), fresh: true, again: false, checked: Instant::now() };
        p.find();
        p
    }

    fn find(&mut self) {
        self.slots = (0..XUSER_MAX_COUNT).filter(|s| read(*s).is_some()).collect();
    }

    /// The service sees Xbox-style ones too, so it's one or the other, whichever sees more.
    pub fn read(&mut self) -> Vec<Pad> {
        if let Some(all) = self.other.as_mut().map(|o| known(&mut o.0)).filter(|all| all.len() > self.slots.len()) {
            return all;
        }
        let Some(all) = self.slots.iter().map(|s| read(*s)).collect::<Option<Vec<_>>>() else {
            self.find();
            return vec![];
        };
        self.moves = all.iter().fold(0, |n, p| n.wrapping_add(p.0));
        all.into_iter().map(|p| p.1).collect()
    }

    /// Keeps up with what's plugged in, now and then. Goes after a read, so an Xbox-style controller never waits for the
    /// service to start.
    pub fn check(&mut self) {
        self.look(false);
    }

    /// The same, at once if `now`. Returns whether anything was plugged in or taken out.
    fn look(&mut self, now: bool) -> bool {
        let late = self.checked.elapsed() >= FINDS;
        if !(now || late || self.fresh) {
            return false;
        }
        self.checked = Instant::now();
        let was = std::mem::replace(&mut self.devices, devices());
        let changed = std::mem::take(&mut self.fresh) || was != self.devices;
        if changed || late && (self.again || self.slots.is_empty()) {
            self.find();
            self.again = changed;
        }
        if changed {
            self.other = other().then(service).flatten().map(|g| (g, Instant::now()));
        }
        // By now it has found every controller, and goes unless only it can read one.
        let slots = self.slots.len();
        self.other.take_if(|(g, at)| at.elapsed() >= FINDS && g.gamepads().count() <= slots);
        changed
    }
}

/// The controllers, asleep until Windows says one moved.
pub struct Watch {
    pads: Pads,
    bell: Bell,
    /// Whether a press has come with word from Windows. Until one has, they're looked at instead.
    told: bool,
    /// The controllers' `moves` when last read.
    moves: u32,
    used: Instant,
    rang: Instant,
}

impl Watch {
    pub fn new() -> Self {
        let bell = Bell::new();
        Watch { pads: Pads::new(), bell, told: false, moves: 0, used: Instant::now(), rang: Instant::now() }
    }

    pub fn read(&mut self) -> Vec<Pad> {
        self.pads.read()
    }

    /// Sleeps until it's worth reading again, given whether anything is held and whether that just changed.
    pub fn wait(&mut self, held: bool, moved: bool) {
        /// How long to keep looking after a ring, as it can come just before the controller's state does.
        const SETTLE: Duration = Duration::from_millis(100);
        /// Looked at this often even when all is still, to notice if Windows ever says nothing of a move.
        const GLANCE: Duration = Duration::from_secs(1);
        let recent = self.rang.elapsed() < SETTLE;
        let stirred = std::mem::replace(&mut self.moves, self.pads.moves) != self.pads.moves;
        self.told = if moved { recent } else { self.told && (recent || !stirred) };
        if held {
            self.used = Instant::now();
        }
        let none = self.pads.slots.is_empty() && self.pads.other.is_none();
        let still = self.told && !held && !recent;
        if self.pads.look(still || none) {
            self.told = false;
            return;
        }
        let rang = if still || none {
            self.bell.wait(GLANCE)
        } else if held || recent || self.used.elapsed().as_secs() < 5 {
            std::thread::sleep(Duration::from_millis(if self.used.elapsed().as_secs() < 5 { 8 } else { 15 }));
            self.bell.wait(Duration::ZERO)
        } else {
            // Word from Windows ends this early. Without it, this is still short enough to catch a quick tap.
            self.bell.wait(Duration::from_millis(20))
        };
        if rang {
            self.rang = Instant::now();
        }
    }

    /// Leaves the controllers to a game in front, for as long as `away`.
    pub fn rest(&mut self, away: impl Fn() -> bool) {
        self.bell.listen(false);
        self.pads.fresh |= self.pads.other.take().is_some();
        while away() {
            std::thread::park();
        }
        self.bell.listen(true);
        self.pads.find();
        // Something may have been pressed before it listened.
        (self.used, self.rang) = (Instant::now(), Instant::now());
    }
}

/// How often it has moved, and how it stands.
fn read(slot: u32) -> Option<(u32, Pad)> {
    // SAFETY: the state is plain numbers, filled in by the call.
    let s = unsafe {
        let mut s: XINPUT_STATE = std::mem::zeroed();
        (XInputGetState(slot, &mut s) == ERROR_SUCCESS).then_some(s)?
    };
    let g = s.Gamepad;
    let is = |b| match b {
        Button::LeftTrigger2 => g.bLeftTrigger > 190,
        Button::RightTrigger2 => g.bRightTrigger > 190,
        _ => BUTTONS.iter().any(|k| k.0 == b && g.wButtons & k.1 != 0),
    };
    let stick = |x: i16, y: i16| (x as f32 / 32767.0, y as f32 / 32767.0);
    Some((s.dwPacketNumber, Pad::new(is, stick(g.sThumbLX, g.sThumbLY), stick(g.sThumbRX, g.sThumbRY))))
}

/// Whether a controller is connected that only the general service can read.
fn other() -> bool {
    const SIZE: u32 = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
    let mut n = devices() + 8;
    // SAFETY: each buffer goes with its length, and the union is read as what its type says it is.
    unsafe {
        let mut all: Vec<RAWINPUTDEVICELIST> = vec![std::mem::zeroed(); n as usize];
        let got = GetRawInputDeviceList(all.as_mut_ptr(), &mut n, SIZE);
        if got == u32::MAX {
            return false;
        }
        all.iter().take(got as usize).filter(|d| d.dwType == RIM_TYPEHID).any(|d| {
            let mut info: RID_DEVICE_INFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<RID_DEVICE_INFO>() as u32;
            let mut size = info.cbSize;
            if GetRawInputDeviceInfoW(d.hDevice, RIDI_DEVICEINFO, (&mut info as *mut RID_DEVICE_INFO).cast(), &mut size) == u32::MAX {
                return false;
            }
            let mut name = [0u16; 512];
            let mut size = name.len() as u32;
            let len = GetRawInputDeviceInfoW(d.hDevice, RIDI_DEVICENAME, name.as_mut_ptr().cast(), &mut size);
            let name = if len == u32::MAX { String::new() } else { String::from_utf16_lossy(&name[..(len as usize).min(512)]) };
            foreign(info.Anonymous.hid.usUsagePage, info.Anonymous.hid.usUsage, &name)
        })
    }
}

/// A joystick or gamepad by its kind, and not an Xbox-style one, which has this in its name.
fn foreign(page: u16, usage: u16, name: &str) -> bool {
    page == 1 && matches!(usage, 4 | 5) && !name.to_uppercase().contains("IG_")
}

/// Rings when Windows says a controller moved. Belongs to the thread that made it.
struct Bell(HWND);

impl Bell {
    fn new() -> Self {
        let class: Vec<u16> = "Static\0".encode_utf16().collect();
        let none = std::ptr::null_mut();
        // SAFETY: a window that's never shown, of a kind Windows always has.
        let w = unsafe { CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, none, none, std::ptr::null()) };
        let b = Bell(w);
        b.listen(true);
        b
    }

    fn listen(&self, on: bool) {
        // The window that's in front is another one, so it asks to hear regardless.
        let (flags, to) = match on {
            true => (RIDEV_INPUTSINK | RIDEV_DEVNOTIFY, self.0),
            false => (RIDEV_REMOVE, std::ptr::null_mut()),
        };
        if self.0.is_null() {
            return;
        }
        let kinds = [4, 5].map(|kind| RAWINPUTDEVICE { usUsagePage: 1, usUsage: kind, dwFlags: flags, hwndTarget: to });
        // SAFETY: the list goes with its length.
        unsafe { RegisterRawInputDevices(kinds.as_ptr(), 2, std::mem::size_of::<RAWINPUTDEVICE>() as u32) };
    }

    /// Sleeps until something comes or this long passes, and returns whether a controller moved.
    fn wait(&self, most: Duration) -> bool {
        let mut rang = false;
        // SAFETY: the messages are this thread's own.
        unsafe {
            MsgWaitForMultipleObjectsEx(0, std::ptr::null(), most.as_millis() as u32, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                rang |= m.message == WM_INPUT;
                DispatchMessageW(&m);
            }
        }
        rang
    }
}

fn devices() -> u32 {
    let mut n = 0;
    // SAFETY: without a list to fill, this only counts.
    unsafe { GetRawInputDeviceList(std::ptr::null_mut(), &mut n, std::mem::size_of::<RAWINPUTDEVICELIST>() as u32) };
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_other_makes_need_the_general_service() {
        assert!(!foreign(1, 5, r"\\?\HID#VID_045E&PID_028E&IG_0C#8&1ccf08e4&0&0000#"));
        assert!(foreign(1, 5, r"\\?\HID#VID_054C&PID_0CE6&MI_03#8&1&0&0000#"));
        assert!(foreign(1, 4, ""));
        assert!(!foreign(1, 6, r"\\?\HID#VID_0B05&PID_1ABE#"));
        assert!(!foreign(12, 5, ""));
    }
}
