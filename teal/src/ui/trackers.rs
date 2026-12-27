//! The Trackers tab: where Teal looks for other people with the same torrent.

use super::{parts::*, theme::*, widths};
use crate::history::now;
use crate::model::{Command, Snapshot, Status, Torrent, Tracker, TrackerState};
use eframe::egui::{
    Align, Color32, Layout, Response, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, vec2,
};

const COLUMNS: [((), &str, f32); 6] = [
    ((), "Tracker", 0.30),
    ((), "Status", 0.32),
    ((), "Peers", 0.08),
    ((), "Seeding", 0.09),
    ((), "Downloading", 0.11),
    ((), "Next question", 0.10),
];

type Row = [(String, Color32); 6];

fn line(ui: &mut Ui, height: f32, values: &Row, small: bool) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| {
        let all: Vec<_> = values.iter().map(|v| v.0.as_str()).collect();
        WidgetInfo::labeled(Role::Label, true, all.join(", "))
    });
    if response.hovered() && !small {
        ui.painter().rect_filled(rect, RADIUS, RAISED);
    }
    for ((text, color), rect) in values.iter().zip(widths(rect, &COLUMNS)) {
        let mut text = RichText::new(text).color(*color);
        if small {
            text = text.size(13.0);
        }
        cell(ui, rect, text);
    }
    response
}

fn values(t: &Tracker, running: bool) -> Row {
    let number = |n: Option<u32>| (n.map(|n| n.to_string()).unwrap_or_default(), TEXT);
    let state = match &t.state {
        _ if !running => ("Not in use now".into(), TEXT_DIM),
        TrackerState::Waiting => ("Waiting".into(), TEXT_DIM),
        TrackerState::Asking => ("Asking…".into(), TEXT),
        TrackerState::Working => ("Working".into(), TEAL),
        TrackerState::Failed(why) => (format!("Failed: {why}"), DANGER),
    };
    let next = match t.next {
        Some(at) if running => {
            let left = at.saturating_sub(now());
            format!("in {}", duration(left))
        }
        _ => String::new(),
    };
    [
        (t.name.clone(), TEXT),
        state,
        number(t.peers),
        number(t.seeders),
        number(t.leechers),
        (next, TEXT_DIM),
    ]
}

fn hover(t: &Tracker) -> String {
    let mut lines = vec![t.name.clone()];
    if t.secret {
        lines.push("The rest of the address is hidden. It can hold your personal key.".into());
    }
    if let TrackerState::Failed(why) = &t.state {
        lines.push(format!("Last answer: {why}"));
    }
    if let Some(last) = t.last {
        lines.push(format!(
            "Asked {} ago",
            duration(now().saturating_sub(last))
        ));
    }
    lines.join("\n")
}

pub fn show(ui: &mut Ui, t: &Torrent, snapshot: &Snapshot) -> Option<Command> {
    let mut command = None;
    let running = matches!(t.status, Status::Downloading | Status::Seeding);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if secondary(ui, "Ask again now", running && !t.trackers.is_empty())
                .on_hover_text("Each tracker is asked as soon as it allows it.")
                .clicked()
            {
                command = Some(Command::Reannounce(t.id.clone()));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.label(dim(if t.trackers.is_empty() {
                    "This torrent has no trackers."
                } else {
                    "Trackers tell Teal who else has this torrent."
                }));
            });
        });
    });
    ui.spacing_mut().item_spacing.y = 0.0;
    let head = COLUMNS.map(|(_, name, _)| (name.to_owned(), TEXT_DIM));
    line(ui, 26.0, &head, true);
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for tracker in t.trackers.iter() {
                line(ui, 28.0, &values(tracker, running), false)
                    .on_hover_text(hover(tracker))
                    .context_menu(|ui| {
                        let copy = if tracker.secret {
                            "Copy address, with your personal key"
                        } else {
                            "Copy address"
                        };
                        if ui.button(copy).clicked() {
                            ui.ctx().copy_text(tracker.address.clone());
                            ui.close();
                        }
                    });
            }
            let empty = || (String::new(), TEXT_DIM);
            let state = match snapshot.search {
                _ if t.private => ("Off, because this torrent is private".into(), TEXT_DIM),
                None => ("Off in the settings".into(), TEXT_DIM),
                _ if !running => ("Not in use now".into(), TEXT_DIM),
                Some(0) => ("Connecting…".into(), TEXT),
                Some(n) => (format!("Working, knows {n} computers"), TEAL),
            };
            let row = [
                ("Public peer search".into(), TEXT),
                state,
                empty(),
                empty(),
                empty(),
                empty(),
            ];
            line(ui, 28.0, &row, false)
                .on_hover_text("Asks other BitTorrent programs, without any tracker (DHT).");
        });
    command
}
