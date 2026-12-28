//! Quiet ticks for moving, choosing and going back, made here rather than kept as files. The speaker is only held while
//! they're heard: soon after the last one it's let go, so silence costs nothing.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::f32::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LINGER: Duration = Duration::from_secs(2);
/// How many can overlap, so a fast scroll never cuts one short.
const VOICES: usize = 8;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sound {
    Move,
    /// Moving while a direction is held.
    Glide,
    Ok,
    Back,
    /// A letter typed, and one deleted.
    Key,
    Erase,
}

/// When it starts and how fast it fades in seconds, its pitch, and how loud it is.
type Note = (f32, f32, f32, f32);

impl Sound {
    fn notes(self) -> &'static [Note] {
        match self {
            Sound::Move => &[(0.0, 0.010, 1150.0, 0.060)],
            Sound::Glide => &[(0.0, 0.007, 1150.0, 0.030)],
            Sound::Ok => &[(0.0, 0.022, 784.0, 0.060), (0.045, 0.040, 1175.0, 0.060)],
            Sound::Back => &[(0.0, 0.022, 784.0, 0.050), (0.045, 0.035, 523.0, 0.055)],
            // The tap of a key over the knock of it landing.
            Sound::Key => &[(0.0, 0.003, 2300.0, 0.050), (0.0, 0.012, 440.0, 0.100)],
            Sound::Erase => &[(0.0, 0.003, 1500.0, 0.045), (0.0, 0.016, 294.0, 0.110)],
        }
    }

    /// The wave `t` seconds in, or nothing once it's over.
    fn at(self, t: f32) -> Option<f32> {
        let notes = self.notes();
        let end = notes.last().map_or(0.0, |n| n.0 + n.1 * 8.0);
        let wave = |&(from, fade, pitch, loud): &Note| {
            let t = (t - from).max(0.0);
            // Eased in over two milliseconds, or it would click.
            (t / 0.002).min(1.0) * (-t / fade).exp() * (TAU * pitch * t).sin() * loud
        };
        (t < end).then(|| notes.iter().map(wave).sum())
    }
}

/// What's being heard, and how far into each it is.
type Voices = Arc<Mutex<Vec<(Sound, f32)>>>;

pub struct Sounds {
    say: Sender<Sound>,
    off: PathBuf,
    pub on: bool,
}

impl Sounds {
    pub fn new(data: &Path) -> Self {
        let (say, hear) = channel::<Sound>();
        std::thread::spawn(move || {
            while let Ok(first) = hear.recv() {
                let voices: Voices = Arc::new(Mutex::new(vec![(first, 0.0)]));
                let broken = Arc::new(AtomicBool::new(false));
                let _stream = match open(voices.clone(), broken.clone()) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("sound: {e:#}");
                        continue;
                    }
                };
                // When headphones are taken out, the next sound opens what's there instead.
                while !broken.load(Relaxed) {
                    match hear.recv_timeout(LINGER) {
                        Ok(s) => {
                            let mut v = voices.lock().unwrap();
                            if v.len() >= VOICES {
                                v.remove(0);
                            }
                            v.push((s, 0.0));
                        }
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            }
        });
        let off = data.join("silent.txt");
        Sounds { say, on: !off.exists(), off }
    }

    pub fn play(&self, s: Sound) {
        if self.on {
            let _ = self.say.send(s);
        }
    }

    pub fn turn(&mut self) -> std::io::Result<()> {
        if self.on {
            std::fs::write(&self.off, "")?;
        } else {
            std::fs::remove_file(&self.off)?;
        }
        self.on = !self.on;
        Ok(())
    }
}

fn open(voices: Voices, broken: Arc<AtomicBool>) -> anyhow::Result<cpal::Stream> {
    let device = cpal::default_host().default_output_device().ok_or_else(|| anyhow::anyhow!("nothing to play on"))?;
    let config = device.default_output_config()?;
    anyhow::ensure!(config.sample_format() == cpal::SampleFormat::F32, "the speaker takes {}", config.sample_format());
    let (channels, step) = (config.channels() as usize, 1.0 / config.sample_rate().0 as f32);
    let stream = device.build_output_stream(
        &config.config(),
        move |out: &mut [f32], _: &_| {
            let mut voices = voices.lock().unwrap();
            for frame in out.chunks_mut(channels) {
                let mut sum = 0.0;
                voices.retain_mut(|(s, t)| {
                    let now = s.at(*t);
                    sum += now.unwrap_or(0.0);
                    *t += step;
                    now.is_some()
                });
                frame.fill(sum);
            }
        },
        move |_| broken.store(true, Relaxed),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
