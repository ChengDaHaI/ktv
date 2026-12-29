// Release builds open without a console window behind them.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod live;
mod settings;
mod theme;
mod view;
mod widgets;

use eframe::egui;
use ktv_audio::{Config, Session};
use ktv_dsp::{Detail, Spectrum};
use settings::Settings;
use std::time::{Duration, Instant};
use view::{Action, View};

const FRAME: Duration = Duration::from_millis(33);
/// While the spectrum and its sparkles move.
const SMOOTH_FRAME: Duration = Duration::from_millis(16);
const SAVE_AFTER: Duration = Duration::from_secs(1);

struct App {
    view: View,
    session: Option<Session>,
    spectrum: Option<Spectrum>,
    sent: ktv_dsp::Params,
    saved: Settings,
    changed_at: Instant,
    last_frame: Instant,
    /// Pictures drawn, up to the one that repeats the title bar color.
    drawn: u8,
    zoomed: bool,
}

impl App {
    fn new(ctx: &egui::Context, settings: Settings) -> Self {
        theme::apply(ctx, settings.theme);
        // The window sets the zoom, so the usual shortcuts would only fight it.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        let mut view = View::new(settings.clone(), Default::default());
        match ktv_audio::devices() {
            Ok(devices) => view.devices = devices,
            Err(e) => view.error = Some(e),
        }
        Self {
            sent: settings.params,
            saved: settings,
            view,
            session: None,
            spectrum: None,
            changed_at: Instant::now(),
            last_frame: Instant::now(),
            drawn: 0,
            zoomed: false,
        }
    }

    /// Makes everything grow and shrink with the window.
    fn zoom_with_window(&mut self, ctx: &egui::Context) {
        let now = ctx.zoom_factor();
        let zoom = view::zoom_for(ctx.content_rect().size() * now, self.view.settings.advanced);
        if (zoom / now - 1.0).abs() > 0.001 {
            ctx.set_zoom_factor(zoom);
            self.zoomed = true;
        } else if std::mem::take(&mut self.zoomed) {
            // The first picture after a change still assumes the old window size.
            ctx.request_repaint();
        }
    }

    /// Windows does not repaint a title bar whose color was set before the window showed.
    /// It does for a later change, so this switches to the other color and back.
    fn repeat_title_bar_color(&mut self, ctx: &egui::Context) {
        const AWAY: u8 = 3;
        const BACK: u8 = 8;
        let dark = ctx.global_style().visuals.dark_mode;
        if self.drawn == 0 && ctx.system_theme().is_some_and(|system| dark == (system == egui::Theme::Dark)) {
            // The window opened in the right color.
            self.drawn = BACK;
        }
        if self.drawn < BACK {
            self.drawn += 1;
            ctx.request_repaint();
            if self.drawn == AWAY || self.drawn == BACK {
                let dark = dark == (self.drawn == BACK);
                let theme = if dark { egui::SystemTheme::Dark } else { egui::SystemTheme::Light };
                ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(theme));
            }
        }
    }

    fn start(&mut self) {
        let settings = &self.view.settings;
        let config = Config { input: settings.input.clone(), output: settings.output.clone() };
        match Session::start(config, settings.params, false) {
            Ok(session) => {
                self.sent = settings.params;
                self.view.stream = Some(session.stream.clone());
                self.view.error = None;
                self.spectrum = Some(Spectrum::new(session.stream.sample_rate as f32, Detail::NORMAL));
                self.session = Some(session);
            }
            Err(e) => self.view.error = Some(e),
        }
    }

    fn stop(&mut self) {
        self.session = None;
        self.spectrum = None;
        self.view.voice.clear();
        self.view.stream = None;
        self.view.update_status(Default::default(), f32::INFINITY);
    }

    fn handle(&mut self, action: Action) {
        match action {
            Action::Start => self.start(),
            Action::Stop => self.stop(),
            Action::DevicesChanged if self.session.is_some() => {
                self.stop();
                self.start();
            }
            Action::DevicesChanged => {}
            Action::RefreshDevices => match ktv_audio::devices() {
                Ok(devices) => {
                    self.view.devices = devices;
                    self.view.error = None;
                }
                Err(e) => self.view.error = Some(e),
            },
        }
    }

    fn save(&mut self) {
        // Losing a setting is not worth interrupting the singing for.
        _ = self.view.settings.save();
        self.saved = self.view.settings.clone();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let dt = self.last_frame.elapsed().as_secs_f32();
        self.last_frame = Instant::now();
        self.repeat_title_bar_color(ui.ctx());
        self.zoom_with_window(ui.ctx());
        if let Some(session) = &self.session {
            let status = session.status();
            if let Some(reason) = session.failure() {
                self.stop();
                self.view.error = Some(reason);
            } else {
                self.view.update_status(status, dt);
                if let Some(spectrum) = &mut self.spectrum {
                    let big = self.view.settings.advanced;
                    spectrum.set_detail(if big { Detail::FINE } else { Detail::NORMAL });
                    spectrum.update(session.scope(), dt);
                    self.view.voice.update(spectrum.levels(), dt);
                }
            }
            ui.ctx().request_repaint_after(if self.view.voice.is_lively() { SMOOTH_FRAME } else { FRAME });
        }

        let before = self.view.settings.clone();
        if let Some(action) = self.view.show(ui) {
            self.handle(action);
            ui.ctx().request_repaint();
        }

        let params = self.view.settings.params;
        if let Some(session) = &self.session
            && params != self.sent
        {
            session.set_params(params);
            self.sent = params;
        }
        if self.view.settings != before {
            self.changed_at = Instant::now();
        }
        if self.view.settings != self.saved {
            if self.changed_at.elapsed() >= SAVE_AFTER {
                self.save();
            } else {
                ui.ctx().request_repaint_after(SAVE_AFTER);
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if self.view.settings != self.saved {
            self.save();
        }
    }
}

fn main() -> eframe::Result {
    let settings = Settings::load();
    let viewport = egui::ViewportBuilder::default()
        .with_title("KTV")
        .with_inner_size(view::window(settings.advanced))
        .with_min_inner_size(view::SMALLEST);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("KTV", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, settings)))))
}
