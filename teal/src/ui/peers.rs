//! The Peers tab: who this PC is connected to for the selected torrent.

use super::{header, parts::*, theme::*, widths};
use crate::{
    engine::{Me, Peer, Snapshot, Status, Torrent},
    geo::{Details, GeoState, Network},
};
use eframe::egui::{
    Align, Color32, Label, Layout, Response, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo,
    vec2,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Column {
    Address,
    Role,
    Country,
    Provider,
    Network,
    Client,
    Down,
    Up,
}

const PLAIN: [(Column, &str, f32); 5] = [
    (Column::Address, "Address", 0.26),
    (Column::Role, "Role", 0.22),
    (Column::Client, "Program", 0.26),
    (Column::Down, "Down", 0.13),
    (Column::Up, "Up", 0.13),
];

const DETAILED: [(Column, &str, f32); 8] = [
    (Column::Address, "Address", 0.14),
    (Column::Role, "Role", 0.14),
    (Column::Country, "Country", 0.13),
    (Column::Provider, "Provider", 0.17),
    (Column::Network, "Network", 0.10),
    (Column::Client, "Program", 0.14),
    (Column::Down, "Down", 0.09),
    (Column::Up, "Up", 0.09),
];

fn role(seeding: bool, progress: f32) -> String {
    if seeding {
        "Seeding".into()
    } else {
        format!("Downloading, {}%", (progress * 100.0).floor())
    }
}

/// This PC, as the first row, with what the others see.
fn own_text(t: &Torrent, me: &Me, column: Column) -> String {
    let details = me.details.as_ref();
    match column {
        Column::Address => "You".into(),
        Column::Role => role(me.progress >= 1.0, me.progress),
        Column::Client if me.program.is_empty() => "Not told".into(),
        Column::Client => me.program.clone(),
        Column::Down => speed(t.down),
        Column::Up => speed(t.up),
        Column::Country => details.map_or_else(String::new, |d| d.country.clone()),
        Column::Provider => details.map_or_else(String::new, |d| d.provider.clone()),
        Column::Network => network(details).into(),
    }
}

fn network(details: Option<&Details>) -> &'static str {
    match details.and_then(|d| d.network) {
        Some(Network::Vpn) => "VPN",
        Some(Network::Datacenter) => "Datacenter",
        Some(Network::Local) => "Local",
        None => "",
    }
}

fn text(p: &Peer, column: Column) -> String {
    let details = p.details.as_ref();
    match column {
        Column::Address => p.address.ip().to_string(),
        Column::Role => role(p.seeding, p.progress),
        Column::Country => details.map_or_else(String::new, |d| d.country.clone()),
        Column::Provider => details.map_or_else(String::new, |d| d.provider.clone()),
        Column::Network => network(details).into(),
        Column::Client => p.client.clone(),
        Column::Down => speed(p.down),
        Column::Up => speed(p.up),
    }
}

fn sort(peers: &mut [Peer], order: Option<(Column, bool)>) {
    // Addresses decide between equals, so rows don't jump around.
    peers.sort_by_key(|p| (!p.seeding, p.address));
    let Some((column, descending)) = order else {
        return;
    };
    match column {
        Column::Address => peers.sort_by_key(|p| p.address),
        Column::Role => peers.sort_by(|a, b| {
            (b.seeding, b.progress)
                .partial_cmp(&(a.seeding, a.progress))
                .unwrap_or(std::cmp::Ordering::Equal)
        }),
        Column::Down => peers.sort_by_key(|p| p.down),
        Column::Up => peers.sort_by_key(|p| p.up),
        // Unknown values go last.
        _ => peers.sort_by_cached_key(|p| {
            let t = text(p, column).to_lowercase();
            (t.is_empty(), t)
        }),
    }
    if descending {
        peers.reverse();
    }
}

fn hover(p: &Peer) -> String {
    let mut lines = vec![p.address.to_string()];
    if let Some(d) = &p.details {
        lines.extend(
            [d.provider.clone(), d.country.clone()]
                .into_iter()
                .filter(|l| !l.is_empty()),
        );
    }
    if !p.client.is_empty() {
        lines.push(p.client.clone());
    }
    lines.push(format!(
        "Received {}, sent {}",
        size(p.received),
        size(p.sent)
    ));
    lines.join("\n")
}

fn row(
    ui: &mut Ui,
    columns: &[(Column, &str, f32)],
    right: f32,
    own: bool,
    value: impl Fn(Column) -> (String, Color32),
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    response.widget_info(|| {
        let all: Vec<_> = columns.iter().map(|(c, ..)| value(*c).0).collect();
        WidgetInfo::labeled(Role::Label, true, all.join(", "))
    });
    if own || response.hovered() {
        ui.painter().rect_filled(rect, RADIUS, RAISED);
    }
    for ((column, ..), rect) in columns.iter().zip(widths(rect.with_max_x(right), columns)) {
        let (text, color) = value(*column);
        cell(ui, rect, RichText::new(text).color(color));
    }
    response
}

pub enum Action {
    /// Turn on the IP details.
    Details,
    Ban(Box<Peer>),
    Files(Box<Peer>),
}

pub fn show(
    ui: &mut Ui,
    t: &Torrent,
    snapshot: &Snapshot,
    order: &mut Option<(Column, bool)>,
) -> Option<Action> {
    let mut wanted = false;
    let mut action = None;
    let mut peers = if snapshot.watched.as_ref() == Some(&t.id) {
        snapshot.peers.clone()
    } else {
        Vec::new()
    };
    sort(&mut peers, *order);
    let seeding = peers.iter().filter(|p| p.seeding).count();

    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            match &snapshot.geo {
                GeoState::Off => {
                    wanted = secondary(ui, "Show countries and providers", true)
                        .on_hover_text(
                            "Downloads about 11 MB. Addresses are then looked up on this PC.",
                        )
                        .clicked();
                }
                GeoState::Loading => {
                    ui.label(dim("Downloading IP details…"));
                }
                GeoState::Ready => {
                    // The data's licence asks for this link.
                    ui.hyperlink_to(
                        RichText::new("IP Geolocation by DB-IP").small(),
                        "https://db-ip.com",
                    );
                }
                GeoState::Failed(why) => {
                    wanted = secondary(ui, "Try again", true)
                        .on_hover_text(why)
                        .clicked();
                    ui.label(RichText::new("No IP details").color(DANGER));
                }
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if !peers.is_empty() {
                    let downloading = peers.len() - seeding;
                    let count = format!("{seeding} seeding, {downloading} downloading");
                    ui.add(Label::new(dim(count)).truncate());
                }
            });
        });
    });

    if !matches!(t.status, Status::Downloading | Status::Seeding) {
        ui.label(dim("Peers are shown while the torrent is running."));
        return wanted.then_some(Action::Details);
    }

    let columns: &[_] = if snapshot.geo == GeoState::Ready {
        &DETAILED
    } else {
        &PLAIN
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    header(ui, "peers", columns, order, 26.0);
    let right = ui.max_rect().right();
    let color = |column, seeding| match column {
        Column::Role if seeding => TEAL,
        _ => TEXT,
    };
    row(ui, columns, right, true, |c| {
        let me = &snapshot.me;
        (own_text(t, me, c), color(c, me.progress >= 1.0))
    })
    .on_hover_text("This PC, as the others see it. They also see your IP address.");
    if peers.is_empty() {
        ui.add_space(8.0);
        ui.label(dim(if t.peers > 0 {
            "Getting the list…"
        } else {
            "Nobody is connected yet."
        }));
        return wanted.then_some(Action::Details);
    }
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, 28.0, peers.len(), |ui, range| {
            for p in &peers[range] {
                let response = row(ui, columns, right, false, |c| {
                    let vpn = c == Column::Network && network(p.details.as_ref()) == "VPN";
                    let color = if vpn { WARNING } else { color(c, p.seeding) };
                    (text(p, c), color)
                });
                response.on_hover_text(hover(p)).context_menu(|ui| {
                    if ui.button("Copy address").clicked() {
                        ui.ctx().copy_text(p.address.to_string());
                        ui.close();
                    }
                    if ui.button("Show files").clicked() {
                        action = Some(Action::Files(Box::new(p.clone())));
                        ui.close();
                    }
                    if ui.button("Ban…").clicked() {
                        action = Some(Action::Ban(Box::new(p.clone())));
                        ui.close();
                    }
                });
            }
        });
    if wanted {
        Some(Action::Details)
    } else {
        action
    }
}
