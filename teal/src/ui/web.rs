//! The web panel's page in the settings.

use super::{parts::*, theme::*};
#[cfg(all(windows, feature = "window"))]
use crate::firewall::{self, Access};
use crate::web::{self, Status, WebPanel};
use eframe::egui::{self, DragValue, Layout, RichText, Ui, vec2};
#[cfg(all(windows, feature = "window"))]
use std::sync::mpsc::{Receiver, channel};

/// Asks Windows to let other devices in, and remembers what the firewall says now.
#[cfg(all(windows, feature = "window"))]
#[derive(Default)]
pub struct Firewall {
    known: Option<(u16, Access)>,
    asked: Option<Receiver<anyhow::Result<()>>>,
    problem: Option<String>,
}

#[cfg(all(windows, feature = "window"))]
impl Firewall {
    pub fn access(&mut self, port: u16) -> Access {
        if let Some(result) = self.asked.as_ref().and_then(|a| a.try_recv().ok()) {
            self.problem = result.err().map(|e| format!("{e:#}"));
            (self.asked, self.known) = (None, None);
        }
        match self.known {
            Some((p, access)) if p == port => access,
            _ => {
                let access = firewall::access(port);
                self.known = Some((port, access));
                access
            }
        }
    }

    pub fn ask(&mut self, ctx: &egui::Context, port: u16) {
        let (tell, asked) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tell.send(firewall::ask(port));
            ctx.request_repaint();
        });
        (self.asked, self.problem) = (Some(asked), None);
    }

    fn waits(&self) -> bool {
        self.asked.is_some()
    }
}

/// Comes after saving, when other devices could not reach the web panel yet.
#[cfg(all(windows, feature = "window"))]
pub struct FirewallDialog {
    port: u16,
    firewall: Firewall,
}

#[cfg(all(windows, feature = "window"))]
impl FirewallDialog {
    /// None if nothing has to be asked.
    pub fn new(web: &WebPanel, before: &WebPanel) -> Option<Self> {
        let shared = |w: &WebPanel| (w.on && w.network).then_some(w.port);
        let port = shared(web).filter(|_| shared(web) != shared(before))?;
        let mut firewall = Firewall::default();
        (firewall.access(port) != Access::Open).then_some(Self { port, firewall })
    }

    /// For the pictures of every screen.
    pub fn sample() -> Self {
        let firewall = Firewall {
            known: Some((8443, Access::Closed)),
            ..Default::default()
        };
        Self {
            port: 8443,
            firewall,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let access = self.firewall.access(self.port);
        if access == Access::Open {
            return false;
        }
        ui.set_width(460.0);
        ui.heading("Allow the web panel in Windows Firewall?");
        ui.add_space(4.0);
        wrapped(
            ui,
            RichText::new(format!(
                "Other devices can't open the web panel yet. This lets them reach Teal on port {}, \
                 in every network this PC joins. Teal still turns away addresses that are not on \
                 your list.",
                self.port
            )),
        );
        if access == Access::Blocked {
            wrapped(
                ui,
                dim("Windows has a rule that blocks Teal. It is switched off too."),
            );
        }
        if let Some(problem) = &self.firewall.problem {
            wrapped(ui, RichText::new(problem).color(DANGER));
        }
        ui.add_space(8.0);
        let mut keep = true;
        ui.horizontal(|ui| {
            let waits = self.firewall.waits();
            let text = if waits {
                "Waiting for Windows…"
            } else {
                "Allow"
            };
            if primary(ui, text, !waits).clicked() {
                self.firewall.ask(ui.ctx(), self.port);
            }
            if secondary(ui, "Not now", !waits).clicked() {
                keep = false;
            }
        });
        keep
    }
}

#[derive(Default)]
pub struct WebPage {
    #[cfg(all(windows, feature = "window"))]
    firewall: Firewall,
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

    pub fn show(
        &mut self,
        ui: &mut Ui,
        web: &mut WebPanel,
        saved: &WebPanel,
        status: &Status,
        windowless: bool,
    ) {
        ui.label(dim("See and control Teal in a browser."));
        ui.add_space(4.0);
        if !windowless {
            checkbox(ui, &mut web.on, false, "Turn on the web panel");
        }
        match status {
            Status::Failed(why) => wrapped(ui, RichText::new(why).color(DANGER)),
            Status::Running { fingerprint, .. } if saved.on => {
                for address in web::addresses(saved) {
                    ui.hyperlink(address);
                }
                if let Some(fingerprint) = fingerprint {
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
        checkbox(ui, &mut web.https, false, "Use HTTPS");
        if web.https {
            wrapped(
                ui,
                dim("Addresses with http:// are sent on to https://.").small(),
            );
        } else {
            wrapped(
                ui,
                RichText::new(
                    "Without HTTPS, others in the network can read the passwords and take over \
                     the panel.",
                )
                .color(WARNING),
            );
        }
        ui.add_space(4.0);
        checkbox(
            ui,
            &mut web.network,
            false,
            "Other devices can open it too, not only this PC",
        );
        #[cfg(all(windows, feature = "window"))]
        if web.on && web.network && *saved == *web && self.firewall.access(web.port) != Access::Open
        {
            wrapped(
                ui,
                dim("Windows Firewall may keep other devices out.").small(),
            );
            if secondary(ui, "Allow in Windows Firewall", !self.firewall.waits()).clicked() {
                self.firewall.ask(ui.ctx(), web.port);
            }
            if let Some(problem) = &self.firewall.problem {
                wrapped(ui, RichText::new(problem).color(DANGER));
            }
        }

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
