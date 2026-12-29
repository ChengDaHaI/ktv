//! Keeps the output queue as short as it can be without running dry.
//!
//! The mic and the speaker may run on separate clocks, so the queue slowly grows
//! or shrinks. Stretching a block by a frame or two corrects that inaudibly.

/// Most frames added to or removed from one block.
const MAX_NUDGE: isize = 2;
/// Queue levels this far above the floor are left alone.
const SLACK: usize = 96;

#[derive(Debug)]
pub struct Cushion {
    /// Frames that should still be queued when a new block arrives.
    floor: usize,
    step: usize,
    highest_floor: usize,
    lowest_seen: usize,
    seen: usize,
    window: usize,
    nudge: isize,
}

impl Cushion {
    pub fn new(period: usize, capacity: usize, sample_rate: usize) -> Self {
        let step = (period / 4).max(16);
        Self {
            floor: step,
            step,
            highest_floor: capacity.saturating_sub(period + SLACK).clamp(step, period * 4),
            lowest_seen: usize::MAX,
            seen: 0,
            window: sample_rate / 4,
            nudge: 0,
        }
    }

    /// Takes the queue length just before a block is written.
    /// Returns how many frames to add to the block, or remove if negative.
    pub fn next(&mut self, queued: usize, block: usize) -> isize {
        self.lowest_seen = self.lowest_seen.min(queued);
        self.seen += block;
        if self.seen >= self.window {
            self.nudge = if self.lowest_seen > self.floor + SLACK {
                -MAX_NUDGE
            } else if self.lowest_seen < self.floor {
                MAX_NUDGE
            } else {
                0
            };
            self.seen = 0;
            self.lowest_seen = usize::MAX;
        }
        self.nudge
    }

    /// Call when the queue was found empty. Returns the silence to add, and keeps
    /// more in reserve from now on.
    pub fn ran_dry(&mut self) -> usize {
        self.floor = (self.floor + self.step).min(self.highest_floor);
        self.seen = 0;
        self.lowest_seen = usize::MAX;
        self.nudge = 0;
        self.floor
    }
}

/// Resamples interleaved stereo `from` to fill `to`.
pub fn stretch(from: &[f32], to: &mut [f32]) {
    let (n, m) = (from.len() / 2, to.len() / 2);
    if n == m || n < 2 || m < 2 {
        let len = from.len().min(to.len());
        to[..len].copy_from_slice(&from[..len]);
        return;
    }
    let step = (n - 1) as f32 / (m - 1) as f32;
    for (i, out) in to.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let at = i as f32 * step;
        let k = (at as usize).min(n - 2);
        let frac = at - k as f32;
        for c in 0..2 {
            let (a, b) = (from[k * 2 + c], from[k * 2 + 2 + c]);
            out[c] = a + (b - a) * frac;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: usize = 336;

    /// Plays 60 s with a mic clock that is off by `ppm`, and returns
    /// (times it ran dry after the first 5 s, queue length at the end).
    fn simulate(ppm: f64, start: usize) -> (usize, usize) {
        let mut cushion = Cushion::new(PERIOD, PERIOD * 4, 48_000);
        let (mut queued, mut owed, mut dry) = (start, 0.0f64, 0);
        for block in 0..60 * 48_000 / PERIOD {
            // The speaker takes one period, a little more or less than the mic delivers.
            owed += PERIOD as f64 * (1.0 - ppm * 1e-6);
            let take = owed as usize;
            owed -= take as f64;
            queued = queued.saturating_sub(take);
            if queued == 0 {
                dry += (block > 5 * 48_000 / PERIOD) as usize;
                queued += cushion.ran_dry();
            }
            queued = (queued as isize + PERIOD as isize + cushion.next(queued, PERIOD)) as usize;
        }
        (dry, queued - PERIOD)
    }

    #[test]
    fn holds_steady_with_matching_and_drifting_clocks() {
        for ppm in [0.0, 100.0, -100.0, 1000.0, -1000.0] {
            let (dry, queued) = simulate(ppm, PERIOD * 2);
            assert_eq!(dry, 0, "{ppm} ppm ran dry");
            assert!(queued < 300, "{ppm} ppm left {queued} frames queued");
        }
    }

    #[test]
    fn stretching_keeps_the_ends_and_the_shape() {
        let from: Vec<f32> = (0..PERIOD * 2).map(|i| (i / 2) as f32).collect();
        for extra in [-2isize, -1, 1, 2] {
            let m = (PERIOD as isize + extra) as usize;
            let mut to = vec![0.0; m * 2];
            stretch(&from, &mut to);
            assert_eq!(to[0], 0.0);
            assert!((to[m * 2 - 1] - (PERIOD - 1) as f32).abs() < 0.01);
            assert!(to.chunks(2).zip(to.chunks(2).skip(1)).all(|(a, b)| (0.98..1.02).contains(&(b[0] - a[0]))));
        }
    }
}
