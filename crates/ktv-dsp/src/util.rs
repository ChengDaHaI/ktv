//! Small helpers shared by the effects.

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db * 0.05)
}

pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1e-7).log10()
}

/// Coefficient of a one-pole smoother that covers 63% of a step in `ms`.
pub fn one_pole(ms: f32, sample_rate: f32) -> f32 {
    1.0 - (-1000.0 / (ms.max(0.001) * sample_rate)).exp()
}

/// Replaces values far below audibility with zero. Decaying tails otherwise
/// turn into denormals, which are very slow to compute with.
#[inline]
pub fn flush(x: f32) -> f32 {
    if x.abs() < 1e-18 { 0.0 } else { x }
}

/// Glides to a target so that moving a control never clicks.
#[derive(Clone, Copy, Debug)]
pub struct Smoother {
    current: f32,
    target: f32,
    coef: f32,
}

impl Smoother {
    pub fn new(value: f32, ms: f32, sample_rate: f32) -> Self {
        Self { current: value, target: value, coef: one_pole(ms, sample_rate) }
    }

    pub fn set(&mut self, target: f32) {
        self.target = target;
    }

    #[inline]
    pub fn step(&mut self) -> f32 {
        let diff = self.target - self.current;
        if diff.abs() < 1e-6 {
            self.current = self.target;
        } else {
            self.current += diff * self.coef;
        }
        self.current
    }
}

/// Power-of-two ring buffer read at a distance behind the write position.
#[derive(Clone, Debug)]
pub struct DelayLine {
    buf: Vec<f32>,
    mask: usize,
    pos: usize,
}

impl DelayLine {
    pub fn new(max_delay: usize) -> Self {
        let len = (max_delay + 4).next_power_of_two();
        Self { buf: vec![0.0; len], mask: len - 1, pos: 0 }
    }

    #[inline]
    pub fn push(&mut self, x: f32) {
        self.pos = (self.pos + 1) & self.mask;
        self.buf[self.pos] = flush(x);
    }

    /// `delay` 0 is the sample pushed last.
    #[inline]
    pub fn read(&self, delay: usize) -> f32 {
        self.buf[self.pos.wrapping_sub(delay) & self.mask]
    }

    #[inline]
    pub fn read_frac(&self, delay: f32) -> f32 {
        let whole = delay as usize;
        let frac = delay - whole as f32;
        let a = self.read(whole);
        a + (self.read(whole + 1) - a) * frac
    }

    pub fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}
