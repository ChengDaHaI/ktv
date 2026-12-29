// Release builds open without a console window behind them.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod settings;
mod theme;
mod view;
mod widgets;

use eframe::egui;
use ktv_audio::{Config, Session};
use settings::Settings;
use std::time::{Duration, Instant};
use view::{Action, View};

const FRAME: Duration = Duration::from_millis(33);
const SAVE_AFTER: Duration = Duration::from_secs(1);

struct App {
    view: View,
    session: Option<Session>,
    sent: ktv_dsp::Params,
    saved: Settings,
    changed_at: Instant,
    last_frame: Instant,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let settings = Settings::load();
        theme::apply(ctx, settings.theme);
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
            changed_at: Instant::now(),
            last_frame: Instant::now(),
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
                self.session = Some(session);
            }
            Err(e) => self.view.error = Some(e),
        }
    }

    fn stop(&mut self) {
        self.session = None;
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
        if let Some(session) = &self.session {
            let status = session.status();
            if let Some(reason) = session.failure() {
                self.stop();
                self.view.error = Some(reason);
            } else {
                self.view.update_status(status, dt);
            }
            ui.ctx().request_repaint_after(FRAME);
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
    let viewport = egui::ViewportBuilder::default()
        .with_title("KTV")
        .with_inner_size(view::WINDOW)
        .with_min_inner_size([720.0, 480.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("KTV", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))))
}
