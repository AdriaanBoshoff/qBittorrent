//! A field for a folder with a Browse button. The window asks Windows. In a browser, Teal shows
//! the folders of the computer that it runs on.

use super::parts::*;
use crate::model::EXAMPLE_FOLDER;
use eframe::egui::Ui;

/// Tells whether the folder changed.
pub fn folder(ui: &mut Ui, path: &mut String) -> bool {
    ui.horizontal(|ui| {
        let width = ui.available_width() - 97.0;
        let typed = field(ui, path, EXAMPLE_FOLDER, width);
        let browse = secondary(ui, "Browse…", true).clicked();
        #[cfg(feature = "window")]
        let chosen = browse
            .then(|| {
                rfd::FileDialog::new()
                    .set_directory(path.trim())
                    .pick_folder()
            })
            .flatten()
            .map(|p| p.display().to_string());
        #[cfg(not(feature = "window"))]
        let chosen = remote::choose(ui, typed.id, browse.then_some(path.as_str()));
        let changed = typed.changed() || chosen.is_some();
        if let Some(chosen) = chosen {
            *path = chosen;
        }
        changed
    })
    .inner
}

#[cfg(not(feature = "window"))]
mod remote {
    use super::*;
    use crate::{engine, safety, ui::theme::*, web::Folders};
    use eframe::egui::{
        Button, Color32, Context, Frame, Id, Key, Label, Modal, Rect, RichText, ScrollArea, Sense,
        pos2, vec2,
    };
    use std::sync::{Arc, Mutex, mpsc::Receiver};

    struct Picker {
        now: Folders,
        /// Comes from Teal.
        next: Option<Receiver<Result<Folders, String>>>,
        /// The name of a folder that is being made.
        new: Option<String>,
        error: Option<String>,
    }

    impl Picker {
        fn open(&mut self, ctx: &Context, path: &str, nearest: bool) {
            self.next = Some(engine::folders(ctx, path, nearest));
        }

        /// The chosen folder, or an empty text to close without one.
        fn show(&mut self, ui: &mut Ui) -> Option<String> {
            if let Some(answer) = self.next.as_ref().and_then(|n| n.try_recv().ok()) {
                self.next = None;
                match answer {
                    Ok(now) => (self.now, self.new, self.error) = (now, None, None),
                    Err(e) => self.error = Some(e),
                }
            }
            let ready = self.next.is_none();
            let ctx = ui.ctx().clone();
            let screen = ctx.content_rect().size();
            ui.set_width((screen.x - 120.0).clamp(320.0, 560.0));
            ui.heading("Choose a folder");
            let place = match self.now.path.as_str() {
                "" if ready => "Drives",
                "" => "Loading…",
                path => path,
            };
            ui.add(Label::new(dim(place)).truncate());
            ui.add_space(4.0);

            let mut open = None;
            Frame::new()
                .fill(GROUND)
                .corner_radius(RADIUS)
                .inner_margin(6)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let up = usize::from(self.now.up.is_some());
                    let rows = self.now.folders.len() + up;
                    let height = (screen.y - 330.0).clamp(140.0, 360.0);
                    ScrollArea::vertical()
                        // Every folder starts at its top.
                        .id_salt(&self.now.path)
                        .max_height(height)
                        .min_scrolled_height(height)
                        .auto_shrink([false, false])
                        .show_rows(ui, 34.0, rows, |ui, range| {
                            for i in range {
                                let (name, path) = match &self.now.up {
                                    Some(path) if i == 0 => ("Up", path),
                                    _ => {
                                        let f = &self.now.folders[i - up];
                                        (f.name.as_str(), &f.path)
                                    }
                                };
                                if row(ui, name, i < up) && ready {
                                    open = Some(path.clone());
                                }
                            }
                            if ready && self.now.folders.is_empty() && self.error.is_none() {
                                ui.add_space(8.0);
                                ui.label(dim("   No folders in here."));
                            }
                        });
                });
            if let Some(path) = open {
                self.error = None;
                self.open(&ctx, &path, false);
            }

            let here = ready && !self.now.path.is_empty();
            let mut create = None;
            if let Some(name) = &mut self.new {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let width = ui.available_width() - 85.0;
                    let edit = field(ui, name, "Name of the new folder", width);
                    if ctx.memory(|m| m.focused().is_none()) && !edit.lost_focus() {
                        edit.request_focus();
                        // The field takes letters from the next picture on, so that comes at once.
                        ui.ctx().request_repaint();
                    }
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let good = here && safety::check_name(name.trim()).is_ok();
                    if secondary(ui, "Create", good).clicked() || enter && good {
                        create = Some(name.trim().to_owned());
                    }
                });
            }
            if let Some(name) = create {
                self.next = Some(engine::create_folder(&ctx, &self.now.path, &name));
            }
            if let Some(error) = &self.error {
                ui.colored_label(DANGER, error);
            }
            ui.add_space(8.0);
            let mut done = None;
            ui.horizontal(|ui| {
                if primary(ui, "Choose this folder", here).clicked() {
                    done = Some(self.now.path.clone());
                }
                if secondary(ui, "New folder", here && self.new.is_none()).clicked() {
                    self.new = Some(String::new());
                }
                if secondary(ui, "Cancel", true).clicked() {
                    done = Some(String::new());
                }
            });
            done
        }
    }

    fn row(ui: &mut Ui, name: &str, up: bool) -> bool {
        let size = vec2(ui.available_width(), 34.0);
        let text = RichText::new(format!("       {name}"));
        let button = Button::new(if up { text.color(TEXT_DIM) } else { text })
            .fill(Color32::TRANSPARENT)
            .truncate()
            .min_size(size)
            .sense(Sense::click());
        let response = ui
            .allocate_ui_with_layout(
                size,
                eframe::egui::Layout::left_to_right(eframe::egui::Align::Center)
                    .with_main_justify(true)
                    .with_main_align(eframe::egui::Align::Min),
                |ui| ui.add(button),
            )
            .inner;
        let c = pos2(response.rect.left() + 20.0, response.rect.center().y);
        let paint = ui.painter();
        if up {
            let points = vec![c + vec2(-5.0, 2.5), c + vec2(0.0, -2.5), c + vec2(5.0, 2.5)];
            paint.add(eframe::egui::Shape::line(points, (1.5, TEXT_DIM)));
        } else {
            let tab = Rect::from_min_size(c + vec2(-7.0, -6.0), vec2(7.0, 4.0));
            let body = Rect::from_min_size(c + vec2(-7.0, -4.0), vec2(14.0, 10.0));
            paint.rect_filled(tab, 1.5, TEAL);
            paint.rect_filled(body, 1.5, TEAL);
        }
        response.clicked()
    }

    /// Opens the folder browser for a field, and gives the folder once one is chosen.
    pub fn choose(ui: &Ui, id: Id, start: Option<&str>) -> Option<String> {
        let ctx = ui.ctx();
        let id = id.with("folders");
        if let Some(start) = start {
            let mut picker = Picker {
                now: Folders::default(),
                next: None,
                new: None,
                error: None,
            };
            picker.open(ctx, start, true);
            ctx.data_mut(|d| d.insert_temp(id, Arc::new(Mutex::new(picker))));
        }
        let picker = ctx.data(|d| d.get_temp::<Arc<Mutex<Picker>>>(id))?;
        let answer = Modal::new(id)
            .backdrop_color(Color32::from_black_alpha(140))
            .frame(Frame::new().fill(PANEL).corner_radius(14).inner_margin(24))
            .show(ctx, |ui| picker.lock().unwrap().show(ui));
        let done = match answer.inner {
            None if answer.should_close() => Some(String::new()),
            done => done,
        };
        if done.is_some() {
            ctx.data_mut(|d| d.remove::<Arc<Mutex<Picker>>>(id));
        }
        done.filter(|p| !p.is_empty())
    }
}
