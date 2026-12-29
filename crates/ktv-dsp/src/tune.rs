//! Auto-tune: moves a sung note onto the nearest note of a key.
//!
//! The detector finds the length of one vocal cycle. The shifter then plays the
//! voice back slightly faster or slower, and makes up the difference by
//! repeating or skipping exactly one cycle, which is inaudible.

use crate::biquad::{Biquad, Coefs};
use crate::util::{DelayLine, Smoother, one_pole};

const LOWEST_HZ: f32 = 70.0;
const HIGHEST_HZ: f32 = 1000.0;
/// The coarse search runs near this rate, which is plenty to find a fundamental.
const COARSE_RATE: f32 = 12_000.0;
/// How unlike the next cycle a signal may be and still count as a sung note, 0 to 1.
const CLEAR: f32 = 0.15;
/// The same, for carrying on a note that is already being followed.
const CLEAR_ENOUGH: f32 = 0.3;
/// Two cycle lengths whose scores differ by less than this count as equally good.
const AS_GOOD: f32 = 0.025;
const QUIET_RMS: f32 = 0.001;
/// Jumps larger than this, in semitones, need a second opinion.
const SUSPICIOUS_JUMP: f32 = 7.0;
/// A new target must be this much closer, in semitones, before the tuner switches to it.
const STICKINESS: f32 = 0.2;
const MAX_CORRECTION: f32 = 2.0;

const MAJOR: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];
const MINOR: [u8; 7] = [0, 2, 3, 5, 7, 8, 10];

/// Pitches as MIDI note numbers, where 60 is middle C and 1.0 is a semitone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Note {
    pub sung: f32,
    pub target: f32,
}

/// Follows the pitch of one voice.
struct Detector {
    sr: f32,
    low_pass: [Biquad; 2],
    factor: usize,
    countdown: usize,
    /// Filtered input at the full rate, newest last.
    full: Vec<f32>,
    full_pos: usize,
    coarse: Vec<f32>,
    coarse_pos: usize,
    window: usize,
    min_lag: usize,
    max_lag: usize,
    hop: usize,
    until_next: usize,
    difference: Vec<f32>,
    doubtful: Option<f32>,
    period: Option<f32>,
}

impl Detector {
    fn new(sr: f32) -> Self {
        let factor = (sr / COARSE_RATE).round().max(1.0) as usize;
        let rate = sr / factor as f32;
        let max_lag = (rate / LOWEST_HZ).ceil() as usize;
        let window = (rate / 60.0) as usize;
        let hop = (rate * 0.003) as usize;
        // Each ring is written twice, half a length apart, so the newest stretch is always contiguous.
        let full = (sr / LOWEST_HZ * 2.5) as usize + factor * 4;
        Self {
            sr,
            low_pass: [0.541, 1.307].map(|q| Biquad::new(Coefs::low_pass(sr, 1500.0, q))),
            factor,
            countdown: factor,
            full: vec![0.0; full * 2],
            full_pos: 0,
            coarse: vec![0.0; (window + max_lag + 2) * 2],
            coarse_pos: 0,
            window,
            min_lag: (rate / HIGHEST_HZ) as usize,
            max_lag,
            hop,
            until_next: hop,
            difference: vec![0.0; max_lag + 2],
            doubtful: None,
            period: None,
        }
    }

    fn push(ring: &mut [f32], pos: &mut usize, x: f32) {
        let half = ring.len() / 2;
        ring[*pos] = x;
        ring[*pos + half] = x;
        *pos = (*pos + 1) % half;
    }

    /// Returns true when there is a new reading in `period`.
    #[inline]
    fn process(&mut self, x: f32) -> bool {
        let x = self.low_pass.iter_mut().fold(x, |x, f| f.process(x));
        Self::push(&mut self.full, &mut self.full_pos, x);
        self.countdown -= 1;
        if self.countdown > 0 {
            return false;
        }
        self.countdown = self.factor;
        Self::push(&mut self.coarse, &mut self.coarse_pos, x);
        self.until_next -= 1;
        if self.until_next > 0 {
            return false;
        }
        self.until_next = self.hop;
        let found = self.measure();
        let jump = |a: f32, b: f32| (12.0 * (a / b).log2()).abs();
        self.period = match (found, self.period) {
            // Most big jumps are a momentary octave mistake. Believe one only if it repeats.
            (Some(new), Some(old)) if jump(new, old) > SUSPICIOUS_JUMP => {
                let repeated = self.doubtful.is_some_and(|d| jump(new, d) < 1.0);
                self.doubtful = Some(new);
                Some(if repeated { new } else { old })
            }
            (found, _) => {
                self.doubtful = None;
                found
            }
        };
        true
    }

    /// Length of one cycle in samples, or `None` if this is not a sung note.
    fn measure(&mut self) -> Option<f32> {
        let len = self.window + self.max_lag + 2;
        let x = &self.coarse[self.coarse_pos..self.coarse_pos + len];
        let level = (x.iter().map(|v| v * v).sum::<f32>() / len as f32).sqrt();
        if level < QUIET_RMS {
            return None;
        }

        // YIN: how different is the signal from itself one lag later, compared with shorter lags?
        let mut total = 0.0;
        for lag in 1..=self.max_lag + 1 {
            let (a, b) = (&x[..self.window], &x[lag..lag + self.window]);
            let d: f32 = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum();
            total += d;
            self.difference[lag] = if total > 0.0 { d * lag as f32 / total } else { 1.0 };
        }
        let d = &self.difference;
        // Depth of each dip, read between samples so that short cycles are judged fairly.
        let dips = || {
            (self.min_lag.max(2)..=self.max_lag).filter(|&lag| d[lag] <= d[lag - 1] && d[lag] < d[lag + 1]).map(|lag| {
                let (a, b, c) = (d[lag - 1], d[lag], d[lag + 1]);
                (lag, (b - (a - c).powi(2) / (8.0 * (a - 2.0 * b + c))).max(0.0))
            })
        };
        let deepest = dips().map(|(_, depth)| depth).fold(1.0, f32::min);
        // Twice the cycle repeats just as well as one, so take the shortest that is about as
        // good as the best. Half a cycle can look passable too, but never as good.
        let coarse = if deepest < CLEAR {
            dips().find(|(_, depth)| *depth <= deepest + AS_GOOD)
        } else {
            let old = self.period? / self.factor as f32;
            dips().find(|(lag, depth)| *depth < CLEAR_ENOUGH && (*lag as f32 / old - 1.0).abs() < 0.08)
        }?
        .0;
        Some(self.refine(coarse * self.factor))
    }

    /// Sharpens a rough lag to a fraction of a sample, using only the most recent cycles.
    fn refine(&self, rough: usize) -> f32 {
        let half = self.full.len() / 2;
        let x = &self.full[self.full_pos..self.full_pos + half];
        let reach = self.factor + 1;
        let window = (rough * 5 / 4).min(half - rough - reach - 1);
        let newest = &x[half - window..];
        let differ = |lag: usize| -> f32 {
            let older = &x[half - window - lag..half - lag];
            newest.iter().zip(older).map(|(a, b)| (a - b) * (a - b)).sum()
        };
        let best = (rough - reach..=rough + reach).map(|lag| (lag, differ(lag)));
        let (lag, b) = best.min_by(|p, q| p.1.total_cmp(&q.1)).unwrap_or((rough, 0.0));
        let (a, c) = (differ(lag - 1), differ(lag + 1));
        let curve = a - 2.0 * b + c;
        let offset = if curve > 0.0 { (0.5 * (a - c) / curve).clamp(-0.5, 0.5) } else { 0.0 };
        lag as f32 + offset
    }

    fn note(&self) -> Option<f32> {
        self.period.map(|p| 69.0 + 12.0 * (self.sr / p / 440.0).log2())
    }
}

/// Plays the input back at another speed without falling behind or running ahead.
struct Shifter {
    line: DelayLine,
    nearest: f32,
    delay: f32,
    old: f32,
    fade: f32,
    fade_step: f32,
}

impl Shifter {
    fn new(sr: f32) -> Self {
        let nearest = 0.002 * sr;
        Self {
            line: DelayLine::new((nearest + 2.5 * sr / LOWEST_HZ) as usize),
            nearest,
            delay: nearest,
            old: nearest,
            fade: 1.0,
            fade_step: 0.0,
        }
    }

    /// Smooth curve through four neighbouring samples.
    #[inline]
    fn read(&self, delay: f32) -> f32 {
        let whole = delay as usize;
        let t = delay - whole as f32;
        let [a, b, c, d] = [whole - 1, whole, whole + 1, whole + 2].map(|i| self.line.read(i));
        let slope = 0.5 * (c - a);
        let curve = a - 2.5 * b + 2.0 * c - 0.5 * d;
        let twist = 0.5 * (d - a) + 1.5 * (b - c);
        b + t * (slope + t * (curve + t * twist))
    }

    #[inline]
    fn process(&mut self, x: f32, speed: f32, period: f32) -> f32 {
        self.line.push(x);
        self.delay += 1.0 - speed;
        self.old += 1.0 - speed;
        if self.fade >= 1.0 {
            let jump = if self.delay < self.nearest {
                period
            } else if self.delay > self.nearest + period + 32.0 {
                -period
            } else {
                0.0
            };
            if jump != 0.0 {
                self.old = self.delay;
                self.delay += jump;
                self.fade = 0.0;
                self.fade_step = 1.0 / (period * 0.5).clamp(32.0, self.nearest * 2.0);
            }
        }
        let new = self.read(self.delay);
        if self.fade >= 1.0 {
            return new;
        }
        self.fade += self.fade_step;
        let old = self.read(self.old);
        old + (new - old) * self.fade.min(1.0)
    }

    fn rest(&mut self) {
        self.delay = self.nearest;
        self.fade = 1.0;
    }
}

/// Auto-tune for one mic.
pub struct Tuner {
    sr: f32,
    detector: Detector,
    shifter: Shifter,
    on: Smoother,
    enabled: bool,
    key: Option<u8>,
    minor: bool,
    depth: f32,
    glide: f32,
    target: Option<f32>,
    wanted: f32,
    correction: f32,
    period: f32,
}

impl Tuner {
    pub fn new(sr: f32) -> Self {
        Self {
            sr,
            detector: Detector::new(sr),
            shifter: Shifter::new(sr),
            on: Smoother::new(0.0, 10.0, sr),
            enabled: false,
            key: None,
            minor: false,
            depth: 0.0,
            glide: 1.0,
            target: None,
            wanted: 0.0,
            correction: 0.0,
            period: sr / 200.0,
        }
    }

    /// `strength` runs from 0 (off) through gentle nudging to 1 (robotic).
    /// `key` is 0 for C up to 11 for B, or `None` to allow every note.
    pub fn set(&mut self, strength: f32, key: Option<u8>, minor: bool) {
        let strength = strength.clamp(0.0, 1.0);
        self.enabled = strength > 0.005;
        self.on.set(if self.enabled { 1.0 } else { 0.0 });
        self.depth = (strength * 2.0).min(1.0);
        self.glide = one_pole(0.5 + 220.0 * (1.0 - strength).powi(2), self.sr);
        if (key, minor) != (self.key, self.minor) {
            (self.key, self.minor) = (key, minor);
            self.target = None;
        }
    }

    /// The note being sung right now, if there is one.
    pub fn note(&self) -> Option<Note> {
        let sung = self.detector.note().filter(|_| self.enabled)?;
        Some(Note { sung, target: self.target? })
    }

    fn allows(&self, note: i32) -> bool {
        let Some(key) = self.key else { return true };
        let step = (note - key as i32).rem_euclid(12) as u8;
        if self.minor { MINOR.contains(&step) } else { MAJOR.contains(&step) }
    }

    fn nearest_allowed(&self, note: f32) -> f32 {
        let base = note.round() as i32;
        let near = (base - 2..=base + 2).filter(|n| self.allows(*n)).map(|n| n as f32);
        near.min_by(|a, b| (a - note).abs().total_cmp(&(b - note).abs())).unwrap_or(note)
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let on = self.on.step();
        if !self.enabled && on == 0.0 {
            // Fully off: no delay and no processing cost.
            self.shifter.line.push(x);
            self.shifter.rest();
            self.correction = 0.0;
            return x;
        }
        if self.detector.process(x) {
            self.aim();
        }
        self.correction += (self.wanted - self.correction) * self.glide;
        let speed = (self.correction / 12.0).exp2();
        let tuned = self.shifter.process(x, speed, self.period);
        x + (tuned - x) * on
    }

    fn aim(&mut self) {
        let (Some(note), Some(period)) = (self.detector.note(), self.detector.period) else {
            self.target = None;
            self.wanted = 0.0;
            return;
        };
        self.period = period;
        let best = self.nearest_allowed(note);
        let target = match self.target {
            Some(held) if (note - held).abs() - (note - best).abs() < STICKINESS => held,
            _ => best,
        };
        self.target = Some(target);
        self.wanted = ((target - note) * self.depth).clamp(-MAX_CORRECTION, MAX_CORRECTION);
    }
}
