//! Pagine «Prestazioni» e «Generale». Ogni funzione restituisce `true` se qualcosa è cambiato.

use eframe::egui::{self, Align, CornerRadius, Layout, RichText, Stroke};
use ordus_core::{BatteryPolicy, Config};

use crate::theme;

fn section(ui: &mut egui::Ui, title: &str, hint: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(17.0).strong());
            if !hint.is_empty() {
                ui.label(RichText::new(hint).color(theme::TEXT_DIM));
            }
            ui.add_space(4.0);
            add(ui);
        });
}

fn battery_label(policy: BatteryPolicy) -> &'static str {
    match policy {
        BatteryPolicy::Ignore => "Nessuna limitazione",
        BatteryPolicy::Halve => "Dimezza i fotogrammi",
        BatteryPolicy::Pause => "Ferma lo sfondo",
    }
}

pub fn performance(ui: &mut egui::Ui, config: &mut Config) -> bool {
    let mut changed = false;
    ui.heading("Prestazioni");
    section(ui, "Fluidità e qualità", "Valori più bassi consumano meno CPU e GPU. Le foto non sono interessate.", |ui| {
        changed |= ui.add(egui::Slider::new(&mut config.fps, Config::FPS_RANGE).text("Fotogrammi al secondo")).changed();
        let mut percent = (config.render_scale * 100.0).round();
        let range = (Config::SCALE_RANGE.start() * 100.0)..=(Config::SCALE_RANGE.end() * 100.0);
        if ui.add(egui::Slider::new(&mut percent, range).suffix("%").text("Risoluzione degli shader")).changed() {
            config.render_scale = percent / 100.0;
            changed = true;
        }
    });
    section(ui, "Pausa automatica", "Quando lo sfondo non si vede, smette di disegnare e non usa risorse.", |ui| {
        changed |= ui.checkbox(&mut config.pause_on_fullscreen, "Con app o giochi a schermo intero").changed();
        changed |= ui.checkbox(&mut config.pause_when_covered, "Quando una finestra copre il desktop").changed();
        ui.add_space(4.0);
        ui.label("Quando il computer va a batteria");
        egui::ComboBox::from_id_salt("battery").selected_text(battery_label(config.on_battery)).show_ui(ui, |ui| {
            for policy in [BatteryPolicy::Ignore, BatteryPolicy::Halve, BatteryPolicy::Pause] {
                changed |= ui.selectable_value(&mut config.on_battery, policy, battery_label(policy)).changed();
            }
        });
    });
    changed
}

/// `open_data_folder` viene impostato se l'utente chiede di aprire la cartella dei dati.
pub fn general(ui: &mut egui::Ui, config: &mut Config, open_data_folder: &mut bool) -> bool {
    let mut changed = false;
    ui.heading("Generale");
    section(ui, "Avvio e pausa", "", |ui| {
        changed |= ui.checkbox(&mut config.paused, "Metti in pausa lo sfondo").changed();
        changed |= ui.checkbox(&mut config.autostart, "Avvia Ordus Wallpaper con Windows").changed();
    });
    section(ui, "Dati dell'app", "Impostazioni, libreria, shader personalizzati e registro degli errori.", |ui| {
        if ui.button("Apri la cartella dei dati").clicked() {
            *open_data_folder = true;
        }
        ui.add_space(4.0);
        if ui.button("Ripristina le impostazioni predefinite").clicked() {
            // Lo sfondo scelto resta: si azzerano solo prestazioni e pause.
            let defaults = Config { shader: config.shader.clone(), active: config.active.clone(), ..Config::default() };
            if *config != defaults {
                *config = defaults;
                changed = true;
            }
        }
    });
    ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
        ui.label(RichText::new(format!("Ordus Wallpaper {}", env!("CARGO_PKG_VERSION"))).color(theme::TEXT_DIM));
    });
    changed
}
