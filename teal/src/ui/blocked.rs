//! Bans and block lists: the page in the settings, and the question before a ban.
//! Changes here work at once, without the Save button.

use super::{parts::*, theme::*};
use crate::{
    blocks::{self, Blocks, Rule},
    history::now,
    model::Peer,
};
use eframe::egui::{
    Align, ComboBox, Label, Layout, Rect, RichText, ScrollArea, Sense, Ui, pos2, vec2,
};
use std::sync::{Arc, mpsc};

const TIMES: [(&str, Option<u64>); 5] = [
    ("Until I remove it", None),
    ("For 1 hour", Some(3600)),
    ("For 1 day", Some(86_400)),
    ("For 1 week", Some(7 * 86_400)),
    ("For 30 days", Some(30 * 86_400)),
];

fn time_choice(ui: &mut Ui, choice: &mut usize) {
    ComboBox::from_id_salt("block time")
        .selected_text(TIMES[*choice].0)
        .width(140.0)
        .show_ui(ui, |ui| {
            for (i, (name, _)) in TIMES.iter().enumerate() {
                ui.selectable_value(choice, i, *name);
            }
        });
}

fn until(choice: usize) -> Option<u64> {
    TIMES[choice].1.map(|t| now() + t)
}

pub struct BanDialog {
    rule: Rule,
    v6: bool,
    time: usize,
    focused: bool,
    error: Option<String>,
}

impl BanDialog {
    pub fn new(peer: &Peer, torrent: &str) -> Self {
        let mut rule = Rule::new(blocks::person(peer.address.ip()), "", None);
        rule.torrent = torrent.to_owned();
        rule.program = peer.client.clone();
        Self {
            v6: rule.first != rule.last,
            rule,
            time: 0,
            focused: false,
            error: None,
        }
    }

    /// Returns false when the dialog is done.
    pub fn show(&mut self, ui: &mut Ui, blocks: &Blocks) -> bool {
        let mut keep = true;
        ui.set_width(440.0);
        ui.heading("Ban this peer?");
        ui.label(format!(
            "{} is disconnected now and can't connect again, for any torrent.",
            self.rule.name()
        ));
        if self.v6 {
            ui.label(
                dim(
                    "This is the whole connection of that person. One IPv6 address is not \
                     enough, because it changes often.",
                )
                .small(),
            );
        }
        ui.add_space(8.0);
        let reason = field(
            ui,
            &mut self.rule.reason,
            "Reason (optional)",
            ui.available_width() - 24.0,
        );
        if !std::mem::replace(&mut self.focused, true) {
            reason.request_focus();
            ui.ctx().request_repaint();
        }
        ui.add_space(4.0);
        time_choice(ui, &mut self.time);
        if let Some(error) = &self.error {
            ui.colored_label(DANGER, error);
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if danger(ui, "Ban").clicked() {
                let mut rule = self.rule.clone();
                rule.reason = rule.reason.trim().chars().take(200).collect();
                rule.until = until(self.time);
                match blocks.add(rule) {
                    Ok(()) => keep = false,
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            if secondary(ui, "Cancel", true).clicked() {
                keep = false;
            }
        });
        keep
    }
}

#[derive(Default)]
pub struct BlockedPage {
    range: String,
    reason: String,
    time: usize,
    /// The rule that the fields above belong to.
    editing: Option<Rule>,
    search: String,
    message: Option<(bool, String)>,
    import: Option<mpsc::Receiver<Result<String, String>>>,
}

impl BlockedPage {
    pub fn show(&mut self, ui: &mut Ui, blocks: &Arc<Blocks>) {
        ui.label(dim(
            "Teal never connects to these addresses. Changes on this page work at once.",
        ));
        if let Some(problem) = blocks.problem() {
            ui.add(Label::new(RichText::new(problem).color(DANGER)).wrap());
        }
        ui.add_space(6.0);
        self.fields(ui, blocks);
        if let Some((good, text)) = &self.message {
            ui.label(RichText::new(text).color(if *good { TEAL } else { DANGER }));
        }
        ui.add_space(6.0);
        self.rules(ui, blocks);
        ui.add_space(12.0);
        self.lists(ui, blocks);
    }

    fn done(&mut self, result: anyhow::Result<()>, good: String) {
        self.message = Some(match result {
            Ok(()) => (true, good),
            Err(e) => (false, format!("{e:#}")),
        });
    }

    fn fields(&mut self, ui: &mut Ui, blocks: &Blocks) {
        let width = ui.available_width();
        ui.horizontal(|ui| {
            field(ui, &mut self.range, "Address or range", width * 0.46);
            field(
                ui,
                &mut self.reason,
                "Reason (optional)",
                ui.available_width() - 24.0,
            );
        })
        .response
        .on_hover_text("For example 203.0.113.7, 203.0.113.0/24 or 203.0.113.1-203.0.113.9");
        ui.horizontal(|ui| {
            time_choice(ui, &mut self.time);
            let name = if self.editing.is_some() {
                "Save change"
            } else {
                "Block"
            };
            if secondary(ui, name, !self.range.trim().is_empty()).clicked() {
                self.add(blocks);
            }
            if self.editing.is_some() && secondary(ui, "Cancel change", true).clicked() {
                self.clear();
            }
        });
    }

    fn clear(&mut self) {
        self.range.clear();
        self.reason.clear();
        self.time = 0;
        self.editing = None;
    }

    fn add(&mut self, blocks: &Blocks) {
        let range = match blocks::parse(&self.range) {
            Ok(range) => range,
            Err(e) => return self.message = Some((false, format!("{e:#}"))),
        };
        let mut rule = Rule::new(range, &self.reason, until(self.time));
        let old = self.editing.clone();
        if let Some(old) = &old {
            rule = Rule {
                added: old.added,
                torrent: old.torrent.clone(),
                program: old.program.clone(),
                ..rule
            };
        }
        let name = rule.name();
        // Added first, so that nobody slips through between the two.
        let result = blocks.add(rule).and_then(|()| match old {
            Some(old) if (old.first, old.last) != range => blocks.remove((old.first, old.last)),
            _ => Ok(()),
        });
        if result.is_ok() {
            self.clear();
        }
        self.done(result, format!("{name} is blocked."));
    }

    fn rules(&mut self, ui: &mut Ui, blocks: &Blocks) {
        let time = now();
        let mut rules = blocks.rules();
        rules.reverse();
        if rules.len() > 6 {
            field(ui, &mut self.search, "Search", 200.0);
        }
        let search = self.search.trim().to_lowercase();
        rules.retain(|r| {
            r.until.is_none_or(|u| time < u)
                && [&r.name(), &r.reason, &r.torrent, &r.program]
                    .iter()
                    .any(|t| t.to_lowercase().contains(&search))
        });
        if rules.is_empty() {
            ui.label(dim(if search.is_empty() {
                "Nobody is banned. Right-click someone in the Peers tab to ban them."
            } else {
                "Nothing matches."
            }));
            return;
        }
        ScrollArea::vertical()
            .id_salt("rules")
            .max_height(190.0)
            .auto_shrink([false, true])
            .show_rows(ui, 32.0, rules.len(), |ui, range| {
                for rule in &rules[range] {
                    self.rule(ui, blocks, rule);
                }
            });
    }

    fn rule(&mut self, ui: &mut Ui, blocks: &Blocks, rule: &Rule) {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
        let part = |from: f32, to: f32| {
            let x = |share: f32| rect.left() + (rect.width() - 150.0) * share;
            Rect::from_min_max(pos2(x(from), rect.top()), pos2(x(to) - 8.0, rect.bottom()))
        };
        cell(ui, part(0.0, 0.45), RichText::new(rule.name()).color(TEXT));
        let end = rule.until.map(|u| {
            let left = u.saturating_sub(now());
            format!("{} left", duration(left))
        });
        let about = match (rule.reason.is_empty(), end) {
            (true, None) => String::new(),
            (true, Some(end)) => end,
            (false, None) => rule.reason.clone(),
            (false, Some(end)) => format!("{}, {end}", rule.reason),
        };
        cell(ui, part(0.45, 1.0), dim(about));
        let mut lines = vec![format!("Blocked on {}", date(rule.added))];
        if !rule.torrent.is_empty() {
            lines.push(format!("Found in {}", rule.torrent));
        }
        if !rule.program.is_empty() {
            lines.push(format!("Used {}", rule.program));
        }
        response.on_hover_text(lines.join("\n"));
        let buttons = Rect::from_min_max(pos2(rect.right() - 150.0, rect.top()), rect.max);
        cell_ui(ui, buttons, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Remove").clicked() {
                    let result = blocks.remove((rule.first, rule.last));
                    self.done(result, format!("{} may connect again.", rule.name()));
                }
                if ui.button("Edit").clicked() {
                    self.range = rule.name();
                    self.reason = rule.reason.clone();
                    self.time = 0;
                    self.editing = Some(rule.clone());
                }
            });
        });
    }

    fn lists(&mut self, ui: &mut Ui, blocks: &Arc<Blocks>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Imported lists").font(semibold(15.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                #[cfg(not(feature = "window"))]
                if secondary(ui, "Import a list…", true).clicked() {
                    // Again, too: nobody tells the page that no file was chosen.
                    self.import = Some(blocks.choose_list(ui.ctx()));
                }
                #[cfg(feature = "window")]
                if secondary(ui, "Import a list…", self.import.is_none()).clicked()
                    && let Some(file) = rfd::FileDialog::new()
                        .add_filter("Block lists", &["p2p", "txt", "gz", "dat", "list"])
                        .pick_file()
                {
                    // Large lists take a few seconds.
                    let (tx, rx) = mpsc::channel();
                    let (blocks, ctx) = (blocks.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let result = blocks.import(&file);
                        let _ = tx.send(
                            result
                                .map(|n| format!("Imported {n} ranges."))
                                .map_err(|e| format!("{e:#}")),
                        );
                        ctx.request_repaint();
                    });
                    self.import = Some(rx);
                }
                if let Some(result) = self.import.as_ref().and_then(|rx| rx.try_recv().ok()) {
                    self.import = None;
                    self.message = Some(match result {
                        Ok(text) => (true, text),
                        Err(text) => (false, text),
                    });
                } else if self.import.is_some() && cfg!(feature = "window") {
                    ui.label(dim("Importing…"));
                }
            });
        });
        let lists = blocks.lists();
        if lists.is_empty() {
            ui.label(dim(
                "None. Teal reads P2P, eMule and plain lists, also when packed (.gz).",
            ));
        }
        for list in lists {
            ui.horizontal(|ui| {
                let mut on = list.on;
                let text = format!("{}: {} ranges", list.name, thousands(list.ranges));
                if checkbox(ui, &mut on, false, &text)
                    .on_hover_text(format!("Imported on {}", date(list.added)))
                    .changed()
                {
                    let result = blocks.turn_list(&list.file, on);
                    let state = if on { "on" } else { "off" };
                    self.done(result, format!("{} is {state}.", list.name));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Remove").clicked() {
                        let result = blocks.remove_list(&list.file);
                        self.done(result, format!("{} is removed.", list.name));
                    }
                });
            });
        }
    }
}
