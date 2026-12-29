//! Room and hall reverb: an eight-line feedback delay network.

use crate::biquad::{Biquad, Coefs};
use crate::util::{DelayLine, Smoother, flush};
use std::f32::consts::{FRAC_1_SQRT_2, PI, TAU};

const LINES: usize = 8;
/// Mutually prime lengths at 48 kHz (30 to 58 ms), so echoes never stack up.
const LENGTHS: [usize; LINES] = [1433, 1601, 1867, 2053, 2251, 2399, 2617, 2797];
const DIFFUSERS: [(usize, f32); 4] = [(229, 0.7), (173, 0.7), (613, 0.6), (449, 0.6)];
/// Peak drift of the modulated lines, in samples at 48 kHz.
const DRIFT: f32 = 6.0;
pub const MAX_PRE_DELAY_MS: f32 = 120.0;

#[derive(Clone, Debug)]
struct AllPass {
    line: DelayLine,
    len: usize,
    g: f32,
}

impl AllPass {
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let delayed = self.line.read(self.len - 1);
        let v = x - self.g * delayed;
        self.line.push(v);
        delayed + self.g * v
    }
}

#[derive(Clone, Debug)]
pub struct Reverb {
    sr: f32,
    low_cut: Biquad,
    pre: DelayLine,
    pre_len: Smoother,
    diffusers: [AllPass; 4],
    lines: [DelayLine; LINES],
    lens: [f32; LINES],
    gains: [f32; LINES],
    damp_state: [f32; LINES],
    damp: f32,
    level: Smoother,
    lfo: f32,
    lfo_step: f32,
    drift: f32,
}

impl Reverb {
    pub fn new(sr: f32) -> Self {
        let scale = sr / 48_000.0;
        let len = |n: usize| ((n as f32 * scale) as usize).max(2);
        let mut reverb = Self {
            sr,
            low_cut: Biquad::new(Coefs::high_pass(sr, 200.0, FRAC_1_SQRT_2)),
            pre: DelayLine::new((MAX_PRE_DELAY_MS * 0.001 * sr) as usize + 2),
            pre_len: Smoother::new(0.02 * sr, 100.0, sr),
            diffusers: DIFFUSERS.map(|(n, g)| AllPass { line: DelayLine::new(len(n)), len: len(n), g }),
            lines: LENGTHS.map(|n| DelayLine::new(len(n) + (DRIFT * scale) as usize + 4)),
            lens: LENGTHS.map(|n| len(n) as f32),
            gains: [0.0; LINES],
            damp_state: [0.0; LINES],
            damp: 0.0,
            level: Smoother::new(0.0, 50.0, sr),
            lfo: 0.0,
            lfo_step: 0.6 / sr,
            drift: DRIFT * scale,
        };
        reverb.set(1.5, 20.0, 6000.0);
        reverb
    }

    /// `time_s` is how long the tail takes to fall by 60 dB.
    pub fn set(&mut self, time_s: f32, pre_delay_ms: f32, tone_hz: f32) {
        let time_s = time_s.clamp(0.2, 10.0);
        for (g, len) in self.gains.iter_mut().zip(self.lens) {
            *g = 10f32.powf(-3.0 * len / (time_s * self.sr));
        }
        self.pre_len.set(pre_delay_ms.clamp(0.0, MAX_PRE_DELAY_MS) * 0.001 * self.sr);
        self.damp = (-2.0 * PI * tone_hz.clamp(500.0, self.sr * 0.45) / self.sr).exp();
        // Longer tails store more energy. This keeps loudness steady as time changes.
        let mid = self.gains[LINES / 2];
        self.level.set((1.0 - mid * mid).sqrt());
    }

    /// Returns the wet signal only.
    #[inline]
    pub fn process(&mut self, x: f32) -> (f32, f32) {
        self.pre.push(self.low_cut.process(x));
        let mut s = self.pre.read_frac(self.pre_len.step());
        for d in &mut self.diffusers {
            s = d.process(s);
        }

        self.lfo = (self.lfo + self.lfo_step).fract();
        let mut out = [0.0; LINES];
        for i in 0..LINES {
            let base = self.lens[i] - 1.0;
            // Slow drift on every other line hides the metallic ring of fixed delays.
            let tap = if i % 2 == 0 {
                let wave = (TAU * (self.lfo + i as f32 / LINES as f32)).sin();
                self.lines[i].read_frac(base + self.drift * wave)
            } else {
                self.lines[i].read(base as usize)
            };
            let damped = flush(tap + (self.damp_state[i] - tap) * self.damp);
            self.damp_state[i] = damped;
            out[i] = damped * self.gains[i];
        }

        let sum = out.iter().sum::<f32>() * (2.0 / LINES as f32);
        for i in 0..LINES {
            self.lines[i].push(s + out[i] - sum);
        }

        let level = self.level.step();
        let l = out[0] - out[2] + out[4] - out[6];
        let r = out[1] - out[3] + out[5] - out[7];
        (l * level, r * level)
    }

    pub fn clear(&mut self) {
        self.pre.clear();
        self.diffusers.iter_mut().for_each(|d| d.line.clear());
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.damp_state = [0.0; LINES];
        self.low_cut.reset();
    }
}
