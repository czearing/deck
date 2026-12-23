//! A game's sound on its way to the speaker. The game keeps its own time or the screen's, so its sound is stretched by
//! a hair, too little to hear, to never run out or pile up.
use anyhow::{ensure, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// How much is kept waiting, in seconds.
const AHEAD: f64 = 0.045;

pub struct Speaker {
    wait: Arc<Mutex<VecDeque<[f32; 2]>>>,
    broken: Arc<AtomicBool>,
    rate: f64,
    /// The last four of the game's samples, and how far between the middle two the next one falls.
    last: [[f32; 2]; 4],
    at: f64,
    _stream: cpal::Stream,
}

impl Speaker {
    pub fn open() -> Result<Self> {
        let device = cpal::default_host().default_output_device().context("nothing to play on")?;
        let config = device.default_output_config()?;
        ensure!(config.sample_format() == cpal::SampleFormat::F32, "the speaker takes {}", config.sample_format());
        let (channels, rate) = (config.channels() as usize, config.sample_rate().0 as f64);
        let wait = Arc::new(Mutex::new(VecDeque::from(vec![[0.0; 2]; (rate * AHEAD) as usize])));
        let broken = Arc::new(AtomicBool::new(false));
        let (from, broke) = (wait.clone(), broken.clone());
        let stream = device.build_output_stream(
            &config.config(),
            move |out: &mut [f32], _: &_| {
                let mut from = from.lock().unwrap();
                for to in out.chunks_mut(channels) {
                    let [l, r] = from.pop_front().unwrap_or_default();
                    to.fill(0.0);
                    match to {
                        [one] => *one = (l + r) / 2.0,
                        [a, b, ..] => (*a, *b) = (l, r),
                        [] => {}
                    }
                }
            },
            move |_| broke.store(true, Relaxed),
            None,
        )?;
        stream.play()?;
        Ok(Speaker { wait, broken, rate, last: Default::default(), at: 0.0, _stream: stream })
    }

    /// Headphones were taken out, or the like.
    pub fn broken(&self) -> bool {
        self.broken.load(Relaxed)
    }

    /// About to run dry.
    pub fn low(&self) -> bool {
        (self.wait.lock().unwrap().len() as f64) < self.rate * AHEAD / 5.0
    }

    /// Takes stereo samples made at `rate`.
    pub fn play(&mut self, from: &[i16], rate: f64, loud: f32) {
        let mut wait = self.wait.lock().unwrap();
        let full = wait.len() as f64 / (self.rate * AHEAD);
        if full > 4.0 {
            return;
        }
        let step = rate / self.rate * (1.0 + ((full - 1.0) * 0.01).clamp(-0.01, 0.01));
        for s in from.chunks_exact(2) {
            self.last.rotate_left(1);
            self.last[3] = [s[0], s[1]].map(|v| v as f32 / 32768.0 * loud);
            while self.at < 1.0 {
                let t = self.at as f32;
                let [a, b, c, d] = self.last;
                // A curve through four samples, which keeps the highs that a straight line would dull.
                wait.push_back([0, 1].map(|i| {
                    let (a, b, c, d) = (a[i], b[i], c[i], d[i]);
                    b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)))
                }));
                self.at += step;
            }
            self.at -= 1.0;
        }
    }
}
