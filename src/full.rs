//! Filling the screen at once. macOS slides a full-screen window onto a desktop of its own, which takes seconds between
//! Deck and a game, so there the window just covers the screen.
use eframe::egui::{Context, ViewportBuilder};
use raw_window_handle::HasWindowHandle;

pub fn plan(view: ViewportBuilder, full: bool) -> ViewportBuilder {
    view.with_fullscreen(full && !cfg!(target_os = "macos"))
}

#[cfg(not(target_os = "macos"))]
mod os {
    use super::*;
    use eframe::egui::ViewportCommand;

    pub fn begin(_: &impl HasWindowHandle) {}

    pub fn toggle(ctx: &Context, _: &impl HasWindowHandle) {
        let on = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!on));
    }

    pub fn step_aside(ctx: &Context) {
        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
    }

    pub fn notch() -> f32 {
        0.0
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;
    use objc2_app_kit::{NSApplication, NSApplicationPresentationOptions as Show, NSView, NSWindowStyleMask as Style};
    use objc2_foundation::{MainThreadMarker, NSRect};
    use raw_window_handle::RawWindowHandle;
    use std::sync::Mutex;

    /// The window as it was, and how much of the screen's top its camera takes.
    static WAS: Mutex<Option<(NSRect, Style, f32)>> = Mutex::new(None);

    pub fn begin(on: &impl HasWindowHandle) {
        if WAS.lock().unwrap().is_none() {
            turn(on);
        }
    }

    pub fn toggle(ctx: &Context, on: &impl HasWindowHandle) {
        turn(on);
        ctx.request_repaint();
    }

    fn turn(on: &impl HasWindowHandle) {
        let (Some(main), Ok(h)) = (MainThreadMarker::new(), on.window_handle()) else { return };
        let RawWindowHandle::AppKit(h) = h.as_raw() else { return };
        // SAFETY: this is the main thread, and the handle is of a view that's still there.
        let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
        let Some(window) = view.window() else { return };
        let app = NSApplication::sharedApplication(main);
        let mut was = WAS.lock().unwrap();
        if let Some((frame, style, _)) = was.take() {
            app.setPresentationOptions(Show::empty());
            window.setStyleMask(style);
            window.setFrame_display(frame, true);
        } else {
            let Some(screen) = window.screen().or_else(|| objc2_app_kit::NSScreen::mainScreen(main)) else { return };
            // SAFETY: a plain call.
            let top = unsafe { screen.safeAreaInsets() }.top;
            *was = Some((window.frame(), window.styleMask(), top as f32));
            app.setPresentationOptions(Show::NSApplicationPresentationAutoHideDock | Show::NSApplicationPresentationAutoHideMenuBar);
            window.setStyleMask(window.styleMask() & !Style::Titled);
            window.setFrame_display(screen.frame(), true);
        }
        // Another style forgets what the keys go to.
        window.makeFirstResponder(Some(view));
    }

    pub fn step_aside(_: &Context) {
        if let Some(main) = MainThreadMarker::new() {
            NSApplication::sharedApplication(main).hide(None);
        }
    }

    pub fn notch() -> f32 {
        WAS.lock().unwrap().map_or(0.0, |w| w.2)
    }
}

pub use os::{begin, step_aside, toggle};

/// Keeps clear of a camera at the top of the screen.
pub fn margin(ctx: &Context) {
    use eframe::egui::{Color32, Frame, TopBottomPanel};
    let high = os::notch();
    if high > 0.0 {
        TopBottomPanel::top("notch").exact_height(high).show_separator_line(false).frame(Frame::NONE.fill(Color32::BLACK)).show(ctx, |_| ());
    }
}
