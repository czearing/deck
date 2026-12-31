//! Every controller, read the same way on every system. `Pads` is how they stand now, for a game that looks each frame.
//! `Watch` sleeps until one moves, for menus.
use gilrs::{Axis, Button, Gamepad, Gilrs, GilrsBuilder};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Pads, Watch};
#[cfg(not(windows))]
mod others;
#[cfg(not(windows))]
pub use others::{Pads, Watch};

/// In libretro's order, by where they are on the controller.
const BUTTONS: [Button; 16] = [
    Button::South, Button::West, Button::Select, Button::Start, Button::DPadUp, Button::DPadDown, Button::DPadLeft,
    Button::DPadRight, Button::East, Button::North, Button::LeftTrigger, Button::RightTrigger, Button::LeftTrigger2,
    Button::RightTrigger2, Button::LeftThumb, Button::RightThumb,
];

/// One controller as it stands.
#[derive(Default)]
pub struct Pad {
    /// A bit for each of `BUTTONS`.
    pub held: u16,
    pub left: (f32, f32),
    pub right: (f32, f32),
}

impl Pad {
    fn new(is: impl Fn(Button) -> bool, left: (f32, f32), right: (f32, f32)) -> Self {
        let held = BUTTONS.iter().enumerate().filter(|b| is(*b.1)).fold(0, |n, b| n | 1 << b.0);
        Pad { held, left, right }
    }

    pub fn is(&self, b: Button) -> bool {
        BUTTONS.iter().position(|k| *k == b).is_some_and(|n| self.held & 1 << n != 0)
    }
}

/// The general service, without rumble: that alone would wake the processor 20 times a second for as long as it's open.
fn service() -> Option<Gilrs> {
    GilrsBuilder::new().with_force_feedback(false).build().ok()
}

/// Those the general service knows of.
fn known(g: &mut Gilrs) -> Vec<Pad> {
    while g.next_event().is_some() {}
    let stick = |p: &Gamepad, x, y| (p.value(x), p.value(y));
    g.gamepads()
        .map(|(_, p)| {
            let (left, right) = (stick(&p, Axis::LeftStickX, Axis::LeftStickY), stick(&p, Axis::RightStickX, Axis::RightStickY));
            Pad::new(|b| p.is_pressed(b), left, right)
        })
        .collect()
}
