//! Single-sideband frequency shifter.
//!
//! Moving everything up by a few hertz means sound that goes round the
//! speaker-to-mic loop never lines up with itself, so howl builds up later.

use crate::util::{Smoother, flush};
use std::f64::consts::TAU;

/// All-pass chain in z^-2. Two of these with different coefficients stay
/// 90 degrees apart across the voice range (design by Olli Niemitalo).
#[derive(Clone, Copy, Debug)]
struct Chain {
    a2: [f32; 4],
    x: [[f32; 2]; 4],
    y: [[f32; 2]; 4],
}

impl Chain {
    fn new(a: [f32; 4]) -> Self {
        Self { a2: a.map(|v| v * v), x: [[0.0; 2]; 4], y: [[0.0; 2]; 4] }
    }

    #[inline]
    fn process(&mut self, mut s: f32) -> f32 {
        for i in 0..4 {
            let out = flush(self.a2[i] * (s + self.y[i][1]) - self.x[i][1]);
            self.x[i] = [s, self.x[i][0]];
            self.y[i] = [out, self.y[i][0]];
            s = out;
        }
        s
    }
}

#[derive(Clone, Debug)]
pub struct FrequencyShifter {
    a: Chain,
    b: Chain,
    a_delay: f32,
    phase: f64,
    step: f64,
    mix: Smoother,
    sr: f32,
}

impl FrequencyShifter {
    pub fn new(sr: f32) -> Self {
        Self {
            a: Chain::new([0.692_387_8, 0.936_065_4, 0.988_229_5, 0.998_748_8]),
            b: Chain::new([0.402_192_12, 0.856_171_1, 0.972_290_96, 0.995_288_5]),
            a_delay: 0.0,
            phase: 0.0,
            step: 0.0,
            mix: Smoother::new(0.0, 20.0, sr),
            sr,
        }
    }

    /// 0 turns the shifter off and passes the signal through untouched.
    pub fn set(&mut self, hz: f32) {
        if hz > 0.0 {
            self.step = hz as f64 / self.sr as f64;
            self.mix.set(1.0);
        } else {
            self.mix.set(0.0);
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let re = std::mem::replace(&mut self.a_delay, self.a.process(x));
        let im = self.b.process(x);
        self.phase = (self.phase + self.step).fract();
        let (sin, cos) = ((self.phase * TAU) as f32).sin_cos();
        let shifted = re * cos + im * sin;
        x + (shifted - x) * self.mix.step()
    }
}
