//! The voice as the EQ graph shows it: a live spectrum that throws off sparkles.

use crate::theme::Colors;
use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, lerp, pos2, vec2};
use ktv_dsp::spectrum::{self, HIGHEST_HZ, LOWEST_HZ};

/// The part of the voice's range that the graph shows, at 1 kHz.
const BOTTOM_DB: f32 = -76.0;
const TOP_DB: f32 = -16.0;
/// Voices are much quieter up high. Lifting each octave by this much makes the whole range fill the graph.
const TILT_DB: f32 = 4.0;
/// Sparkles per second from a peak that reaches the top.
const RATE: f32 = 8.0;
const MOST_SPARKLES: usize = 140;

/// Distance along the graph from 0 to 1, spaced evenly in octaves.
pub fn across(hz: f32) -> f32 {
    ((hz / LOWEST_HZ).ln() / (HIGHEST_HZ / LOWEST_HZ).ln()).clamp(0.0, 1.0)
}

/// The frequency at a distance along the graph.
pub fn hz_at(across: f32) -> f32 {
    spectrum::hz_at(across.clamp(0.0, 1.0))
}

/// Height from 0 to 1.
fn height(across: f32, db: f32) -> f32 {
    let lift = (hz_at(across) / 1000.0).log2() * TILT_DB;
    ((db + lift - BOTTOM_DB) / (TOP_DB - BOTTOM_DB)).clamp(0.0, 1.0)
}

/// Positions run from 0 to 1 across and up the graph, so they fit any size.
struct Sparkle {
    x: f32,
    y: f32,
    drift: f32,
    rise: f32,
    age: f32,
    life: f32,
    size: f32,
    gold: bool,
    /// Left out where there is little room.
    extra: bool,
}

pub struct LiveVoice {
    heights: Vec<f32>,
    sparkles: Vec<Sparkle>,
    seed: u32,
}

impl Default for LiveVoice {
    fn default() -> Self {
        Self { heights: Vec::new(), sparkles: Vec::with_capacity(MOST_SPARKLES), seed: 0x9E37_79B9 }
    }
}

impl LiveVoice {
    /// Between 0 and 1.
    fn random(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed as f32 / u32::MAX as f32
    }

    /// Takes new levels from the spectrum. `dt` is the time since the last call, in seconds.
    pub fn update(&mut self, levels: &[f32], dt: f32) {
        // A window that was hidden for a while must not catch up all at once.
        let dt = dt.min(0.1);
        let last = levels.len() - 1;
        let place = |i: usize| i as f32 / last as f32;
        let raw: Vec<f32> = levels.iter().enumerate().map(|(i, db)| height(place(i), *db)).collect();
        // Rounds off the corners.
        let round = |i: usize| 0.25 * raw[i.saturating_sub(1)] + 0.5 * raw[i] + 0.25 * raw[(i + 1).min(last)];
        self.heights = (0..=last).map(round).collect();
        for s in &mut self.sparkles {
            s.age += dt;
            s.x += s.drift * dt;
            s.y += s.rise * dt;
        }
        self.sparkles.retain(|s| s.age < s.life);
        // A peak stands above everything this near, however many levels there are.
        let near = (last / 128).max(1);
        for i in near..=last - near {
            let h = self.heights[i];
            let peak = h > 0.15 && self.heights[i - near..=i + near].iter().all(|other| h >= *other);
            if peak && self.sparkles.len() < MOST_SPARKLES && self.random() < h * RATE * dt {
                let sparkle = Sparkle {
                    x: place(i) + (self.random() - 0.5) / 256.0,
                    y: h,
                    drift: (self.random() - 0.5) * 0.03,
                    rise: 0.12 + 0.3 * self.random(),
                    age: 0.0,
                    life: 0.6 + 0.8 * self.random(),
                    size: 4.0 + 5.0 * self.random() * (0.5 + h),
                    gold: self.random() < 0.5,
                    extra: self.random() < 0.6,
                };
                self.sparkles.push(sparkle);
            }
        }
    }

    pub fn clear(&mut self) {
        self.heights.clear();
        self.sparkles.clear();
    }

    /// Whether anything moves, which is when a smooth picture is worth the work.
    pub fn is_lively(&self) -> bool {
        !self.sparkles.is_empty() || self.heights.iter().any(|h| *h > 0.0)
    }

    pub fn draw(&self, painter: &Painter, plot: Rect, c: &Colors) {
        let at = |x: f32, y: f32| pos2(lerp(plot.x_range(), x), lerp(plot.bottom()..=plot.top(), y));
        if self.heights.iter().any(|h| *h > 0.0) {
            let tops = self.heights.iter().enumerate().map(|(i, h)| at(i as f32 / (self.heights.len() - 1) as f32, *h));
            let tops: Vec<Pos2> = tops.collect();
            let mut fill = Mesh::default();
            for (i, top) in tops.iter().enumerate() {
                fill.colored_vertex(*top, c.reverb.gamma_multiply(0.12 + 0.4 * self.heights[i]));
                fill.colored_vertex(pos2(top.x, plot.bottom()), c.reverb.gamma_multiply(0.06));
                if i > 0 {
                    let n = 2 * i as u32;
                    fill.add_triangle(n - 2, n - 1, n);
                    fill.add_triangle(n - 1, n, n + 1);
                }
            }
            painter.add(Shape::mesh(fill));
            painter.line(tops, Stroke::new(1.5, c.reverb.gamma_multiply(0.8)));
        }
        let scale = (plot.height() / 130.0).clamp(0.75, 1.25);
        for s in self.sparkles.iter().filter(|s| !s.extra || plot.width() > 600.0) {
            let left = 1.0 - s.age / s.life;
            let twinkle = 0.7 + 0.3 * (s.age * 18.0 + s.x * 90.0).sin();
            let glow = (s.age / 0.08).min(1.0) * left * twinkle;
            let color = if s.gold { c.output } else { c.voice };
            let shape = star(at(s.x, s.y), s.size * scale * (0.55 + 0.45 * glow), color, c.text, glow);
            painter.add(shape);
        }
    }
}

/// Four thin points on a glow that fades to nothing at its edge. The middle leans towards `core`.
fn star(center: Pos2, size: f32, color: Color32, core: Color32, glow: f32) -> Shape {
    const SIDES: u32 = 16;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, color.gamma_multiply(0.45 * glow));
    for i in 0..SIDES {
        let angle = std::f32::consts::TAU * i as f32 / SIDES as f32;
        mesh.colored_vertex(center + vec2(angle.cos(), angle.sin()) * size * 1.5, Color32::TRANSPARENT);
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % SIDES);
    }
    let tips = color.gamma_multiply(glow);
    let core = color.lerp_to_gamma(core, 0.5).gamma_multiply(glow);
    for long in [vec2(size, 0.0), vec2(0.0, size)] {
        let short = long.rot90() * 0.2;
        let first = mesh.vertices.len() as u32;
        mesh.colored_vertex(center, core);
        for tip in [long, short, -long, -short] {
            mesh.colored_vertex(center + tip, tips);
        }
        for i in 0..4 {
            mesh.add_triangle(first, first + 1 + i, first + 1 + (i + 1) % 4);
        }
    }
    Shape::mesh(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ktv_dsp::spectrum::FLOOR_DB;

    #[test]
    fn sparkles_come_from_a_voice_and_fade_after_it() {
        for points in [256, 1024] {
            sparkles_follow_a_voice_of(points);
        }
    }

    fn sparkles_follow_a_voice_of(points: usize) {
        let mut voice = LiveVoice::default();
        let silence = vec![FLOOR_DB; points];
        let mut levels = silence.clone();
        for _ in 0..60 {
            voice.update(&levels, 0.016);
        }
        assert!(!voice.is_lively(), "silence must stay still");
        // Fifteen harmonics.
        for i in 0..15 {
            levels[(8 + i) * points / 32] = -30.0;
        }
        for _ in 0..600 {
            voice.update(&levels, 0.016);
            assert!(voice.sparkles.len() <= MOST_SPARKLES);
        }
        assert!(voice.sparkles.len() > 10, "only {} sparkles", voice.sparkles.len());
        for _ in 0..120 {
            voice.update(&silence, 0.016);
        }
        assert!(!voice.is_lively(), "sparkles outlived the voice");
    }

    #[test]
    fn the_scale_runs_both_ways() {
        for hz in [50.0, 440.0, 3500.0, 18_000.0] {
            assert!((hz_at(across(hz)) / hz - 1.0).abs() < 0.001);
        }
    }
}
