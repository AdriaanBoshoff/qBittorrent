//! What another peer has of each file.

use super::{
    parts::*,
    theme::*,
    tree::{self, Row},
};
use crate::engine::{Peer, Snapshot, Torrent};
use eframe::egui::{RichText, ScrollArea, Sense, Ui, vec2};
use std::{collections::HashSet, net::SocketAddr};

const HEIGHT: f32 = 30.0;

pub struct PeerFiles {
    pub peer: SocketAddr,
    pub torrent: String,
    program: String,
    collapsed: HashSet<String>,
}

impl PeerFiles {
    pub fn new(peer: &Peer, torrent: &str) -> Self {
        Self {
            peer: peer.address,
            torrent: torrent.to_owned(),
            program: peer.client.clone(),
            collapsed: HashSet::new(),
        }
    }

    /// Returns false when the dialog is done.
    pub fn show(&mut self, ui: &mut Ui, snapshot: &Snapshot) -> bool {
        ui.set_width(620.0);
        ui.heading(format!("Files of {}", self.peer.ip()));
        if !self.program.is_empty() {
            ui.label(dim(format!("Uses {}", self.program)));
        }
        ui.add_space(6.0);
        let torrent = snapshot.torrents.iter().find(|t| t.id == self.torrent);
        let there = snapshot.peers.iter().any(|p| p.address == self.peer);
        let have = snapshot
            .peer_files
            .as_ref()
            .filter(|(peer, _)| *peer == self.peer && there);
        ui.allocate_ui(vec2(620.0, 380.0), |ui| {
            ui.set_min_size(vec2(620.0, 380.0));
            match (torrent, have) {
                (Some(t), Some((_, have))) => self.tree(ui, t, have),
                (Some(_), None) if there => {
                    ui.label(dim("Getting the list…"));
                }
                _ => {
                    ui.label("This peer is no longer connected.");
                }
            }
        });
        ui.add_space(8.0);
        !secondary(ui, "Close", true).clicked()
    }

    fn tree(&mut self, ui: &mut Ui, t: &Torrent, have: &[u64]) {
        let files = || t.files.iter().enumerate().filter(|(_, f)| !f.padding);
        let top = t.own_folder.as_deref().filter(|_| files().count() > 1);
        let rows = tree::rows(
            top,
            files().map(|(i, f)| (i, f.path.split('\\').collect())),
            &self.collapsed,
        );
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut toggled = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, HEIGHT, rows.len(), |ui, range| {
                for row in &rows[range] {
                    if self.row(ui, t, have, row) {
                        toggled = row.folder.clone();
                    }
                }
            });
        if let Some(key) = toggled {
            tree::toggle(&mut self.collapsed, &key);
        }
    }

    /// Returns whether the arrow was clicked.
    fn row(&self, ui: &mut Ui, t: &Torrent, have: &[u64], row: &Row) -> bool {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
        let (name, rest) = rect.split_left_right_at_fraction(0.6);
        let (bar, share) = rest.split_left_right_at_fraction(0.7);
        let mut clicked = false;
        cell_ui(ui, name.with_max_x(name.right() - 12.0), |ui| {
            ui.add_space(row.depth as f32 * tree::INDENT);
            match &row.folder {
                Some(key) => {
                    let closed = self.collapsed.contains(key);
                    clicked = tree::arrow(ui, closed, &row.label).clicked();
                }
                None => {
                    ui.add_space(24.0);
                }
            }
            let room = ui.available_rect_before_wrap();
            cell(ui, room, RichText::new(&row.label).color(TEXT));
        });
        let sum = |f: &dyn Fn(usize) -> u64| row.files.iter().map(|i| f(*i)).sum::<u64>();
        let got = sum(&|i| have.get(i).copied().unwrap_or(0));
        let total = sum(&|i| t.files[i].len);
        let fraction = if total == 0 {
            1.0
        } else {
            (got as f64 / total as f64).min(1.0) as f32
        };
        cell_ui(ui, bar, |ui| {
            progress(ui, bar.width() - 20.0, fraction, TEAL)
        });
        let text = format!("{}%", (fraction * 100.0).floor());
        cell(ui, share, dim(text));
        clicked
    }
}
