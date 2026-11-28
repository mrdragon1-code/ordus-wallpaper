// In release non apre la console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod availability;
mod import;
mod library;
mod settings;
mod theme;
mod thumbnails;

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, LayerId, Order, RichText, Stroke};
use ordus_core::library::{LibraryItem, load_all};
use ordus_core::{APP_NAME, Config, config_path, custom_shaders, data_dir, error_path, shaders_dir};
use ordus_desktop::is_instance_running;

use availability::Availability;
use import::{ImportEvent, Importer};
use library::{Action, Entry, LibraryView};
use thumbnails::Thumbnails;

const REFRESH: Duration = Duration::from_secs(1);
/// Formati che l'importazione sa leggere.
const IMPORT_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "bmp", "webp", "gif", "mp4", "m4v", "mov", "wmv", "avi", "mkv", "webm"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Library,
    Performance,
    General,
}

struct SettingsApp {
    config: Config,
    /// Data dell'ultimo salvataggio visto, per accorgersi di modifiche fatte da altri (per esempio dalla tray).
    seen_mtime: Option<SystemTime>,
    page: Page,
    items: Vec<LibraryItem>,
    entries: Vec<Entry>,
    custom: Vec<String>,
    shader_error: String,
    wallpaper_running: bool,
    messages: Vec<String>,
    last_refresh: Instant,
    thumbnails: Thumbnails,
    availability: Availability,
    importer: Importer,
    view: LibraryView,
}

fn config_mtime() -> Option<SystemTime> {
    fs::metadata(config_path().ok()?).ok()?.modified().ok()
}

fn open_in_explorer(arg: impl AsRef<std::ffi::OsStr>) {
    let _ = Command::new("explorer").arg(arg).spawn();
}

impl SettingsApp {
    fn new() -> Self {
        let mut app = Self {
            config: Config::load().unwrap_or_default(),
            seen_mtime: config_mtime(),
            page: Page::Library,
            items: Vec::new(),
            entries: Vec::new(),
            custom: Vec::new(),
            shader_error: String::new(),
            wallpaper_running: true,
            messages: Vec::new(),
            last_refresh: Instant::now(),
            thumbnails: Thumbnails::default(),
            availability: Availability::new(),
            importer: Importer::default(),
            view: LibraryView::default(),
        };
        app.refresh();
        app
    }

    fn rebuild_entries(&mut self) {
        let availability = &self.availability;
        self.entries = library::entries(&self.items, &self.custom, |id| availability.is_missing(id));
    }

    /// Rilegge ciò che può cambiare fuori dalla finestra: configurazione, libreria, errori, stato dello sfondo.
    fn refresh(&mut self) {
        self.last_refresh = Instant::now();
        let mtime = config_mtime();
        if mtime != self.seen_mtime {
            self.seen_mtime = mtime;
            if let Ok(config) = Config::load() {
                self.config = config;
            }
        }
        self.items = load_all();
        self.custom = custom_shaders();
        // L'esito arriva dal thread di controllo: il prossimo giro lo troverà pronto.
        self.availability.request(&self.items);
        self.rebuild_entries();
        self.shader_error = error_path().ok().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
        self.wallpaper_running = is_instance_running();
    }

    fn save_config(&mut self) {
        self.config = self.config.clone().sanitized();
        match self.config.save() {
            Ok(()) => self.seen_mtime = config_mtime(),
            Err(err) => self.messages.push(format!("Impossibile salvare le impostazioni: {err:#}")),
        }
    }

    fn start_import(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let existing: HashSet<PathBuf> = self.items.iter().map(|item| item.path.clone()).collect();
        self.importer.start(ctx, paths, &existing);
        self.page = Page::Library;
    }

    fn pick_files(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title("Scegli foto, GIF o video da aggiungere")
            .add_filter("Foto, GIF e video", IMPORT_EXTENSIONS)
            .pick_files();
        if let Some(paths) = picked {
            self.start_import(ctx, paths);
        }
    }

    fn apply(&mut self, key: &str) {
        match key.strip_prefix("shader:") {
            Some(shader) => {
                self.config.active.clear();
                self.config.shader = shader.to_owned();
            }
            None => self.config.active = key.to_owned(),
        }
        self.save_config();
    }

    fn remove(&mut self, id: &str) {
        // Prima si libera lo sfondo attivo: così lo sfondo in esecuzione non vede sparire i file in uso.
        if self.config.active == id {
            self.config.active.clear();
            self.save_config();
        }
        match LibraryItem::load(id).and_then(|item| item.remove()) {
            Ok(()) => {
                self.thumbnails.forget(id);
                self.view.clear_selection();
                self.refresh();
            }
            Err(err) => self.messages.push(format!("Impossibile rimuovere lo sfondo: {err:#}")),
        }
    }

    fn update_item(&mut self, id: &str, change: impl FnOnce(&mut LibraryItem)) {
        let result = LibraryItem::load(id).and_then(|mut item| {
            change(&mut item);
            item.save()
        });
        match result {
            Ok(()) => self.refresh(),
            Err(err) => self.messages.push(format!("Impossibile salvare lo sfondo: {err:#}")),
        }
    }

    fn handle(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Add => self.pick_files(ctx),
                Action::Apply(key) => self.apply(&key),
                Action::Remove(id) => self.remove(&id),
                Action::Rename { id, title } => self.update_item(&id, |item| item.title = title),
                Action::SetFit { id, fit } => self.update_item(&id, |item| item.fit = fit),
                Action::RevealFile(path) => open_in_explorer(format!("/select,{}", path.display())),
                Action::OpenShadersFolder => {
                    if let Ok(dir) = shaders_dir() {
                        open_in_explorer(dir);
                    }
                }
            }
        }
    }

    fn collect_import_results(&mut self) {
        for event in self.importer.poll() {
            match event {
                ImportEvent::Added(item) => {
                    self.view.select(item.id.clone());
                    self.items.insert(0, item);
                    self.rebuild_entries();
                }
                ImportEvent::Failed { name, reason } => self.messages.push(format!("{name}: {reason}")),
            }
        }
    }

    fn nav(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new("Ordus").size(22.0).strong().color(theme::ACCENT));
        ui.label(RichText::new("Wallpaper").color(theme::TEXT_DIM));
        ui.add_space(16.0);
        for (page, label) in [(Page::Library, "Libreria"), (Page::Performance, "Prestazioni"), (Page::General, "Generale")] {
            let button = egui::Button::selectable(self.page == page, RichText::new(label).size(16.0))
                .min_size(egui::vec2(ui.available_width(), 38.0));
            if ui.add(button).clicked() {
                self.page = page;
            }
        }
    }

    /// Avvisi in cima alla pagina: sfondo non in esecuzione, errori di caricamento, importazioni fallite.
    fn banners(&mut self, ui: &mut egui::Ui) {
        let mut start_wallpaper = false;
        let mut clear_messages = false;
        let show_banner = !self.wallpaper_running || !self.shader_error.trim().is_empty() || !self.messages.is_empty();
        if !show_banner {
            return;
        }
        egui::Panel::top("banners")
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(22, 10)))
            .show(ui, |ui| {
                if !self.wallpaper_running {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Lo sfondo non è in esecuzione: le modifiche si applicano all'avvio.").color(theme::TEXT_DIM));
                        if ui.button("Avvia").clicked() {
                            start_wallpaper = true;
                        }
                    });
                }
                if !self.shader_error.trim().is_empty() {
                    ui.colored_label(theme::DANGER, format!("Lo sfondo non si è caricato: {}", self.shader_error.trim()));
                }
                if !self.messages.is_empty() {
                    for message in &self.messages {
                        ui.colored_label(theme::DANGER, message);
                    }
                    if ui.small_button("Nascondi").clicked() {
                        clear_messages = true;
                    }
                }
            });
        if start_wallpaper
            && let Ok(exe) = std::env::current_exe()
        {
            let _ = Command::new(exe.with_file_name("ordus-wallpaper.exe")).spawn();
        }
        if clear_messages {
            self.messages.clear();
        }
    }
}

impl eframe::App for SettingsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(REFRESH);
        if self.last_refresh.elapsed() >= REFRESH {
            self.refresh();
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|file| file.path().to_owned()).collect());
        if !dropped.is_empty() {
            self.start_import(&ctx, dropped);
        }
        self.collect_import_results();
        if self.availability.poll() {
            self.rebuild_entries();
        }

        egui::Panel::left("nav")
            .exact_size(200.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::same(16)))
            .show(ui, |ui| self.nav(ui));

        self.banners(ui);

        let mut changed = false;
        let mut open_data_folder = false;
        match self.page {
            Page::Library => {
                let actions = self.view.show(ui, &self.entries, &self.config, &mut self.thumbnails, self.importer.is_busy());
                self.handle(&ctx, actions);
            }
            Page::Performance | Page::General => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(theme::BACKGROUND).inner_margin(egui::Margin::same(22)))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                            if self.page == Page::Performance {
                                changed = settings::performance(ui, &mut self.config);
                            } else {
                                changed = settings::general(ui, &mut self.config, &mut open_data_folder);
                            }
                        });
                    });
            }
        }
        if changed {
            self.save_config();
        }
        if open_data_folder && let Ok(dir) = data_dir() {
            open_in_explorer(dir);
        }

        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            drop_overlay(&ctx);
        }
    }
}

fn drop_overlay(ctx: &egui::Context) {
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("drop_overlay")));
    let screen = ctx.content_rect();
    painter.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(200));
    painter.rect_stroke(screen.shrink(18.0), CornerRadius::same(14), Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
    painter.text(screen.center(), Align2::CENTER_CENTER, "Rilascia per aggiungere alla libreria", FontId::proportional(24.0), theme::TEXT);
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("{APP_NAME} - Impostazioni"))
            .with_inner_size([1040.0, 680.0])
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(SettingsApp::new()))
        }),
    )
}
