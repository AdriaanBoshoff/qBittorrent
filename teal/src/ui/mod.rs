//! The window. It only draws; downloading happens in the engine.

pub mod add;
pub mod blocked;
#[cfg(feature = "window")]
mod desktop;
mod files;
mod folders;
#[cfg(feature = "window")]
pub mod icon;
pub mod parts;
pub mod peer_files;
pub mod peers;
#[cfg(feature = "window")]
pub mod player;
pub mod settings;
pub mod theme;
mod trackers;
#[cfg(feature = "window")]
pub mod tray;
mod tree;
#[cfg(feature = "window")]
mod video;
mod web;
#[cfg(feature = "window")]
pub mod window;

use crate::{
    activity::activity,
    blocks::Blocks,
    engine::Engine,
    history::{POINTS, Period},
    model::{Command, Event, Health, Priority, Ratio, Snapshot, Status, Temp, Torrent, Usage},
    safety,
    settings::{Settings, Sharing, save},
    web::Host,
};
use add::{Action, AddDialog, Draft};
use blocked::BanDialog;
use eframe::egui::{
    self, Align, Align2, Button, CentralPanel, Color32, Context, DragValue, FontId, Frame, Id, Key,
    Label, Layout, Margin, Modal, Panel, Rect, RichText, Role, ScrollArea, Sense, Shape, Stroke,
    Ui, WidgetInfo, pos2, vec2,
};
use parts::*;
use peer_files::PeerFiles;
#[cfg(feature = "window")]
use player::Volume;
pub use settings::{Page, SettingsDialog};
use std::{path::PathBuf, sync::Arc};
use theme::*;
#[cfg(feature = "window")]
use tray::Tray;
#[cfg(all(windows, feature = "window"))]
pub use web::FirewallDialog;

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
            Filter::Downloading => matches!(
                t.status,
                Status::Downloading | Status::Checking | Status::Queued
            ),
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
    Settings(Box<SettingsDialog>),
    Ban(Box<BanDialog>),
    PeerFiles(Box<PeerFiles>),
    #[cfg(all(windows, feature = "window"))]
    Firewall(Box<FirewallDialog>),
    /// A folder that is typed, because a browser can't show those of another computer.
    #[cfg(not(feature = "window"))]
    Temp {
        id: String,
        folder: String,
    },
    /// Another name for a file or folder of a torrent.
    Rename {
        id: String,
        files: Vec<usize>,
        part: Option<usize>,
        name: String,
        before: String,
    },
}

pub struct App {
    engine: Option<Engine>,
    pub blocks: Arc<Blocks>,
    /// Where Teal runs. In a browser that is another computer.
    pub host: Host,
    settings_seen: u64,
    blocks_seen: u64,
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
    watching_peer: Option<std::net::SocketAddr>,
    pub dialog: Option<Dialog>,
    #[cfg(feature = "window")]
    pub playback: Option<player::Shared>,
    #[cfg(feature = "window")]
    volume: Volume,
    #[cfg(feature = "window")]
    /// How the window stores colours, for drawing films.
    target_format: Option<eframe::wgpu::TextureFormat>,
    /// Kept while a torrent is being added, to return to it if that fails.
    adding: Option<Box<Draft>>,
    notice: Option<String>,
    #[cfg(feature = "window")]
    pub tray: Option<Tray>,
    #[cfg(feature = "window")]
    /// Links and files from Windows, to open one after the other.
    waiting: std::collections::VecDeque<String>,
    hidden: bool,
    #[cfg(feature = "window")]
    /// The window is outside the screen since a hidden start.
    outside: bool,
    #[cfg(feature = "window")]
    /// Set until the window has been drawn.
    pub drawing: Option<window::Drawing>,
    #[cfg(feature = "window")]
    drawn: u32,
    #[cfg(feature = "window")]
    quitting: bool,
}

impl App {
    pub fn new(engine: Option<Engine>, settings_file: PathBuf, settings: Settings) -> Self {
        Self {
            blocks: engine
                .as_ref()
                .map(|e| e.blocks.clone())
                .unwrap_or_default(),
            blocks_seen: 0,
            host: engine.as_ref().map(Engine::host).unwrap_or(Host {
                windows: true,
                ..Default::default()
            }),
            settings_seen: 0,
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
            watching_peer: None,
            dialog: None,
            #[cfg(feature = "window")]
            playback: None,
            #[cfg(feature = "window")]
            volume: Volume::default(),
            #[cfg(feature = "window")]
            target_format: None,
            adding: None,
            notice: None,
            #[cfg(feature = "window")]
            tray: None,
            #[cfg(feature = "window")]
            waiting: Default::default(),
            hidden: false,
            #[cfg(feature = "window")]
            outside: false,
            #[cfg(feature = "window")]
            quitting: false,
            #[cfg(feature = "window")]
            drawing: None,
            #[cfg(feature = "window")]
            drawn: 0,
        }
    }

    /// False for somebody who may only look, in a browser.
    fn can_change(&self) -> bool {
        #[cfg(feature = "window")]
        return true;
        #[cfg(not(feature = "window"))]
        return self.engine.as_ref().is_none_or(|e| e.user().1);
    }

    #[cfg(not(feature = "window"))]
    fn choose_file(&mut self) {
        if let Some(engine) = &self.engine {
            engine.choose_file();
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

    pub fn open_settings(&mut self, page: Page) {
        let mut dialog =
            SettingsDialog::new(&self.settings, self.blocks.clone(), self.host.clone());
        dialog.page = page;
        self.dialog = Some(Dialog::Settings(Box::new(dialog)));
    }

    fn handle_events(&mut self) {
        let Some(engine) = &self.engine else { return };
        let events: Vec<Event> = engine.events.try_iter().collect();
        #[cfg(not(feature = "window"))]
        engine.show(self.selected.clone());
        self.snapshot = engine.snapshot();
        for event in events {
            let waiting = matches!(self.dialog, Some(Dialog::Add(AddDialog::Busy(_))));
            match event {
                Event::Checking(bytes) => {
                    self.dialog = Some(Dialog::Add(AddDialog::Busy("Checking the torrent…")));
                    self.send(Command::ReviewBytes(bytes));
                }
                // A result that arrives after Cancel is ignored.
                Event::Reviewed(result) if waiting && self.adding.is_none() => {
                    self.dialog = Some(Dialog::Add(match result {
                        Ok(review) => {
                            AddDialog::Choose(Box::new(Draft::new(review, &self.settings)))
                        }
                        Err(e) => AddDialog::failed(e),
                    }));
                }
                Event::Reviewed(_) => {}
                Event::Added(Ok(_)) => {
                    if let Some(draft) = self.adding.take() {
                        let (folder, remember) = draft.used();
                        if self.settings.used_folder(&folder, remember) {
                            if let Err(e) = save(&self.settings_file, &self.settings) {
                                self.notice = Some(format!("{e:#}"));
                            }
                            self.send(Command::Apply(Box::new(self.settings.clone())));
                        }
                    }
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

    /// Tells the engine what is on the screen.
    fn keep_up(&mut self) {
        if let Some(engine) = &self.engine {
            // Somebody else may have changed them.
            if let Some(new) = engine.new_settings(&mut self.settings_seen) {
                self.settings = new;
            }
            self.host = engine.host();
        }
        // A repaired block list lets Teal go online again.
        let version = self.blocks.version();
        if self.blocks_seen != version {
            self.blocks_seen = version;
            if cfg!(feature = "window") && matches!(self.snapshot.health, Health::Failed(_)) {
                self.send(Command::Apply(Box::new(self.settings.clone())));
            }
        }
        let watch = (self.tab == Tab::Peers && !self.hidden)
            .then(|| self.selected.clone())
            .flatten();
        if watch != self.watching {
            self.watching = watch.clone();
            self.send(Command::Watch(watch));
        }
        let peer = match &self.dialog {
            Some(Dialog::PeerFiles(files)) => Some(files.peer),
            _ => None,
        };
        if peer != self.watching_peer {
            self.watching_peer = peer;
            self.send(Command::WatchPeer(peer));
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
                ui.horizontal(|ui| {
                    if secondary(ui, "Settings", self.can_change()).clicked() {
                        self.open_settings(Page::General);
                    }
                    #[cfg(not(feature = "window"))]
                    if let Some(engine) = &self.engine
                        && secondary(ui, "Sign out", true)
                            .on_hover_text(format!("Signed in as {}", engine.user().0))
                            .clicked()
                    {
                        engine.sign_out();
                    }
                });
            });
            ui.add_space(8.0);
            let s = &self.settings;
            for line in [
                match self.blocks.count() {
                    (0, 0) => "Nobody blocked",
                    (_, 0) => "Bans on",
                    _ => "Block list on",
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
                if s.proxy.on {
                    "Through a proxy"
                } else if s.discovery {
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
            if primary(ui, "Add torrent", self.can_change()).clicked() {
                self.dialog = Some(Dialog::Add(AddDialog::ask()));
            }
            let selected = self.selected();
            let pause = selected.as_ref().is_none_or(runs);
            if secondary(
                ui,
                if pause { "Pause" } else { "Resume" },
                selected.is_some() && self.can_change(),
            )
            .clicked()
                && let Some(t) = &selected
            {
                self.toggle(t);
            }
            if secondary(ui, "Remove", selected.is_some() && self.can_change()).clicked()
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
                    #[cfg(feature = "window")]
                    if response.double_clicked() {
                        self.open_folder(&t.folder);
                    }
                    if !self.can_change() {
                        continue;
                    }
                    response.context_menu(|ui| {
                        if ui
                            .button(if runs(t) { "Pause" } else { "Resume" })
                            .clicked()
                        {
                            self.toggle(t);
                            ui.close();
                        }
                        #[cfg(feature = "window")]
                        #[cfg(feature = "window")]
                        if let Some(file) = player::main_file(t)
                            && ui.button("Play").clicked()
                        {
                            let ctx = ui.ctx().clone();
                            self.play(&ctx, t, file);
                            ui.close();
                        }
                        #[cfg(feature = "window")]
                        if ui.button("Open folder").clicked() {
                            self.open_folder(&t.folder);
                            ui.close();
                        }
                        ui.menu_button("Priority", |ui| {
                            for (p, name) in Priority::ALL {
                                if radio(ui, t.priority == p, name).clicked() {
                                    self.send(Command::SetPriority(t.id.clone(), p));
                                    ui.close();
                                }
                            }
                        });
                        ui.menu_button("Sharing limit", |ui| self.ratio_menu(ui, t));
                        ui.add_enabled_ui(!t.settled, |ui| {
                            ui.menu_button("Temporary folder", |ui| self.temp_menu(ui, t));
                        });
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
            Status::Downloading | Status::Paused | Status::Queued | Status::Checking => {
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

    fn ratio_menu(&self, ui: &mut Ui, t: &Torrent) {
        let global = if self.settings.sharing != Sharing::Always {
            "As in the settings: only while downloading".into()
        } else if self.settings.stop_at_ratio {
            format!("As in the settings: ratio {:.1}", self.settings.ratio)
        } else {
            "As in the settings: no limit".into()
        };
        let own = match t.ratio_rule {
            Ratio::At(limit) => limit,
            _ => 1.0,
        };
        for (rule, name) in [
            (Ratio::AsInSettings, global),
            (Ratio::NoLimit, "No limit".into()),
            (Ratio::At(own), "Stop at a ratio of".into()),
        ] {
            ui.horizontal(|ui| {
                if radio(ui, t.ratio_rule == rule, &name).clicked() {
                    self.send(Command::SetRatio(t.id.clone(), rule));
                }
                if let Ratio::At(mut limit) = rule
                    && ui
                        .add(
                            DragValue::new(&mut limit)
                                .range(0.1..=100.0)
                                .speed(0.05)
                                .fixed_decimals(1),
                        )
                        .changed()
                {
                    self.send(Command::SetRatio(t.id.clone(), Ratio::At(limit)));
                }
            });
        }
    }

    fn temp_menu(&mut self, ui: &mut Ui, t: &Torrent) {
        let global = match &self.settings.temp_dir {
            Some(folder) => format!("As in the settings: {}", folder.display()),
            None => "As in the settings: none".into(),
        };
        let mut choice = None;
        if radio(ui, t.temp_choice == Temp::AsInSettings, &global).clicked() {
            choice = Some(Temp::AsInSettings);
        }
        if radio(ui, t.temp_choice == Temp::Off, "None").clicked() {
            choice = Some(Temp::Off);
        }
        if let Temp::At(folder) = &t.temp_choice {
            let _ = radio(ui, true, &folder.display().to_string());
        }
        if ui.button("Choose a folder…").clicked() {
            #[cfg(feature = "window")]
            {
                choice = rfd::FileDialog::new().pick_folder().map(Temp::At);
            }
            #[cfg(not(feature = "window"))]
            {
                self.dialog = Some(Dialog::Temp {
                    id: t.id.clone(),
                    folder: String::new(),
                });
            }
            ui.close();
        }
        if let Some(choice) = choice {
            self.send(Command::SetTemp(t.id.clone(), choice));
            ui.close();
        }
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
            && self.can_change()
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
                if self.can_change() && secondary(ui, "Open settings", true).clicked() {
                    self.open_settings(Page::General);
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
                #[cfg(feature = "window")]
                if secondary(ui, "Open folder", true).clicked() {
                    self.open_folder(&t.folder);
                }
                #[cfg(feature = "window")]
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
                    Some(files::Action::Rename { files, part, name }) => {
                        self.dialog = Some(Dialog::Rename {
                            id: t.id.clone(),
                            files,
                            part,
                            before: name.clone(),
                            name,
                        });
                    }
                    #[cfg(feature = "window")]
                    Some(files::Action::Play(file)) => {
                        let ctx = ui.ctx().clone();
                        self.play(&ctx, t, file);
                    }
                    #[cfg(not(feature = "window"))]
                    Some(files::Action::Play(_)) => {}
                    None => {}
                }
                return;
            }
            Tab::Peers => {
                match peers::show(ui, t, &self.snapshot, &mut self.peer_sort) {
                    Some(peers::Action::Details) => {
                        self.settings.ip_details = true;
                        if let Err(e) = save(&self.settings_file, &self.settings) {
                            self.notice = Some(format!("{e:#}"));
                        }
                        self.send(Command::Apply(Box::new(self.settings.clone())));
                    }
                    Some(peers::Action::Files(peer)) => {
                        let files = PeerFiles::new(&peer, &t.id);
                        self.dialog = Some(Dialog::PeerFiles(Box::new(files)));
                    }
                    Some(peers::Action::Ban(peer)) => {
                        let ban = BanDialog::new(&peer, &t.name);
                        self.dialog = Some(Dialog::Ban(Box::new(ban)));
                    }
                    None => {}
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
    // ---- Dialogs ----

    /// The settings are used after the question about the firewall.
    fn waits_for_firewall(&self, dialog: &Dialog) -> bool {
        #[cfg(all(windows, feature = "window"))]
        return matches!(dialog, Dialog::Firewall(_));
        #[cfg(not(all(windows, feature = "window")))]
        {
            let _ = dialog;
            false
        }
    }

    fn dialogs(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let modal = Modal::new(Id::unique("dialog"))
            .backdrop_color(Color32::from_black_alpha(140))
            .frame(Frame::new().fill(PANEL).corner_radius(14).inner_margin(24));
        let editing = match &dialog {
            Dialog::Add(add) => add.keeps_open(),
            Dialog::Settings(s) => s.changed(),
            _ => false,
        };
        let mut keep = true;
        let response = modal.show(ctx, |ui| match &mut dialog {
            Dialog::Add(add) => match add.show(ui, self.snapshot.lookup.as_ref()) {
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
            Dialog::Rename {
                id,
                files,
                part,
                name,
                before,
            } => {
                ui.set_width(460.0);
                ui.heading("Rename");
                ui.add_space(4.0);
                let edit = field(ui, name, before, ui.available_width() - 24.0);
                if ui.ctx().memory(|m| m.focused().is_none()) && !edit.lost_focus() {
                    edit.request_focus();
                    // The field takes letters from the next picture on, so that comes at once.
                    ui.ctx().request_repaint();
                }
                let problem = safety::check_name(name.trim()).err();
                if let Some(problem) = &problem {
                    ui.colored_label(DANGER, format!("{problem:#}"));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let ok = problem.is_none() && name.trim() != before.as_str();
                    if primary(ui, "Rename", ok).clicked() || enter && ok {
                        self.send(Command::Rename {
                            id: id.clone(),
                            files: files.clone(),
                            part: *part,
                            name: name.trim().to_owned(),
                        });
                        keep = false;
                    }
                    if secondary(ui, "Cancel", true).clicked() {
                        keep = false;
                    }
                });
            }
            Dialog::PeerFiles(files) => keep = files.show(ui, &self.snapshot),
            Dialog::Ban(ban) => keep = ban.show(ui, &self.blocks),
            #[cfg(all(windows, feature = "window"))]
            Dialog::Firewall(ask) => keep = ask.show(ui),
            #[cfg(not(feature = "window"))]
            Dialog::Temp { id, folder } => {
                ui.set_width(460.0);
                ui.heading("Temporary folder");
                ui.label(dim("A folder on the computer that Teal runs on."));
                folders::folder(ui, folder);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let path = PathBuf::from(folder.trim());
                    if primary(ui, "Use this folder", crate::model::full_path(&path)).clicked() {
                        self.send(Command::SetTemp(id.clone(), Temp::At(path)));
                        keep = false;
                    }
                    if secondary(ui, "Cancel", true).clicked() {
                        keep = false;
                    }
                });
            }
            Dialog::Settings(dialog) => {
                if let Some(engine) = &self.engine {
                    dialog.web_status = engine.status();
                }
                match dialog.show(ui, &self.settings_file) {
                    settings::Outcome::Open => {}
                    settings::Outcome::Close => keep = false,
                    settings::Outcome::Saved(new) => {
                        #[cfg(all(windows, feature = "window"))]
                        let ask = FirewallDialog::new(&new.web, &self.settings.web);
                        self.settings = *new;
                        keep = false;
                        #[cfg(not(all(windows, feature = "window")))]
                        self.send(Command::Apply(Box::new(self.settings.clone())));
                        #[cfg(all(windows, feature = "window"))]
                        match ask {
                            // Teal listens after the answer. Otherwise Windows asks too.
                            Some(ask) => self.dialog = Some(Dialog::Firewall(Box::new(ask))),
                            None => self.send(Command::Apply(Box::new(self.settings.clone()))),
                        }
                    }
                }
            }
        });
        if response.should_close() && !editing {
            keep = false;
        }
        if keep {
            self.dialog = Some(dialog);
        } else if self.waits_for_firewall(&dialog) {
            self.send(Command::Apply(Box::new(self.settings.clone())));
        } else if self.dialog.is_none() && matches!(dialog, Dialog::Add(_)) {
            self.send(Command::CancelReview);
        }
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
        Status::Downloading | Status::Seeding | Status::Checking | Status::Queued
    )
}

fn state(t: &Torrent) -> String {
    match t.status {
        Status::Checking => format!("Checking {}%", (t.progress() * 100.0).floor()),
        Status::Downloading => format!("{}%", (t.progress() * 100.0).floor()),
        Status::Seeding => format!("Seeding, ratio {:.2}", t.ratio()),
        Status::Paused => "Paused".into(),
        Status::Queued => "Queued".into(),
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
        format!(
            "{} uploaded, ratio {:.2}{}",
            size(t.uploaded),
            t.ratio(),
            t.ratio_limit
                .map_or(String::new(), |l| format!(". Sharing ends at {l:.1}"))
        ),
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
    let place = match &t.later {
        Some(later) => format!(
            "In {} until it is complete, then in {}",
            t.folder.display(),
            later.display()
        ),
        None => format!("Saved in {}", t.folder.display()),
    };
    ui.add(Label::new(dim(&place)).truncate());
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
        #[cfg(feature = "window")]
        self.window_events(ctx);
        self.keep_up();
        #[cfg(feature = "window")]
        self.check_player(ctx);
        // Also looks for requests while the engine is offline.
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.dialog.is_none() && self.can_change() {
            let dropped = ctx.input(|i| i.raw.dropped_files.first().cloned());
            #[cfg(feature = "window")]
            if let Some(file) = &dropped {
                self.open(&file.path().to_string_lossy());
            }
            #[cfg(not(feature = "window"))]
            if let (Some(file), Some(engine)) = (dropped, &self.engine) {
                engine.take_file(file);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::O)) {
                self.dialog = Some(Dialog::Add(AddDialog::ask()));
            }
        }
        #[cfg(feature = "window")]
        self.draw_window(&ctx, _frame);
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

    #[cfg(feature = "window")]
    fn on_exit(&mut self) {
        self.close_player();
        if let Some(engine) = &mut self.engine {
            engine.stop();
        }
    }
}
