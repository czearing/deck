//! Xbox-style controllers read straight from Windows, which costs far less than its general controller service. That
//! service is still what finds other makes, so it's used whenever one is connected.
use gilrs::Button;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::UI::Input::XboxController::*;
use windows_sys::Win32::UI::Input::{GetRawInputDeviceList, RAWINPUTDEVICELIST};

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

fn devices() -> u32 {
    let mut n = 0;
    // SAFETY: without a list to fill, this only counts.
    unsafe { GetRawInputDeviceList(std::ptr::null_mut(), &mut n, std::mem::size_of::<RAWINPUTDEVICELIST>() as u32) };
    n
}
