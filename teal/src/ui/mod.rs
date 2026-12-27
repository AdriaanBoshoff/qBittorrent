//! The window. It only draws; downloading happens in the engine.

pub mod add;
mod files;
pub mod icon;
pub mod parts;
pub mod peers;
pub mod player;
pub mod theme;
mod trackers;
pub mod tray;
mod tree;
mod video;
pub mod window;

use crate::{
    activity::activity,
    engine::{Command, Engine, Event, Health, Snapshot, Status, Torrent, Usage},
    history::{POINTS, Period},
    settings::{self, Settings, Sharing},
};
use add::{Action, AddDialog, Draft};
use eframe::egui::{
    self, Align, Align2, Button, CentralPanel, Color32, Context, DragValue, FontId, Frame, Id, Key,
    Label, Layout, Margin, Modal, Panel, Rect, RichText, Role, ScrollArea, Sense, Shape, Stroke,
    Ui, ViewportCommand, WidgetInfo, pos2, vec2,
};
use parts::*;
use player::{Playback, Volume};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use theme::*;
use tray::{Tray, TrayAction};

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Downloading,
    Seeding,
    Paused,
    Finished,
}

impl Filter {
    const ALL: [(Filter, &str); 5] = [
        (Filter::All, "All"),
        (Filter::Downloading, "Downloading"),
        (Filter::Seeding, "Seeding"),
        (Filter::Paused, "Paused"),
        (Filter::Finished, "Finished"),
    ];

    fn matches(self, t: &Torrent) -> bool {
        match self {
            Filter::All => true,
            Filter::Downloading => matches!(t.status, Status::Downloading | Status::Checking),
            Filter::Seeding => t.status == Status::Seeding,
            Filter::Paused => matches!(t.status, Status::Paused | Status::Error),
            Filter::Finished => t.status == Status::Finished,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Overview,
    Files,
    Peers,
    Trackers,
}

#[derive(Clone, Copy, PartialEq)]
enum Column {
    Name,
    Size,
    Progress,
    Down,
    Up,
    Left,
}

const COLUMNS: [(Column, &str, f32); 6] = [
    (Column::Name, "Name", 0.34),
    (Column::Size, "Size", 0.10),
    (Column::Progress, "Progress", 0.22),
    (Column::Down, "Down", 0.12),
    (Column::Up, "Up", 0.11),
    (Column::Left, "Time left", 0.11),
];

pub enum Dialog {
    Add(AddDialog),
    Remove {
        id: String,
        name: String,
        delete_files: bool,
    },
    Settings {
        draft: Settings,
        download_dir: String,
        error: Option<String>,
    },
}

pub struct App {
    engine: Option<Engine>,
    settings_file: PathBuf,
    settings: Settings,
    pub snapshot: Snapshot,
    filter: Filter,
    search: String,
    sort: Option<(Column, bool)>,
    pub selected: Option<String>,
    pub tab: Tab,
    files: files::FilesTab,
    peer_sort: Option<(peers::Column, bool)>,
    pub period: Period,
    /// How high the details are at first. They can be resized.
    pub details_size: f32,
    /// The torrent whose peers the engine was asked to list.
    watching: Option<String>,
    pub dialog: Option<Dialog>,
    pub playback: Option<player::Shared>,
    volume: Volume,
    /// How the window stores colours, for drawing films.
    target_format: Option<eframe::wgpu::TextureFormat>,
    /// Kept while a torrent is being added, to return to it if that fails.
    adding: Option<Box<Draft>>,
    notice: Option<String>,
    pub tray: Option<Tray>,
    hidden: bool,
    /// Set until the window has been drawn.
    pub drawing: Option<window::Drawing>,
    drawn: u32,
    quitting: bool,
}

impl App {
    pub fn new(engine: Option<Engine>, settings_file: PathBuf, settings: Settings) -> Self {
        Self {
            engine,
            settings_file,
            settings,
            snapshot: Snapshot::default(),
            filter: Filter::All,
            search: String::new(),
            sort: None,
            selected: None,
            tab: Tab::Overview,
            files: Default::default(),
            peer_sort: None,
            period: Period::default(),
            details_size: 300.0,
            watching: None,
            dialog: None,
            playback: None,
            volume: Volume::default(),
            target_format: None,
            adding: None,
            notice: None,
            tray: None,
            hidden: false,
            quitting: false,
            drawing: None,
            drawn: 0,
        }
    }

    fn send(&self, command: Command) {
        if let Some(engine) = &self.engine {
            engine.send(command);
        }
    }

    /// Opens the add dialog for a file or magnet link given to the app.
    pub fn open(&mut self, what: &str) {
        if what
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
        {
            self.dialog = Some(Dialog::Add(AddDialog::Busy(
                "Getting the file list from other peers…",
            )));
            self.send(Command::ReviewMagnet(what.to_owned()));
        } else {
            self.dialog = Some(Dialog::Add(AddDialog::Busy("Checking the torrent…")));
            self.send(Command::ReviewFile(PathBuf::from(what)));
        }
    }

    pub fn open_settings(&mut self) {
        self.dialog = Some(Dialog::Settings {
            draft: self.settings.clone(),
            download_dir: self.settings.download_dir.display().to_string(),
            error: None,
        });
    }

    fn choose_file(&mut self) {
        if let Some(file) = rfd::FileDialog::new()
            .add_filter("Torrent files", &["torrent"])
            .pick_file()
        {
            self.open(&file.to_string_lossy());
        }
    }

    fn handle_events(&mut self) {
        let Some(engine) = &self.engine else { return };
        let events: Vec<Event> = engine.events.try_iter().collect();
        self.snapshot = engine.snapshot();
        for event in events {
            let waiting = matches!(self.dialog, Some(Dialog::Add(AddDialog::Busy(_))));
            match event {
                // A result that arrives after Cancel is ignored.
                Event::Reviewed(result) if waiting && self.adding.is_none() => {
                    self.dialog = Some(Dialog::Add(match result {
                        Ok(review) => AddDialog::Choose(Box::new(Draft::new(
                            review,
                            &self.settings.download_dir,
                        ))),
                        Err(e) => AddDialog::failed(e),
                    }));
                }
                Event::Reviewed(_) => {}
                Event::Added(Ok(_)) => {
                    self.adding = None;
                    if waiting {
                        self.dialog = None;
                    }
                }
                Event::Added(Err(e)) => match self.adding.take() {
                    Some(mut draft) => {
                        draft.error = Some(e);
                        self.dialog = Some(Dialog::Add(AddDialog::Choose(draft)));
                    }
                    None => self.notice = Some(e),
                },
                Event::Problem(e) => self.notice = Some(e),
            }
        }
    }

    /// Plays one file in the player's window. An open window is used again.
    pub fn play(&mut self, ctx: &Context, t: &Torrent, file: usize) {
        let old = self.close_player();
        let link = self.engine.as_ref().map(|e| e.link.clone());
        let mut playback = Playback::new(t, file, self.volume.clone(), link, self.target_format);
        playback.full_screen = old;
        playback.start(ctx, std::time::Duration::ZERO);
        self.playback = Some(Arc::new(Mutex::new(playback)));
        ctx.send_viewport_cmd_to(player::window_id(), ViewportCommand::Focus);
    }

    /// Returns whether it was in full screen.
    fn close_player(&mut self) -> bool {
        let Some(playback) = self.playback.take() else {
            return false;
        };
        let mut playback = playback.lock().unwrap();
        self.volume = playback.volume.clone();
        playback.stop();
        playback.full_screen
    }

    /// Keeps the player up to date with its torrent.
    fn check_player(&mut self, ctx: &Context) {
        let Some(playback) = &self.playback else {
            return;
        };
        let mut p = playback.lock().unwrap();
        let t = self.snapshot.torrents.iter().find(|t| t.id == p.torrent);
        p.paused = t.is_some_and(|t| t.status == Status::Paused);
        let selected = t.is_some_and(|t| t.files.get(p.file).is_some_and(|f| f.wanted));
        let closed = p.closed;
        drop(p);
        if closed || !selected {
            self.close_player();
            ctx.send_viewport_cmd_to(player::window_id(), ViewportCommand::Visible(false));
        }
        if !closed && !selected {
            self.notice = Some("The player closed, because its file is no longer selected.".into());
        }
    }

    fn show_window(&mut self, ctx: &Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn quit(&mut self, ctx: &Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// Closing, the tray icon, and requests from a second start of Teal.
    fn window_events(&mut self, ctx: &Context) {
        let actions: Vec<_> = self
            .tray
            .iter()
            .flat_map(|t| t.actions.try_iter())
            .collect();
        for action in actions {
            match action {
                TrayAction::Open => self.show_window(ctx),
                TrayAction::Quit => self.quit(ctx),
            }
        }
        if settings::take_quit(&self.settings_file) {
            self.quit(ctx);
        }
        if let Some(what) = settings::take_request(&self.settings_file) {
            self.show_window(ctx);
            if !what.is_empty() && self.dialog.is_none() {
                self.open(&what);
            }
        }
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quitting
            && self.settings.close_to_tray
            && self.tray.is_some()
        {
            self.hidden = true;
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        if let Some(tray) = &mut self.tray {
            let sum = |f: fn(&Torrent) -> u64| speed(self.snapshot.torrents.iter().map(f).sum());
            let text = [("down", sum(|t| t.down)), ("up", sum(|t| t.up))]
                .into_iter()
                .filter(|(_, s)| !s.is_empty())
                .fold("Teal".to_owned(), |all, (name, s)| {
                    format!("{all}\n{s} {name}")
                });
            tray.set_text(text);
        }
        let watch = (self.tab == Tab::Peers && !self.hidden)
            .then(|| self.selected.clone())
            .flatten();
        if watch != self.watching {
            self.watching = watch.clone();
            self.send(Command::Watch(watch));
        }
    }

    fn visible(&self) -> Vec<Torrent> {
        let search = self.search.trim().to_lowercase();
        let mut list: Vec<Torrent> = self
            .snapshot
            .torrents
            .iter()
            .filter(|t| self.filter.matches(t) && t.name.to_lowercase().contains(&search))
            .cloned()
            .collect();
        if let Some((column, descending)) = self.sort {
            match column {
                Column::Name => list.sort_by_cached_key(|t| t.name.to_lowercase()),
                Column::Size => list.sort_by_key(|t| t.size),
                Column::Progress => list.sort_by(|a, b| a.progress().total_cmp(&b.progress())),
                Column::Down => list.sort_by_key(|t| t.down),
                Column::Up => list.sort_by_key(|t| t.up),
                Column::Left => list.sort_by_key(|t| t.seconds_left().unwrap_or(u64::MAX)),
            }
            if descending {
                list.reverse();
            }
        }
        list
    }

    fn selected(&self) -> Option<Torrent> {
        let id = self.selected.as_ref()?;
        self.snapshot.torrents.iter().find(|t| t.id == *id).cloned()
    }

    fn toggle(&self, t: &Torrent) {
        let id = t.id.clone();
        self.send(if runs(t) {
            Command::Pause(id)
        } else {
            Command::Resume(id)
        });
    }

    fn ask_remove(&mut self, t: &Torrent) {
        self.dialog = Some(Dialog::Remove {
            id: t.id.clone(),
            name: t.name.clone(),
            delete_files: false,
        });
    }

    // ---- Main window ----

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new("Torrents").font(semibold(22.0)));
        });
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (filter, name) in Filter::ALL {
            let count = self
                .snapshot
                .torrents
                .iter()
                .filter(|t| filter.matches(t))
                .count();
            let on = self.filter == filter;
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
            response.widget_info(|| {
                WidgetInfo::selected(Role::ListBoxOption, true, on, format!("{name}, {count}"))
            });
            if on || response.hovered() {
                ui.painter()
                    .rect_filled(rect, RADIUS, if on { RAISED } else { PANEL });
            }
            if response.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    RADIUS,
                    Stroke::new(1.5, TEAL),
                    egui::StrokeKind::Inside,
                );
            }
            let font = if on {
                semibold(15.0)
            } else {
                FontId::proportional(15.0)
            };
            let (text, inner) = (
                if on { TEXT } else { TEXT_DIM },
                rect.shrink2(vec2(12.0, 0.0)),
            );
            ui.painter().text(
                inner.left_center(),
                Align2::LEFT_CENTER,
                name,
                font.clone(),
                text,
            );
            ui.painter().text(
                inner.right_center(),
                Align2::RIGHT_CENTER,
                count,
                font,
                text,
            );
            if response.clicked() {
                self.filter = filter;
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.scope(|ui| {
                ui.set_width(ui.available_width());
                if secondary(ui, "Settings", true).clicked() {
                    self.open_settings();
                }
            });
            ui.add_space(8.0);
            let s = &self.settings;
            for line in [
                if s.blocklist.is_some() {
                    "Blocklist on"
                } else {
                    "No blocklist"
                },
                if s.open_port {
                    "Router port open"
                } else {
                    "Router port not opened"
                },
                match s.sharing {
                    Sharing::Always => "Sharing on",
                    Sharing::UntilDone => "Sharing stops when done",
                    Sharing::Never => "Sharing off",
                },
                if s.discovery {
                    "Public peer search on"
                } else {
                    "Public peer search off"
                },
            ] {
                ui.spacing_mut().interact_size.y = 18.0;
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.label(dim(line).small());
                });
            }
        });
    }

    fn status_bar(&self, ui: &mut Ui) {
        let s = &self.snapshot;
        let sum = |f: fn(&Torrent) -> u64| s.torrents.iter().map(f).sum::<u64>();
        let pair = |usage: Usage| format!("{} down, {} up", size(usage.down), size(usage.up));
        let speeds = format!(
            "{}/s down, {}/s up",
            size(sum(|t| t.down)),
            size(sum(|t| t.up))
        );
        ui.horizontal_centered(|ui| {
            ui.label(dim(concat!("Teal ", env!("CARGO_PKG_VERSION"))).small());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (name, value) in [
                    ("All time", pair(s.all_time)),
                    ("This session", pair(s.session)),
                    ("Speed", speeds),
                ] {
                    ui.label(RichText::new(value).small().color(TEXT));
                    ui.label(dim(name).small());
                    ui.add_space(18.0);
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if primary(ui, "Add torrent", true).clicked() {
                self.dialog = Some(Dialog::Add(AddDialog::ask()));
            }
            let selected = self.selected();
            let pause = selected.as_ref().is_none_or(runs);
            if secondary(
                ui,
                if pause { "Pause" } else { "Resume" },
                selected.is_some(),
            )
            .clicked()
                && let Some(t) = &selected
            {
                self.toggle(t);
            }
            if secondary(ui, "Remove", selected.is_some()).clicked()
                && let Some(t) = &selected
            {
                self.ask_remove(t);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                field(ui, &mut self.search, "Search torrents", 210.0);
            });
        });
    }

    fn table(&mut self, ui: &mut Ui) {
        let list = self.visible();
        header(ui, "sort", &COLUMNS, &mut self.sort, 36.0);

        if list.is_empty() {
            return self.empty(ui);
        }
        self.arrow_keys(ui, &list);
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, ROW_HEIGHT, list.len(), |ui, range| {
                for t in &list[range] {
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), ROW_HEIGHT),
                        Sense::click(),
                    );
                    let on = self.selected.as_ref() == Some(&t.id);
                    response.widget_info(|| {
                        WidgetInfo::selected(
                            Role::ListBoxOption,
                            true,
                            on,
                            format!("{}, {}", t.name, state(t)),
                        )
                    });
                    if on || response.hovered() {
                        ui.painter()
                            .rect_filled(rect, RADIUS, if on { RAISED } else { HOVER });
                    } else {
                        ui.painter().hline(
                            rect.shrink(12.0).x_range(),
                            rect.bottom(),
                            Stroke::new(1.0, RAISED),
                        );
                    }
                    self.row(ui, t, &widths(rect, &COLUMNS));
                    if response.clicked() || response.secondary_clicked() {
                        self.selected = Some(t.id.clone());
                    }
                    if response.double_clicked() {
                        self.open_folder(&t.folder);
                    }
                    response.context_menu(|ui| {
                        if ui
                            .button(if runs(t) { "Pause" } else { "Resume" })
                            .clicked()
                        {
                            self.toggle(t);
                            ui.close();
                        }
                        if let Some(file) = player::main_file(t)
                            && ui.button("Play").clicked()
                        {
                            let ctx = ui.ctx().clone();
                            self.play(&ctx, t, file);
                            ui.close();
                        }
                        if ui.button("Open folder").clicked() {
                            self.open_folder(&t.folder);
                            ui.close();
                        }
                        ui.separator();
                        let on = matches!(t.status, Status::Downloading | Status::Seeding)
                            && !t.trackers.is_empty();
                        if ui
                            .add_enabled(on, Button::new("Ask trackers again"))
                            .clicked()
                        {
                            self.send(Command::Reannounce(t.id.clone()));
                            ui.close();
                        }
                        if ui
                            .add_enabled(t.status != Status::Checking, Button::new("Check files"))
                            .on_hover_text("Reads all files again and downloads damaged parts.")
                            .clicked()
                        {
                            self.send(Command::Recheck(t.id.clone()));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Remove…").clicked() {
                            self.ask_remove(t);
                            ui.close();
                        }
                    });
                }
            });
    }

    fn row(&self, ui: &mut Ui, t: &Torrent, cells: &[Rect]) {
        let text = |s: String| RichText::new(s).color(TEXT);
        cell(ui, cells[0], text(t.name.clone()).font(semibold(15.0)));
        cell(ui, cells[1], text(size(t.size)));
        match t.status {
            Status::Downloading | Status::Paused | Status::Checking => {
                cell_ui(ui, cells[2], |ui| {
                    let color = if t.status == Status::Downloading {
                        TEAL
                    } else {
                        PAUSED
                    };
                    progress(
                        ui,
                        (ui.available_width() - 84.0).max(20.0),
                        t.progress(),
                        color,
                    );
                    ui.add(Label::new(text(state(t))).selectable(false));
                })
            }
            Status::Error => cell(
                ui,
                cells[2],
                RichText::new("Stopped by an error").color(DANGER),
            ),
            _ => cell(ui, cells[2], text(state(t))),
        }
        cell(ui, cells[3], text(speed(t.down)));
        cell(ui, cells[4], text(speed(t.up)));
        cell(
            ui,
            cells[5],
            match t.seconds_left() {
                Some(left) => text(duration(left)),
                None if t.status == Status::Downloading => {
                    dim(activity(t, self.snapshot.search.is_some()).short)
                }
                None => dim(""),
            },
        );
    }

    fn arrow_keys(&mut self, ui: &Ui, list: &[Torrent]) {
        if self.dialog.is_some() || ui.ctx().memory(|m| m.focused().is_some()) {
            return;
        }
        let step = ui.input(|i| {
            i.key_pressed(Key::ArrowDown) as isize - i.key_pressed(Key::ArrowUp) as isize
        });
        if step != 0 {
            let now = list
                .iter()
                .position(|t| Some(&t.id) == self.selected.as_ref());
            let next = now.map_or(0, |n| {
                (n as isize + step).clamp(0, list.len() as isize - 1) as usize
            });
            self.selected = Some(list[next].id.clone());
        }
        if ui.input(|i| i.key_pressed(Key::Delete))
            && let Some(t) = self.selected()
        {
            self.ask_remove(&t);
        }
    }

    fn empty(&mut self, ui: &mut Ui) {
        ui.add_space((ui.available_height() / 2.0 - 60.0).max(0.0));
        ui.vertical_centered(|ui| match &self.snapshot.health {
            Health::Starting => {
                ui.label(dim("Starting…"));
            }
            Health::Failed(why) => {
                ui.label(RichText::new("Teal is offline").font(semibold(18.0)));
                ui.colored_label(DANGER, why);
                if secondary(ui, "Open settings", true).clicked() {
                    self.open_settings();
                }
            }
            Health::Running if self.snapshot.torrents.is_empty() => {
                ui.label(RichText::new("No torrents yet").font(semibold(18.0)));
                ui.label(dim("Add a magnet link, or drop a torrent file here."));
            }
            Health::Running => {
                ui.label(dim("No torrents match."));
            }
        });
    }

    fn details(&mut self, ui: &mut Ui, t: &Torrent) {
        // Otherwise the panel shrinks to fit a short tab.
        ui.set_min_height(ui.available_height());
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if secondary(ui, "Open folder", true).clicked() {
                    self.open_folder(&t.folder);
                }
                if let Some(file) = player::main_file(t)
                    && primary(ui, "Play", true).clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.play(&ctx, t, file);
                }
                for (tab, name) in [
                    (Tab::Files, "Files"),
                    (Tab::Trackers, "Trackers"),
                    (Tab::Peers, "Peers"),
                    (Tab::Overview, "Overview"),
                ] {
                    if ui.selectable_label(self.tab == tab, name).clicked() {
                        self.tab = tab;
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(RichText::new(&t.name).font(semibold(17.0))).truncate());
                });
            });
        });
        ui.add_space(4.0);
        match self.tab {
            Tab::Files => {
                match self.files.show(ui, t) {
                    Some(files::Action::Send(command)) => self.send(command),
                    Some(files::Action::Play(file)) => {
                        let ctx = ui.ctx().clone();
                        self.play(&ctx, t, file);
                    }
                    None => {}
                }
                return;
            }
            Tab::Peers => {
                if peers::show(ui, t, &self.snapshot, &mut self.peer_sort) {
                    self.settings.ip_details = true;
                    if let Err(e) = settings::save(&self.settings_file, &self.settings) {
                        self.notice = Some(format!("{e:#}"));
                    }
                    self.send(Command::Apply(self.settings.clone()));
                }
                return;
            }
            Tab::Trackers => {
                if let Some(command) = trackers::show(ui, t, &self.snapshot) {
                    self.send(command);
                }
                return;
            }
            Tab::Overview => {}
        }
        let now = activity(t, self.snapshot.search.is_some()).long;
        // The graph uses the space below the text, if there is enough of it.
        if ui.available_height() > 265.0 {
            overview(ui, t, now);
            ui.add_space(10.0);
            graph(ui, t, &mut self.period);
        } else {
            ui.columns(2, |columns| {
                overview(&mut columns[0], t, now);
                graph(&mut columns[1], t, &mut self.period);
            });
        }
    }
    /// Opens only the folder, never a downloaded file.
    fn open_folder(&mut self, folder: &Path) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
            let mut path = std::ffi::OsString::from("\"");
            path.push(folder);
            path.push("\"");
            let opened = folder.is_absolute()
                && folder.is_dir()
                && std::process::Command::new(Path::new(&windows).join("explorer.exe"))
                    .raw_arg(path)
                    .spawn()
                    .is_ok();
            if !opened {
                self.notice = Some(format!("Could not open {}", folder.display()));
            }
        }
        #[cfg(not(windows))]
        {
            self.notice = Some(format!("Files are in {}", folder.display()));
        }
    }

    // ---- Dialogs ----

    fn dialogs(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("dialog"))
            .backdrop_color(Color32::from_black_alpha(140))
            .frame(Frame::new().fill(PANEL).corner_radius(14).inner_margin(24));
        let editing = matches!(&dialog, Dialog::Add(add) if add.keeps_open());
        let mut keep = true;
        let response = modal.show(ctx, |ui| match &mut dialog {
            Dialog::Add(add) => match add.show(ui) {
                Action::None => {}
                Action::Close => keep = false,
                Action::OpenFile => {
                    self.choose_file();
                    keep = self.dialog.is_none();
                }
                Action::Magnet(link) => {
                    if link.to_ascii_lowercase().starts_with("magnet:") {
                        self.open(&link);
                        keep = false;
                    } else {
                        *add = AddDialog::failed("Paste a link that starts with magnet:".into());
                    }
                }
                Action::Add(new) => {
                    self.send(Command::Add(new));
                    let busy = AddDialog::Busy("Adding…");
                    if let AddDialog::Choose(draft) = std::mem::replace(add, busy) {
                        self.adding = Some(draft);
                    }
                }
            },
            Dialog::Remove {
                id,
                name,
                delete_files,
            } => {
                ui.set_width(460.0);
                ui.heading("Remove torrent?");
                ui.add_space(4.0);
                ui.label(name.as_str());
                ui.add_space(4.0);
                checkbox(ui, delete_files, false, "Also delete the downloaded files");
                if *delete_files {
                    ui.colored_label(
                        DANGER,
                        "The files are deleted permanently, not moved to the Recycle Bin.",
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let text = if *delete_files {
                        "Remove and delete files"
                    } else {
                        "Remove"
                    };
                    if danger(ui, text).clicked() {
                        self.send(Command::Remove {
                            id: id.clone(),
                            delete_files: *delete_files,
                        });
                        keep = false;
                    }
                    if secondary(ui, "Cancel", true).clicked() {
                        keep = false;
                    }
                });
            }
            Dialog::Settings {
                draft,
                download_dir,
                error,
            } => {
                keep = self.settings_dialog(ui, draft, download_dir, error);
            }
        });
        if response.should_close() && !editing {
            keep = false;
        }
        if keep {
            self.dialog = Some(dialog);
        } else if self.dialog.is_none() && matches!(dialog, Dialog::Add(_)) {
            self.send(Command::CancelReview);
        }
    }

    fn settings_dialog(
        &mut self,
        ui: &mut Ui,
        s: &mut Settings,
        download_dir: &mut String,
        error: &mut Option<String>,
    ) -> bool {
        let mut keep = true;
        ui.set_width(540.0);
        ui.heading("Settings");
        ui.add_space(4.0);
        let height = ui.ctx().content_rect().height() - 220.0;
        ScrollArea::vertical().max_height(height).show(ui, |ui| {
            let title = |ui: &mut Ui, text: &str| {
                ui.add_space(8.0);
                ui.label(RichText::new(text).font(semibold(16.0)));
            };
            title(ui, "Downloads");
            ui.horizontal(|ui| {
                field(ui, download_dir, "D:\\Downloads", ui.available_width() - 97.0);
                if secondary(ui, "Browse…", true).clicked()
                    && let Some(folder) = rfd::FileDialog::new().pick_folder()
                {
                    *download_dir = folder.display().to_string();
                }
            });
            egui::Grid::new("limits").spacing(vec2(16.0, 8.0)).show(ui, |ui| {
                for (name, value) in [("Download limit", &mut s.down_limit), ("Upload limit", &mut s.up_limit)] {
                    ui.label(name);
                    ui.add(DragValue::new(value).range(0..=4_000_000).speed(10).suffix(" KB/s"));
                    if *value == 0 {
                        ui.label(dim("No limit"));
                    }
                    ui.end_row();
                }
            });

            title(ui, "Sharing");
            for (sharing, name) in [
                (Sharing::Always, "Keep sharing after a download finishes"),
                (Sharing::UntilDone, "Stop sharing when a download finishes"),
                (Sharing::Never, "Never share"),
            ] {
                if radio(ui, s.sharing == sharing, name).clicked() {
                    s.sharing = sharing;
                }
            }
            if s.sharing == Sharing::Never {
                ui.label(dim("Nothing is uploaded, even while downloading. Downloads can be slower, and private trackers may not allow it. Others can still see your IP address.").small());
            }

            title(ui, "Window");
            checkbox(ui, &mut s.close_to_tray, false, "Keep running in the tray when I close the window");

            title(ui, "Privacy");
            ui.label(dim("People you share a torrent with can always see your IP address."));
            checkbox(ui, &mut s.discovery, false, "Search publicly for more peers");
            ui.label(dim("Off means fewer people can see what you download, but some magnet links won't work.").small());
            checkbox(ui, &mut s.open_port, false, "Ask my router to open a port");
            ui.label(dim("Can improve speed. Lets other people start connections to this PC.").small());
            ui.horizontal(|ui| {
                ui.label("Port");
                ui.add(DragValue::new(&mut s.port));
                if s.port == 0 {
                    ui.label(dim("A new one each time"));
                }
            });

            checkbox(ui, &mut s.ip_details, false, "Show the country, provider and VPN use of peers");
            ui.label(dim("Downloads about 11 MB from DB-IP and GitHub, and a new copy each month. Addresses are looked up on this PC and never sent anywhere.").small());

            title(ui, "Blocklist");
            ui.label(dim("Blocks known addresses. If the file goes missing, Teal stays offline."));
            ui.horizontal(|ui| {
                if secondary(ui, "Choose file…", true).clicked()
                    && let Some(file) = rfd::FileDialog::new()
                        .add_filter("Blocklists", &["p2p", "txt", "gz", "dat"])
                        .pick_file()
                {
                    s.blocklist = Some(file);
                }
                if s.blocklist.is_some() && secondary(ui, "Turn off", true).clicked() {
                    s.blocklist = None;
                }
                let name = s.blocklist.as_ref().map(|p| p.display().to_string());
                ui.add(Label::new(dim(name.unwrap_or_else(|| "None".into()))).truncate());
            });
        });
        if let Some(error) = error {
            ui.colored_label(DANGER, error.as_str());
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if primary(ui, "Save", true).clicked() {
                s.download_dir = PathBuf::from(download_dir.trim());
                let saved = if s.download_dir.is_absolute() {
                    settings::save(&self.settings_file, s).map_err(|e| format!("{e:#}"))
                } else {
                    Err("Choose a full folder path, such as D:\\Downloads.".into())
                };
                match saved {
                    Ok(()) => {
                        self.settings = s.clone();
                        self.send(Command::Apply(s.clone()));
                        keep = false;
                    }
                    Err(e) => *error = Some(e),
                }
            }
            if secondary(ui, "Cancel", true).clicked() {
                keep = false;
            }
        });
        keep
    }
}

fn widths<C>(rect: Rect, columns: &[(C, &str, f32)]) -> Vec<Rect> {
    let (mut x, total) = (rect.left() + 12.0, rect.width() - 12.0);
    let cut = |(_, _, share): &(C, &str, f32)| {
        let cell = Rect::from_min_max(
            pos2(x, rect.top()),
            pos2(x + total * share - 12.0, rect.bottom()),
        );
        x += total * share;
        cell
    };
    columns.iter().map(cut).collect()
}

/// Column names that sort the table when clicked.
fn header<C: Copy + PartialEq>(
    ui: &mut Ui,
    id: &str,
    columns: &[(C, &str, f32)],
    sort: &mut Option<(C, bool)>,
    height: f32,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    for ((column, name, _), rect) in columns.iter().zip(widths(rect, columns)) {
        let response = ui.interact(rect, Id::unique((id, name)), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Sort by {name}")));
        let sorted = sort.filter(|(c, _)| c == column).map(|(_, d)| d);
        let color = if sorted.is_some() || response.hovered() {
            TEXT
        } else {
            TEXT_DIM
        };
        let text = ui.painter().text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(13.0),
            color,
        );
        if let Some(descending) = sorted {
            let (c, y) = (
                text.right_center() + vec2(10.0, 0.0),
                if descending { 2.0 } else { -2.0 },
            );
            let points = vec![c + vec2(-4.0, -y), c + vec2(0.0, y), c + vec2(4.0, -y)];
            ui.painter()
                .add(Shape::line(points, Stroke::new(1.5, color)));
        }
        if response.clicked() {
            *sort = match sorted {
                None => Some((*column, false)),
                Some(false) => Some((*column, true)),
                Some(true) => None,
            };
        }
    }
}

fn runs(t: &Torrent) -> bool {
    matches!(
        t.status,
        Status::Downloading | Status::Seeding | Status::Checking
    )
}

fn state(t: &Torrent) -> String {
    match t.status {
        Status::Checking => format!("Checking {}%", (t.progress() * 100.0).floor()),
        Status::Downloading => format!("{}%", (t.progress() * 100.0).floor()),
        Status::Seeding => format!("Seeding, ratio {:.2}", t.ratio()),
        Status::Paused => "Paused".into(),
        Status::Finished => "Finished".into(),
        Status::Error => "Error".into(),
    }
}

/// What there is to say about a torrent.
fn overview(ui: &mut Ui, t: &Torrent, now: String) {
    if let Some(error) = &t.error {
        ui.colored_label(DANGER, error);
    }
    ui.label(RichText::new(now).font(semibold(15.0)));
    let have = if t.status == Status::Checking {
        format!("{} of {} checked", size(t.have), size(t.size))
    } else if t.have == t.size {
        format!("{} downloaded", size(t.size))
    } else {
        format!("{} of {} downloaded", size(t.have), size(t.size))
    };
    let peers = match t.peers {
        0 => "nobody".into(),
        n => format!(
            "{n} {}: {} seeding, {} downloading",
            if n == 1 { "peer" } else { "peers" },
            t.seeders,
            n.saturating_sub(t.seeders)
        ),
    };
    for line in [
        have,
        format!("{} uploaded, ratio {:.2}", size(t.uploaded), t.ratio()),
        format!(
            "Connected to {peers}{}",
            if t.private {
                " on a private tracker"
            } else {
                ""
            }
        ),
    ] {
        ui.label(line);
    }
    ui.add(Label::new(dim(format!("Saved in {}", t.folder.display()))).truncate());
}

/// Fills the space that is left. A gap in the line is a time when Teal was closed.
fn graph(ui: &mut Ui, t: &Torrent, period: &mut Period) {
    let values = t.history.values(*period);
    let peak = values.iter().flatten().copied().max().unwrap_or(0);
    ui.horizontal(|ui| {
        ui.label(dim("Download speed").small());
        for p in Period::ALL {
            let name = RichText::new(p.name()).small();
            if ui.selectable_label(*period == p, name).clicked() {
                *period = p;
            }
        }
        if peak >= 1000 {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(dim(format!("Peak {}", speed(peak as u64))).small());
            });
        }
    });
    let height = ui.available_height().max(40.0);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    response.widget_info(|| {
        WidgetInfo::labeled(
            Role::Image,
            true,
            format!("Download speed now {}", speed(t.down)),
        )
    });
    let bottom = Stroke::new(1.0, TRACK);
    ui.painter().hline(rect.x_range(), rect.bottom(), bottom);
    if peak < 1000 {
        return;
    }
    let step = rect.width() / (POINTS - 1) as f32;
    let start = rect.right() - step * (values.len() - 1) as f32;
    let place = |i: usize, v: u32| {
        pos2(
            start + step * i as f32,
            rect.bottom() - (rect.height() - 4.0) * (v as f32 / peak as f32),
        )
    };
    let below = ui.painter().add(Shape::Noop);
    let mut fill = egui::Mesh::default();
    let mut line = Vec::new();
    for i in 0..=values.len() {
        if let Some(v) = values.get(i).copied().flatten() {
            let p = place(i, v);
            let n = fill.vertices.len() as u32;
            fill.colored_vertex(p, TEAL_DEEP);
            fill.colored_vertex(pos2(p.x, rect.bottom()), TEAL_DEEP);
            if !line.is_empty() {
                fill.add_triangle(n - 2, n - 1, n);
                fill.add_triangle(n - 1, n, n + 1);
            }
            line.push(p);
        } else if !line.is_empty() {
            let part = std::mem::take(&mut line);
            ui.painter().add(Shape::line(part, Stroke::new(2.0, TEAL)));
        }
    }
    ui.painter().set(below, fill);
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.handle_events();
        self.window_events(ctx);
        self.check_player(ctx);
        // Also looks for requests while the engine is offline.
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.dialog.is_none() {
            let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_owned()));
            if let Some(file) = dropped {
                self.open(&file.to_string_lossy());
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::O)) {
                self.dialog = Some(Dialog::Add(AddDialog::ask()));
            }
        }
        // The first pictures are on the screen by now.
        self.drawn = self.drawn.saturating_add(1);
        if self.drawn == 5
            && let Some(mut drawing) = self.drawing.take()
        {
            drawing.works();
        }
        self.target_format = frame.wgpu_render_state().map(|s| s.target_format);
        if let Some(playback) = &self.playback {
            player::window(&ctx, playback);
        }
        let panel = |fill, margin| Frame::new().fill(fill).inner_margin(margin);
        Panel::bottom("status")
            .exact_size(32.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(panel(SIDEBAR, Margin::symmetric(16, 0)))
            .show(ui, |ui| self.status_bar(ui));
        Panel::left("sidebar")
            .exact_size(220.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(panel(SIDEBAR, Margin::symmetric(12, 18)))
            .show(ui, |ui| self.sidebar(ui));
        if let Some(t) = self.selected() {
            Panel::bottom("details")
                .default_size(self.details_size)
                .size_range(200.0..=520.0)
                .resizable(true)
                .show_separator_line(false)
                .frame(panel(PANEL, Margin::symmetric(24, 16)))
                .show(ui, |ui| self.details(ui, &t));
        }
        CentralPanel::default()
            .frame(panel(
                GROUND,
                Margin {
                    left: 12,
                    right: 12,
                    top: 18,
                    bottom: 0,
                },
            ))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.vertical(|ui| self.toolbar(ui));
                });
                if let Some(notice) = self.notice.clone() {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        if ui.button("Dismiss").clicked() {
                            self.notice = None;
                        }
                        ui.add(Label::new(RichText::new(notice).color(DANGER)).truncate());
                    });
                }
                ui.add_space(4.0);
                self.table(ui);
            });
        self.dialogs(&ctx);
    }

    fn on_exit(&mut self) {
        self.close_player();
        if let Some(engine) = &mut self.engine {
            engine.stop();
        }
    }
}
