//! All colours, sizes and fonts. Change the look of the app here.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    vec2,
};
use std::sync::Arc;

pub const TEAL: Color32 = Color32::from_rgb(0x4F, 0xB0, 0xB5);
pub const TEAL_HOVER: Color32 = Color32::from_rgb(0x66, 0xC2, 0xC6);
pub const TEAL_DEEP: Color32 = Color32::from_rgb(0x2F, 0x46, 0x48);
pub const ON_TEAL: Color32 = Color32::from_rgb(0x0F, 0x26, 0x28);

pub const SIDEBAR: Color32 = Color32::from_rgb(0x19, 0x1C, 0x1D);
pub const GROUND: Color32 = Color32::from_rgb(0x1F, 0x22, 0x23);
pub const PANEL: Color32 = Color32::from_rgb(0x28, 0x2C, 0x2D);
pub const RAISED: Color32 = Color32::from_rgb(0x32, 0x37, 0x38);
pub const HOVER: Color32 = Color32::from_rgb(0x28, 0x2C, 0x2D);
pub const TRACK: Color32 = Color32::from_rgb(0x46, 0x4D, 0x4E);
pub const OUTLINE: Color32 = Color32::from_rgb(0x6F, 0x78, 0x77);

pub const TEXT: Color32 = Color32::from_rgb(0xDC, 0xDF, 0xDE);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0xA5, 0xAC, 0xAB);
pub const PAUSED: Color32 = Color32::from_rgb(0x7E, 0x87, 0x86);
pub const WARNING: Color32 = Color32::from_rgb(0xE0, 0xB4, 0x6C);
pub const DANGER: Color32 = Color32::from_rgb(0xE5, 0x8F, 0x86);

pub const RADIUS: u8 = 8;
pub const BUTTON_HEIGHT: f32 = 38.0;
pub const ROW_HEIGHT: f32 = 54.0;

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        (
            "regular",
            &include_bytes!("../../assets/HankenGrotesk-400.ttf")[..],
        ),
        (
            "semibold",
            &include_bytes!("../../assets/HankenGrotesk-600.ttf")[..],
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), Arc::new(FontData::from_static(bytes)));
    }
    // The built-in fonts stay as a fallback for other alphabets.
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (family, name) in [
        (FontFamily::Proportional, "regular"),
        (FontFamily::Name("semibold".into()), "semibold"),
    ] {
        let list = std::iter::once(name.to_owned())
            .chain(fallback.clone())
            .collect();
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);

    let mut style = (*ctx.global_style()).clone();
    style.text_styles = [
        (TextStyle::Heading, semibold(22.0)),
        (TextStyle::Body, FontId::proportional(15.0)),
        (TextStyle::Button, FontId::proportional(15.0)),
        (TextStyle::Small, FontId::proportional(13.0)),
        (TextStyle::Monospace, FontId::monospace(14.0)),
    ]
    .into();
    style.spacing.item_spacing = vec2(8.0, 8.0);
    style.spacing.button_padding = vec2(14.0, 8.0);
    style.spacing.interact_size.y = 32.0;
    style.spacing.icon_width = 20.0;
    style.spacing.icon_width_inner = 12.0;
    style.spacing.icon_spacing = 9.0;
    style.spacing.scroll = egui::style::ScrollStyle::thin();

    let v = &mut style.visuals;
    v.override_text_color = None;
    v.panel_fill = GROUND;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::NONE;
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(RADIUS);
    v.extreme_bg_color = GROUND;
    v.faint_bg_color = PANEL;
    v.weak_text_color = Some(TEXT_DIM);
    v.warn_fg_color = WARNING;
    v.error_fg_color = DANGER;
    v.selection.bg_fill = TEAL_DEEP;
    v.selection.stroke = Stroke::new(1.5, TEAL);
    v.hyperlink_color = TEAL;
    for (w, fill, text) in [
        (&mut v.widgets.noninteractive, PANEL, TEXT),
        (&mut v.widgets.inactive, RAISED, TEXT),
        (
            &mut v.widgets.hovered,
            TRACK,
            Color32::WHITE.lerp_to_gamma(TEXT, 0.4),
        ),
        (&mut v.widgets.active, TRACK, TEXT),
        (&mut v.widgets.open, RAISED, TEXT),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::NONE;
        w.fg_stroke = Stroke::new(1.5, text);
        w.corner_radius = CornerRadius::same(RADIUS);
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, RAISED);
    ctx.set_global_style(style);
}
