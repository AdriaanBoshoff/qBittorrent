//! Turns a list of file paths into the rows of a folder tree.

use super::theme::*;
use eframe::egui::{Response, Role, Sense, Shape, Stroke, Ui, WidgetInfo, vec2};
use std::collections::{BTreeMap, HashSet};

pub const INDENT: f32 = 22.0;

#[derive(Clone)]
pub struct Row {
    pub depth: usize,
    pub label: String,
    /// Files below this row, or the one file it is.
    pub files: Vec<usize>,
    /// Which part of the files' paths this row names. None is the torrent's own folder.
    pub part: Option<usize>,
    /// Set for folders. Identifies the folder when it is collapsed.
    pub folder: Option<String>,
}

#[derive(Default)]
struct Tree {
    folders: BTreeMap<String, Tree>,
    files: Vec<(usize, String)>,
}

impl Tree {
    fn all_files(&self, out: &mut Vec<usize>) {
        out.extend(self.files.iter().map(|(i, _)| *i));
        self.folders.values().for_each(|f| f.all_files(out));
    }

    fn add_rows(
        &self,
        depth: usize,
        part: usize,
        parent: &str,
        collapsed: &HashSet<String>,
        out: &mut Vec<Row>,
    ) {
        for (name, folder) in &self.folders {
            let key = format!("{parent}\\{name}");
            let mut files = Vec::new();
            folder.all_files(&mut files);
            let open = !collapsed.contains(&key);
            out.push(Row {
                depth,
                label: name.clone(),
                files,
                part: Some(part),
                folder: Some(key.clone()),
            });
            if open {
                folder.add_rows(depth + 1, part + 1, &key, collapsed, out);
            }
        }
        out.extend(self.files.iter().map(|(i, name)| Row {
            depth,
            label: name.clone(),
            files: vec![*i],
            part: Some(part),
            folder: None,
        }));
    }
}

/// `top` is the name of the torrent's own folder, if it should be shown.
pub fn rows<'a>(
    top: Option<&str>,
    files: impl Iterator<Item = (usize, Vec<&'a str>)>,
    collapsed: &HashSet<String>,
) -> Vec<Row> {
    let mut tree = Tree::default();
    for (i, mut path) in files {
        let name = path.pop().unwrap_or_default();
        let at = path.into_iter().fold(&mut tree, |at, part| {
            at.folders.entry(part.to_owned()).or_default()
        });
        at.files.push((i, name.to_owned()));
    }
    let mut out = Vec::new();
    if let Some(top) = top {
        let mut files = Vec::new();
        tree.all_files(&mut files);
        out.push(Row {
            depth: 0,
            label: top.to_owned(),
            files,
            part: None,
            folder: Some(String::new()),
        });
    }
    if !collapsed.contains("") {
        tree.add_rows(out.len(), 0, "", collapsed, &mut out);
    }
    out
}

/// The arrow that opens and closes a folder.
pub fn arrow(ui: &mut Ui, closed: bool, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(16.0, 24.0), Sense::click());
    response.widget_info(|| {
        let verb = if closed { "Expand" } else { "Collapse" };
        WidgetInfo::labeled(Role::Button, true, format!("{verb} {label}"))
    });
    let c = rect.center();
    let points = if closed {
        [(-3.0, -5.0), (3.0, 0.0), (-3.0, 5.0)]
    } else {
        [(-5.0, -3.0), (0.0, 3.0), (5.0, -3.0)]
    };
    let points = points.map(|(x, y)| c + vec2(x, y)).to_vec();
    ui.painter()
        .add(Shape::line(points, Stroke::new(1.8, TEXT_DIM)));
    response
}

/// Closes an open folder or opens a closed one.
pub fn toggle(collapsed: &mut HashSet<String>, key: &str) {
    if !collapsed.remove(key) {
        collapsed.insert(key.to_owned());
    }
}
