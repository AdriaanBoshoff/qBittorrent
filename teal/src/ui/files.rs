//! The Files tab: a folder tree with checkboxes that also work during a download.

#[cfg(feature = "window")]
use super::player;
use super::{
    parts::*,
    theme::*,
    tree::{self, Row},
};
use crate::{
    model::Priority,
    model::{Command, FileRow, Status, Torrent},
    safety,
};
use eframe::egui::{RichText, ScrollArea, Sense, Ui, vec2};
use std::{collections::HashSet, sync::Arc};

const HEIGHT: f32 = 32.0;

/// Rows are kept between frames, because a torrent can have thousands of files.
#[derive(Default)]
pub struct FilesTab {
    torrent: String,
    collapsed: HashSet<String>,
    files: Arc<Vec<FileRow>>,
    rows: Vec<Row>,
}

pub enum Action {
    Send(Command),
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    Play(usize),
    Rename {
        files: Vec<usize>,
        part: Option<usize>,
        name: String,
    },
}

fn build(t: &Torrent, collapsed: &HashSet<String>) -> Vec<Row> {
    let files = || t.files.iter().enumerate().filter(|(_, f)| !f.padding);
    let folder = t.own_folder.clone().unwrap_or_else(|| t.name.clone());
    tree::rows(
        (files().count() > 1).then_some(folder.as_str()),
        files().map(|(i, f)| (i, f.path.split('\\').collect())),
        collapsed,
    )
}

impl FilesTab {
    pub fn show(&mut self, ui: &mut Ui, t: &Torrent) -> Option<Action> {
        if self.torrent != t.id {
            self.collapsed.clear();
        }
        if self.torrent != t.id || !Arc::ptr_eq(&self.files, &t.files) {
            (self.torrent, self.files) = (t.id.clone(), t.files.clone());
            self.rows = build(t, &self.collapsed);
        }
        let mut action = None;
        let mut toggled = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, HEIGHT, self.rows.len(), |ui, range| {
                for row in &self.rows[range] {
                    let closed = row.folder.as_ref().map(|f| self.collapsed.contains(f));
                    let Clicked {
                        arrow,
                        change,
                        play,
                        rename,
                        priority,
                    } = show_row(ui, t, row, closed);
                    if let Some(priority) = priority {
                        action = Some(Action::Send(Command::SetFilePriority {
                            id: t.id.clone(),
                            files: row.files.clone(),
                            priority,
                        }));
                    }
                    if rename {
                        action = Some(Action::Rename {
                            files: row.files.clone(),
                            part: row.part,
                            name: row.label.clone(),
                        });
                    }
                    if play {
                        action = row.files.first().copied().map(Action::Play);
                    }
                    if arrow {
                        toggled = row.folder.clone();
                    }
                    if let Some(on) = change {
                        action = Some(Action::Send(Command::Select {
                            id: t.id.clone(),
                            files: row.files.clone(),
                            on,
                        }));
                    }
                }
            });
        if let Some(key) = toggled {
            tree::toggle(&mut self.collapsed, &key);
            self.rows = build(t, &self.collapsed);
        }
        action
    }
}

struct Clicked {
    arrow: bool,
    change: Option<bool>,
    play: bool,
    rename: bool,
    priority: Option<Priority>,
}

/// Returns whether the arrow was clicked, the new choice if the checkbox was, and
/// whether Play and Rename were clicked.
fn show_row(ui: &mut Ui, t: &Torrent, row: &Row, closed: Option<bool>) -> Clicked {
    let have = |i: usize| t.file_have.get(i).copied().unwrap_or(0);
    let wanted = row.files.iter().filter(|i| t.files[**i].wanted);
    let count = wanted.clone().count();
    let done = wanted.clone().filter(|i| have(**i) >= t.files[**i].len);
    let all_done = done.count() == row.files.len();
    let (mut arrow, mut change) = (false, None);
    #[cfg_attr(not(feature = "window"), expect(unused_mut))]
    let mut play = false;

    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::click());
    if response.contains_pointer() {
        ui.painter().rect_filled(rect, 6, RAISED);
    }
    let (name, rest) = rect.split_left_right_at_fraction(0.55);
    let (bar, bytes) = rest.split_left_right_at_fraction(0.57);
    cell_ui(ui, name.with_max_x(name.right() - 16.0), |ui| {
        ui.add_space(row.depth as f32 * tree::INDENT);
        match closed {
            Some(closed) => arrow = tree::arrow(ui, closed, &row.label).clicked(),
            None => {
                ui.add_space(24.0);
            }
        }
        let mut on = count == row.files.len();
        let some = count > 0 && !on;
        ui.add_enabled_ui(!all_done && t.status != Status::Checking, |ui| {
            let response = checkbox(ui, &mut on, some, "");
            if response.clicked() {
                change = Some(count < row.files.len());
            }
            response.on_disabled_hover_text(if all_done {
                "Already downloaded"
            } else {
                "Teal is still checking the files"
            });
        });
        let color = if count > 0 { TEXT } else { TEXT_DIM };
        let room = ui.available_rect_before_wrap();
        cell(ui, room, RichText::new(&row.label).color(color));
    });
    if count > 0 {
        let (mut got, mut total) = (0, 0);
        for i in wanted {
            got += have(*i);
            total += t.files[*i].len;
        }
        let fraction = if total == 0 {
            1.0
        } else {
            (got as f64 / total as f64) as f32
        };
        cell_ui(ui, bar, |ui| {
            progress(ui, bar.width() - 24.0, fraction, TEAL)
        });
    } else {
        let risk = row
            .files
            .iter()
            .find_map(|i| safety::risk(&t.files[*i].path));
        match risk.filter(|_| closed.is_none()) {
            Some(risk) => cell(ui, bar, RichText::new(risk).color(WARNING)),
            None => cell(ui, bar, dim("Skipped")),
        }
    }
    let size_of_all = row.files.iter().map(|i| t.files[*i].len).sum();
    // None when the files in a folder have different priorities.
    let first = t.files[row.files[0]].priority;
    let same = (row.files.iter().all(|i| t.files[*i].priority == first)).then_some(first);
    let text = match same.filter(|_| count > 0 && !all_done) {
        Some(Priority::High) => format!("{}, high", size(size_of_all)),
        Some(Priority::Low) => format!("{}, low", size(size_of_all)),
        _ => size(size_of_all),
    };
    cell(ui, bytes, dim(text));
    #[cfg(feature = "window")]
    if closed.is_none() && player::can_play(t, row.files[0]) {
        let place = bytes.with_min_x(bytes.right() - 62.0);
        cell_ui(ui, place, |ui| {
            ui.spacing_mut().button_padding = vec2(12.0, 2.0);
            ui.spacing_mut().interact_size.y = 26.0;
            play = ui.button("Play").clicked();
        });
    }
    let mut rename = false;
    let mut priority = None;
    response.context_menu(|ui| {
        ui.add_enabled_ui(!all_done, |ui| {
            ui.menu_button("Priority", |ui| {
                for (p, name) in Priority::ALL {
                    if radio(ui, same == Some(p), name).clicked() {
                        priority = Some(p);
                        ui.close();
                    }
                }
            });
        });
        let can_rename = row.part.is_some() || t.own_folder.is_some();
        if can_rename && ui.button("Rename…").clicked() {
            rename = true;
            ui.close();
        }
    });
    Clicked {
        arrow,
        change,
        play,
        rename,
        priority,
    }
}
