//! Modern dark theme for the egui UI (see the `modern-gui-release` skill).
//!
//! All colors, corner radii and spacing live here so the rest of the UI
//! stays declarative. Accent blue is reserved for the primary action
//! (connect) and selection; amber/red are warnings/errors only.

use egui::{Color32, CornerRadius, Margin, Stroke, Theme, Visuals};

/// Primary accent (connect button, selection).
pub const ACCENT: Color32 = Color32::from_rgb(47, 111, 237);
/// Connected / success green.
pub const OK_GREEN: Color32 = Color32::from_rgb(72, 187, 120);
/// Warning amber (banners, reconnect-wait).
pub const WARN_AMBER: Color32 = Color32::from_rgb(240, 180, 70);
/// Error red (disconnect reason, validation).
pub const ERROR_RED: Color32 = Color32::from_rgb(235, 100, 100);
/// Panel / toolbar background.
pub const PANEL_BG: Color32 = Color32::from_rgb(27, 32, 39);
/// Card background (profile cards, editor sections).
pub const CARD_BG: Color32 = Color32::from_rgb(34, 40, 49);
/// Warning banner background (dark amber tint, never opaque yellow).
pub const WARN_BG: Color32 = Color32::from_rgb(58, 44, 18);

fn corner(r: u8) -> CornerRadius {
    CornerRadius::same(r)
}

/// Apply the modern theme to the egui context. Call once after the
/// context (and fonts) are installed.
pub fn apply_modern_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(20, 24, 29);
    visuals.window_fill = Color32::from_rgb(24, 28, 35);
    visuals.faint_bg_color = Color32::from_rgb(30, 36, 44);
    visuals.extreme_bg_color = Color32::from_rgb(16, 19, 24);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = WARN_AMBER;
    visuals.error_fg_color = ERROR_RED;
    visuals.override_text_color = Some(Color32::from_rgb(226, 232, 240));
    visuals.weak_text_color = Some(Color32::from_rgb(168, 178, 190));

    visuals.window_corner_radius = corner(10);
    visuals.menu_corner_radius = corner(8);

    let w = &mut visuals.widgets;
    w.noninteractive.bg_fill = PANEL_BG;
    w.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(52, 60, 72));
    w.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(200, 208, 218));
    w.inactive.bg_fill = Color32::from_rgb(38, 45, 56);
    w.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(64, 74, 88));
    w.hovered.bg_fill = Color32::from_rgb(52, 63, 78);
    w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(90, 105, 124));
    w.active.bg_fill = ACCENT;
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.open.bg_fill = Color32::from_rgb(44, 54, 68);
    w.open.bg_stroke = Stroke::new(1.0, Color32::from_rgb(80, 95, 114));
    for v in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        v.corner_radius = corner(7);
        v.expansion = 0.0;
    }

    ctx.set_visuals(visuals);

    ctx.style_mut_of(Theme::Dark, |style| {
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.window_margin = Margin::same(10);
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.indent = 14.0;
        style.spacing.scroll.bar_width = 10.0;
    });
}

/// Small rounding helper for frames built outside the theme.
pub fn rounding(r: u8) -> CornerRadius {
    CornerRadius::same(r)
}
