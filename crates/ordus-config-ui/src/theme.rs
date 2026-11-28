//! Aspetto dell'app: palette scura sobria con un solo colore d'accento.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

pub const ACCENT: Color32 = Color32::from_rgb(108, 140, 255);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(12, 16, 28);
pub const BACKGROUND: Color32 = Color32::from_rgb(16, 18, 24);
pub const PANEL: Color32 = Color32::from_rgb(22, 25, 32);
pub const CARD: Color32 = Color32::from_rgb(30, 34, 44);
pub const CARD_HOVER: Color32 = Color32::from_rgb(38, 43, 56);
pub const BORDER: Color32 = Color32::from_rgb(46, 52, 66);
pub const TEXT: Color32 = Color32::from_rgb(228, 232, 240);
pub const TEXT_DIM: Color32 = Color32::from_rgb(140, 149, 168);
pub const DANGER: Color32 = Color32::from_rgb(255, 125, 125);

pub const RADIUS: u8 = 8;

pub fn apply(ctx: &egui::Context) {
    let radius = CornerRadius::same(RADIUS);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = BACKGROUND;
    visuals.faint_bg_color = CARD;
    visuals.override_text_color = Some(TEXT);
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.45);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
        state.corner_radius = radius;
    }
    widgets.noninteractive.corner_radius = radius;
    widgets.inactive.bg_fill = CARD;
    widgets.inactive.weak_bg_fill = CARD;
    widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    widgets.hovered.bg_fill = CARD_HOVER;
    widgets.hovered.weak_bg_fill = CARD_HOVER;
    widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.7));
    widgets.active.bg_fill = CARD_HOVER;
    widgets.active.weak_bg_fill = CARD_HOVER;
    widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(visuals);

    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(10.0, 10.0);
        style.spacing.button_padding = egui::vec2(14.0, 8.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.slider_width = 220.0;
        let text_styles = [
            (TextStyle::Heading, FontId::new(24.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(15.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(15.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.5, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ];
        style.text_styles = text_styles.into_iter().collect();
    });
}
