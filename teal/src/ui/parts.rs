//! Small pieces shared by all screens.

use super::theme::*;
use eframe::egui::{
    Align, Button, Checkbox, Color32, CornerRadius, Label, Layout, Margin, RadioButton, Rect,
    Response, RichText, Role, Sense, Stroke, TextEdit, Ui, UiBuilder, WidgetInfo, vec2,
};

pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if value < 999.5 || unit == "TB" {
            let digits = usize::from(unit != "B" && unit != "KB" && value < 99.95);
            return format!("{value:.digits$} {unit}");
        }
        value /= 1000.0;
    }
    unreachable!()
}

pub fn speed(bytes: u64) -> String {
    if bytes < 1000 {
        String::new()
    } else {
        format!("{}/s", size(bytes))
    }
}

pub fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds.div_ceil(60)),
        3600..172_800 => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
        _ => format!("{} days", seconds / 86_400),
    }
}

fn button(
    ui: &mut Ui,
    text: &str,
    enabled: bool,
    fill: Color32,
    hover: Color32,
    ink: Color32,
) -> Response {
    let button = Button::new(RichText::new(text).font(semibold(15.0)).color(ink))
        .corner_radius(CornerRadius::same(RADIUS))
        .min_size(vec2(0.0, BUTTON_HEIGHT));
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        (
            w.inactive.weak_bg_fill,
            w.active.weak_bg_fill,
            w.hovered.weak_bg_fill,
        ) = (fill, fill, hover);
        (w.hovered.bg_stroke, w.active.bg_stroke) = (Stroke::NONE, Stroke::NONE);
        ui.add_enabled(enabled, button)
    })
    .inner
}

pub fn primary(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    button(ui, text, enabled, TEAL, TEAL_HOVER, ON_TEAL)
}

pub fn secondary(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    button(ui, text, enabled, RAISED, TRACK, TEXT)
}

pub fn danger(ui: &mut Ui, text: &str) -> Response {
    button(
        ui,
        text,
        true,
        DANGER,
        DANGER.lerp_to_gamma(Color32::WHITE, 0.2),
        Color32::from_rgb(0x38, 0x12, 0x0E),
    )
}

pub fn dim(text: impl Into<String>) -> RichText {
    RichText::new(text).color(TEXT_DIM)
}

pub fn field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    any_field(ui, text, hint, width, false)
}

/// The same with dots in place of the letters.
pub fn password(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    any_field(ui, text, hint, width, true)
}

fn any_field(ui: &mut Ui, text: &mut String, hint: &str, width: f32, hide: bool) -> Response {
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.bg_stroke = Stroke::new(1.0, OUTLINE);
        w.hovered.bg_stroke = Stroke::new(1.0, TEXT_DIM);
        ui.add(
            TextEdit::singleline(text)
                .password(hide)
                .hint_text(dim(hint))
                .desired_width(width)
                .margin(Margin::symmetric(12, 9)),
        )
    })
    .inner
}

pub fn checkbox(ui: &mut Ui, on: &mut bool, some: bool, text: &str) -> Response {
    ui.scope(|ui| {
        let filled = *on || some;
        let w = &mut ui.visuals_mut().widgets;
        for v in [&mut w.inactive, &mut w.hovered, &mut w.active] {
            v.bg_fill = if filled { TEAL } else { GROUND };
            v.bg_stroke = Stroke::new(1.0, if filled { TEAL } else { OUTLINE });
            v.fg_stroke = Stroke::new(2.0, ON_TEAL);
            v.corner_radius = CornerRadius::same(5);
        }
        ui.add(Checkbox::new(on, RichText::new(text).color(TEXT)).indeterminate(some))
    })
    .inner
}

pub fn radio(ui: &mut Ui, on: bool, text: &str) -> Response {
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        for v in [&mut w.inactive, &mut w.hovered, &mut w.active] {
            v.bg_fill = GROUND;
            v.bg_stroke = Stroke::new(1.0, if on { TEAL } else { OUTLINE });
            v.fg_stroke = Stroke::new(2.0, TEAL);
        }
        ui.add(RadioButton::new(on, RichText::new(text).color(TEXT)))
    })
    .inner
}

/// One line of text inside `rect`, cut with "…" when it is too long.
pub fn cell(ui: &mut Ui, rect: Rect, text: RichText) {
    cell_ui(ui, rect, |ui| {
        ui.add(Label::new(text).truncate().selectable(false));
    });
}

pub fn cell_ui(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui)) {
    let builder = UiBuilder::new()
        .max_rect(rect)
        .layout(Layout::left_to_right(Align::Center));
    ui.scope_builder(builder, add);
}

pub fn progress(ui: &mut Ui, width: f32, fraction: f32, color: Color32) {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 8.0), Sense::hover());
    let radius = CornerRadius::same(4);
    ui.painter().rect_filled(rect, radius, TRACK);
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction > 0.0 {
        let filled = Rect::from_min_size(rect.min, vec2((rect.width() * fraction).max(8.0), 8.0));
        ui.painter().rect_filled(filled, radius, color);
    }
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ProgressIndicator, true, "Progress");
        info.value = Some(f64::from(fraction));
        info
    });
}

pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The day of a time in seconds since 1970, such as "27 Dec 2026".
pub fn date(time: u64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (year, month, day) = crate::history::civil((time / 86_400) as i64);
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers() {
        assert_eq!(
            [0, 999, 1500, 18_400_000, 6_200_000_000, 999_960_000].map(size),
            ["0 B", "999 B", "2 KB", "18.4 MB", "6.2 GB", "1.0 GB"]
        );
        assert_eq!(
            [5, 121, 7260, 200_000].map(duration),
            ["5 s", "3 min", "2 h 1 min", "2 days"]
        );
        assert_eq!(speed(10), "");
    }
}
