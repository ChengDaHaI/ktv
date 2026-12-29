//! The dark and light looks.

use eframe::egui::{self, Color32, Stroke, Ui, vec2};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

impl From<Theme> for egui::ThemePreference {
    fn from(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self::Dark,
            Theme::Light => Self::Light,
        }
    }
}

pub struct Colors {
    pub page: Color32,
    pub card: Color32,
    /// Behind the EQ curve.
    pub sunken: Color32,
    /// Buttons, knobs and the empty part of a meter.
    pub track: Color32,
    /// A knob under the pointer.
    pub raised: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// Behind the chosen one of several buttons.
    pub picked: Color32,
    pub voice: Color32,
    pub echo: Color32,
    pub reverb: Color32,
    pub output: Color32,
    pub tune: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const DARK: Colors = Colors {
    page: rgb(0x14111B),
    card: rgb(0x201C2B),
    sunken: rgb(0x17141F),
    track: rgb(0x3A344A),
    raised: rgb(0x4A435E),
    text: rgb(0xECE8F2),
    muted: rgb(0xA49CB4),
    // The voice color at 45%.
    picked: Color32::from_rgba_premultiplied(115, 50, 74, 115),
    voice: rgb(0xFF6FA5),
    echo: rgb(0x56C2F0),
    reverb: rgb(0xAE92F8),
    output: rgb(0xF5B94A),
    tune: rgb(0xC3DE62),
    good: rgb(0x5FD396),
    warn: rgb(0xF5B94A),
    bad: rgb(0xFF6B6B),
};

const LIGHT: Colors = Colors {
    page: rgb(0xEFEBF5),
    card: rgb(0xFFFFFF),
    sunken: rgb(0xF6F3FA),
    track: rgb(0xDCD6E8),
    raised: rgb(0xC9C0DB),
    text: rgb(0x241E31),
    muted: rgb(0x625972),
    picked: rgb(0xF5B8D0),
    voice: rgb(0xC42465),
    echo: rgb(0x0873A3),
    reverb: rgb(0x6A48CC),
    output: rgb(0x965B00),
    tune: rgb(0x547000),
    good: rgb(0x137A48),
    warn: rgb(0x965B00),
    bad: rgb(0xC22B2B),
};

pub fn colors(ui: &Ui) -> &'static Colors {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

/// Sets up both looks and shows `theme`. After this, `Context::set_theme` is enough to switch.
pub fn apply(ctx: &egui::Context, theme: Theme) {
    for (which, c) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        ctx.style_mut_of(which, |style| {
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.button_padding = vec2(12.0, 6.0);
            let v = &mut style.visuals;
            v.override_text_color = Some(c.text);
            v.panel_fill = c.page;
            v.window_fill = c.card;
            v.selection.bg_fill = c.picked;
            v.selection.stroke = Stroke::new(1.0, c.text);
            v.widgets.inactive.weak_bg_fill = c.track.gamma_multiply(0.8);
            v.widgets.inactive.bg_fill = c.track;
            if which == egui::Theme::Light {
                // egui's own light greys look dirty next to the lilac.
                for w in [&mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
                    w.weak_bg_fill = c.raised;
                    w.bg_fill = c.raised;
                    w.bg_stroke.color = c.muted;
                }
            }
        });
    }
    ctx.set_theme(theme);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast ratio, from 1 (the same) to 21 (black on white).
    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let part = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b()) + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn both_looks_are_readable() {
        for (look, c) in [("dark", &DARK), ("light", &LIGHT)] {
            let picked = c.page.blend(c.picked);
            let accents = [c.voice, c.echo, c.reverb, c.output, c.tune, c.good, c.warn, c.bad];
            let mut text = vec![(c.page, c.voice), (c.voice, c.page), (c.bad, c.page), (c.muted, c.sunken)];
            text.extend([c.page, c.card, c.track, c.raised, c.sunken, picked].map(|back| (c.text, back)));
            text.extend([c.page, c.card].map(|back| (c.muted, back)));
            text.extend(accents.map(|color| (color, c.card)));
            for (front, back) in text {
                assert!(contrast(front, back) >= 4.5, "{look}: text {front:?} on {back:?}");
            }
            for color in accents {
                assert!(contrast(color, c.track) >= 3.0, "{look}: {color:?} on the track");
            }
        }
    }
}
