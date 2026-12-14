use eframe::egui;

/// Applies a GNOME / Libadwaita-inspired dark or light visual theme to egui.
pub fn apply_adwaita_theme(ctx: &egui::Context, dark_mode: bool) {
    let mut visuals = if dark_mode {
        let mut v = egui::Visuals::dark();
        v.panel_fill = egui::Color32::from_rgb(36, 36, 36); // #242424
        v.window_fill = egui::Color32::from_rgb(48, 48, 48); // #303030
        v.faint_bg_color = egui::Color32::from_rgb(42, 42, 42);
        v.extreme_bg_color = egui::Color32::from_rgb(24, 24, 24);
        v.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(48, 48, 48);
        v.widgets.noninteractive.bg_stroke =
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(66, 66, 66));
        v.widgets.inactive.bg_fill = egui::Color32::from_rgb(58, 58, 58);
        v.widgets.hovered.bg_fill = egui::Color32::from_rgb(72, 72, 72);
        v.widgets.active.bg_fill = egui::Color32::from_rgb(53, 132, 228); // Adwaita Blue
        v.selection.bg_fill = egui::Color32::from_rgb(53, 132, 228);
        v.selection.stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
        v
    } else {
        let mut v = egui::Visuals::light();
        v.panel_fill = egui::Color32::from_rgb(246, 245, 244); // #f6f5f4
        v.window_fill = egui::Color32::from_rgb(255, 255, 255);
        v.faint_bg_color = egui::Color32::from_rgb(238, 238, 236);
        v.extreme_bg_color = egui::Color32::from_rgb(255, 255, 255);
        v.widgets.inactive.bg_fill = egui::Color32::from_rgb(235, 235, 235);
        v.widgets.hovered.bg_fill = egui::Color32::from_rgb(220, 224, 230);
        v.widgets.active.bg_fill = egui::Color32::from_rgb(28, 113, 216);
        v.selection.bg_fill = egui::Color32::from_rgb(28, 113, 216);
        v.selection.stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
        v
    };

    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.slider_width = 160.0;
    ctx.set_style(style);
}

pub fn accent_color(dark_mode: bool) -> egui::Color32 {
    if dark_mode {
        egui::Color32::from_rgb(53, 132, 228)
    } else {
        egui::Color32::from_rgb(28, 113, 216)
    }
}
