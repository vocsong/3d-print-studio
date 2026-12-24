//! Colours and small pieces that every screen uses.

use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Image, Label, Layout, Margin, Response, RichText,
    Stroke, TextureHandle, Ui, Visuals, vec2,
};
use egui_system_font_provider::SystemFontProvider;
use std::sync::Arc;

pub const BASE: Color32 = Color32::from_rgb(0x12, 0x18, 0x19);
pub const SIDEBAR: Color32 = Color32::from_rgb(0x15, 0x1C, 0x1D);
pub const PANEL: Color32 = Color32::from_rgb(0x1A, 0x22, 0x23);
pub const RAISED: Color32 = Color32::from_rgb(0x26, 0x34, 0x31);
pub const BORDER: Color32 = Color32::from_rgb(0x30, 0x41, 0x42);
pub const TEXT: Color32 = Color32::from_rgb(0xEC, 0xF3, 0xF0);
pub const MUTED: Color32 = Color32::from_rgb(0x9B, 0xAE, 0xAD);
pub const ACCENT: Color32 = Color32::from_rgb(0xA4, 0xED, 0xCD);
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x0D, 0x21, 0x1A);
pub const WARNING: Color32 = Color32::from_rgb(0xF2, 0xCE, 0x91);
pub const ERROR: Color32 = Color32::from_rgb(0xFF, 0xB7, 0xAE);

pub fn apply(context: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.override_text_color = Some(TEXT);
    visuals.weak_text_color = Some(MUTED);
    visuals.panel_fill = BASE;
    visuals.window_fill = PANEL;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.extreme_bg_color = Color32::from_rgb(0x11, 0x18, 0x19);
    visuals.selection.bg_fill = Color32::from_rgb(0x2F, 0x5A, 0x4A);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.hyperlink_color = ACCENT;
    let widgets = &mut visuals.widgets;
    widgets.inactive.weak_bg_fill = RAISED;
    widgets.inactive.bg_fill = RAISED;
    widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x40, 0x57, 0x50));
    widgets.hovered.weak_bg_fill = Color32::from_rgb(0x34, 0x48, 0x42);
    for widget in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(7);
    }
    // Names can be in any language. egui's own fonts only have Latin, Greek and Cyrillic letters.
    context.add_font_provider(Arc::new(SystemFontProvider::new()));
    context.set_theme(egui::Theme::Dark);
    context.set_visuals_of(egui::Theme::Dark, visuals);
    context.all_styles_mut(|style| {
        style.spacing.button_padding = egui::vec2(10.0, 7.0);
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.interact_size.y = 32.0;
        for (kind, size) in [
            (egui::TextStyle::Heading, 26.0),
            (egui::TextStyle::Body, 14.0),
            (egui::TextStyle::Button, 14.0),
            (egui::TextStyle::Small, 12.0),
        ] {
            style
                .text_styles
                .insert(kind, egui::FontId::proportional(size));
        }
    });
}

pub fn panel() -> Frame {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}

/// A small panel for the sidebar.
pub fn card() -> Frame {
    panel().inner_margin(Margin::same(10))
}

/// A card with what it's about on the left, and buttons on the right.
pub fn row(ui: &mut Ui, name: &str, about: impl FnOnce(&mut Ui), buttons: impl FnOnce(&mut Ui)) {
    row_with(ui, None, name, about, buttons);
}

/// The same, with a small picture in front if there's one.
pub fn row_with(
    ui: &mut Ui,
    picture: Option<&TextureHandle>,
    name: &str,
    about: impl FnOnce(&mut Ui),
    buttons: impl FnOnce(&mut Ui),
) {
    const PICTURE: f32 = 72.0;
    panel().show(ui, |ui| {
        // As high as what's in it, not as the page.
        let size = vec2(ui.available_width(), 0.0);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Min), |ui| {
            buttons(ui);
            let size = vec2(ui.available_width(), 0.0);
            ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Min), |ui| {
                if let Some(picture) = picture {
                    let picture = Image::new(picture).max_size(vec2(PICTURE, PICTURE));
                    ui.add(picture.corner_radius(CornerRadius::same(6)));
                }
                let size = vec2(ui.available_width(), 0.0);
                ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                    ui.add(Label::new(RichText::new(name).strong()).truncate());
                    about(ui);
                });
            });
        });
    });
}

pub fn dialog() -> Frame {
    panel().inner_margin(Margin::same(20))
}

/// A button whose name says more than its text, for screen readers.
pub fn named_button(ui: &mut Ui, text: &str, name: &str) -> bool {
    let button = ui.button(text);
    let enabled = ui.is_enabled();
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    button.clicked()
}

/// The one thing on a screen the user most likely wants.
pub fn main_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Button::new(RichText::new(text).color(ON_ACCENT).strong()).fill(ACCENT))
}

pub fn chip(ui: &mut Ui, text: &str) {
    Frame::new()
        .fill(RAISED)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| ui.small(text));
}

/// A label above a text box, joined so screen readers say the label.
pub fn field(ui: &mut Ui, label: &str, text: &mut String, limit: usize) -> Response {
    text_box(ui, label, text, limit, false)
}

/// The same for something that nobody should read over the user's shoulder.
pub fn secret_field(ui: &mut Ui, label: &str, text: &mut String, limit: usize) -> Response {
    text_box(ui, label, text, limit, true)
}

fn text_box(ui: &mut Ui, label: &str, text: &mut String, limit: usize, secret: bool) -> Response {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let label = ui.small(label);
        ui.add(
            egui::TextEdit::singleline(text)
                .password(secret)
                .char_limit(limit)
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(8, 7)),
        )
        .labelled_by(label.id)
    })
    .inner
}

/// Shows something that comes and goes, such as a message. egui tells widgets apart by counting
/// them, so this counts as one either way. Otherwise everything below would seem new each time: an
/// open menu would close, and a box that's being typed in would lose the keyboard.
pub fn sometimes<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let mut inner = ui.new_child(egui::UiBuilder::new());
    let shown = contents(&mut inner);
    let used = inner.min_rect();
    if used.height() > 0.0 {
        ui.advance_cursor_after_rect(used);
    } else {
        ui.skip_ahead_auto_ids(1);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_does_not_change_what_is_below_it() {
        let below = |lines: usize| {
            let mut found = None;
            egui::__run_test_ui(|ui| {
                let top = ui.cursor().top();
                sometimes(ui, |ui| {
                    for _ in 0..lines {
                        ui.label("Something happened.");
                    }
                });
                let button = ui.button("Next");
                found = Some((button.id, button.rect.top() - top));
            });
            found.unwrap()
        };
        let (nothing, one, three) = (below(0), below(1), below(3));
        assert!(nothing.0 == one.0 && one.0 == three.0);
        // It takes up no room while there's nothing to say.
        assert_eq!(nothing.1, 0.0);
        assert!(one.1 > 10.0 && three.1 > one.1);
    }
}
