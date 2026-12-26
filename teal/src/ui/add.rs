//! The dialog for adding a torrent: choose files, rename them, pick a folder.

use super::{parts::*, theme::*};
use crate::{
    engine::{NewTorrent, plan},
    safety::{self, Review},
};
use eframe::egui::{
    self, Align, Key, Label, Layout, Rect, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, vec2,
};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

pub enum AddDialog {
    /// Waiting for a magnet link or a file.
    Ask {
        link: String,
        error: Option<String>,
    },
    /// Fetching a magnet link's file list, or adding.
    Busy(&'static str),
    Choose(Box<Draft>),
}

pub enum Action {
    None,
    Close,
    OpenFile,
    Magnet(String),
    Add(Box<NewTorrent>),
}

impl AddDialog {
    pub fn ask() -> Self {
        Self::Ask {
            link: String::new(),
            error: None,
        }
    }

    pub fn failed(error: String) -> Self {
        Self::Ask {
            link: String::new(),
            error: Some(error),
        }
    }

    pub fn show(&mut self, ui: &mut Ui) -> Action {
        match self {
            Self::Ask { link, error } => ask(ui, link, error.as_deref()),
            Self::Busy(what) => {
                ui.set_width(460.0);
                ui.heading("Add torrent");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(*what);
                });
                ui.add_space(12.0);
                if secondary(ui, "Cancel", true).clicked() {
                    Action::Close
                } else {
                    Action::None
                }
            }
            Self::Choose(draft) => draft.show(ui),
        }
    }

    /// Escape should end a rename before it closes the dialog.
    pub fn keeps_open(&self) -> bool {
        matches!(self, Self::Choose(d) if d.renaming.is_some() || d.just_renamed)
    }
}

fn ask(ui: &mut Ui, link: &mut String, error: Option<&str>) -> Action {
    ui.set_width(520.0);
    ui.heading("Add torrent");
    ui.add_space(4.0);
    ui.label("Paste a magnet link, or choose a torrent file.");
    let mut action = Action::None;
    ui.horizontal(|ui| {
        let width = ui.available_width() - 99.0;
        let input = field(ui, link, "magnet:?xt=…", width);
        if link.is_empty() && error.is_none() {
            input.request_focus();
        }
        let enter = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if (primary(ui, "Continue", !link.trim().is_empty()).clicked() || enter)
            && !link.trim().is_empty()
        {
            action = Action::Magnet(link.trim().to_owned());
        }
    });
    if let Some(error) = error {
        ui.colored_label(DANGER, error);
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if secondary(ui, "Choose torrent file…", true).clicked() {
            action = Action::OpenFile;
        }
        if secondary(ui, "Cancel", true).clicked() {
            action = Action::Close;
        }
    });
    action
}

#[derive(Clone)]
struct Row {
    depth: usize,
    label: String,
    /// Files below this row, or the one file it is.
    files: Vec<usize>,
    /// Which part of the files' paths this row names. None is the torrent's own folder.
    part: Option<usize>,
    /// Set for folders. Identifies the folder when it is collapsed.
    folder: Option<String>,
}

pub struct Draft {
    review: Review,
    download_dir: String,
    folder: Option<String>,
    paths: Vec<Vec<String>>,
    wanted: Vec<bool>,
    reuse_files: bool,
    collapsed: HashSet<String>,
    rows: Vec<Row>,
    renaming: Option<(usize, String, bool)>,
    just_renamed: bool,
    problem: Option<String>,
    pub error: Option<String>,
}

#[derive(Default)]
struct Tree {
    folders: BTreeMap<String, Tree>,
    files: Vec<usize>,
}

impl Tree {
    fn all_files(&self, out: &mut Vec<usize>) {
        out.extend(&self.files);
        self.folders.values().for_each(|f| f.all_files(out));
    }
}

impl Draft {
    pub fn new(review: Review, download_dir: &std::path::Path) -> Self {
        let mut draft = Self {
            download_dir: download_dir.display().to_string(),
            folder: review.folder.clone(),
            paths: review
                .files
                .iter()
                .map(|f| f.path.split('\\').map(str::to_owned).collect())
                .collect(),
            wanted: review
                .files
                .iter()
                .map(|f| !f.padding && f.risk.is_none())
                .collect(),
            reuse_files: false,
            collapsed: HashSet::new(),
            rows: Vec::new(),
            renaming: None,
            just_renamed: false,
            problem: None,
            error: None,
            review,
        };
        draft.changed();
        draft
    }

    pub fn start_rename(&mut self, row: usize) {
        self.renaming = Some((row, self.rows[row].label.clone(), true));
    }

    fn joined(&self) -> Vec<String> {
        self.paths.iter().map(|p| p.join("\\")).collect()
    }

    fn chosen(&self) -> Vec<usize> {
        (0..self.wanted.len()).filter(|i| self.wanted[*i]).collect()
    }

    /// Rebuilds the visible rows and checks the names again.
    fn changed(&mut self) {
        let mut tree = Tree::default();
        for (i, path) in self
            .paths
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.review.files[*i].padding)
        {
            let mut at = &mut tree;
            for part in &path[..path.len() - 1] {
                at = at.folders.entry(part.clone()).or_default();
            }
            at.files.push(i);
        }
        self.rows.clear();
        let mut depth = 0;
        if let Some(folder) = &self.folder {
            let mut files = Vec::new();
            tree.all_files(&mut files);
            self.rows.push(Row {
                depth,
                label: folder.clone(),
                files,
                part: None,
                folder: Some(String::new()),
            });
            depth = 1;
        }
        if !self.collapsed.contains("") {
            self.add_rows(&tree, depth, 0, "");
        }
        // Checked part by part first: a typed backslash must not create a folder.
        let parts = self
            .paths
            .iter()
            .flatten()
            .try_for_each(|p| safety::check_name(p));
        self.problem = parts
            .and_then(|()| {
                plan(
                    &self.review,
                    &PathBuf::from(self.download_dir.trim()),
                    self.folder.clone(),
                    self.joined(),
                    self.chosen(),
                )
            })
            .err()
            .map(|e| e.to_string());
    }

    fn add_rows(&mut self, tree: &Tree, depth: usize, part: usize, parent: &str) {
        for (name, folder) in &tree.folders {
            let key = format!("{parent}\\{name}");
            let mut files = Vec::new();
            folder.all_files(&mut files);
            self.rows.push(Row {
                depth,
                label: name.clone(),
                files,
                part: Some(part),
                folder: Some(key.clone()),
            });
            if !self.collapsed.contains(&key) {
                self.add_rows(folder, depth + 1, part + 1, &key);
            }
        }
        for &i in &tree.files {
            let label = self.paths[i][part].clone();
            self.rows.push(Row {
                depth,
                label,
                files: vec![i],
                part: Some(part),
                folder: None,
            });
        }
    }

    fn show(&mut self, ui: &mut Ui) -> Action {
        let screen = ui.ctx().content_rect().size();
        ui.set_width((screen.x - 80.0).clamp(420.0, 820.0));
        self.just_renamed = false;
        let mut action = Action::None;

        ui.add(Label::new(RichText::new(&self.review.name).heading()).truncate());
        if self.review.private {
            ui.label(dim(
                "Private torrent. Peers come from its own tracker only.",
            ));
        }
        if self.review.dropped_trackers > 0 {
            ui.label(dim(format!(
                "Removed {} unsafe or excess tracker address{}.",
                self.review.dropped_trackers,
                if self.review.dropped_trackers == 1 {
                    ""
                } else {
                    "es"
                }
            )));
        }
        ui.add_space(8.0);
        ui.label("Save in");
        ui.horizontal(|ui| {
            let width = ui.available_width() - 97.0;
            if field(ui, &mut self.download_dir, "D:\\Downloads", width).changed() {
                self.changed();
            }
            if secondary(ui, "Browse…", true).clicked()
                && let Some(folder) = rfd::FileDialog::new()
                    .set_directory(self.download_dir.trim())
                    .pick_folder()
            {
                self.download_dir = folder.display().to_string();
                self.changed();
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("Files");
            ui.label(dim("Double-click a name to rename it."));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Select none").clicked() {
                    self.wanted.fill(false);
                    self.changed();
                }
                if ui.button("Select all").clicked() {
                    for (wanted, file) in self.wanted.iter_mut().zip(&self.review.files) {
                        *wanted = !file.padding;
                    }
                    self.changed();
                }
            });
        });
        let height = (screen.y - 460.0).clamp(120.0, 380.0);
        egui::Frame::new()
            .fill(GROUND)
            .corner_radius(RADIUS)
            .inner_margin(6)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ScrollArea::vertical()
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show_rows(ui, 34.0, self.rows.len(), |ui, range| {
                        for i in range {
                            if self.row(ui, i) {
                                break;
                            }
                        }
                    });
            });

        let risky = self.chosen().iter().any(|i| self.risk(*i).is_some());
        if risky {
            ui.colored_label(
                WARNING,
                "You chose a file that can run code. Only open it if you trust where it came from.",
            );
        } else if (0..self.paths.len()).any(|i| self.risk(i).is_some()) {
            ui.colored_label(WARNING, "Files that can run code start unselected.");
        }
        ui.add_space(4.0);
        checkbox(
            ui,
            &mut self.reuse_files,
            false,
            "Continue from existing files",
        )
        .on_hover_text(
            "Uses files already in the folder. Parts that don't match the torrent are replaced.",
        );
        if let Some(error) = self.problem.as_ref().or(self.error.as_ref()) {
            ui.colored_label(DANGER, error);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let ready = self.problem.is_none() && self.renaming.is_none();
            if primary(ui, "Download", ready).clicked() {
                action = Action::Add(Box::new(NewTorrent {
                    review: self.review.clone(),
                    download_dir: PathBuf::from(self.download_dir.trim()),
                    folder: self.folder.clone(),
                    paths: self.joined(),
                    wanted: self.chosen(),
                    reuse_files: self.reuse_files,
                }));
            }
            if secondary(ui, "Cancel", true).clicked() {
                action = Action::Close;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let bytes: u64 = self
                    .chosen()
                    .iter()
                    .map(|i| self.review.files[*i].len)
                    .sum();
                ui.label(dim(format!(
                    "{} of {}",
                    size(bytes),
                    size(self.review.total)
                )));
            });
        });
        action
    }

    /// The original name counts too, so renaming a program doesn't hide the warning.
    fn risk(&self, file: usize) -> Option<String> {
        let now = self.paths[file].last().and_then(|n| safety::risk(n));
        now.or_else(|| self.review.files[file].risk.clone())
    }

    /// Returns true when the rows changed and must be drawn again.
    fn row(&mut self, ui: &mut Ui, index: usize) -> bool {
        let row = self.rows[index].clone();
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
        response.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, format!("Rename {}", row.label))
        });
        if response.hovered() {
            ui.painter().rect_filled(rect, 6, HOVER);
        }
        let mut changed = false;
        let mut rename = response.double_clicked()
            || (response.has_focus() && ui.input(|i| i.key_pressed(Key::F2)));
        response.context_menu(|ui| {
            if ui.button("Rename").clicked() {
                rename = true;
                ui.close();
            }
        });

        let selected = row.files.iter().filter(|i| self.wanted[**i]).count();
        cell_ui(ui, rect.shrink2(vec2(6.0, 0.0)), |ui| {
            ui.add_space(row.depth as f32 * 22.0);
            if let Some(key) = &row.folder {
                let (arrow, toggle) = ui.allocate_exact_size(vec2(16.0, 24.0), Sense::click());
                let closed = self.collapsed.contains(key);
                toggle.widget_info(|| {
                    let verb = if closed { "Expand" } else { "Collapse" };
                    WidgetInfo::labeled(Role::Button, true, format!("{verb} {}", row.label))
                });
                let c = arrow.center();
                let points = if closed {
                    vec![
                        c + vec2(-3.0, -5.0),
                        c + vec2(3.0, 0.0),
                        c + vec2(-3.0, 5.0),
                    ]
                } else {
                    vec![
                        c + vec2(-5.0, -3.0),
                        c + vec2(0.0, 3.0),
                        c + vec2(5.0, -3.0),
                    ]
                };
                ui.painter()
                    .add(egui::Shape::line(points, egui::Stroke::new(1.8, TEXT_DIM)));
                if toggle.clicked() {
                    if !self.collapsed.remove(key) {
                        self.collapsed.insert(key.clone());
                    }
                    changed = true;
                }
            } else {
                ui.add_space(24.0);
            }
            let all = selected == row.files.len();
            let mut on = all;
            if checkbox(ui, &mut on, selected > 0 && !all, "").clicked() {
                let on = selected < row.files.len();
                row.files.iter().for_each(|i| self.wanted[*i] = on);
                changed = true;
            }

            if let Some((_, text, first)) = self.renaming.as_mut().filter(|(i, ..)| *i == index) {
                let edit = ui.add(
                    egui::TextEdit::singleline(text).desired_width(ui.available_width() - 90.0),
                );
                if *first {
                    edit.request_focus();
                    // Select the name without its ending, so the file type is kept.
                    let end = match (row.folder.is_none(), text.rfind('.')) {
                        (true, Some(dot)) if dot > 0 => text[..dot].chars().count(),
                        _ => text.chars().count(),
                    };
                    let mut state =
                        egui::TextEdit::load_state(ui.ctx(), edit.id).unwrap_or_default();
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(end),
                        )));
                    state.store(ui.ctx(), edit.id);
                    *first = false;
                } else if edit.lost_focus() {
                    let name = text.trim().to_owned();
                    let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
                    self.renaming = None;
                    self.just_renamed = true;
                    if !cancelled {
                        self.rename(&row, name);
                        changed = true;
                    }
                }
            } else {
                let risk = row
                    .folder
                    .is_none()
                    .then(|| self.risk(row.files[0]))
                    .flatten();
                let room = ui.available_width() - 90.0 - if risk.is_some() { 260.0 } else { 0.0 };
                let color = if selected > 0 { TEXT } else { TEXT_DIM };
                let (name, _) = ui.allocate_exact_size(vec2(room.max(60.0), 24.0), Sense::hover());
                cell(
                    ui,
                    name,
                    RichText::new(safety::clean(&row.label)).color(color),
                );
                if let Some(risk) = risk {
                    ui.add(
                        Label::new(RichText::new(risk).color(WARNING).small())
                            .truncate()
                            .selectable(false),
                    );
                }
            }
        });
        let bytes: u64 = row.files.iter().map(|i| self.review.files[*i].len).sum();
        let right = Rect::from_min_max(egui::pos2(rect.right() - 84.0, rect.top()), rect.max);
        cell(ui, right, dim(size(bytes)));

        if rename && self.renaming.is_none() {
            self.start_rename(index);
        }
        if changed {
            self.changed();
        }
        changed
    }

    fn rename(&mut self, row: &Row, name: String) {
        match row.part {
            None => self.folder = Some(name),
            Some(part) => row
                .files
                .iter()
                .for_each(|i| self.paths[*i][part] = name.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::ReviewFile;

    fn draft() -> Draft {
        let file = |path: &str| ReviewFile {
            path: path.into(),
            len: 10,
            padding: false,
            risk: safety::risk(path),
        };
        let review = Review {
            info_hash: "x".into(),
            name: "Pack".into(),
            folder: Some("Pack".into()),
            files: vec![
                file("a.mkv"),
                file("subs\\en.srt"),
                file("subs\\nl.srt"),
                file("run.mp4.exe"),
            ],
            total: 40,
            private: false,
            dropped_trackers: 0,
            bytes: Vec::new(),
        };
        Draft::new(review, std::path::Path::new("C:\\Downloads"))
    }

    fn rename(d: &mut Draft, from: &str, to: &str) {
        let row = d.rows.iter().find(|r| r.label == from).unwrap().clone();
        d.rename(&row, to.into());
        d.changed();
    }

    #[test]
    fn programs_start_unselected() {
        assert_eq!(draft().chosen(), [0, 1, 2]);
    }

    #[test]
    fn renames_folders_and_files() {
        let mut d = draft();
        rename(&mut d, "subs", "Subtitles");
        rename(&mut d, "en.srt", "English.srt");
        rename(&mut d, "Pack", "Film");
        assert_eq!(d.folder.as_deref(), Some("Film"));
        assert_eq!(
            d.joined()[..3],
            ["a.mkv", "Subtitles\\English.srt", "Subtitles\\nl.srt"]
        );
        assert_eq!(d.problem, None);
    }

    #[test]
    fn bad_names_block_the_download() {
        for (from, to) in [
            ("a.mkv", ".."),
            ("a.mkv", "x\\y"),
            ("Pack", "C:"),
            ("nl.srt", "EN.srt"),
            ("a.mkv", "Subs"),
            ("subs", ""),
        ] {
            let mut d = draft();
            rename(&mut d, from, to);
            assert!(d.problem.is_some(), "{from} to {to}");
        }
    }

    #[test]
    fn renaming_a_program_keeps_its_warning() {
        let mut d = draft();
        rename(&mut d, "run.mp4.exe", "run.mp4");
        assert!(d.risk(3).is_some());
    }
}
