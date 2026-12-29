//! Karaoke echo: repeats that get softer and darker each time.

use crate::biquad::{Biquad, Coefs};
use crate::util::{DelayLine, Smoother};
use std::f32::consts::FRAC_1_SQRT_2;

pub const MAX_ECHO_MS: f32 = 800.0;

#[derive(Clone, Debug)]
pub struct Echo {
    line: DelayLine,
    time: Smoother,
    feedback: Smoother,
    low_cut: Biquad,
    high_cut: Biquad,
    spread: usize,
    sr: f32,
}

impl Echo {
    pub fn new(sr: f32) -> Self {
        let spread = (0.012 * sr) as usize;
        Self {
            line: DelayLine::new((MAX_ECHO_MS * 0.001 * sr) as usize + spread + 2),
            time: Smoother::new(0.2 * sr, 120.0, sr),
            feedback: Smoother::new(0.0, 30.0, sr),
            low_cut: Biquad::new(Coefs::high_pass(sr, 160.0, FRAC_1_SQRT_2)),
            high_cut: Biquad::new(Coefs::low_pass(sr, 5000.0, FRAC_1_SQRT_2)),
            spread,
            sr,
        }
    }

    pub fn set(&mut self, time_ms: f32, feedback: f32, tone_hz: f32) {
        self.time.set(time_ms.clamp(20.0, MAX_ECHO_MS) * 0.001 * self.sr);
        self.feedback.set(feedback.clamp(0.0, 0.9));
        self.high_cut.coefs = Coefs::low_pass(self.sr, tone_hz, FRAC_1_SQRT_2);
    }

    /// Returns the wet signal only.
    #[inline]
    pub fn process(&mut self, x: f32) -> (f32, f32) {
        // The line is read before this sample is pushed, so delay d sits at d - 1.
        let d = self.time.step() - 1.0;
        let l = self.line.read_frac(d);
        // A slightly later right side widens the repeats around a centred voice.
        let r = self.line.read_frac(d + self.spread as f32);
        let fed = x + l * self.feedback.step();
        let fed = self.high_cut.process(self.low_cut.process(fed));
        self.line.push(fed);
        (l, r)
    }

    pub fn clear(&mut self) {
        self.line.clear();
        self.low_cut.reset();
        self.high_cut.reset();
    }
}
