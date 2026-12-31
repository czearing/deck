//! On battery, menus can be drawn at about 60 a second on a faster screen, which is left as it is: Windows just waits
//! for every other refresh. Off until it's turned on in Settings.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Shows each picture for this many refreshes, in the window being drawn.
type Every = unsafe extern "system" fn(i32) -> i32;

pub struct Saver {
    set: Option<Every>,
    file: PathBuf,
    pub on: bool,
    now: i32,
    looked: Option<Instant>,
}

impl Saver {
    pub fn new(cc: &eframe::CreationContext, data: &Path) -> Self {
        let find = |f: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void| f(c"wglSwapIntervalEXT");
        let set = cc.get_proc_address.map(find).filter(|p| cfg!(windows) && !p.is_null());
        // SAFETY: that's the function's shape wherever it's there.
        let set = set.map(|p| unsafe { std::mem::transmute::<*const std::ffi::c_void, Every>(p) });
        let file = data.join("saver.txt");
        Saver { set, on: file.exists(), file, now: 1, looked: None }
    }

    /// Goes at the start of a frame. The charger and the screen's speed can change at any time, so they're looked at
    /// again while drawing.
    pub fn keep(&mut self) {
        let Some(set) = self.set.filter(|_| self.on || self.now != 1) else { return };
        if self.looked.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        self.looked = Some(Instant::now());
        let want = if self.on { crate::device::refreshes() } else { 1 };
        if want != self.now {
            // SAFETY: the window being drawn is the current one here.
            unsafe { set(want) };
            self.now = want;
        }
    }

    pub fn turn(&mut self) -> std::io::Result<()> {
        if self.on {
            std::fs::remove_file(&self.file)?;
        } else {
            std::fs::write(&self.file, "")?;
        }
        (self.on, self.looked) = (!self.on, None);
        Ok(())
    }
}
