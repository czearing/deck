//! Plays back steps from DECK_SCRIPT and saves screenshots, for checking the app without hands: `--features script`.
use crate::input::Act;
use eframe::egui::{Context, Event, Key, ViewportCommand};
use std::time::{Duration, Instant};

pub struct Script {
    steps: std::vec::IntoIter<String>,
    next: Instant,
    shot: Option<String>,
    frames: Vec<f32>,
    /// Seconds each frame took to work out and draw, without waiting for the screen.
    pub work: Vec<f32>,
    pub press: Vec<Event>,
}

impl Default for Script {
    fn default() -> Self {
        let s = std::env::var("DECK_SCRIPT").unwrap_or_default();
        let steps: Vec<String> = s.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
        Script { steps: steps.into_iter(), next: Instant::now() + Duration::from_secs(2), shot: None, frames: vec![], work: vec![], press: vec![] }
    }
}

impl Script {
    pub fn step(&mut self, ctx: &Context) -> Vec<Act> {
        ctx.request_repaint();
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
        if Instant::now() < self.next || self.shot.is_some() {
            return vec![];
        }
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
        use Act::*;
        [Up, Down, Left, Right, Ok, Back, Search, Filter, PrevShelf, NextShelf, PrevLetter, NextLetter, Favorite, Power]
            .into_iter()
            .filter(|a| format!("{a:?}") == s)
            .collect()
    }
}
