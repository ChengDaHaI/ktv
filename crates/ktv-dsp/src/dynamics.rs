//! Gate, compressor and output limiter.

use crate::util::{db_to_gain, gain_to_db, one_pole};

/// Mutes the mic between phrases so room noise and music spill stay out of the echo.
#[derive(Clone, Debug)]
pub struct Gate {
    threshold: f32,
    enabled: bool,
    env: f32,
    gain: f32,
    hold: u32,
    hold_len: u32,
    env_release: f32,
    open: f32,
    close: f32,
}

impl Gate {
    /// Gain while closed. Not fully silent, so breaths fade instead of being cut off.
    const FLOOR: f32 = 0.01;

    pub fn new(sr: f32) -> Self {
        Self {
            threshold: 0.0,
            enabled: false,
            env: 0.0,
            gain: 1.0,
            hold: 0,
            hold_len: (0.15 * sr) as u32,
            env_release: one_pole(20.0, sr),
            open: one_pole(1.0, sr),
            close: one_pole(80.0, sr),
        }
    }

    pub fn set(&mut self, enabled: bool, threshold_db: f32) {
        self.enabled = enabled;
        self.threshold = db_to_gain(threshold_db);
    }

    pub fn is_open(&self) -> bool {
        self.gain > 0.5
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let level = x.abs();
        if level > self.env {
            self.env = level;
        } else {
            self.env += (level - self.env) * self.env_release;
        }
        // Closing 6 dB lower than opening stops the gate chattering on a held note.
        let needed = if self.hold > 0 { self.threshold * 0.5 } else { self.threshold };
        if self.env >= needed {
            self.hold = self.hold_len;
        } else {
            self.hold = self.hold.saturating_sub(1);
        }
        let want_open = !self.enabled || self.hold > 0;
        let (target, coef) = if want_open { (1.0, self.open) } else { (Self::FLOOR, self.close) };
        self.gain += (target - self.gain) * coef;
        x * self.gain
    }
}

/// One-knob compressor: evens out quiet and loud singing.
#[derive(Clone, Debug)]
pub struct Compressor {
    threshold_db: f32,
    slope: f32,
    makeup_db: f32,
    reduction_db: f32,
    env: f32,
    env_release: f32,
    attack: f32,
    release: f32,
}

impl Compressor {
    const KNEE_DB: f32 = 8.0;

    pub fn new(sr: f32) -> Self {
        Self {
            threshold_db: 0.0,
            slope: 0.0,
            makeup_db: 0.0,
            reduction_db: 0.0,
            env: 0.0,
            env_release: one_pole(15.0, sr),
            attack: one_pole(4.0, sr),
            release: one_pole(120.0, sr),
        }
    }

    /// `amount` runs from 0 (off) to 1 (heavy).
    pub fn set(&mut self, amount: f32) {
        let amount = amount.clamp(0.0, 1.0);
        self.threshold_db = -10.0 - 20.0 * amount;
        let ratio = 1.0 + 4.0 * amount;
        self.slope = 1.0 - 1.0 / ratio;
        // Brings a normal singing level (peaks near -14 dBFS) back to where it was.
        self.makeup_db = Self::curve(-14.0, self.threshold_db, self.slope);
    }

    pub fn reduction_db(&self) -> f32 {
        self.reduction_db
    }

    fn curve(level_db: f32, threshold_db: f32, slope: f32) -> f32 {
        let over = level_db - threshold_db;
        let half = Self::KNEE_DB * 0.5;
        if over <= -half {
            0.0
        } else if over >= half {
            slope * over
        } else {
            slope * (over + half).powi(2) / (2.0 * Self::KNEE_DB)
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if self.slope == 0.0 && self.reduction_db < 1e-3 {
            return x;
        }
        let level = x.abs();
        if level > self.env {
            self.env = level;
        } else {
            self.env += (level - self.env) * self.env_release;
        }
        let want = Self::curve(gain_to_db(self.env), self.threshold_db, self.slope);
        let coef = if want > self.reduction_db { self.attack } else { self.release };
        self.reduction_db += (want - self.reduction_db) * coef;
        x * db_to_gain(self.makeup_db - self.reduction_db)
    }
}

/// Stereo-linked peak limiter. Instant attack, so it adds no delay and the
/// output never passes the ceiling.
#[derive(Clone, Debug)]
pub struct Limiter {
    ceiling: f32,
    gain: f32,
    release: f32,
}

impl Limiter {
    pub fn new(ceiling_db: f32, sr: f32) -> Self {
        Self { ceiling: db_to_gain(ceiling_db), gain: 1.0, release: one_pole(80.0, sr) }
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }

    #[inline]
    pub fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        self.gain += (1.0 - self.gain) * self.release;
        let peak = l.abs().max(r.abs());
        if peak * self.gain > self.ceiling {
            self.gain = self.ceiling / peak;
        }
        (l * self.gain, r * self.gain)
    }
}
