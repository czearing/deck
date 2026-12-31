//! Xbox-style controllers read straight from Windows, which costs far less than its general controller service. That
//! service is still what reads other makes, so it's used whenever one is connected, and never otherwise: once the device
//! has slept, it can keep a program that loaded it from ever closing.
use gilrs::Button;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::UI::Input::XboxController::*;
use windows_sys::Win32::UI::Input::*;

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

pub struct Pad(XINPUT_GAMEPAD);

impl Pad {
    pub fn is(&self, b: Button) -> bool {
        match b {
            Button::LeftTrigger2 => self.0.bLeftTrigger > 190,
            Button::RightTrigger2 => self.0.bRightTrigger > 190,
            _ => BUTTONS.iter().any(|k| k.0 == b && self.0.wButtons & k.1 != 0),
        }
    }

    pub fn stick(&self) -> (f32, f32) {
        (self.0.sThumbLX as f32 / 32767.0, self.0.sThumbLY as f32 / 32767.0)
    }

    pub fn right_stick(&self) -> (f32, f32) {
        (self.0.sThumbRX as f32 / 32767.0, self.0.sThumbRY as f32 / 32767.0)
    }
}

pub struct Pads {
    slots: Vec<u32>,
    devices: u32,
}

impl Pads {
    pub fn open() -> Self {
        let mut p = Pads { slots: vec![], devices: devices() };
        p.find();
        p
    }

    /// Looks for the ones there are now.
    pub fn find(&mut self) {
        self.slots = (0..XUSER_MAX_COUNT).filter(|s| read(*s).is_some()).collect();
    }

    /// None once one has been unplugged.
    pub fn read(&self) -> Option<Vec<Pad>> {
        self.slots.iter().map(|s| read(*s)).collect()
    }

    pub fn count(&self) -> usize {
        self.slots.len()
    }

    /// Whether something has been plugged in or taken out since this was last asked.
    pub fn changed(&mut self) -> bool {
        let was = std::mem::replace(&mut self.devices, devices());
        was != self.devices
    }
}

fn read(slot: u32) -> Option<Pad> {
    // SAFETY: the state is plain numbers, filled in by the call.
    unsafe {
        let mut s: XINPUT_STATE = std::mem::zeroed();
        (XInputGetState(slot, &mut s) == ERROR_SUCCESS).then_some(Pad(s.Gamepad))
    }
}

/// Whether a controller is connected that only the general service can read.
pub fn other() -> bool {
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
