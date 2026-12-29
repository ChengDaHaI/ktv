//! Knob, level meter and EQ graph.

use crate::live::{LiveVoice, across, hz_at};
use crate::theme::colors;
use eframe::egui::{
    Align2, Color32, CursorIcon, EventFilter, FontId, Key, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui,
    Vec2, Widget, WidgetInfo, lerp, pos2, remap_clamp, vec2,
};
use ktv_dsp::{EQ_BANDS, EQ_MAIN, Engine, VoiceEq};
use std::f32::consts::TAU;
use std::ops::RangeInclusive;

fn arc(center: Pos2, radius: f32, from: f32, to: f32) -> Vec<Pos2> {
    let steps = ((to - from).abs() * 24.0).ceil().max(2.0) as usize;
    let at = |i| lerp(from..=to, i as f32 / steps as f32);
    (0..=steps).map(|i| center + vec2(at(i).cos(), at(i).sin()) * radius).collect()
}

/// Drag up or down, scroll, or use the arrow keys. Double-click resets.
pub struct Knob<'a> {
    pub label: &'a str,
    pub value: &'a mut f32,
    pub range: RangeInclusive<f32>,
    pub default: f32,
    /// Spread the travel evenly in octaves rather than in units.
    pub log: bool,
    pub accent: Color32,
    pub format: fn(f32) -> String,
}

impl Knob<'_> {
    pub const SIZE: [f32; 2] = [70.0, 86.0];

    fn unit(&self, v: f32) -> f32 {
        let (a, b) = (*self.range.start(), *self.range.end());
        let t = if self.log { (v / a).ln() / (b / a).ln() } else { (v - a) / (b - a) };
        t.clamp(0.0, 1.0)
    }

    fn set_unit(&mut self, t: f32) {
        let (a, b) = (*self.range.start(), *self.range.end());
        let t = t.clamp(0.0, 1.0);
        *self.value = if self.log { a * (b / a).powf(t) } else { lerp(a..=b, t) };
    }
}

impl Widget for Knob<'_> {
    fn ui(mut self, ui: &mut Ui) -> Response {
        let (rect, mut response) = ui.allocate_exact_size(Self::SIZE.into(), Sense::click_and_drag());
        let before = *self.value;
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        let mut moved = 0.0;
        if response.dragged() {
            let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
            moved -= response.drag_delta().y / 160.0 * fine;
        }
        if response.hovered() {
            moved += ui.input(|i| i.smooth_scroll_delta().y) / 1000.0;
        }
        if response.has_focus() {
            let filter = EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
            ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
            ui.input(|i| {
                let pressed = |a, b| (i.num_presses(a) + i.num_presses(b)) as f32;
                moved += 0.02 * (pressed(Key::ArrowUp, Key::ArrowRight) - pressed(Key::ArrowDown, Key::ArrowLeft));
            });
        }
        if moved != 0.0 {
            self.set_unit(self.unit(*self.value) + moved);
        }
        if response.double_clicked() {
            *self.value = self.default;
        }
        if *self.value != before {
            response.mark_changed();
        }
        response.widget_info(|| WidgetInfo::slider(ui.is_enabled(), *self.value as f64, self.label));

        let c = colors(ui);
        const START: f32 = TAU * 0.375;
        const SWEEP: f32 = TAU * 0.75;
        let active = response.hovered() || response.dragged() || response.has_focus();
        let accent = if ui.is_enabled() { self.accent } else { c.track };
        let center = pos2(rect.center().x, rect.top() + 30.0);
        let radius = 22.0;
        let painter = ui.painter();
        painter.line(arc(center, radius, START, START + SWEEP), Stroke::new(4.0, c.track));
        // Controls that go both ways fill from their middle.
        let origin = if *self.range.start() < 0.0 && *self.range.end() > 0.0 { self.unit(0.0) } else { 0.0 };
        let angle = START + SWEEP * self.unit(*self.value);
        let from = START + SWEEP * origin;
        if (angle - from).abs() > 0.01 {
            painter.line(arc(center, radius, from.min(angle), from.max(angle)), Stroke::new(4.0, accent));
        }
        painter.circle_filled(center, 15.0, if active { c.raised } else { c.track });
        let dir = vec2(angle.cos(), angle.sin());
        painter.line_segment([center + dir * 6.0, center + dir * 13.0], Stroke::new(2.5, c.text));
        if response.has_focus() {
            painter.circle_stroke(center, 28.0, Stroke::new(1.0, c.muted));
        }
        let x = rect.center().x;
        let text = |y, s: &str, size, color| {
            painter.text(pos2(x, rect.top() + y), Align2::CENTER_CENTER, s, FontId::proportional(size), color)
        };
        text(62.0, self.label, 12.5, c.muted);
        text(77.0, &(self.format)(*self.value), 12.5, c.text);
        response
    }
}

/// Horizontal level bar from -60 dB to full scale.
pub fn meter(ui: &mut Ui, label: &str, db: f32, width: f32) {
    let c = colors(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 8.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, c.track);
    let x = |db: f32| remap_clamp(db, -60.0..=0.0, rect.x_range());
    for (from, to, color) in [(-60.0, -12.0, c.good), (-12.0, -3.0, c.warn), (-3.0, 0.0, c.bad)] {
        if db > from {
            let part = Rect::from_x_y_ranges(x(from)..=x(db.min(to)), rect.y_range());
            painter.rect_filled(part, if from == -60.0 { 4.0 } else { 0.0 }, color);
        }
    }
    let shown = if db <= -60.0 { format!("{label}: silent") } else { format!("{label}: {db:.0} dB") };
    response.widget_info(|| WidgetInfo::labeled(eframe::egui::accesskit::Role::Meter, true, &shown));
    response.on_hover_text(shown);
}

/// "250 Hz" or "3.5 kHz".
pub fn pitch(hz: f32) -> String {
    if hz < 999.5 { format!("{hz:.0} Hz") } else { format!("{} kHz", (hz / 100.0).round() / 10.0) }
}

const MAX_DB: f32 = 12.0;
/// How far a band can be moved.
pub const EQ_HZ: RangeInclusive<f32> = 50.0..=16_000.0;
pub const EQ_OCTAVES: RangeInclusive<f32> = 0.2..=4.0;

/// The EQ curve over the live voice, with one handle per band.
pub struct EqGraph<'a> {
    pub bands: &'a mut VoiceEq,
    pub voice: &'a LiveVoice,
    /// The band being edited. With this, handles also move sideways and the graph shows its scales.
    /// Without it, only the main bands and those in use have handles, which go up and down.
    pub picked: Option<&'a mut usize>,
    pub size: Vec2,
}

impl EqGraph<'_> {
    pub fn show(self, ui: &mut Ui) {
        let Self { bands, voice, mut picked, size } = self;
        let c = colors(ui);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let plot = Rect::from_min_max(rect.min + vec2(8.0, 8.0), rect.max - vec2(8.0, 20.0));
        let x = |hz: f32| lerp(plot.x_range(), across(hz));
        let y = |db: f32| remap_clamp(db, -MAX_DB..=MAX_DB, plot.bottom()..=plot.top());
        let caption_y = rect.bottom() - 9.0;
        let advanced = picked.is_some();

        let painter = ui.painter().clone();
        let text = |at: Pos2, align, words: String, size, color| {
            painter.text(at, align, words, FontId::proportional(size), color);
        };
        painter.rect_filled(rect, 6.0, c.sunken);
        for db in [-6.0, 0.0, 6.0] {
            let color = if db == 0.0 { c.track } else { c.track.gamma_multiply(0.5) };
            painter.hline(plot.x_range(), y(db), Stroke::new(1.0, color));
        }
        if advanced {
            for hz in [100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
                painter.vline(x(hz), plot.y_range(), Stroke::new(1.0, c.track.gamma_multiply(0.5)));
                text(pos2(x(hz), caption_y), Align2::CENTER_CENTER, pitch(hz), 11.5, c.muted);
            }
            for db in [-6.0, 6.0] {
                text(pos2(plot.left(), y(db) - 1.0), Align2::LEFT_BOTTOM, format!("{db:+} dB"), 11.0, c.muted);
            }
        }
        voice.draw(&painter.with_clip_rect(rect), plot, c);

        // Handles from low to high, so that each one's column can end halfway to its neighbours.
        let mut shown: Vec<usize> =
            (0..EQ_BANDS).filter(|i| advanced || EQ_MAIN.contains(i) || bands[*i].db != 0.0).collect();
        shown.sort_by(|a, b| bands[*a].hz.total_cmp(&bands[*b].hz));
        let places: Vec<f32> = shown.iter().map(|i| x(bands[*i].hz)).collect();
        let mut captions_end = rect.left();
        let mut on_handle = false;
        for (n, &i) in shown.iter().enumerate() {
            let band = &mut bands[i];
            let hit = if advanced {
                Rect::from_center_size(pos2(places[n], y(band.db)), vec2(26.0, 26.0))
            } else {
                let half = |to: Option<&f32>| to.map_or(28.0, |to| (to - places[n]).abs() * 0.5).min(28.0);
                let left = half(n.checked_sub(1).map(|n| &places[n]));
                Rect::from_x_y_ranges(places[n] - left..=places[n] + half(places.get(n + 1)), plot.y_range())
            };
            let response = ui.interact(hit, ui.scope_id().with(("eq", i)), Sense::click_and_drag());
            let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
            if response.dragged() {
                let step = response.drag_delta() * fine;
                band.db = (band.db - step.y / plot.height() * MAX_DB * 2.0).clamp(-MAX_DB, MAX_DB);
                if advanced && step.x != 0.0 {
                    let to = across(band.hz) + step.x / plot.width();
                    band.hz = hz_at(to).clamp(*EQ_HZ.start(), *EQ_HZ.end());
                }
            }
            if response.double_clicked() {
                band.db = 0.0;
            }
            if advanced && response.hovered() {
                let turn = ui.input(|i| i.smooth_scroll_delta().y) / 300.0 * fine;
                band.octaves = (band.octaves * 2f32.powf(turn)).clamp(*EQ_OCTAVES.start(), *EQ_OCTAVES.end());
            }
            if let Some(picked) = &mut picked
                && (response.clicked() || response.drag_started())
            {
                **picked = i;
            }
            let name = pitch(band.hz);
            response.widget_info(|| WidgetInfo::slider(ui.is_enabled(), band.db as f64, format!("EQ {name}")));
            let active = response.hovered() || response.dragged();
            on_handle |= active;
            if advanced {
                response.on_hover_cursor(CursorIcon::Grab).on_hover_text(format!(
                    "Band {}: {name}, {:+.1} dB",
                    i + 1,
                    band.db
                ));
            } else {
                // Bands that were moved close together would print over each other.
                if active || places[n] - 21.0 >= captions_end {
                    captions_end = places[n] + 21.0;
                    let words = if active { format!("{:+.1} dB", band.db) } else { name };
                    let color = if active { c.text } else { c.muted };
                    text(pos2(places[n], caption_y), Align2::CENTER_CENTER, words, 11.5, color);
                }
                response.on_hover_cursor(CursorIcon::ResizeVertical);
            }
        }

        draw_curve(&painter, plot, bands, c.voice, &x, &y);
        for i in shown {
            let at = pos2(x(bands[i].hz), y(bands[i].db));
            match picked.as_deref() {
                None => _ = painter.circle(at, 5.0, c.voice, Stroke::new(1.5, c.text)),
                Some(picked) => {
                    let (fill, ink) = if *picked == i { (c.voice, c.page) } else { (c.raised, c.text) };
                    painter.circle(at, 9.0, fill, Stroke::new(1.5, if *picked == i { c.text } else { c.voice }));
                    text(at, Align2::CENTER_CENTER, (i + 1).to_string(), 12.0, ink);
                }
            }
        }

        // A line under the pointer names any pitch, such as a harsh peak in the voice.
        if advanced
            && !on_handle
            && let Some(at) =
                ui.input(|i| i.pointer.hover_pos()).filter(|p| plot.contains(*p) && ui.rect_contains_pointer(rect))
        {
            painter.vline(at.x, plot.y_range(), Stroke::new(1.0, c.muted));
            let right = at.x < plot.right() - 60.0;
            let (shift, align) = if right { (6.0, Align2::LEFT_TOP) } else { (-6.0, Align2::RIGHT_TOP) };
            let name = pitch(hz_at((at.x - plot.left()) / plot.width()));
            text(pos2(at.x + shift, plot.top()), align, name, 12.5, c.text);
        }
    }
}

fn draw_curve(
    painter: &Painter,
    plot: Rect,
    bands: &VoiceEq,
    accent: Color32,
    x: &dyn Fn(f32) -> f32,
    y: &dyn Fn(f32) -> f32,
) {
    const RATE: f32 = 48_000.0;
    let bands = Engine::eq_coefs(RATE, bands);
    // Close enough together that a narrow band keeps its tip.
    let steps = (plot.width() / 3.0) as usize;
    let curve: Vec<Pos2> = (0..=steps)
        .map(|i| hz_at(i as f32 / steps as f32))
        .map(|hz| pos2(x(hz), y(bands.iter().map(|c| c.response_db(RATE, hz)).sum())))
        .collect();
    // Shade between the curve and the 0 dB line.
    for pair in curve.windows(2) {
        let quad = vec![pair[0], pair[1], pos2(pair[1].x, y(0.0)), pos2(pair[0].x, y(0.0))];
        painter.add(Shape::convex_polygon(quad, accent.gamma_multiply(0.16), Stroke::NONE));
    }
    painter.with_clip_rect(plot.expand(2.0)).line(curve, Stroke::new(2.0, accent));
}
