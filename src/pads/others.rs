//! Systems whose general service is quick to start and wakes who waits for it.
use super::{known, service, Pad};
use gilrs::Gilrs;

pub struct Pads(Option<Gilrs>);

impl Pads {
    pub fn new() -> Self {
        Pads(service())
    }

    pub fn read(&mut self) -> Vec<Pad> {
        self.0.as_mut().map(known).unwrap_or_default()
    }

    /// The service keeps up with what's plugged in by itself.
    pub fn check(&mut self) {}
}

pub struct Watch(Pads);

impl Watch {
    pub fn new() -> Self {
        Watch(Pads::new())
    }

    pub fn read(&mut self) -> Vec<Pad> {
        self.0.read()
    }

    /// Sleeps until a controller moves.
    pub fn wait(&mut self, _held: bool, _moved: bool) {
        match &mut self.0 .0 {
            Some(g) => drop(g.next_event_blocking(None)),
            None => std::thread::park(),
        }
    }

    /// Listening costs nothing here, so there's nothing to stop while another app is in front.
    pub fn rest(&mut self, _away: impl Fn() -> bool) {}
}
