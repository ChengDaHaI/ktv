//! Automatic howl removal.
//!
//! Acoustic feedback is a single, steady, lonely tone. A sung note comes with
//! harmonics and wavers in pitch. The detector looks for narrow peaks that have
//! no harmonic relatives and hold still, then puts a narrow notch on them.

use crate::biquad::{Biquad, Coefs};
use crate::util::one_pole;
use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;

pub const MAX_NOTCHES: usize = 8;

const FFT: usize = 4096;
const HOP: usize = 1024;
const MIN_HZ: f32 = 120.0;
const MAX_HZ: f32 = 10_000.0;
/// Peaks quieter than this are ignored.
const MIN_DB: f32 = -55.0;
/// How far a peak must stand above its surroundings.
const PROMINENCE_DB: f32 = 15.0;
/// A relative within this much of the peak marks it as part of a voice or instrument.
const HARMONIC_DB: f32 = 25.0;
/// Where relatives sit if the peak is harmonic 1, 2 or 3 of something. One is enough.
const RELATIVES: [f32; 6] = [2.0, 3.0, 1.0 / 2.0, 3.0 / 2.0, 1.0 / 3.0, 2.0 / 3.0];
/// Higher harmonics are recognised by two evenly spaced neighbours: one on each
/// side, or both below for the topmost harmonic.
const HIGHEST_HARMONIC: usize = 40;
/// Lowest note considered when looking for those neighbours.
const LOWEST_NOTE_HZ: f32 = 75.0;
/// Analysis frames (21 ms each at 48 kHz) a peak must survive.
const STEADY_FRAMES: u32 = 8;
const LOUD_FRAMES: u32 = 4;
const LOUD_DB: f32 = -28.0;
/// Pitch wobble allowed over those frames, in FFT bins (11.7 Hz at 48 kHz).
const MAX_WOBBLE: f32 = 0.5;

const STEP_DB: f32 = -9.0;
const DEEPEST_DB: f32 = -27.0;
const HOLD_S: f32 = 10.0;
const RELEASE_DB_PER_S: f32 = 3.0;

#[derive(Clone, Copy, Debug, Default)]
struct Suspect {
    frames: u32,
    low: f32,
    high: f32,
    bin: f32,
    first_db: f32,
    seen: bool,
}

#[derive(Clone, Copy, Debug)]
struct Notch {
    active: bool,
    hz: f32,
    target_db: f32,
    db: f32,
    hold_s: f32,
    filter: Biquad,
}

pub struct HowlGuard {
    sr: f32,
    enabled: bool,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    history: Vec<f32>,
    pos: usize,
    until_next: usize,
    frame: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    db: Vec<f32>,
    suspects: [Suspect; 16],
    notches: [Notch; MAX_NOTCHES],
}

impl HowlGuard {
    pub fn new(sr: f32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT);
        let notch = Notch {
            active: false,
            hz: 0.0,
            target_db: 0.0,
            db: 0.0,
            hold_s: 0.0,
            filter: Biquad::new(Coefs::IDENTITY),
        };
        Self {
            sr,
            enabled: false,
            window: (0..FFT).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FFT as f32).cos()).collect(),
            history: vec![0.0; FFT],
            pos: 0,
            until_next: HOP,
            frame: fft.make_input_vec(),
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            db: vec![-140.0; FFT / 2 + 1],
            suspects: [Suspect::default(); 16],
            notches: [notch; MAX_NOTCHES],
            fft,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Frequency in hertz and depth in dB of each notch. Unused slots are (0, 0).
    pub fn active(&self) -> [(f32, f32); MAX_NOTCHES] {
        self.notches.map(|n| if n.active { (n.hz, n.db) } else { (0.0, 0.0) })
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        self.history[self.pos] = x;
        self.pos = (self.pos + 1) % FFT;
        self.until_next -= 1;
        if self.until_next == 0 {
            self.until_next = HOP;
            if self.enabled {
                self.analyse();
            }
        }
        let mut y = x;
        for n in self.notches.iter_mut().filter(|n| n.active) {
            y = n.filter.process(y);
        }
        y
    }

    /// Moves notch depths towards their targets. Call every `dt` seconds.
    pub fn tick(&mut self, dt: f32) {
        let coef = one_pole(8.0, 1.0 / dt);
        for n in self.notches.iter_mut().filter(|n| n.active) {
            if !self.enabled {
                n.target_db = 0.0;
            } else if n.hold_s > 0.0 {
                n.hold_s -= dt;
            } else {
                n.target_db = (n.target_db + RELEASE_DB_PER_S * dt).min(0.0);
            }
            n.db += (n.target_db - n.db) * coef;
            if n.target_db == 0.0 && n.db > -0.1 {
                n.active = false;
                n.db = 0.0;
                n.filter.reset();
            } else {
                n.filter.coefs = Coefs::peak(self.sr, n.hz, n.hz / Self::width_hz(n.hz), n.db);
            }
        }
    }

    /// Wide enough to cover the detector's error, narrow enough to leave the voice alone.
    fn width_hz(hz: f32) -> f32 {
        (hz / 20.0).max(25.0)
    }

    fn analyse(&mut self) {
        for (i, (out, w)) in self.frame.iter_mut().zip(&self.window).enumerate() {
            *out = self.history[(self.pos + i) % FFT] * w;
        }
        // Buffer sizes are fixed in `new`, so this cannot fail.
        let _ = self.fft.process_with_scratch(&mut self.frame, &mut self.spectrum, &mut self.scratch);
        // A full-scale sine reads 0 dB.
        let scale = 4.0 / FFT as f32;
        for (db, c) in self.db.iter_mut().zip(&self.spectrum) {
            *db = 10.0 * (c.norm_sqr() * scale * scale).max(1e-14).log10();
        }

        self.suspects.iter_mut().for_each(|s| s.seen = false);
        let hz_per_bin = self.sr / FFT as f32;
        let first = (MIN_HZ / hz_per_bin) as usize;
        let last = ((MAX_HZ / hz_per_bin) as usize).min(FFT / 2 - 10);
        for k in first..last {
            let level = self.db[k];
            if level < MIN_DB || level <= self.db[k - 1] || level < self.db[k + 1] {
                continue;
            }
            if self.is_lonely(k) {
                self.track(self.refine(k), level);
            }
        }
        for s in self.suspects.iter_mut().filter(|s| !s.seen) {
            s.frames = 0;
        }
    }

    fn loudest(&self, bins: std::ops::RangeInclusive<usize>) -> f32 {
        self.db[bins].iter().copied().fold(-140.0, f32::max)
    }

    fn is_lonely(&self, k: usize) -> bool {
        let level = self.db[k];
        if self.loudest(k.saturating_sub(8)..=k - 4).max(self.loudest(k + 4..=k + 8)) > level - PROMINENCE_DB {
            return false;
        }
        let peak = self.refine(k);
        let related = |bin: f32| {
            let at = bin.round() as usize;
            // Too close to tell apart from the peak itself, or outside the spectrum.
            at.abs_diff(k) >= 5 && (5..FFT / 2 - 2).contains(&at) && self.loudest(at - 1..=at + 1) > level - HARMONIC_DB
        };
        if RELATIVES.iter().any(|ratio| related(peak * ratio)) {
            return false;
        }
        let lowest_note = LOWEST_NOTE_HZ * FFT as f32 / self.sr;
        !(4..=HIGHEST_HARMONIC)
            .map(|n| peak / n as f32)
            .take_while(|spacing| *spacing >= lowest_note)
            .any(|s| related(peak - s) && (related(peak + s) || related(peak - 2.0 * s)))
    }

    /// Position of the peak at bin `k`, to a fraction of a bin.
    fn refine(&self, k: usize) -> f32 {
        let (a, b, c) = (self.db[k - 1], self.db[k], self.db[k + 1]);
        let offset = 0.5 * (a - c) / (a - 2.0 * b + c).min(-1e-6);
        k as f32 + offset.clamp(-0.5, 0.5)
    }

    fn track(&mut self, bin: f32, db: f32) {
        let known = self.suspects.iter().position(|s| s.frames > 0 && !s.seen && (s.bin - bin).abs() < 1.5);
        let Some(i) = known.or_else(|| self.suspects.iter().position(|s| s.frames == 0)) else {
            return;
        };
        let s = &mut self.suspects[i];
        let wobble = s.high.max(bin) - s.low.min(bin);
        if s.frames == 0 || wobble > MAX_WOBBLE {
            *s = Suspect { frames: 1, low: bin, high: bin, bin, first_db: db, seen: true };
            return;
        }
        s.frames += 1;
        s.low = s.low.min(bin);
        s.high = s.high.max(bin);
        s.bin = bin;
        s.seen = true;
        let loud = db > LOUD_DB && db > s.first_db - 1.0 && s.frames >= LOUD_FRAMES;
        if loud || s.frames >= STEADY_FRAMES {
            // Start counting again, so the notch only deepens if it was not enough.
            s.frames = 0;
            self.notch(bin * self.sr / FFT as f32);
        }
    }

    fn notch(&mut self, hz: f32) {
        let near = self.notches.iter().position(|n| n.active && (n.hz - hz).abs() < Self::width_hz(hz) * 0.5);
        if let Some(i) = near {
            let n = &mut self.notches[i];
            n.target_db = (n.target_db + STEP_DB).max(DEEPEST_DB);
            n.hold_s = HOLD_S;
            return;
        }
        // With no free slot, reuse the one doing the least.
        let i = self.notches.iter().position(|n| !n.active).unwrap_or_else(|| {
            let depth = |i: &usize| self.notches[*i].target_db;
            (0..MAX_NOTCHES).max_by(|a, b| depth(a).total_cmp(&depth(b))).unwrap_or(0)
        });
        self.notches[i] = Notch {
            active: true,
            hz,
            target_db: STEP_DB,
            db: 0.0,
            hold_s: HOLD_S,
            filter: Biquad::new(Coefs::IDENTITY),
        };
    }
}
