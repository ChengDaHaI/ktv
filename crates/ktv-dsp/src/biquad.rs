//! Second-order filters (RBJ audio EQ cookbook), transposed direct form II.

use crate::util::flush;
use std::f32::consts::{FRAC_1_SQRT_2, PI};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coefs {
    pub const IDENTITY: Self = Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    fn normalised(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    /// Returns (cos w, alpha).
    fn prewarp(sr: f32, freq: f32, q: f32) -> (f32, f32) {
        let w = 2.0 * PI * freq.clamp(5.0, sr * 0.49) / sr;
        (w.cos(), w.sin() / (2.0 * q))
    }

    pub fn high_pass(sr: f32, freq: f32, q: f32) -> Self {
        let (c, al) = Self::prewarp(sr, freq, q);
        let k = (1.0 + c) * 0.5;
        Self::normalised(k, -2.0 * k, k, 1.0 + al, -2.0 * c, 1.0 - al)
    }

    pub fn low_pass(sr: f32, freq: f32, q: f32) -> Self {
        let (c, al) = Self::prewarp(sr, freq, q);
        let k = (1.0 - c) * 0.5;
        Self::normalised(k, 2.0 * k, k, 1.0 + al, -2.0 * c, 1.0 - al)
    }

    pub fn peak(sr: f32, freq: f32, q: f32, db: f32) -> Self {
        let (c, al) = Self::prewarp(sr, freq, q);
        let a = 10f32.powf(db / 40.0);
        Self::normalised(1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a)
    }

    pub fn low_shelf(sr: f32, freq: f32, db: f32) -> Self {
        let (c, al) = Self::prewarp(sr, freq, FRAC_1_SQRT_2);
        let a = 10f32.powf(db / 40.0);
        let s = 2.0 * a.sqrt() * al;
        let (p, m) = (a + 1.0, a - 1.0);
        Self::normalised(
            a * (p - m * c + s),
            2.0 * a * (m - p * c),
            a * (p - m * c - s),
            p + m * c + s,
            -2.0 * (m + p * c),
            p + m * c - s,
        )
    }

    pub fn high_shelf(sr: f32, freq: f32, db: f32) -> Self {
        let (c, al) = Self::prewarp(sr, freq, FRAC_1_SQRT_2);
        let a = 10f32.powf(db / 40.0);
        let s = 2.0 * a.sqrt() * al;
        let (p, m) = (a + 1.0, a - 1.0);
        Self::normalised(
            a * (p + m * c + s),
            -2.0 * a * (m + p * c),
            a * (p + m * c - s),
            p - m * c + s,
            2.0 * (m - p * c),
            p - m * c - s,
        )
    }

    /// Gain at `freq` in dB.
    pub fn response_db(&self, sr: f32, freq: f32) -> f32 {
        let w = 2.0 * std::f64::consts::PI * freq as f64 / sr as f64;
        let mag2 = |c0: f32, c1: f32, c2: f32| {
            let (c0, c1, c2) = (c0 as f64, c1 as f64, c2 as f64);
            let re = c0 + c1 * w.cos() + c2 * (2.0 * w).cos();
            let im = c1 * w.sin() + c2 * (2.0 * w).sin();
            re * re + im * im
        };
        let ratio = mag2(self.b0, self.b1, self.b2) / mag2(1.0, self.a1, self.a2);
        (10.0 * ratio.max(1e-14).log10()) as f32
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    pub coefs: Coefs,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub fn new(coefs: Coefs) -> Self {
        Self { coefs, z1: 0.0, z2: 0.0 }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let c = &self.coefs;
        let y = c.b0 * x + self.z1;
        self.z1 = flush(c.b1 * x - c.a1 * y + self.z2);
        self.z2 = flush(c.b2 * x - c.a2 * y);
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}
