//! The web panel's page in the settings.

use super::{parts::*, theme::*};
use crate::web::{self, Status, WebPanel};
use eframe::egui::{self, DragValue, Layout, RichText, Ui, vec2};

#[derive(Default)]
pub struct WebPage {
    name: String,
    password: String,
    viewer: bool,
    error: Option<String>,
}

fn wrapped(ui: &mut Ui, text: RichText) {
    ui.add(egui::Label::new(text).wrap());
}

impl WebPage {
    /// A user was typed in, but not added yet.
    pub fn typed(&self) -> bool {
        !self.name.trim().is_empty() || !self.password.is_empty()
    }

    pub fn add(&mut self, web: &mut WebPanel) -> Result<(), String> {
        let result = web::set_user(web, &self.name, &self.password, !self.viewer);
        self.error = result.err().map(|e| format!("{e:#}"));
        match &self.error {
            Some(e) => Err(e.clone()),
            None => {
                *self = Self::default();
                Ok(())
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, web: &mut WebPanel, saved: &WebPanel, status: &Status) {
        ui.label(dim("See and control Teal in a browser."));
        ui.add_space(4.0);
        checkbox(ui, &mut web.on, false, "Turn on the web panel");
        match status {
            Status::Failed(why) => wrapped(ui, RichText::new(why).color(DANGER)),
            Status::Running { fingerprint, .. } if saved.on => {
                for address in web::addresses(saved) {
                    ui.hyperlink(address);
                }
                wrapped(
                    ui,
                    dim(
                        "Your browser warns you on the first visit, because Teal made the \
                         certificate itself. Go on only if the browser shows this SHA-256 \
                         fingerprint:",
                    )
                    .small(),
                );
                wrapped(ui, RichText::new(fingerprint).monospace().size(12.0));
            }
            _ if web.on && !saved.on => wrapped(ui, dim("It starts when you save.").small()),
            _ => {}
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Port");
            ui.add(DragValue::new(&mut web.port).range(1..=65535).speed(0.2));
        });
        ui.add_space(4.0);
        checkbox(
            ui,
            &mut web.network,
            false,
            "Other devices can open it too, not only this PC",
        );

        ui.add_space(10.0);
        ui.label(RichText::new("Users").font(semibold(15.0)));
        if web.users.is_empty() {
            ui.label(dim("Nobody can sign in yet. Add yourself first."));
        }
        let mut remove = None;
        for (i, user) in web.users.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.set_height(36.0);
                ui.label(&user.name);
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary(ui, "Remove", true).clicked() {
                        remove = Some(i);
                    }
                    let role = |admin| {
                        if admin {
                            "Can change everything"
                        } else {
                            "Can only look"
                        }
                    };
                    egui::ComboBox::from_id_salt(("role", i))
                        .selected_text(role(user.admin))
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for admin in [true, false] {
                                ui.selectable_value(&mut user.admin, admin, role(admin));
                            }
                        });
                });
            });
        }
        if let Some(i) = remove {
            web.users.remove(i);
        }
        let width = ui.available_width() / 2.0 - 30.0;
        ui.horizontal(|ui| {
            field(ui, &mut self.name, "Name", width);
            let hint = format!("Password, at least {} characters", web::MIN_PASSWORD);
            password(ui, &mut self.password, &hint, width);
        });
        ui.horizontal(|ui| {
            let known = web.users.iter().any(|u| u.name == self.name.trim());
            let text = if known { "Change password" } else { "Add user" };
            let ready = !self.name.trim().is_empty() && !self.password.is_empty();
            if secondary(ui, text, ready).clicked() {
                let _ = self.add(web);
            }
            checkbox(ui, &mut self.viewer, false, "Can only look");
        });
        if let Some(error) = &self.error {
            ui.colored_label(DANGER, error);
        }

        ui.add_space(10.0);
        ui.label(RichText::new("Addresses").font(semibold(15.0)));
        wrapped(
            ui,
            dim("One address or range in each line. Blocked ones always win.").small(),
        );
        ui.columns(2, |columns| {
            for (ui, (name, list)) in columns
                .iter_mut()
                .zip([("Allowed", &mut web.allow), ("Blocked", &mut web.block)])
            {
                let label = ui.label(name);
                ui.add(
                    egui::TextEdit::multiline(list)
                        .desired_rows(5)
                        .desired_width(f32::INFINITY)
                        .margin(vec2(12.0, 9.0)),
                )
                .labelled_by(label.id);
            }
        });
        if web.allow.trim() != web::HOME
            && secondary(ui, "Allow my home network only", true).clicked()
        {
            web.allow = web::HOME.into();
        }
    }
}
