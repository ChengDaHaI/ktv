//! Knob, level meter and EQ graph.

use crate::theme::colors;
use eframe::egui::{
    Align2, Color32, EventFilter, FontId, Key, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Widget,
    WidgetInfo, lerp, pos2, remap_clamp, vec2,
};
use ktv_dsp::{EQ_BANDS, Engine};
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

/// Response curve with one handle per band. Drag a handle up or down, double-click to reset it.
pub fn eq_graph(ui: &mut Ui, eq_db: &mut [f32; EQ_BANDS.len()], accent: Color32, width: f32, height: f32) {
    const MAX_DB: f32 = 12.0;
    let c = colors(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let plot = Rect::from_min_max(rect.min + vec2(8.0, 8.0), rect.max - vec2(8.0, 20.0));
    let x = |hz: f32| remap_clamp(hz.ln(), 50f32.ln()..=18_000f32.ln(), plot.x_range());
    let y = |db: f32| remap_clamp(db, -MAX_DB..=MAX_DB, plot.bottom()..=plot.top());

    let painter = ui.painter().clone();
    painter.rect_filled(rect, 6.0, c.sunken);
    for db in [-6.0, 0.0, 6.0] {
        painter.hline(
            plot.x_range(),
            y(db),
            Stroke::new(1.0, if db == 0.0 { c.track } else { c.track.gamma_multiply(0.5) }),
        );
    }
    for (i, hz) in EQ_BANDS.into_iter().enumerate() {
        let name = if hz < 1000.0 { format!("{hz:.0} Hz") } else { format!("{} kHz", hz / 1000.0) };
        let hit = Rect::from_center_size(pos2(x(hz), plot.center().y), vec2(plot.width() / 6.0, plot.height()));
        let response = ui.interact(hit, ui.scope_id().with(("eq", i)), Sense::click_and_drag());
        if response.dragged() {
            let step = response.drag_delta().y / plot.height() * MAX_DB * 2.0;
            eq_db[i] = (eq_db[i] - step).clamp(-MAX_DB, MAX_DB);
        }
        if response.double_clicked() {
            eq_db[i] = 0.0;
        }
        response.widget_info(|| WidgetInfo::slider(ui.is_enabled(), eq_db[i] as f64, format!("EQ {name}")));
        let active = response.hovered() || response.dragged();
        let caption = if active { format!("{:+.1} dB", eq_db[i]) } else { name };
        let color = if active { c.text } else { c.muted };
        painter.text(
            pos2(x(hz), rect.bottom() - 9.0),
            Align2::CENTER_CENTER,
            caption,
            FontId::proportional(11.5),
            color,
        );
        response.on_hover_cursor(eframe::egui::CursorIcon::ResizeVertical);
    }
    draw_curve(&painter, plot, eq_db, accent, &x, &y);
    for (hz, db) in EQ_BANDS.into_iter().zip(*eq_db) {
        painter.circle(pos2(x(hz), y(db)), 5.0, accent, Stroke::new(1.5, c.text));
    }
}

fn draw_curve(
    painter: &Painter,
    plot: Rect,
    eq_db: &[f32; EQ_BANDS.len()],
    accent: Color32,
    x: &dyn Fn(f32) -> f32,
    y: &dyn Fn(f32) -> f32,
) {
    const RATE: f32 = 48_000.0;
    let bands = Engine::eq_coefs(RATE, eq_db);
    let curve: Vec<Pos2> = (0..=90)
        .map(|i| 50.0 * (18_000f32 / 50.0).powf(i as f32 / 90.0))
        .map(|hz| pos2(x(hz), y(bands.iter().map(|c| c.response_db(RATE, hz)).sum())))
        .collect();
    // Shade between the curve and the 0 dB line.
    for pair in curve.windows(2) {
        let quad = vec![pair[0], pair[1], pos2(pair[1].x, y(0.0)), pos2(pair[0].x, y(0.0))];
        painter.add(Shape::convex_polygon(quad, accent.gamma_multiply(0.16), Stroke::NONE));
    }
    painter.with_clip_rect(plot.expand(2.0)).line(curve, Stroke::new(2.0, accent));
}
