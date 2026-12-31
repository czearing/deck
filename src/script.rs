//! Plays back steps from DECK_SCRIPT and saves screenshots, for checking the app without hands: `--features script`.
use crate::input::Act;
use eframe::egui::{pos2, vec2, Context, Pos2, Event, Key, MouseWheelUnit, PointerButton, TouchDeviceId, TouchId, TouchPhase, ViewportCommand};
use std::time::{Duration, Instant};

pub struct Script {
    steps: std::vec::IntoIter<String>,
    next: Instant,
    shot: Option<String>,
    frames: Vec<f32>,
    /// Seconds each frame took to work out and draw, without waiting for the screen.
    pub work: Vec<f32>,
    press: Vec<Event>,
    /// Fingers on their way, and since when.
    drag: Option<(Vec<Drag>, Instant)>,
    /// What a controller is holding, until when.
    hold: Option<(Act, Instant)>,
    /// Where the page and the highlight were in each frame.
    pub track: Vec<[f32; 2]>,
}

struct Drag {
    from: Pos2,
    to: Pos2,
    /// For how long.
    long: f32,
    landed: bool,
    lifted: bool,
}

impl Default for Script {
    fn default() -> Self {
        let s = std::env::var("DECK_SCRIPT").unwrap_or_default();
        let steps: Vec<String> = s.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
        Script { steps: steps.into_iter(), next: Instant::now() + Duration::from_secs(2), shot: None, frames: vec![], work: vec![], press: vec![], drag: None, hold: None, track: vec![] }
    }
}

impl Script {
    pub fn held(&self) -> Option<Act> {
        self.hold.filter(|h| Instant::now() < h.1).map(|h| h.0)
    }

    /// What happened since the last frame.
    pub fn pressed(&mut self) -> Vec<Event> {
        if let Some((all, since)) = &mut self.drag {
            for (n, d) in all.iter_mut().enumerate().filter(|d| !d.1.lifted) {
                let part = (since.elapsed().as_secs_f32() / d.long).min(1.0);
                let pos = d.from + (d.to - d.from) * part;
                let touch = |phase| Event::Touch { device_id: TouchDeviceId(1), id: TouchId(n as u64), phase, pos, force: None };
                let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
                // The first is a mouse too, as it really is.
                let (phase, mouse) = if !std::mem::replace(&mut d.landed, true) {
                    (TouchPhase::Start, vec![Event::PointerMoved(pos), button(true)])
                } else if part < 1.0 {
                    (TouchPhase::Move, vec![Event::PointerMoved(pos)])
                } else {
                    d.lifted = true;
                    (TouchPhase::End, vec![button(false), Event::PointerGone])
                };
                self.press.push(touch(phase));
                self.press.extend(mouse.into_iter().filter(|_| n == 0));
            }
            if all.iter().all(|d| d.lifted) {
                self.drag = None;
            }
        }
        std::mem::take(&mut self.press)
    }

    pub fn step(&mut self, ctx: &Context) -> Vec<Act> {
        // Only wakes for its own steps, so the frames counted are Deck's.
        if self.shot.is_some() || self.drag.is_some() || self.hold.is_some_and(|h| Instant::now() < h.1) {
            ctx.request_repaint();
        }
        self.frames.push(ctx.input(|i| i.unstable_dt));
        for e in ctx.input(|i| i.raw.events.clone()) {
            if let Event::Screenshot { image, .. } = e {
                if let Some(path) = self.shot.take() {
                    let [w, h] = image.size;
                    let px: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
                    let _ = image::save_buffer(&path, &px, w as u32, h as u32, image::ColorType::Rgba8);
                }
            }
        }
        if Instant::now() < self.next || self.shot.is_some() || self.drag.is_some() {
            ctx.request_repaint_after(self.next.saturating_duration_since(Instant::now()));
            return vec![];
        }
        ctx.request_repaint();
        self.next = Instant::now() + Duration::from_millis(120);
        let Some(s) = self.steps.next() else {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return vec![];
        };
        if let Some(ms) = s.strip_prefix("wait:") {
            self.next += Duration::from_millis(ms.parse().unwrap_or(0));
        } else if let Some(p) = s.strip_prefix("shot:") {
            self.shot = Some(p.to_string());
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
        } else if let Some(t) = s.strip_prefix("type:") {
            self.press = vec![Event::Text(t.into())];
        } else if let Some(key) = s.strip_prefix("key:").and_then(Key::from_name) {
            let modifiers = Default::default();
            self.press = [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).into();
        } else if let Some((key, pressed)) = ["down:", "up:"].iter().find_map(|p| Some((Key::from_name(s.strip_prefix(p)?)?, *p == "down:"))) {
            self.press = vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() }];
        } else if let Some(t) = s.strip_prefix("touch:") {
            // touch:<finger>:<x>:<y>, and touch:<finger>:<x>:<y>:up to let go. The first finger is a mouse too, as it really is.
            let n: Vec<f32> = t.split(':').filter_map(|n| n.parse().ok()).collect();
            let [finger, x, y] = n[..] else { return vec![] };
            let (pos, pressed) = (pos2(x, y), !t.ends_with(":up"));
            let phase = if pressed { TouchPhase::Start } else { TouchPhase::End };
            self.press = vec![Event::Touch { device_id: TouchDeviceId(1), id: TouchId(finger as u64), phase, pos, force: None }];
            if finger == 0.0 {
                self.press.push(Event::PointerMoved(pos));
                self.press.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() });
                self.press.extend((!pressed).then_some(Event::PointerGone));
            }
        } else if let Some(d) = s.strip_prefix("drag:") {
            // drag:<x>:<y>:<x>:<y>:<ms>, with a finger, and + between more of them. The next step comes as they lift.
            let one = |d: &str| {
                let n: Vec<f32> = d.split(':').filter_map(|n| n.parse().ok()).collect();
                let [ax, ay, bx, by, ms] = n[..] else { return None };
                Some(Drag { from: pos2(ax, ay), to: pos2(bx, by), long: ms / 1000.0, landed: false, lifted: false })
            };
            self.drag = Some((d.split('+').filter_map(one).collect(), Instant::now()));
            self.next = Instant::now();
        } else if let Some(m) = s.strip_prefix("mouse:") {
            let n: Vec<f32> = m.split(':').filter_map(|n| n.parse().ok()).collect();
            let [x, y] = n[..] else { return vec![] };
            self.press = vec![Event::PointerMoved(pos2(x, y))];
        } else if let Some(y) = s.strip_prefix("wheel:").and_then(|y| y.parse().ok()) {
            // Straight away, so a shot right after shows the frame it moves in.
            self.next = Instant::now();
            let (unit, delta) = (MouseWheelUnit::Point, vec2(0.0, y));
            self.press = vec![Event::PointerMoved(pos2(640.0, 500.0)), Event::MouseWheel { unit, delta, modifiers: Default::default() }];
        } else if let Some((a, ms)) = s.strip_prefix("hold:").and_then(|s| s.split_once(':')) {
            // hold:<Act>:<ms>
            let end = Instant::now() + Duration::from_millis(ms.parse().unwrap_or(0));
            self.hold = Act::named(a).map(|a| (a, end));
            self.next = end;
        } else if s == "track" {
            println!("track {:?}", std::mem::take(&mut self.track));
        } else if s == "fps" {
            self.frames.sort_by(f32::total_cmp);
            let at = |q: f32| self.frames.get((self.frames.len() as f32 * q) as usize).map_or(0.0, |v| v * 1000.0);
            println!("frames {} median {:.1}ms p99 {:.1}ms", self.frames.len(), at(0.5), at(0.99));
            self.frames.clear();
            self.work.sort_by(f32::total_cmp);
            let at = |q: f32| self.work.get((self.work.len() as f32 * q) as usize).map_or(0.0, |v| v * 1000.0);
            println!("work median {:.2}ms p99 {:.2}ms worst {:.2}ms", at(0.5), at(0.99), self.work.last().unwrap_or(&0.0) * 1000.0);
            self.work.clear();
        }
        Act::named(&s).into_iter().collect()
    }
}

impl Act {
    fn named(s: &str) -> Option<Act> {
        use Act::*;
        [Up, Down, Left, Right, Ok, Back, Search, Filter, PrevShelf, NextShelf, PrevLetter, NextLetter, Favorite, Power]
            .into_iter()
            .find(|a| format!("{a:?}") == s)
    }
}
