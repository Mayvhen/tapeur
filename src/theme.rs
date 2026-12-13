use eframe::egui::{self, Color32, FontFamily, FontId, TextStyle};
pub const BG: Color32 = Color32::from_rgb(0x28, 0x28, 0x28);
pub const SURFACE: Color32 = Color32::from_rgb(0x31, 0x30, 0x2f);
pub const RAISED: Color32 = Color32::from_rgb(0x3c, 0x38, 0x36);
pub const DIM: Color32 = Color32::from_rgb(0xd4, 0xbe, 0x98);
pub const TEXT: Color32 = Color32::from_rgb(0xf1, 0xe9, 0xda);
pub const ACCENT: Color32 = Color32::from_rgb(0xd3, 0x86, 0x9b);
pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for path in [
        "/usr/share/fonts/TTF/InterVariable.ttf",
        "/usr/share/fonts/inter/InterVariable.ttf",
        "/usr/share/fonts/TTF/Inter-Regular.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "Inter".into(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "Inter".into());
            break;
        }
    }
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(16.0));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(15.0));
        s.text_styles
            .insert(TextStyle::Heading, FontId::proportional(26.0));
        s.spacing.item_spacing = egui::vec2(12.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 10.0);
        s.visuals = egui::Visuals::dark();
        s.visuals.override_text_color = Some(TEXT);
        s.visuals.panel_fill = BG;
        s.visuals.window_fill = SURFACE;
        s.visuals.extreme_bg_color = BG;
        s.visuals.selection.bg_fill = Color32::from_rgb(0x9e, 0x59, 0x6e);
        s.visuals.selection.stroke.color = TEXT;
        s.visuals.hyperlink_color = ACCENT;
        for w in [
            &mut s.visuals.widgets.noninteractive,
            &mut s.visuals.widgets.inactive,
            &mut s.visuals.widgets.hovered,
            &mut s.visuals.widgets.active,
            &mut s.visuals.widgets.open,
        ] {
            w.bg_fill = RAISED;
            w.weak_bg_fill = RAISED;
            w.fg_stroke.color = TEXT;
            w.corner_radius = 8.into();
        }
        s.visuals.widgets.hovered.bg_stroke.color = ACCENT;
        s.visuals.widgets.active.bg_stroke.color = ACCENT;
    });
}
