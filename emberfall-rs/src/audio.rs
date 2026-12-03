//! Procedural audio — port of `ember/audio.py` onto cpal.
//!
//! Improvements over the Python/pygame build:
//! - **Callback-driven mixer** at 44.1 kHz stereo f32 instead of pygame's
//!   blocking `make_sound` per event: zero allocations on the hot path after
//!   init, and overlapping sounds actually mix (the old build cut voices).
//! - Every sound is synthesized on the fly from the same tone/envelope math as
//!   the Python version, so no asset files are needed (fully offline).
//! - A broken or absent output device degrades to silence (`Audio::disabled()`)
//!   rather than crashing — same bug-fix philosophy as the Python module.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Stream, StreamConfig};
use parking_lot::Mutex;

const RATE: u32 = 44100;
const MAX_VOICES: usize = 12;

/// One scheduled voice: a rendered mono buffer with volume & play position.
struct Voice {
    buf: Vec<f32>,
    pos: usize,
    vol: f32,
}

struct Mixer {
    voices: Vec<Voice>,
    master: f32,
    sfx: f32,
    music: f32,
    next_music: u64, // ms timestamp when the next ambient note may start
    music_seed: u64,
}

impl Mixer {
    fn new() -> Self {
        Mixer { voices: Vec::new(), master: 0.8, sfx: 0.9, music: 0.6, next_music: 0, music_seed: 0x5EED }
    }
}

pub struct Audio {
    mixer: Arc<Mutex<Mixer>>,
    tick_ms: Arc<AtomicU64>,
    _stream: Option<Stream>,
    enabled: bool,
}

impl Audio {
    /// Try to open the default output device. Never panics.
    pub fn init() -> Audio {
        let mixer = Arc::new(Mutex::new(Mixer::new()));
        let tick_ms = Arc::new(AtomicU64::new(0));
        let m = mixer.clone();
        let t = tick_ms.clone();
        let stream = (|| -> Result<Stream, String> {
            let host = cpal::default_host();
            let device = host
                .default_output_device()
                .ok_or_else(|| "no output device".to_string())?;
            let config = StreamConfig { channels: 2, sample_rate: cpal::SampleRate(RATE), ..device.default_output_config().map_err(|e| e.to_string())?.config() };
            let mut last_tick = std::time::Instant::now();
            let cb = move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let now = std::time::Instant::now();
                let dt = now.duration_since(last_tick).as_millis() as u64;
                last_tick = now;
                t.fetch_add(dt, Ordering::Relaxed);
                let mut mx = m.lock();
                for s in out.iter_mut() {
                    *s = 0.0;
                }
                let g = mx.master * mx.sfx;
                mx.voices.retain(|v| v.pos < v.buf.len());
                for v in mx.voices.iter_mut() {
                    let step = (v.buf.len().div_ceil(out.len() / 2)).max(1);
                    let mut i = 0;
                    while i < out.len() {
                        if v.pos >= v.buf.len() {
                            break;
                        }
                        let s = v.buf[v.pos] * v.vol * g;
                        out[i] += s;
                        if i + 1 < out.len() {
                            out[i + 1] += s;
                        }
                        i += 2;
                        v.pos += step;
                    }
                }
            };
            let err = |e| eprintln!("[audio] stream error: {e}");
            device.build_output_stream(&config, cb, err, None).map_err(|e| e.to_string()).map(|st| {
                st.play().ok();
                st
            })
        })();
        match stream {
            Ok(st) => Audio { mixer, tick_ms, _stream: Some(st), enabled: true },
            Err(e) => {
                eprintln!("[audio] disabled: {e}");
                Audio { mixer, tick_ms, _stream: None, enabled: false }
            }
        }
    }

    pub fn disabled() -> Audio {
        Audio {
            mixer: Arc::new(Mutex::new(Mixer::new())),
            tick_ms: Arc::new(AtomicU64::new(0)),
            _stream: None,
            enabled: false,
        }
    }

    pub fn set_volumes(&self, master: f32, sfx: f32, music: f32) {
        let mut mx = self.mixer.lock();
        mx.master = master.clamp(0.0, 1.0);
        mx.sfx = sfx.clamp(0.0, 1.0);
        mx.music = music.clamp(0.0, 1.0);
    }

    fn push(&self, buf: Vec<f32>, vol: f32) {
        if !self.enabled || vol <= 0.001 {
            return;
        }
        let mut mx = self.mixer.lock();
        if mx.voices.len() >= MAX_VOICES {
            mx.voices.remove(0);
        }
        mx.voices.push(Voice { buf, pos: 0, vol });
    }

    // ------------------------------------------------------ synthesis ---

    /// Chirp/sweep generator matching the Python `_tone` envelope:
    /// exponential decay + 5 ms attack ramp, linear frequency sweep f0->f1.
    fn tone(f0: f32, f1: f32, dur: f32, kind: Wave, decay: f32, seed: u64) -> Vec<f32> {
        let n = ((RATE as f32 * dur) as usize).max(1);
        let mut out = vec![0.0f32; n];
        let mut phase = 0f32;
        let mut rng = seed | 1;
        for i in 0..n {
            let t = i as f32 / n as f32;
            let f = f0 + (f1 - f0) * t;
            phase += std::f32::consts::TAU * f / RATE as f32;
            let w = match kind {
                Wave::Sine => phase.sin(),
                Wave::Square => {
                    if phase.sin() > 0.0 { 1.0 } else { -1.0 }
                }
                Wave::Saw => {
                    let p = (phase / std::f32::consts::TAU) % 1.0;
                    2.0 * p - 1.0
                }
                Wave::Noise => {
                    // xorshift PRNG — deterministic, cheap
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    ((rng % 2000) as f32 / 1000.0) - 1.0
                }
            };
            let env = (-decay * (i as f32 / RATE as f32)).exp()
                * (i as f32 / (RATE as f32 * 0.005)).min(1.0);
            out[i] = w * env;
        }
        out
    }

    fn mix(parts: &[(&[f32], f32)]) -> Vec<f32> {
        let n = parts.iter().map(|(b, _)| b.len()).max().unwrap_or(0);
        let mut out = vec![0.0f32; n];
        for (b, g) in parts {
            for (o, x) in out.iter_mut().zip(b.iter()) {
                *o += x * g;
            }
        }
        out
    }

    fn concat(parts: &[Vec<f32>]) -> Vec<f32> {
        let mut out = Vec::with_capacity(parts.iter().map(|p| p.len()).sum());
        for p in parts {
            out.extend_from_slice(p);
        }
        out
    }

    // ------------------------------------------------------------ sfx ---

    pub fn dig(&self, material: &str) {
        let base: f32 = match material {
            "dirt" => 90.0,
            "stone" => 160.0,
            "wood" => 120.0,
            "sand" => 70.0,
            "glass" => 400.0,
            _ => 110.0,
        };
        let a = Self::tone(base, base * 0.6, 0.09, Wave::Noise, 40.0, 0);
        let b = Self::tone(base, base, 0.05, Wave::Square, 30.0, 0);
        self.push(Self::mix(&[(&a, 1.0), (&b, 0.4)]), 0.35);
    }

    pub fn place(&self) {
        self.push(Self::tone(300.0, 220.0, 0.08, Wave::Square, 25.0, 0), 0.3);
    }

    pub fn step(&self, material: &str) {
        let buf = match material {
            "grass" | "dirt" | "snow" => Self::tone(60.0, 40.0, 0.05, Wave::Noise, 50.0, 0),
            "stone" => Self::tone(120.0, 90.0, 0.04, Wave::Noise, 60.0, 0),
            "splash" => Self::tone(200.0, 90.0, 0.12, Wave::Noise, 20.0, 0),
            _ => Self::tone(90.0, 70.0, 0.045, Wave::Noise, 55.0, 0),
        };
        self.push(buf, 0.10);
    }

    pub fn jump(&self) {
        self.push(Self::tone(180.0, 260.0, 0.09, Wave::Sine, 18.0, 0), 0.22);
    }

    pub fn hurt(&self) {
        self.push(Self::tone(220.0, 90.0, 0.25, Wave::Saw, 9.0, 0), 0.4);
    }

    pub fn pickup(&self) {
        self.push(Self::tone(660.0, 990.0, 0.10, Wave::Sine, 14.0, 0), 0.3);
    }

    pub fn craft(&self) {
        let a = Self::tone(440.0, 660.0, 0.12, Wave::Sine, 12.0, 0);
        let b = Self::tone(330.0, 495.0, 0.12, Wave::Sine, 12.0, 0);
        self.push(Self::mix(&[(&a, 1.0), (&b, 1.0)]), 0.35);
    }

    pub fn smelt(&self) {
        self.push(Self::tone(500.0, 800.0, 0.3, Wave::Noise, 5.0, 0), 0.3);
    }

    pub fn quest(&self) {
        let parts = vec![
            Self::tone(523.0, 523.0, 0.14, Wave::Sine, 4.0, 0),
            Self::tone(659.0, 659.0, 0.14, Wave::Sine, 4.0, 0),
            Self::tone(784.0, 784.0, 0.22, Wave::Sine, 5.0, 0),
        ];
        self.push(Self::concat(&parts), 0.4);
    }

    pub fn win(&self) {
        let notes = [523.0, 659.0, 784.0, 1047.0, 784.0, 1047.0, 1319.0];
        let parts: Vec<Vec<f32>> = notes.iter().map(|&f| Self::tone(f, f, 0.18, Wave::Square, 5.0, 0)).collect();
        self.push(Self::concat(&parts), 0.4);
    }

    pub fn death(&self) {
        self.push(Self::tone(300.0, 60.0, 0.9, Wave::Saw, 3.0, 0), 0.4);
    }

    pub fn click(&self) {
        self.push(Self::tone(880.0, 880.0, 0.03, Wave::Square, 60.0, 0), 0.2);
    }

    /// Ambient generative music: call once per frame; it self-schedules notes
    /// on a pentatonic-ish scale every 1.4-2.6 s using the stream clock.
    /// (Improvement: runs inside the game loop — no extra thread like Python.)
    pub fn music_tick(&self) {
        if !self.enabled {
            return;
        }
        let now = self.tick_ms.load(Ordering::Relaxed);
        let mut mx = self.mixer.lock();
        if now < mx.next_music {
            return;
        }
        const SCALE: [f32; 8] = [220.0, 246.9, 293.7, 329.6, 392.0, 440.0, 493.9, 587.3];
        mx.music_seed ^= mx.music_seed << 13;
        mx.music_seed ^= mx.music_seed >> 7;
        mx.music_seed ^= mx.music_seed << 17;
        let pick = (mx.music_seed % SCALE.len() as u64) as usize;
        let gap = 1400 + (mx.music_seed >> 17) % 1200;
        mx.next_music = now + gap;
        let f = SCALE[pick];
        let a = Self::tone(f, f, 1.6, Wave::Sine, 1.2, 0);
        let b = Self::tone(f / 2.0, f / 2.0, 1.6, Wave::Sine, 0.9, 0);
        let buf = Self::mix(&[(&a, 1.0), (&b, 0.5)]);
        let vol = mx.music * 0.16;
        if mx.voices.len() < MAX_VOICES {
            mx.voices.push(Voice { buf, pos: 0, vol });
        }
    }
}

#[derive(Clone, Copy)]
enum Wave {
    Sine,
    Square,
    Saw,
    Noise,
}
