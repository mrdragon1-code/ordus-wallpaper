// In release non apre la console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs;
use std::process::Command;
use std::time::{Duration, SystemTime};

use eframe::egui;
use ordus_core::{APP_NAME, BUILTIN_SHADERS, BatteryPolicy, Config, config_path, custom_shaders, error_path, shaders_dir};

const REFRESH: Duration = Duration::from_secs(1);

struct SettingsApp {
    config: Config,
    custom: Vec<String>,
    shader_error: String,
    status: String,
    /// Data dell'ultimo salvataggio visto, per accorgersi di modifiche fatte da altri (per esempio dalla tray).
    seen_mtime: Option<SystemTime>,
}

fn config_mtime() -> Option<SystemTime> {
    fs::metadata(config_path().ok()?).ok()?.modified().ok()
}

impl SettingsApp {
    fn new() -> Self {
        let config = Config::load().unwrap_or_default();
        Self {
            config,
            custom: custom_shaders(),
            shader_error: String::new(),
            status: String::new(),
            seen_mtime: config_mtime(),
        }
    }

    fn save(&mut self) {
        self.config = self.config.clone().sanitized();
        self.status = match self.config.save() {
            Ok(()) => "Modifiche applicate".to_owned(),
            Err(err) => format!("Impossibile salvare: {err:#}"),
        };
        self.seen_mtime = config_mtime();
    }

    /// Rilegge ciÃ² che puÃ² cambiare fuori dalla finestra: configurazione, errori dello shader, elenco degli shader.
    fn refresh(&mut self) {
        let mtime = config_mtime();
        if mtime != self.seen_mtime {
            self.seen_mtime = mtime;
            if let Ok(config) = Config::load() {
                self.config = config;
            }
        }
        self.custom = custom_shaders();
        self.shader_error = error_path().ok().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
    }

    fn shader_label(&self) -> String {
        match BUILTIN_SHADERS.iter().find(|s| s.id == self.config.shader) {
            Some(builtin) => builtin.label.to_owned(),
            None => self.config.shader.clone(),
        }
    }
}

fn battery_label(policy: BatteryPolicy) -> &'static str {
    match policy {
        BatteryPolicy::Ignore => "Nessuna limitazione",
        BatteryPolicy::Halve => "Dimezza i fotogrammi",
        BatteryPolicy::Pause => "Ferma lo sfondo",
    }
}

impl eframe::App for SettingsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(REFRESH);
        self.refresh();

        let mut changed = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading(APP_NAME);
            ui.add_space(8.0);

            ui.strong("Sfondo");
            egui::ComboBox::from_label("Shader").selected_text(self.shader_label()).show_ui(ui, |ui| {
                for builtin in BUILTIN_SHADERS {
                    changed |= ui.selectable_value(&mut self.config.shader, builtin.id.to_owned(), builtin.label).changed();
                }
                if !self.custom.is_empty() {
                    ui.separator();
                }
                for name in &self.custom {
                    changed |= ui.selectable_value(&mut self.config.shader, name.clone(), name).changed();
                }
            });
            if ui.button("Apri cartella degli shader personalizzati").clicked()
                && let Ok(dir) = shaders_dir()
            {
                let _ = Command::new("explorer").arg(dir).spawn();
            }
            ui.small("Aggiungi un file .wgsl con una funzione shade(pixel) per usare un tuo shader.");
            if !self.shader_error.trim().is_empty() {
                ui.add_space(4.0);
                ui.colored_label(egui::Color32::LIGHT_RED, format!("Errore: {}", self.shader_error.trim()));
            }

            ui.add_space(12.0);
            ui.strong("Prestazioni");
            changed |= ui.add(egui::Slider::new(&mut self.config.fps, Config::FPS_RANGE).text("Fotogrammi al secondo")).changed();
            let mut percent = (self.config.render_scale * 100.0).round();
            let percent_range = (Config::SCALE_RANGE.start() * 100.0)..=(Config::SCALE_RANGE.end() * 100.0);
            if ui.add(egui::Slider::new(&mut percent, percent_range).suffix("%").text("Risoluzione")).changed() {
                self.config.render_scale = percent / 100.0;
                changed = true;
            }
            ui.small("Valori piÃ¹ bassi consumano meno GPU; lo sfondo viene poi ingrandito.");

            ui.add_space(12.0);
            ui.strong("Pausa automatica");
            changed |= ui.checkbox(&mut self.config.pause_on_fullscreen, "Con app o giochi a schermo intero").changed();
            changed |= ui.checkbox(&mut self.config.pause_when_covered, "Quando una finestra copre il desktop").changed();
            egui::ComboBox::from_label("A batteria").selected_text(battery_label(self.config.on_battery)).show_ui(ui, |ui| {
                for policy in [BatteryPolicy::Ignore, BatteryPolicy::Halve, BatteryPolicy::Pause] {
                    changed |= ui.selectable_value(&mut self.config.on_battery, policy, battery_label(policy)).changed();
                }
            });

            ui.add_space(12.0);
            ui.strong("Generale");
            changed |= ui.checkbox(&mut self.config.paused, "Metti in pausa lo sfondo").changed();
            changed |= ui.checkbox(&mut self.config.autostart, "Avvia con Windows").changed();

            ui.add_space(12.0);
            if ui.button("Ripristina impostazioni predefinite").clicked() {
                self.config = Config::default();
                changed = true;
            }
            if !self.status.is_empty() {
                ui.add_space(4.0);
                ui.small(&self.status);
            }
        });

        if changed {
            self.save();
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title(format!("{APP_NAME} - Impostazioni")).with_inner_size([440.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(APP_NAME, options, Box::new(|_cc| Ok(Box::new(SettingsApp::new()))))
}

