//! What frequencies the voice holds right now, for drawing.

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const FFT: usize = 4096;
/// Much longer than one analysis, so the writer cannot catch up with a reader.
const RING: usize = FFT * 4;

/// Levels in a [`Spectrum`], spread evenly in octaves.
pub const POINTS: usize = 256;
pub const LOWEST_HZ: f32 = 50.0;
pub const HIGHEST_HZ: f32 = 18_000.0;
/// Shown for silence.
pub const FLOOR_DB: f32 = -120.0;
const RISE_S: f32 = 0.025;
const FALL_S: f32 = 0.16;

/// The last moments of the voice, after the EQ. The audio thread writes and
/// the window reads, and neither ever waits for the other.
#[derive(Clone)]
pub struct Scope(Arc<Ring>);

struct Ring {
    samples: Box<[AtomicU32]>,
    written: AtomicUsize,
}

impl Default for Scope {
    fn default() -> Self {
        let samples = (0..RING).map(|_| AtomicU32::new(0)).collect();
        Self(Arc::new(Ring { samples, written: AtomicUsize::new(0) }))
    }
}

impl Scope {
    /// Only one thread may write.
    #[inline]
    pub fn push(&self, x: f32) {
        let at = self.0.written.load(Ordering::Relaxed);
        self.0.samples[at % RING].store(x.to_bits(), Ordering::Relaxed);
        self.0.written.store(at.wrapping_add(1), Ordering::Release);
    }

    /// Fills `out` with the newest samples, oldest first.
    fn latest(&self, out: &mut [f32]) {
        let start = self.0.written.load(Ordering::Acquire).wrapping_sub(out.len());
        for (i, x) in out.iter_mut().enumerate() {
            let v = f32::from_bits(self.0.samples[start.wrapping_add(i) % RING].load(Ordering::Relaxed));
            *x = if v.is_finite() { v } else { 0.0 };
        }
    }
}

/// Frequency of one level.
pub fn point_hz(point: f32) -> f32 {
    LOWEST_HZ * (HIGHEST_HZ / LOWEST_HZ).powf(point / (POINTS - 1) as f32)
}

/// Turns a [`Scope`] into levels that rise fast and fall slowly enough to follow.
pub struct Spectrum {
    bin_hz: f32,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    frame: Vec<f32>,
    bins: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    db: Vec<f32>,
    levels: [f32; POINTS],
}

impl Spectrum {
    pub fn new(sample_rate: f32) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT);
        Self {
            bin_hz: sample_rate / FFT as f32,
            window: (0..FFT).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FFT as f32).cos()).collect(),
            frame: fft.make_input_vec(),
            bins: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            db: vec![FLOOR_DB; FFT / 2 + 1],
            levels: [FLOOR_DB; POINTS],
            fft,
        }
    }

    /// Level at each point in dB, where a full-scale sine reads 0.
    pub fn levels(&self) -> &[f32; POINTS] {
        &self.levels
    }

    /// Call once per picture. `dt` is the time since the last call, in seconds.
    pub fn update(&mut self, scope: &Scope, dt: f32) {
        scope.latest(&mut self.frame);
        self.frame.iter_mut().zip(&self.window).for_each(|(x, w)| *x *= w);
        if self.fft.process_with_scratch(&mut self.frame, &mut self.bins, &mut self.scratch).is_err() {
            return;
        }
        for (db, bin) in self.db.iter_mut().zip(&self.bins) {
            *db = (20.0 * (bin.norm() * 4.0 / FFT as f32).max(1e-9).log10()).max(FLOOR_DB);
        }
        let last = self.db.len() - 1;
        for (i, level) in self.levels.iter_mut().enumerate() {
            let bin = |point: f32| (point_hz(point) / self.bin_hz).min(last as f32);
            let middle = bin(i as f32);
            let low = middle as usize;
            // Down low, many points share a bin. Easing from one to the next draws a rounder line.
            let part = middle.fract();
            let part = part * part * (3.0 - 2.0 * part);
            let between = self.db[low] + (self.db[(low + 1).min(last)] - self.db[low]) * part;
            // Up high, one point covers many bins. The loudest one counts.
            let covered = bin(i as f32 - 0.5).ceil() as usize..=bin(i as f32 + 0.5) as usize;
            let now = self.db.get(covered).unwrap_or(&[]).iter().fold(between, |a, b| a.max(*b));
            let time = if now > *level { RISE_S } else { FALL_S };
            *level += (now - *level) * (1.0 - (-dt / time).exp());
        }
    }
}
