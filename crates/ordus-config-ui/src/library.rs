//! Vista «Libreria»: griglia di card con miniature, filtri, ricerca e pannello dei dettagli.

use std::path::PathBuf;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Layout, RichText, Sense, Stroke, StrokeKind, TextEdit,
    TextStyle, vec2,
};
use ordus_core::library::{Fit, Kind, LibraryItem};
use ordus_core::{BUILTIN_SHADERS, Config};

use crate::theme;
use crate::thumbnails::Thumbnails;

const CARD_MIN_WIDTH: f32 = 210.0;
const CARD_GAP: f32 = 14.0;
const CARD_PADDING: f32 = 7.0;
const DETAILS_WIDTH: f32 = 320.0;

/// Voce mostrata nella griglia: uno sfondo della libreria oppure uno shader.
pub enum Entry {
    /// Sfondo della libreria; il secondo campo è `true` se il file originale non esiste più.
    Media(LibraryItem, bool),
    Shader { id: String, label: String, builtin: bool },
}

impl Entry {
    /// Chiave univoca: l'id dello sfondo, oppure `shader:<id>`.
    pub fn key(&self) -> String {
        match self {
            Self::Media(item, _) => item.id.clone(),
            Self::Shader { id, .. } => format!("shader:{id}"),
        }
    }

    fn title(&self) -> &str {
        match self {
            Self::Media(item, _) => &item.title,
            Self::Shader { label, .. } => label,
        }
    }

    fn badge(&self) -> &'static str {
        match self {
            Self::Media(item, _) => item.kind.label(),
            Self::Shader { .. } => "Shader",
        }
    }

    fn is_missing(&self) -> bool {
        matches!(self, Self::Media(_, true))
    }

    fn is_active(&self, config: &Config) -> bool {
        match self {
            Self::Media(item, _) => config.active == item.id,
            Self::Shader { id, .. } => config.active.is_empty() && config.shader == *id,
        }
    }
}

/// Tutte le voci disponibili: sfondi della libreria, poi shader inclusi e personalizzati.
pub fn entries(items: &[LibraryItem], custom_shaders: &[String], is_missing: impl Fn(&str) -> bool) -> Vec<Entry> {
    let media = items.iter().map(|item| Entry::Media(item.clone(), is_missing(&item.id)));
    let builtin = BUILTIN_SHADERS.iter().map(|s| Entry::Shader { id: s.id.into(), label: s.label.into(), builtin: true });
    let custom = custom_shaders.iter().map(|name| Entry::Shader { id: name.clone(), label: name.clone(), builtin: false });
    media.chain(builtin).chain(custom).collect()
}

pub enum Action {
    /// Apre il selettore di file.
    Add,
    Apply(String),
    Remove(String),
    Rename { id: String, title: String },
    SetFit { id: String, fit: Fit },
    RevealFile(PathBuf),
    OpenShadersFolder,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Picture,
    Gif,
    Video,
    Shader,
}

impl Filter {
    const ALL: [Filter; 5] = [Filter::All, Filter::Picture, Filter::Gif, Filter::Video, Filter::Shader];

    fn label(self) -> &'static str {
        match self {
            Self::All => "Tutti",
            Self::Picture => "Foto",
            Self::Gif => "GIF",
            Self::Video => "Video",
            Self::Shader => "Shader",
        }
    }

    fn matches(self, entry: &Entry) -> bool {
        match (self, entry) {
            (Self::All, _) => true,
            (Self::Picture, Entry::Media(item, _)) => item.kind == Kind::Picture,
            (Self::Gif, Entry::Media(item, _)) => item.kind == Kind::Gif,
            (Self::Video, Entry::Media(item, _)) => item.kind == Kind::Video,
            (Self::Shader, Entry::Shader { .. }) => true,
            _ => false,
        }
    }
}

pub struct LibraryView {
    search: String,
    filter: Filter,
    selected: Option<String>,
    /// Il pulsante «Rimuovi» chiede una seconda pressione per confermare.
    confirm_remove: bool,
    title_buffer: String,
    /// Titolo che aveva lo sfondo quando si è aperto il campo del nome: serve a capire se è stato modificato.
    title_original: String,
    title_for: Option<String>,
}

impl Default for LibraryView {
    fn default() -> Self {
        Self {
            search: String::new(),
            filter: Filter::All,
            selected: None,
            confirm_remove: false,
            title_buffer: String::new(),
            title_original: String::new(),
            title_for: None,
        }
    }
}

impl LibraryView {
    pub fn select(&mut self, key: String) {
        self.selected = Some(key);
        self.confirm_remove = false;
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.confirm_remove = false;
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        entries: &[Entry],
        config: &Config,
        thumbnails: &mut Thumbnails,
        importing: bool,
    ) -> Vec<Action> {
        let mut actions = Vec::new();

        // Se la voce selezionata è sparita (rimossa altrove) si chiude il pannello.
        if self.selected.as_ref().is_some_and(|key| !entries.iter().any(|e| e.key() == *key)) {
            self.clear_selection();
        }
        // Se si passa a un'altra voce (o si chiude il pannello) mentre il nome era in modifica, la modifica
        // non va persa: si salva per la voce precedente, se esiste ancora.
        if let Some(previous) = self.title_for.clone()
            && self.selected.as_deref() != Some(previous.as_str())
        {
            let title = self.title_buffer.trim();
            if !title.is_empty() && title != self.title_original && entries.iter().any(|e| e.key() == previous) {
                actions.push(Action::Rename { id: previous, title: title.to_owned() });
            }
            self.title_for = None;
        }
        let selected = self.selected.as_ref().and_then(|key| entries.iter().find(|e| e.key() == *key));

        if let Some(entry) = selected {
            egui::Panel::right("details")
                .exact_size(DETAILS_WIDTH)
                .resizable(false)
                .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::same(18)))
                .show(ui, |ui| self.details(ui, entry, config, thumbnails, &mut actions));
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BACKGROUND).inner_margin(egui::Margin::same(22)))
            .show(ui, |ui| {
                self.header(ui, entries, importing, &mut actions);
                ui.add_space(4.0);
                self.grid(ui, entries, config, thumbnails, &mut actions);
            });
        actions
    }

    fn header(&mut self, ui: &mut egui::Ui, entries: &[Entry], importing: bool, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.heading("Libreria");
            if importing {
                ui.spinner();
                ui.label(RichText::new("Importazione in corso…").color(theme::TEXT_DIM));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add = egui::Button::new(RichText::new("Aggiungi file…").strong().color(theme::ACCENT_TEXT)).fill(theme::ACCENT);
                if ui.add(add).on_hover_text("Scegli foto, GIF o video (puoi anche trascinarli nella finestra)").clicked() {
                    actions.push(Action::Add);
                }
                ui.add(TextEdit::singleline(&mut self.search).hint_text("Cerca per nome").desired_width(200.0));
            });
        });
        ui.horizontal_wrapped(|ui| {
            for filter in Filter::ALL {
                let count = entries.iter().filter(|e| filter.matches(e)).count();
                if ui.selectable_label(self.filter == filter, format!("{} ({count})", filter.label())).clicked() {
                    self.filter = filter;
                }
            }
        });
    }

    fn grid(&mut self, ui: &mut egui::Ui, entries: &[Entry], config: &Config, thumbnails: &mut Thumbnails, actions: &mut Vec<Action>) {
        let query = self.search.trim().to_lowercase();
        let visible: Vec<&Entry> = entries
            .iter()
            .filter(|e| self.filter.matches(e) && (query.is_empty() || e.title().to_lowercase().contains(&query)))
            .collect();
        let has_media = entries.iter().any(|e| matches!(e, Entry::Media(..)));

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if !has_media && matches!(self.filter, Filter::All | Filter::Picture | Filter::Gif | Filter::Video) {
                empty_state(ui, actions);
            }
            if visible.is_empty() {
                if has_media || self.filter == Filter::Shader {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Nessun risultato").color(theme::TEXT_DIM));
                    });
                }
                return;
            }

            let available = ui.available_width();
            let columns = (((available + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor() as usize).max(1);
            let card_width = (available - CARD_GAP * (columns as f32 - 1.0)) / columns as f32;
            ui.spacing_mut().item_spacing = vec2(CARD_GAP, CARD_GAP);
            for row in visible.chunks(columns) {
                ui.horizontal(|ui| {
                    for entry in row {
                        let selected = self.selected.as_deref() == Some(entry.key().as_str());
                        let response = card(ui, entry, config, thumbnails, card_width, selected);
                        if response.double_clicked() && !entry.is_missing() {
                            actions.push(Action::Apply(entry.key()));
                        }
                        if response.clicked() {
                            self.select(entry.key());
                        }
                    }
                });
            }
            ui.add_space(16.0);
        });
    }

    fn details(&mut self, ui: &mut egui::Ui, entry: &Entry, config: &Config, thumbnails: &mut Thumbnails, actions: &mut Vec<Action>) {
        let key = entry.key();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Dettagli").strong().color(theme::TEXT_DIM));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("Chiudi").clicked() {
                    self.clear_selection();
                }
            });
        });

        let preview_width = ui.available_width();
        let preview = egui::vec2(preview_width, preview_width * 9.0 / 16.0);
        let (rect, _) = ui.allocate_exact_size(preview, Sense::hover());
        paint_thumbnail(ui, entry, thumbnails, rect);

        match entry {
            Entry::Media(item, missing) => {
                if self.title_for.as_deref() != Some(item.id.as_str()) {
                    self.title_for = Some(item.id.clone());
                    self.title_buffer = item.title.clone();
                    self.title_original = item.title.clone();
                }
                ui.label(RichText::new("Nome").color(theme::TEXT_DIM));
                let response = ui.add(TextEdit::singleline(&mut self.title_buffer).desired_width(f32::INFINITY));
                let title = self.title_buffer.trim();
                if response.lost_focus() && !title.is_empty() && title != item.title {
                    self.title_original = title.to_owned();
                    actions.push(Action::Rename { id: item.id.clone(), title: title.to_owned() });
                }

                ui.label(RichText::new(item.kind.label()).color(theme::TEXT_DIM));
                ui.label(RichText::new(item.path.display().to_string()).text_style(TextStyle::Small).color(theme::TEXT_DIM));
                if *missing {
                    ui.colored_label(theme::DANGER, "File mancante: è stato spostato o eliminato.");
                }

                let mut fit = item.fit;
                ui.label(RichText::new("Adattamento").color(theme::TEXT_DIM));
                egui::ComboBox::from_id_salt("fit").selected_text(fit.label()).width(preview_width).show_ui(ui, |ui| {
                    for option in Fit::ALL {
                        ui.selectable_value(&mut fit, option, option.label());
                    }
                });
                if fit != item.fit {
                    actions.push(Action::SetFit { id: item.id.clone(), fit });
                }
            }
            Entry::Shader { label, builtin, .. } => {
                ui.heading(label);
                let kind = if *builtin { "Shader incluso nell'app" } else { "Shader personalizzato (.wgsl)" };
                ui.label(RichText::new(kind).color(theme::TEXT_DIM));
                if !builtin && ui.button("Apri cartella degli shader").clicked() {
                    actions.push(Action::OpenShadersFolder);
                }
            }
        }

        ui.add_space(6.0);
        if entry.is_active(config) {
            ui.label(RichText::new("È lo sfondo in uso").color(theme::ACCENT).strong());
        } else {
            let apply = egui::Button::new(RichText::new("Imposta come sfondo").strong().color(theme::ACCENT_TEXT))
                .fill(theme::ACCENT)
                .min_size(vec2(preview_width, 36.0));
            if ui.add_enabled(!entry.is_missing(), apply).clicked() {
                actions.push(Action::Apply(key));
            }
        }

        if let Entry::Media(item, _) = entry {
            ui.add_space(2.0);
            if ui.add(egui::Button::new("Mostra il file in Esplora risorse").min_size(vec2(preview_width, 32.0))).clicked() {
                actions.push(Action::RevealFile(item.path.clone()));
            }
            if self.confirm_remove {
                ui.label(RichText::new("Il file originale non verrà eliminato.").text_style(TextStyle::Small).color(theme::TEXT_DIM));
                ui.horizontal(|ui| {
                    let confirm = egui::Button::new(RichText::new("Conferma rimozione").color(theme::DANGER));
                    if ui.add(confirm).clicked() {
                        actions.push(Action::Remove(item.id.clone()));
                        self.confirm_remove = false;
                    }
                    if ui.button("Annulla").clicked() {
                        self.confirm_remove = false;
                    }
                });
            } else if ui.add(egui::Button::new("Rimuovi dalla libreria").min_size(vec2(preview_width, 32.0))).clicked() {
                self.confirm_remove = true;
            }
        }
    }
}

/// Riquadro mostrato quando la libreria non ha ancora foto, GIF o video.
fn empty_state(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::same(24))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Aggiungi il tuo primo sfondo").size(18.0).strong());
                ui.label(RichText::new("Trascina qui foto, GIF o video, oppure scegli i file dal computer.").color(theme::TEXT_DIM));
                ui.add_space(4.0);
                let add = egui::Button::new(RichText::new("Aggiungi file…").strong().color(theme::ACCENT_TEXT)).fill(theme::ACCENT);
                if ui.add(add).clicked() {
                    actions.push(Action::Add);
                }
            });
        });
    ui.add_space(6.0);
}

/// Colore di riempimento stabile per le voci senza miniatura.
fn placeholder_color(entry: &Entry) -> Color32 {
    let hash = entry.key().bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    egui::ecolor::Hsva::new((hash % 360) as f32 / 360.0, 0.40, 0.42, 1.0).into()
}

fn paint_thumbnail(ui: &egui::Ui, entry: &Entry, thumbnails: &mut Thumbnails, rect: egui::Rect) {
    let radius = CornerRadius::same(6);
    let texture = match entry {
        Entry::Media(item, _) => thumbnails.get(ui.ctx(), item),
        Entry::Shader { .. } => None,
    };
    if let Some(texture) = texture {
        egui::Image::new(egui::load::SizedTexture::new(texture.id(), texture.size_vec2()))
            .corner_radius(radius)
            .paint_at(ui, rect);
    } else {
        ui.painter().rect_filled(rect, radius, placeholder_color(entry));
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, entry.badge(), FontId::proportional(16.0), Color32::from_white_alpha(170));
    }
    if entry.is_missing() {
        ui.painter().rect_filled(rect, radius, Color32::from_black_alpha(170));
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "File mancante", FontId::proportional(15.0), theme::DANGER);
    }
}

fn card(ui: &mut egui::Ui, entry: &Entry, config: &Config, thumbnails: &mut Thumbnails, width: f32, selected: bool) -> egui::Response {
    let thumb_size = vec2(width - CARD_PADDING * 2.0, (width - CARD_PADDING * 2.0) * 9.0 / 16.0);
    let size = vec2(width, CARD_PADDING * 2.0 + thumb_size.y + 46.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return response;
    }

    let radius = CornerRadius::same(theme::RADIUS);
    let fill = if response.hovered() { theme::CARD_HOVER } else { theme::CARD };
    ui.painter().rect_filled(rect, radius, fill);
    let stroke = if selected { Stroke::new(2.0, theme::ACCENT) } else { Stroke::new(1.0, theme::BORDER) };
    ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);

    let thumb_rect = egui::Rect::from_min_size(rect.min + vec2(CARD_PADDING, CARD_PADDING), thumb_size);
    paint_thumbnail(ui, entry, thumbnails, thumb_rect);

    if entry.is_active(config) {
        let pill = egui::Rect::from_min_size(thumb_rect.left_top() + vec2(8.0, 8.0), vec2(56.0, 22.0));
        ui.painter().rect_filled(pill, CornerRadius::same(11), theme::ACCENT);
        ui.painter().text(pill.center(), Align2::CENTER_CENTER, "In uso", FontId::proportional(12.5), theme::ACCENT_TEXT);
    }

    // Titolo su una riga, con i puntini se è troppo lungo.
    let text_left = rect.left() + CARD_PADDING + 2.0;
    let mut job = egui::text::LayoutJob::single_section(
        entry.title().to_owned(),
        egui::TextFormat::simple(FontId::proportional(15.0), theme::TEXT),
    );
    job.wrap.max_width = width - CARD_PADDING * 2.0 - 4.0;
    job.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(egui::pos2(text_left, thumb_rect.bottom() + 8.0), galley, theme::TEXT);
    ui.painter().text(
        egui::pos2(text_left, thumb_rect.bottom() + 28.0),
        Align2::LEFT_TOP,
        entry.badge(),
        FontId::proportional(12.5),
        theme::TEXT_DIM,
    );
    response
}
