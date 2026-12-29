//! What frequencies the voice holds right now, for drawing.

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// How closely a [`Spectrum`] looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detail {
    /// Samples per analysis. More of them tell closer pitches apart but follow more slowly.
    fft: usize,
    /// Levels, spread evenly in octaves.
    points: usize,
}

impl Detail {
    /// For a small graph.
    pub const NORMAL: Self = Self { fft: 4096, points: 256 };
    /// For a big one. Twice as long again would show less, because vibrato blurs over that time.
    pub const FINE: Self = Self { fft: 8192, points: 1024 };
}

/// Much longer than one analysis, so the writer cannot catch up with a reader.
const RING: usize = Detail::FINE.fft * 4;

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

/// The frequency at a distance along the spectrum, from 0 to 1.
pub fn hz_at(across: f32) -> f32 {
    LOWEST_HZ * (HIGHEST_HZ / LOWEST_HZ).powf(across)
}

/// Where one level comes from.
struct Point {
    /// The bin just below, and how far to go towards the next.
    low: usize,
    part: f32,
    /// Bins closer to this level than to any other. Often none down low.
    covered: std::ops::Range<usize>,
}

/// Turns a [`Scope`] into levels that rise fast and fall slowly enough to follow.
pub struct Spectrum {
    sample_rate: f32,
    detail: Detail,
    points: Vec<Point>,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    frame: Vec<f32>,
    bins: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    db: Vec<f32>,
    levels: Vec<f32>,
}

impl Spectrum {
    pub fn new(sample_rate: f32, detail: Detail) -> Self {
        let size = detail.fft;
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(size);
        let last = size / 2;
        let bin = |point: f32| {
            let hz = hz_at(point / (detail.points - 1) as f32);
            (hz * size as f32 / sample_rate).min(last as f32)
        };
        let point = |i: usize| {
            let middle = bin(i as f32);
            // Easing from one bin to the next draws a rounder line than going straight.
            let part = middle.fract();
            Point {
                low: middle as usize,
                part: part * part * (3.0 - 2.0 * part),
                covered: bin(i as f32 - 0.5).ceil() as usize..bin(i as f32 + 0.5).ceil() as usize,
            }
        };
        Self {
            sample_rate,
            detail,
            points: (0..detail.points).map(point).collect(),
            window: (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect(),
            frame: fft.make_input_vec(),
            bins: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            db: vec![FLOOR_DB; last + 1],
            levels: vec![FLOOR_DB; detail.points],
            fft,
        }
    }

    /// Starts over if `detail` is new.
    pub fn set_detail(&mut self, detail: Detail) {
        if detail != self.detail {
            *self = Self::new(self.sample_rate, detail);
        }
    }

    /// Levels in dB from [`LOWEST_HZ`] to [`HIGHEST_HZ`], where a full-scale sine reads 0.
    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    /// Call once per picture. `dt` is the time since the last call, in seconds.
    pub fn update(&mut self, scope: &Scope, dt: f32) {
        scope.latest(&mut self.frame);
        self.frame.iter_mut().zip(&self.window).for_each(|(x, w)| *x *= w);
        if self.fft.process_with_scratch(&mut self.frame, &mut self.bins, &mut self.scratch).is_err() {
            return;
        }
        let scale = 4.0 / self.detail.fft as f32;
        for (db, bin) in self.db.iter_mut().zip(&self.bins) {
            *db = (20.0 * (bin.norm() * scale).max(1e-9).log10()).max(FLOOR_DB);
        }
        let last = self.db.len() - 1;
        let (rise, fall) = (1.0 - (-dt / RISE_S).exp(), 1.0 - (-dt / FALL_S).exp());
        for (level, point) in self.levels.iter_mut().zip(&self.points) {
            let (low, high) = (self.db[point.low], self.db[(point.low + 1).min(last)]);
            // Up high, one level covers many bins. The loudest one counts.
            let covered = self.db.get(point.covered.clone()).unwrap_or(&[]);
            let now = covered.iter().fold(low + (high - low) * point.part, |a, b| a.max(*b));
            *level += (now - *level) * if now > *level { rise } else { fall };
        }
    }
}
