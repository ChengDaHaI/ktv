//! The control panel. Knows nothing about devices or threads, so tests can drive it directly.

use crate::files::SoundFile;
use crate::live::LiveVoice;
use crate::settings::Settings;
use crate::theme::{Theme, colors};
use crate::widgets::{EqGraph, Knob, meter, pitch};
use eframe::egui::{self, Button, Color32, ComboBox, Frame, Label, Layout, RichText, Ui, vec2};
use ktv_audio::{Device, Devices, Status, Stream};
use ktv_dsp::util::gain_to_db;
use ktv_dsp::{EQ_BANDS, Listening, Setup, Sound, limits, presets};
use std::time::{Duration, Instant};

/// Window size that shows everything at its normal size.
const WINDOW: [f32; 2] = [1124.0, 580.0];
/// Everything shrinks along with the window, and text gets hard to read below this.
pub const SMALLEST: [f32; 2] = [WINDOW[0] * 0.6, WINDOW[1] * 0.6];
/// What the advanced mode adds to the height.
const ADVANCED_HEIGHT: f32 = 278.0;
/// Height of the big graph, which also takes any room to spare below.
const BIG_GRAPH: f32 = 210.0;
const PAGE_MARGIN: f32 = 14.0;
const CARD_HEIGHT: f32 = 236.0;
const CARD_GAP: f32 = 10.0;
const CARD_MARGIN: f32 = 12.0;
const MIC_WIDTH: f32 = 176.0;
const VOICE_WIDTH: f32 = 316.0;
/// Two knobs side by side.
const PAIR_WIDTH: f32 = 148.0;
const ROW_WIDTH: f32 = MIC_WIDTH + VOICE_WIDTH + 3.0 * PAIR_WIDTH + 10.0 * CARD_MARGIN + 4.0 * CARD_GAP;
const LINE_HEIGHT: f32 = 32.0;
const TUNE_WIDTH: f32 = 500.0;
const GUARD_WIDTH: f32 = ROW_WIDTH - TUNE_WIDTH - 4.0 * CARD_MARGIN - CARD_GAP;

const NOTES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

pub fn window(advanced: bool) -> [f32; 2] {
    [WINDOW[0], WINDOW[1] + if advanced { ADVANCED_HEIGHT } else { 0.0 }]
}

/// How much to enlarge everything so that it fills a window of this size without being cut off.
pub fn zoom_for(size: egui::Vec2, advanced: bool) -> f32 {
    let [width, height] = window(advanced);
    (size.x / width).min(size.y / height).max(0.1)
}

/// Makes room for the big equalizer or takes it back, staying on the screen.
fn resize_window(ctx: &egui::Context, advanced: bool) {
    let taskbar = 48.0 / ctx.zoom_factor();
    let v = ctx.input(|i| i.viewport().clone());
    let (Some(inner), Some(outer), Some(screen)) = (v.inner_rect, v.outer_rect, v.monitor_size) else { return };
    if v.maximized == Some(true) || v.fullscreen == Some(true) {
        return;
    }
    let frame = outer.height() - inner.height();
    let height = if advanced {
        (inner.height() + ADVANCED_HEIGHT).min(screen.y - taskbar - frame)
    } else {
        // As tall as the width needs, since a small screen may have cut the big window short.
        (inner.width() * WINDOW[1] / WINDOW[0]).min(inner.height())
    };
    // Only the main screen's place is known. Elsewhere, the window stays where it is.
    let over = outer.top() + height + frame - (screen.y - taskbar);
    if over > 0.0 && egui::Rect::from_min_size(egui::Pos2::ZERO, screen).contains(outer.center()) {
        let top = egui::pos2(outer.left(), (outer.top() - over).max(0.0));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(top));
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(inner.width(), height)));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    /// The user picked other devices.
    DevicesChanged,
    RefreshDevices,
    /// Keep the sound in a file, or bring one back.
    SaveSound,
    LoadSound,
}

/// A line that makes way for the usual one after a while.
struct Note {
    text: String,
    bad: bool,
    until: Instant,
}

pub struct View {
    pub settings: Settings,
    pub devices: Devices,
    pub stream: Option<Stream>,
    pub status: Status,
    pub error: Option<String>,
    note: Option<Note>,
    /// The file that the sound was last saved to or loaded from.
    pub file: Option<String>,
    /// What the equalizer draws behind its curve.
    pub voice: LiveVoice,
    /// The band picked in the big equalizer.
    band: usize,
    /// Meter positions in dB, which fall slowly so they can be read.
    mic_db: [f32; 2],
    out_db: [f32; 2],
}

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}
fn decibels(v: f32) -> String {
    format!("{v:+.1} dB")
}
fn hertz(v: f32) -> String {
    if v >= 1000.0 { format!("{:.1} kHz", v / 1000.0) } else { format!("{v:.0} Hz") }
}
fn octaves(v: f32) -> String {
    format!("{v:.1} oct")
}
fn shift(v: f32) -> String {
    if v < 0.05 { "Off".into() } else { format!("+{v:.1} Hz") }
}
fn millis(v: f32) -> String {
    format!("{v:.0} ms")
}
fn seconds(v: f32) -> String {
    format!("{v:.1} s")
}

fn card<R>(ui: &mut Ui, width: f32, title: &str, accent: Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let c = colors(ui);
    Frame::new()
        .fill(c.card)
        .corner_radius(10)
        .inner_margin(CARD_MARGIN)
        .show(ui, |ui| {
            ui.set_width(width);
            ui.set_height(CARD_HEIGHT);
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(15.0).strong().color(accent));
                add(ui)
            })
            .inner
        })
        .inner
}

/// One of the two short cards along the bottom, laid out left to right.
fn low_card(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    let c = colors(ui);
    Frame::new().fill(c.card).corner_radius(10).inner_margin(CARD_MARGIN).show(ui, |ui| {
        ui.set_width(width);
        ui.set_height(Knob::SIZE[1]);
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.horizontal_top(add);
    });
}

/// "A3", or "A3 +23 cents" when asked how far off it is.
fn note_name(note: f32, with_cents: bool) -> String {
    let near = note.round() as i32;
    let name = format!("{}{}", NOTES[near.rem_euclid(12) as usize], near.div_euclid(12) - 1);
    if with_cents { format!("{name} {:+.0} cents", (note - near as f32) * 100.0) } else { name }
}

fn choice(ui: &mut Ui, selected: bool, text: &str) -> bool {
    ui.add(Button::selectable(selected, text).frame_when_inactive(true)).clicked()
}

impl View {
    pub fn new(settings: Settings, devices: Devices) -> Self {
        Self {
            settings,
            devices,
            stream: None,
            status: Status::default(),
            error: None,
            note: None,
            file: None,
            voice: LiveVoice::default(),
            band: 1,
            mic_db: [-60.0; 2],
            out_db: [-60.0; 2],
        }
    }

    pub fn sound(&self) -> SoundFile {
        SoundFile { preset: self.settings.preset.clone(), params: self.settings.params }
    }

    /// Leaves the switches for the mics, the speakers and the effects as they are. Those depend on
    /// the room, and a file saved with headphones must not turn the feedback guard off here.
    pub fn use_sound(&mut self, SoundFile { preset, mut params }: SoundFile) {
        let known = presets().iter().any(|(name, _)| *name == preset);
        self.settings.preset = if known { preset } else { presets()[0].0.into() };
        let now = &mut self.settings.params;
        params.bypass = now.bypass;
        params.setup.listening = now.setup.listening;
        for (mic, now) in params.setup.mics.iter_mut().zip(&now.setup.mics) {
            mic.on = now.on;
        }
        *now = params;
    }

    /// Shows a line at the bottom for a while. Bad news stays longer.
    pub fn note(&mut self, text: String, bad: bool) {
        self.note = Some(Note { text, bad, until: Instant::now() + Duration::from_secs(if bad { 12 } else { 5 }) });
    }

    /// Feeds new levels to the meters. `dt` is the time since the last call, in seconds.
    pub fn update_status(&mut self, status: Status, dt: f32) {
        let fall = |shown: &mut f32, peak: f32| *shown = gain_to_db(peak).max(*shown - 40.0 * dt).max(-60.0);
        for (shown, mic) in self.mic_db.iter_mut().zip(&status.meters.mics) {
            fall(shown, mic.peak);
        }
        for (shown, peak) in self.out_db.iter_mut().zip(status.meters.out_peak) {
            fall(shown, peak);
        }
        self.status = status;
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Action> {
        let c = colors(ui);
        let mut action = None;
        egui::CentralPanel::default().frame(Frame::new().fill(c.page)).show(ui, |ui| {
            let spare = ui.available_size() - egui::Vec2::from(window(self.settings.advanced));
            let mut page = ui.max_rect().shrink(PAGE_MARGIN);
            page.min.x += (spare.x * 0.5).max(0.0);
            ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
                action = self.top_bar(ui);
                ui.add_space(2.0);
                action = action.or(self.preset_row(ui));
                ui.add_space(2.0);
                if self.settings.advanced {
                    self.equalizer(ui, BIG_GRAPH + spare.y.max(0.0));
                    ui.add_space(2.0);
                }
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = CARD_GAP;
                    self.mic_card(ui);
                    self.voice_card(ui);
                    self.echo_card(ui);
                    self.reverb_card(ui);
                    self.output_card(ui);
                });
                ui.add_space(2.0);
                self.bottom_row(ui);
                ui.add_space(2.0);
                action = action.or(self.device_row(ui));
                self.message_row(ui);
            });
        });
        action
    }

    fn top_bar(&mut self, ui: &mut Ui) -> Option<Action> {
        let c = colors(ui);
        let mut action = None;
        ui.horizontal(|ui| {
            ui.set_min_height(LINE_HEIGHT);
            ui.set_max_width(ROW_WIDTH);
            ui.label(RichText::new("KTV").size(26.0).strong().color(c.voice));
            ui.add_space(8.0);
            let running = self.stream.is_some();
            let (text, fill, next) =
                if running { ("Stop", c.track, Action::Stop) } else { ("Start", c.voice, Action::Start) };
            let color = if running { c.text } else { c.page };
            let button = Button::new(RichText::new(text).size(16.0).strong().color(color)).fill(fill);
            if ui.add(button.min_size(vec2(96.0, 34.0))).clicked() {
                action = Some(next);
            }
            ui.add_space(12.0);
            ui.label(RichText::new("Listening on").color(c.muted));
            let listening = &mut self.settings.params.setup.listening;
            for (value, name) in [(Listening::Speakers, "Speakers"), (Listening::Headphones, "Headphones")] {
                if choice(ui, *listening == value, name) {
                    *listening = value;
                }
            }
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                let bypass = &mut self.settings.params.bypass;
                let name = if *bypass { "Effects off" } else { "Effects on" };
                let button = Button::selectable(!*bypass, name).frame_when_inactive(true);
                if ui.add(button).on_hover_text("Switch off to hear your plain voice for comparison").clicked() {
                    *bypass = !*bypass;
                }
                let advanced = &mut self.settings.advanced;
                let button = Button::selectable(*advanced, "Advanced").frame_when_inactive(true);
                if ui.add(button).on_hover_text("A big equalizer with eight bands you can move and shape").clicked() {
                    *advanced = !*advanced;
                    resize_window(ui.ctx(), *advanced);
                }
            });
        });
        action
    }

    fn preset_row(&mut self, ui: &mut Ui) -> Option<Action> {
        let c = colors(ui);
        let mut action = None;
        ui.horizontal(|ui| {
            ui.set_min_height(LINE_HEIGHT);
            ui.set_max_width(ROW_WIDTH);
            ui.label(RichText::new("Sound").color(c.muted));
            for (name, sound) in presets() {
                if choice(ui, self.settings.preset == name, name) {
                    self.settings.preset = name.into();
                    self.settings.params.sound = sound;
                }
            }
            if self.base_sound() != self.settings.params.sound {
                ui.label(RichText::new("Adjusted").color(c.muted));
                if ui.button("Undo changes").clicked() {
                    self.settings.params.sound = self.base_sound();
                }
            }
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Load").on_hover_text("Bring back a sound from a file").clicked() {
                    action = Some(Action::LoadSound);
                }
                if ui.button("Save").on_hover_text("Keep this sound in a file, for later or for another PC").clicked() {
                    action = Some(Action::SaveSound);
                }
            });
        });
        action
    }

    /// The preset as built in, which double-clicking a control returns to.
    fn base_sound(&self) -> Sound {
        let all = presets();
        all.iter().find(|(name, _)| *name == self.settings.preset).unwrap_or(&all[0]).1
    }

    fn equalizer(&mut self, ui: &mut Ui, height: f32) {
        let c = colors(ui);
        Frame::new().fill(c.card).corner_radius(10).inner_margin(CARD_MARGIN).show(ui, |ui| {
            let width = ROW_WIDTH - 2.0 * CARD_MARGIN;
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Equalizer").size(15.0).strong().color(c.voice));
                let hint = if self.stream.is_some() {
                    "Your voice, live. Drag a number to shape it, and scroll on it to change its width."
                } else {
                    "Press Start to see your voice here."
                };
                ui.label(RichText::new(hint).color(c.muted));
            });
            EqGraph {
                bands: &mut self.settings.params.sound.eq,
                voice: &self.voice,
                picked: Some(&mut self.band),
                size: vec2(width, height),
            }
            .show(ui);
        });
    }

    /// Exact settings for the band picked in the big equalizer.
    fn band_controls(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let base = self.base_sound().eq[self.band];
        let eq = &mut self.settings.params.sound.eq;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding = vec2(4.0, 4.0);
            for (i, band) in eq.iter().enumerate() {
                let button = Button::selectable(self.band == i, (i + 1).to_string()).frame_when_inactive(true);
                let button = ui.add(button.min_size(vec2(36.0, 26.0)));
                if button.on_hover_text(format!("Band {} at {}", i + 1, pitch(band.hz))).clicked() {
                    self.band = i;
                }
            }
        });
        let (kind, bell) = match self.band {
            0 => ("Low shelf", false),
            i if i == EQ_BANDS - 1 => ("High shelf", false),
            _ => ("Bell", true),
        };
        ui.horizontal(|ui| {
            let knob = |label, value, range, default, log, format| Knob {
                label,
                value,
                range,
                default,
                log,
                accent: c.voice,
                format,
            };
            let band = &mut eq[self.band];
            ui.add(knob("Frequency", &mut band.hz, limits::EQ_HZ, base.hz, true, pitch));
            ui.add(knob("Gain", &mut band.db, limits::EQ_DB, base.db, false, decibels));
            ui.add_enabled(bell, knob("Width", &mut band.octaves, limits::EQ_OCTAVES, base.octaves, true, octaves))
                .on_hover_text("Narrow bells cut one harsh pitch. Wide ones change the tone.");
            ui.vertical(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new(kind).color(c.muted));
                if ui.button("Flatten").on_hover_text("Sets every band to 0 dB").clicked() {
                    eq.iter_mut().for_each(|band| band.db = 0.0);
                }
            });
        });
    }

    fn mic_card(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        card(ui, MIC_WIDTH, "Microphones", c.voice, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            for i in 0..self.mic_db.len() {
                let mic = &mut self.settings.params.setup.mics[i];
                let name = format!("Mic {}", i + 1);
                ui.horizontal_top(|ui| {
                    ui.add_enabled(
                        mic.on,
                        Knob {
                            label: if i == 0 { "Mic 1 gain" } else { "Mic 2 gain" },
                            value: &mut mic.gain_db,
                            range: limits::MIC_GAIN_DB,
                            default: 0.0,
                            log: false,
                            accent: c.voice,
                            format: decibels,
                        },
                    );
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        ui.add_space(8.0);
                        if choice(ui, mic.on, &format!("{name} {}", if mic.on { "on" } else { "off" })) {
                            mic.on = !mic.on;
                        }
                        meter(ui, &name, self.mic_db[i], 96.0);
                        let state = &self.status.meters.mics[i];
                        if self.stream.is_some() && mic.on && self.settings.params.sound.gate && !state.gate_open {
                            ui.label(RichText::new("Gate closed").size(12.0).color(c.muted));
                        }
                    });
                });
            }
        });
    }

    fn voice_card(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let base = self.base_sound();
        card(ui, VOICE_WIDTH, "Voice", c.voice, |ui| {
            if self.settings.advanced {
                ui.spacing_mut().item_spacing.y = 5.0;
                self.band_controls(ui);
            } else {
                let bands = &mut self.settings.params.sound.eq;
                EqGraph { bands, voice: &self.voice, picked: None, size: vec2(VOICE_WIDTH, 118.0) }.show(ui);
            }
            let sound = &mut self.settings.params.sound;
            ui.horizontal(|ui| {
                let knob = |label, value, range, default, log, format| Knob {
                    label,
                    value,
                    range,
                    default,
                    log,
                    accent: c.voice,
                    format,
                };
                ui.add(knob("Low cut", &mut sound.low_cut_hz, limits::LOW_CUT_HZ, base.low_cut_hz, true, hertz))
                    .on_hover_text("Removes rumble and handling noise below this pitch");
                ui.add(knob("Even out", &mut sound.compress, limits::LEVEL, base.compress, false, percent))
                    .on_hover_text("Brings quiet and loud singing closer together");
                ui.add_enabled_ui(sound.gate, |ui| {
                    ui.add(knob("Gate", &mut sound.gate_db, limits::GATE_DB, base.gate_db, false, decibels))
                        .on_hover_text("Mutes the mic below this level");
                });
                ui.vertical(|ui| {
                    ui.add_space(18.0);
                    ui.checkbox(&mut sound.gate, "Use gate");
                });
            });
        });
    }

    fn echo_card(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let base = self.base_sound();
        let sound = &mut self.settings.params.sound;
        let knob = |label, value, range, default, log, format| Knob {
            label,
            value,
            range,
            default,
            log,
            accent: c.echo,
            format,
        };
        card(ui, PAIR_WIDTH, "Echo", c.echo, |ui| {
            ui.horizontal(|ui| {
                ui.add(knob("Echo level", &mut sound.echo, limits::LEVEL, base.echo, false, percent));
                ui.add(knob(
                    "Echo time",
                    &mut sound.echo_time_ms,
                    limits::ECHO_TIME_MS,
                    base.echo_time_ms,
                    true,
                    millis,
                ));
            });
            ui.horizontal(|ui| {
                ui.add(knob("Repeats", &mut sound.echo_repeat, limits::ECHO_REPEAT, base.echo_repeat, false, percent));
                let tone =
                    knob("Echo tone", &mut sound.echo_tone_hz, limits::ECHO_TONE_HZ, base.echo_tone_hz, true, hertz);
                ui.add(tone).on_hover_text("Lower sounds darker and sits behind the voice");
            });
        });
    }

    fn reverb_card(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let base = self.base_sound();
        let sound = &mut self.settings.params.sound;
        let knob = |label, value, range, default, log, format| Knob {
            label,
            value,
            range,
            default,
            log,
            accent: c.reverb,
            format,
        };
        card(ui, PAIR_WIDTH, "Reverb", c.reverb, |ui| {
            ui.horizontal(|ui| {
                ui.add(knob("Room level", &mut sound.reverb, limits::LEVEL, base.reverb, false, percent));
                ui.add(knob(
                    "Room size",
                    &mut sound.reverb_time_s,
                    limits::REVERB_TIME_S,
                    base.reverb_time_s,
                    true,
                    seconds,
                ))
                .on_hover_text("How long the sound rings on");
            });
            ui.horizontal(|ui| {
                ui.add(knob(
                    "Pre-delay",
                    &mut sound.reverb_pre_ms,
                    limits::REVERB_PRE_MS,
                    base.reverb_pre_ms,
                    false,
                    millis,
                ))
                .on_hover_text("A short wait before the reverb keeps words clear");
                ui.add(knob(
                    "Room tone",
                    &mut sound.reverb_tone_hz,
                    limits::REVERB_TONE_HZ,
                    base.reverb_tone_hz,
                    true,
                    hertz,
                ));
            });
        });
    }

    fn output_card(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let base = self.base_sound();
        card(ui, PAIR_WIDTH, "Output", c.output, |ui| {
            let params = &mut self.settings.params;
            ui.horizontal(|ui| {
                ui.add(Knob {
                    label: "Dry voice",
                    value: &mut params.sound.voice,
                    range: limits::LEVEL,
                    default: base.voice,
                    log: false,
                    accent: c.output,
                    format: percent,
                });
                ui.add(Knob {
                    label: "Volume",
                    value: &mut params.setup.master_db,
                    range: limits::MASTER_DB,
                    default: Setup::default().master_db,
                    log: false,
                    accent: c.output,
                    format: decibels,
                });
            });
            meter(ui, "Left", self.out_db[0], PAIR_WIDTH);
            meter(ui, "Right", self.out_db[1], PAIR_WIDTH);
            if self.status.meters.limiter_db < -0.5 {
                ui.label(RichText::new("Limiting: turn down").size(12.5).color(c.warn));
            }
        });
    }

    fn bottom_row(&mut self, ui: &mut Ui) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = CARD_GAP;
            low_card(ui, TUNE_WIDTH, |ui| self.tune_card(ui));
            low_card(ui, GUARD_WIDTH, |ui| self.guard_card(ui));
        });
    }

    fn tune_card(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let base = self.base_sound();
        ui.vertical(|ui| {
            ui.set_width(TUNE_WIDTH - Knob::SIZE[0] - 8.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new("Auto-tune").size(15.0).strong().color(c.tune));
            let setup = &mut self.settings.params.setup;
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                let label = ui.label(RichText::new("Song key").color(c.muted));
                let name = |key: Option<u8>| key.map_or("Any note", |k| NOTES[k as usize % 12]);
                let menu = ComboBox::from_id_salt("key")
                    .width(104.0)
                    .height(430.0)
                    .selected_text(name(setup.key))
                    .show_ui(ui, |ui| {
                        // Tight enough that every key shows without scrolling.
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for key in std::iter::once(None).chain((0..12).map(Some)) {
                            if choice(ui, setup.key == key, name(key)) {
                                setup.key = key;
                            }
                        }
                    });
                menu.response.labelled_by(label.id);
                ui.add_enabled_ui(setup.key.is_some(), |ui| {
                    for (minor, name) in [(false, "Major"), (true, "Minor")] {
                        if choice(ui, setup.minor == minor, name) {
                            setup.minor = minor;
                        }
                    }
                });
            });
            ui.label(RichText::new(self.tune_text()).color(c.muted));
        });
        ui.add(Knob {
            label: "Strength",
            value: &mut self.settings.params.sound.tune,
            range: limits::LEVEL,
            default: base.tune,
            log: false,
            accent: c.tune,
            format: |v| if v <= 0.005 { "Off".into() } else { percent(v) },
        })
        .on_hover_text("Low settings nudge you into tune. 100% gives the robotic effect.");
    }

    fn tune_text(&self) -> String {
        let params = &self.settings.params;
        if params.sound.tune <= 0.005 {
            return "Off. Turn up Strength, or pick the Auto-Tune sound.".into();
        }
        let mics = self.status.meters.mics.iter().zip(&params.setup.mics).enumerate();
        let heard: Vec<String> = mics
            .filter(|(_, (_, mic))| mic.on)
            .filter_map(|(i, (meters, _))| {
                let note = meters.note?;
                let (sung, target) = (note_name(note.sung, true), note_name(note.target, false));
                Some(format!("Mic {}: {sung}, tuned to {target}", i + 1))
            })
            .collect();
        if heard.is_empty() { "Waiting for a sung note.".into() } else { heard.join(".  ") }
    }

    fn guard_card(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        let setup = &mut self.settings.params.setup;
        let speakers = setup.listening == Listening::Speakers;
        ui.vertical(|ui| {
            ui.set_width(196.0);
            ui.label(RichText::new("Feedback guard").size(15.0).strong().color(c.good));
            ui.add_enabled(speakers, egui::Checkbox::new(&mut setup.auto_notch, "Cut howling automatically"));
        });
        ui.add_enabled(
            speakers,
            Knob {
                label: "Pitch shift",
                value: &mut setup.shift_hz,
                range: limits::SHIFT_HZ,
                default: Setup::default().shift_hz,
                log: false,
                accent: c.good,
                format: shift,
            },
        )
        .on_hover_text(
            "Raises the voice very slightly so howling takes longer to build. \
             Higher holds back more, but sounds less in tune.",
        );
        ui.vertical(|ui| {
            ui.add_space(22.0);
            let notches = self.status.meters.mics.iter().flat_map(|m| m.notches).filter(|n| n.0 > 0.0);
            let list: Vec<String> = notches.map(|(hz, db)| format!("{} {db:.0} dB", hertz(hz))).collect();
            let text = if !speakers {
                "Not needed with headphones.".into()
            } else if self.stream.is_none() || list.is_empty() {
                "No howling caught.".into()
            } else {
                format!("Cutting {}", list.join(", "))
            };
            ui.add(Label::new(RichText::new(text).color(c.muted)).wrap());
        });
    }

    fn device_row(&mut self, ui: &mut Ui) -> Option<Action> {
        let c = colors(ui);
        let mut action = None;
        ui.horizontal(|ui| {
            ui.set_min_height(LINE_HEIGHT);
            ui.set_max_width(ROW_WIDTH);
            let mut pick = |ui: &mut Ui, title: &str, list: &[Device], chosen: &mut Option<String>| {
                let label = ui.label(RichText::new(title).color(c.muted));
                let default = list.iter().find(|d| d.is_default).map_or("none found", |d| &d.name);
                let default = format!("System default ({default})");
                let current = match chosen {
                    None => default.clone(),
                    Some(id) => list.iter().find(|d| d.id == *id).map_or("Not connected".into(), |d| d.name.clone()),
                };
                let menu = ComboBox::from_id_salt(title).width(290.0).selected_text(current).show_ui(ui, |ui| {
                    let options = list.iter().map(|d| (Some(d.id.clone()), d.name.clone()));
                    for (id, name) in std::iter::once((None, default)).chain(options) {
                        if choice(ui, *chosen == id, &name) && *chosen != id {
                            *chosen = id;
                            action = Some(Action::DevicesChanged);
                        }
                    }
                });
                menu.response.labelled_by(label.id);
            };
            pick(ui, "Microphone", &self.devices.inputs, &mut self.settings.input);
            pick(ui, "Speakers", &self.devices.outputs, &mut self.settings.output);
            if ui.button("Refresh").on_hover_text("Look for devices again").clicked() {
                action = Some(Action::RefreshDevices);
            }
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                for (theme, name) in [(Theme::Light, "Light"), (Theme::Dark, "Dark")] {
                    if choice(ui, self.settings.theme == theme, name) {
                        self.settings.theme = theme;
                        ui.ctx().set_theme(theme);
                    }
                }
                ui.label(RichText::new("Theme").color(c.muted));
            });
        });
        action
    }

    fn message_row(&mut self, ui: &mut Ui) {
        let c = colors(ui);
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(c.bad));
        } else if let Some(note) = self.note.take_if(|note| note.until > Instant::now()) {
            ui.label(RichText::new(&note.text).color(if note.bad { c.bad } else { c.muted }));
            ui.ctx().request_repaint_after(note.until.saturating_duration_since(Instant::now()));
            self.note = Some(note);
        } else if let Some(stream) = &self.stream {
            let Status { buffered_ms, glitches, load, .. } = self.status;
            let rate = stream.sample_rate as f32 / 1000.0;
            let gaps = if glitches == 1 { "1 gap".into() } else { format!("{glitches} gaps") };
            ui.label(
                RichText::new(format!(
                    "Running at {rate} kHz.  Buffer delay {buffered_ms:.0} ms.  Effects use {:.0}% of the time available.  {gaps} so far.",
                    load * 100.0
                ))
                .color(c.muted),
            );
        } else if self.settings.params.setup.listening == Listening::Speakers {
            ui.label(
                RichText::new("Turn your speakers down before you press Start, then bring them up slowly.")
                    .color(c.muted),
            );
        } else {
            ui.label(RichText::new("Ready.").color(c.muted));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use std::cell::RefCell;
    use std::rc::Rc;

    type Seen = Rc<RefCell<Vec<Action>>>;

    fn harness(view: View) -> (Harness<'static, View>, Seen) {
        let seen = Seen::default();
        let log = seen.clone();
        let harness = Harness::builder().with_size(window(view.settings.advanced)).build_ui_state(
            move |ui, view: &mut View| {
                crate::theme::apply(ui.ctx(), view.settings.theme);
                log.borrow_mut().extend(view.show(ui));
            },
            view,
        );
        (harness, seen)
    }

    fn device(id: &str, is_default: bool) -> Device {
        Device { id: id.into(), name: format!("Device {id}"), is_default }
    }

    fn view() -> View {
        let devices = Devices { inputs: vec![device("a", true), device("b", false)], outputs: vec![device("c", true)] };
        View::new(Settings::default(), devices)
    }

    fn stream() -> Stream {
        Stream {
            input: "Mic".into(),
            output: "Speakers".into(),
            sample_rate: 48_000,
            input_channels: 2,
            input_period: 336,
            output_period: 336,
        }
    }

    #[test]
    fn presets_change_the_sound_but_not_the_room_setup() {
        let (mut ui, _) = harness(view());
        ui.state_mut().settings.params.setup.master_db = -11.0;
        ui.get_by_label("Ballad").click();
        ui.run();
        let ballad = presets().into_iter().find(|p| p.0 == "Ballad").unwrap().1;
        assert_eq!(ui.state().settings.params.sound, ballad);
        assert_eq!(ui.state().settings.params.setup.master_db, -11.0);
    }

    #[test]
    fn a_loaded_sound_takes_over_but_leaves_the_pc_alone() {
        let (mut ui, seen) = harness(view());
        ui.get_by_label("Save").click();
        ui.run();
        ui.get_by_label("Load").click();
        ui.run();
        assert_eq!(*seen.borrow(), [Action::SaveSound, Action::LoadSound]);

        let mine = Settings { theme: Theme::Light, input: Some("b".into()), advanced: true, ..Default::default() };
        ui.state_mut().settings = mine.clone();
        ui.state_mut().settings.params.bypass = true;
        let mut sound = SoundFile { preset: "Rock".into(), params: Default::default() };
        sound.params.sound.echo = 0.77;
        sound.params.setup.key = Some(4);
        sound.params.setup.mics[1].gain_db = 4.0;
        let expected = sound.params;
        // Saved in another room.
        sound.params.setup.listening = Listening::Headphones;
        sound.params.setup.mics = sound.params.setup.mics.map(|mic| ktv_dsp::MicParams { on: !mic.on, ..mic });
        ui.state_mut().use_sound(sound.clone());
        ui.run();
        let now = &ui.state().settings;
        assert_eq!((now.theme, &now.input, now.advanced, now.params.bypass), (mine.theme, &mine.input, true, true));
        assert_eq!((now.params.sound, now.params.setup), (expected.sound, expected.setup));
        assert_eq!(ui.state().sound().preset, "Rock");
        ui.get_by_label("Undo changes");

        // From a version with other presets.
        ui.state_mut().use_sound(SoundFile { preset: "Opera".into(), ..sound });
        assert_eq!(ui.state().settings.preset, "KTV Classic");
    }

    #[test]
    fn a_note_makes_way_after_a_while() {
        let (mut ui, _) = harness(view());
        ui.state_mut().note("Saved \"Friday\".".into(), false);
        ui.step();
        ui.get_by_label("Saved \"Friday\".");
        ui.state_mut().note.as_mut().unwrap().until = Instant::now();
        ui.run();
        assert!(ui.query_by_label("Saved \"Friday\".").is_none());
        ui.get_by_label_contains("Turn your speakers down");
    }

    #[test]
    fn effects_button_shows_the_current_state() {
        let (mut ui, _) = harness(view());
        for (name, on) in [("Effects on", true), ("Effects off", false), ("Effects on", true)] {
            assert_eq!(ui.state().settings.params.bypass, !on);
            let button = ui.get_by_label(name);
            assert_eq!(button.accesskit_node().toggled(), Some(egui::accesskit::Toggled::from(on)), "{name}");
            button.click();
            ui.run();
        }
    }

    #[test]
    fn start_becomes_stop_while_running() {
        let (mut ui, seen) = harness(view());
        ui.get_by_label("Start").click();
        ui.run();
        assert_eq!(*seen.borrow(), [Action::Start]);
        ui.state_mut().stream = Some(stream());
        ui.run();
        ui.get_by_label("Stop").click();
        ui.run();
        assert_eq!(*seen.borrow(), [Action::Start, Action::Stop]);
    }

    #[test]
    fn knobs_answer_to_the_keyboard_and_undo_restores_the_preset() {
        let (mut ui, _) = harness(view());
        let before = ui.state().settings.params.sound;
        ui.get_by_label("Echo level").focus();
        ui.run();
        for _ in 0..5 {
            ui.key_press(egui::Key::ArrowUp);
            ui.run();
        }
        let raised = ui.state().settings.params.sound.echo;
        assert!((raised - before.echo - 0.1).abs() < 0.001, "went from {} to {raised}", before.echo);
        ui.get_by_label("Undo changes").click();
        ui.run();
        assert_eq!(ui.state().settings.params.sound, before);
    }

    #[test]
    fn headphones_turn_the_guard_controls_off() {
        let (mut ui, _) = harness(view());
        ui.get_by_label("Headphones").click();
        ui.run();
        assert_eq!(ui.state().settings.params.setup.listening, Listening::Headphones);
        ui.get_by_label("Not needed with headphones.");
        assert!(ui.get_by_label("Cut howling automatically").accesskit_node().is_disabled());
    }

    #[test]
    fn auto_tune_takes_a_key_and_shows_what_it_hears() {
        let (mut ui, _) = harness(view());
        ui.get_by_label("Off. Turn up Strength, or pick the Auto-Tune sound.");
        ui.get_by_label("Auto-Tune").click();
        ui.run();
        ui.get_by_label("Waiting for a sung note.");
        assert!(ui.get_by_label("Minor").accesskit_node().is_disabled());
        ui.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Song key").click();
        ui.run();
        ui.get_by_label("Bb").click();
        ui.run();
        ui.get_by_label("Minor").click();
        ui.run();
        assert_eq!((ui.state().settings.params.setup.key, ui.state().settings.params.setup.minor), (Some(10), true));
        ui.state_mut().status.meters.mics[0].note = Some(ktv_dsp::tune::Note { sung: 57.23, target: 58.0 });
        ui.run();
        ui.get_by_label("Mic 1: A3 +23 cents, tuned to Bb3");
        // The key belongs to the song, so changing the sound keeps it.
        ui.get_by_label("Ballad").click();
        ui.run();
        assert_eq!(ui.state().settings.params.setup.key, Some(10));
        assert_eq!(ui.state().settings.params.sound.tune, 0.0);
    }

    #[test]
    fn the_light_theme_shows_everywhere_and_is_remembered() {
        let (mut ui, seen) = harness(view());
        assert!(ui.ctx.global_style().visuals.dark_mode);
        ui.get_by_label("Light").click();
        ui.run();
        assert_eq!(ui.state().settings.theme, Theme::Light);
        assert!(!ui.ctx.global_style().visuals.dark_mode);
        ui.get_by_label("Dark").click();
        ui.run();
        assert_eq!(ui.state().settings.theme, Theme::Dark);
        assert!(ui.ctx.global_style().visuals.dark_mode);
        assert!(seen.borrow().is_empty(), "changing the look must not touch the sound");
    }

    #[test]
    fn picking_a_device_is_reported_once() {
        let (mut ui, seen) = harness(view());
        ui.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Microphone").click();
        ui.run();
        ui.get_by_label("Device b").click();
        ui.run();
        assert_eq!(ui.state().settings.input.as_deref(), Some("b"));
        assert_eq!(*seen.borrow(), [Action::DevicesChanged]);
    }

    #[test]
    fn everything_fits_in_a_window_of_any_shape() {
        // Normal, smallest, laptop, wide, tall and very large, in points before zooming.
        let shapes = [None, Some(SMALLEST), Some([1536.0, 784.0]), Some([3440.0, 1400.0]), Some([900.0, 1500.0])];
        for (shape, advanced) in shapes.into_iter().flat_map(|s| [(s, false), (s, true)]) {
            let mut view = view();
            view.stream = Some(stream());
            view.settings.advanced = advanced;
            let (mut ui, _) = harness(view);
            let size = vec2(0.0, 0.0) + shape.unwrap_or(window(advanced)).into();
            let zoom = zoom_for(size, advanced);
            // The test harness adds a margin of its own around the page.
            let margin = vec2(8.0, 8.0);
            ui.set_size(size / zoom + margin * 2.0);
            ui.run();
            let page = egui::Rect::from_min_size(margin.to_pos2(), size / zoom);
            let place = |label: &str| {
                let rect = ui.get_by_label(label).rect();
                assert!(page.shrink(8.0).contains_rect(rect), "{size:?}, advanced {advanced}: '{label}' at {rect:?}");
                rect
            };
            for label in ["Load", "Volume", "Strength", "Pitch shift", "Room tone", "Refresh", "Mic 2 gain"] {
                place(label);
            }
            let message = ui.get_by_label_contains("Running at 48 kHz").rect();
            assert!(page.shrink(8.0).contains_rect(message), "{size:?}, advanced {advanced}: last line at {message:?}");
            // Nothing leans to one side of a wide window.
            let (left, right) = (place("Sound").left() - page.left(), page.right() - place("Effects on").right());
            assert!((left - right).abs() < 2.0, "{size:?}: {left} on the left, {right} on the right");
        }
        assert_eq!(zoom_for(window(false).into(), false), 1.0);
        assert_eq!(zoom_for(egui::Vec2::from(window(true)) * 1.5, true), 1.5);
    }

    fn drag(ui: &mut Harness<View>, from: egui::Pos2, by: egui::Vec2) {
        ui.drag_at(from);
        ui.run();
        // The first bit only tells a drag from a click.
        for part in 1..=10 {
            ui.hover_at(from + by * part as f32 / 10.0);
            ui.run();
        }
        ui.drop_at(from + by);
        ui.run();
    }

    #[test]
    fn advanced_bands_move_every_way_and_simple_ones_only_up_and_down() {
        let (mut ui, _) = harness(view());
        let before = ui.state().settings.params.sound.eq;
        let handle = ui.get_by_label("EQ 1 kHz").rect().center();
        drag(&mut ui, handle, vec2(20.0, -20.0));
        let simple = ui.state().settings.params.sound.eq;
        assert!(simple[3].db > 2.0 && simple[3].hz == before[3].hz, "{:?}", simple[3]);

        ui.get_by_label("Advanced").click();
        ui.run();
        assert_eq!(ui.state().settings.params.sound.eq, simple, "opening it must not change the sound");
        ui.set_size(window(true).into());
        ui.run();
        let handle = ui.get_by_label("EQ 2 kHz").rect().center();
        drag(&mut ui, handle, vec2(60.0, 30.0));
        let band = ui.state().settings.params.sound.eq[4];
        assert!(band.db < -2.0 && band.hz > 2300.0, "{band:?}");
        // Touching a band picks it, so the knobs belong to it now.
        assert_eq!(ui.state().band, 4);
        ui.get_by_label("Width").focus();
        ui.run();
        ui.key_press(egui::Key::ArrowDown);
        ui.run();
        assert!(ui.state().settings.params.sound.eq[4].octaves < band.octaves);

        // Going back keeps the sound, and the moved band stays visible.
        let shaped = ui.state().settings.params.sound.eq;
        ui.get_by_label("Advanced").click();
        ui.run();
        assert_eq!(ui.state().settings.params.sound.eq, shaped);
        ui.get_by_label(&format!("EQ {}", pitch(shaped[4].hz)));
    }

    #[test]
    fn shelves_have_no_width_and_flatten_clears_every_band() {
        let mut view = view();
        view.settings.advanced = true;
        let (mut ui, _) = harness(view);
        ui.get_by_label("8").click();
        ui.run();
        ui.get_by_label("High shelf");
        assert!(ui.get_by_label("Width").accesskit_node().is_disabled());
        ui.get_by_label("Flatten").click();
        ui.run();
        assert!(ui.state().settings.params.sound.eq.iter().all(|band| band.db == 0.0));
    }
}
