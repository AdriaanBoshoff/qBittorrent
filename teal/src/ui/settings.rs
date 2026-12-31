//! The settings dialog: categories on the left, the choices of one of them on the right.

use super::{
    add::REMEMBER, blocked::BlockedPage, folders::folder, parts::*, theme::*, web::WebPage,
};
use crate::{
    adapters,
    blocks::Blocks,
    model::{EXAMPLE_FOLDER, full_path},
    settings::{self, Settings, Sharing},
    web::{Host, Status},
};
#[cfg(feature = "window")]
use crate::{
    autostart::Autostart,
    links::{self, Links, Taken},
};
use eframe::egui::{self, DragValue, Layout, RichText, ScrollArea, Ui, vec2};
use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    General,
    Speed,
    Sharing,
    Privacy,
    Blocked,
    Web,
}

const PAGES: [(Page, &str); 6] = [
    (Page::General, "General"),
    (Page::Speed, "Speed"),
    (Page::Sharing, "Sharing"),
    (Page::Privacy, "Privacy"),
    (Page::Blocked, "Block list"),
    (Page::Web, "Web panel"),
];

pub enum Outcome {
    Open,
    Close,
    Saved(Box<Settings>),
}

pub struct SettingsDialog {
    pub page: Page,
    draft: Settings,
    before: Settings,
    download_dir: String,
    temp_dir: String,
    use_temp: bool,
    startup: bool,
    startup_before: bool,
    #[cfg(feature = "window")]
    links: LinkChoice,
    error: Option<String>,
    blocks: Arc<Blocks>,
    blocked: BlockedPage,
    adapters: BTreeMap<String, Vec<IpAddr>>,
    web: WebPage,
    /// Kept up to date by the window.
    pub web_status: Status,
    host: Host,
}

/// Whether Windows opens magnet links and torrent files with Teal.
#[cfg(feature = "window")]
struct LinkChoice {
    on: bool,
    before: bool,
    taken: Taken,
}

#[cfg(feature = "window")]
impl LinkChoice {
    fn find() -> Self {
        let links = Links::default();
        let on = links.is_on();
        Self {
            on,
            before: on,
            taken: links.taken(),
        }
    }

    fn apply(&mut self) -> anyhow::Result<()> {
        let links = Links::default();
        links.turn(self.on, &std::env::current_exe()?)?;
        teal_player::refresh_file_types();
        (self.before, self.taken) = (self.on, links.taken());
        Ok(())
    }

    fn show(&mut self, ui: &mut Ui) -> anyhow::Result<()> {
        let text = "Open magnet links and torrent files with Teal";
        checkbox(ui, &mut self.on, false, text);
        // The user may come back from Windows Settings.
        let back = |e: &egui::Event| matches!(e, egui::Event::WindowFocused(true));
        if ui.input(|i| i.events.iter().any(back)) {
            self.taken = Links::default().taken();
        }
        let what = match self.taken {
            Taken {
                links: true,
                files: true,
            } => "magnet links and torrent files",
            Taken { links: true, .. } => "magnet links",
            Taken { files: true, .. } => "torrent files",
            _ => return Ok(()),
        };
        if !self.on {
            return Ok(());
        }
        note(
            ui,
            &format!("Windows opens {what} with another program now. Only you can change that."),
        );
        let clicked = ui.horizontal(|ui| {
            ui.add_space(26.0);
            secondary(ui, "Choose Teal in Windows…", true).clicked()
        });
        if clicked.inner {
            // Windows only offers programs that it knows.
            self.apply()?;
            links::choose_in_windows()?;
        }
        Ok(())
    }
}

const SIZE: egui::Vec2 = vec2(760.0, 470.0);

/// Smaller text below a choice, in line with its name.
fn note(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        ui.add_space(26.0);
        ui.vertical(|ui| ui.add(egui::Label::new(dim(text).small()).wrap()));
    });
    ui.add_space(6.0);
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(text).font(semibold(15.0)));
}

impl SettingsDialog {
    pub fn new(settings: &Settings, blocks: Arc<Blocks>, host: Host) -> Self {
        #[cfg(feature = "window")]
        let startup = Autostart::default().is_on();
        #[cfg(not(feature = "window"))]
        let startup = false;
        Self {
            page: Page::General,
            draft: settings.clone(),
            before: settings.clone(),
            download_dir: settings.download_dir.display().to_string(),
            temp_dir: settings
                .temp_dir
                .clone()
                .unwrap_or_else(|| settings.download_dir.join("Unfinished"))
                .display()
                .to_string(),
            use_temp: settings.temp_dir.is_some(),
            startup,
            startup_before: startup,
            #[cfg(feature = "window")]
            links: LinkChoice::find(),
            error: None,
            blocks,
            blocked: BlockedPage::default(),
            adapters: adapters::all(),
            web: WebPage::default(),
            web_status: Status::Off,
            host,
        }
    }

    /// Something was changed that a click next to the dialog should not throw away.
    pub fn changed(&self) -> bool {
        #[cfg(feature = "window")]
        if self.links.on != self.links.before {
            return true;
        }
        self.draft != self.before
            || self.startup != self.startup_before
            || Path::new(&self.download_dir) != self.before.download_dir
            || self.temp() != self.before.temp_dir
            || self.web.typed()
    }

    fn temp(&self) -> Option<PathBuf> {
        self.use_temp.then(|| self.temp_dir.trim().into())
    }

    pub fn show(&mut self, ui: &mut Ui, file: &Path) -> Outcome {
        let mut outcome = Outcome::Open;
        let room = ui.ctx().content_rect().height() - 150.0;
        ui.set_width(SIZE.x);
        ui.heading("Settings");
        ui.add_space(8.0);
        let height = SIZE.y.min(room);
        ui.allocate_ui_with_layout(
            vec2(SIZE.x, height),
            Layout::left_to_right(egui::Align::Min),
            |ui| {
                ui.vertical(|ui| {
                    ui.set_width(150.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for (page, name) in PAGES {
                        let button = egui::Button::selectable(self.page == page, name)
                            .min_size(vec2(150.0, 36.0));
                        if ui.add(button).clicked() {
                            self.page = page;
                        }
                    }
                });
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    ScrollArea::vertical()
                        .id_salt(PAGES.iter().position(|(p, _)| *p == self.page))
                        .auto_shrink([false, false])
                        .max_height(height)
                        .show(ui, |ui| {
                            ui.set_max_width(ui.available_width() - 12.0);
                            match self.page {
                                Page::General => self.general(ui),
                                Page::Speed => self.speed(ui),
                                Page::Sharing => self.sharing(ui),
                                Page::Privacy => self.privacy(ui),
                                Page::Blocked => self.blocked(ui),
                                Page::Web => self.web.show(
                                    ui,
                                    &mut self.draft.web,
                                    &self.before.web,
                                    &self.web_status,
                                    self.host.windowless,
                                ),
                            }
                        });
                });
            },
        );
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if primary(ui, "Save", true).clicked() {
                match self.save(file) {
                    Ok(()) => outcome = Outcome::Saved(Box::new(self.draft.clone())),
                    Err(e) => self.error = Some(e),
                }
            }
            if secondary(ui, "Cancel", true).clicked() {
                outcome = Outcome::Close;
            }
            if let Some(error) = &self.error {
                ui.colored_label(DANGER, error);
            }
        });
        outcome
    }

    fn save(&mut self, file: &Path) -> Result<(), String> {
        let folder = PathBuf::from(self.download_dir.trim());
        let temp = self.temp();
        if !full_path(&folder) || temp.as_ref().is_some_and(|t| !full_path(t)) {
            self.page = Page::General;
            return Err(format!(
                "Choose a full folder path, such as {EXAMPLE_FOLDER}."
            ));
        }
        if let Err(e) = self.draft.proxy.url() {
            self.page = Page::Privacy;
            return Err(format!("{e:#}"));
        }
        if self.web.typed()
            && let Err(e) = self.web.add(&mut self.draft.web)
        {
            self.page = Page::Web;
            return Err(e);
        }
        if let Err(e) = self.draft.web.check() {
            self.page = Page::Web;
            return Err(format!("{e:#}"));
        }
        self.draft.download_dir = folder;
        self.draft.temp_dir = temp;
        #[cfg(feature = "window")]
        if self.startup != self.startup_before {
            std::env::current_exe()
                .map_err(anyhow::Error::from)
                .and_then(|program| Autostart::default().turn(self.startup, &program))
                .map_err(|e| format!("{e:#}"))?;
            self.startup_before = self.startup;
        }
        #[cfg(feature = "window")]
        if self.links.on != self.links.before {
            self.links.apply().map_err(|e| format!("{e:#}"))?;
        }
        settings::save(file, &self.draft).map_err(|e| format!("{e:#}"))
    }

    fn general(&mut self, ui: &mut Ui) {
        ui.label("Save downloads in");
        folder(ui, &mut self.download_dir);
        ui.add_space(4.0);
        let remember = &mut self.draft.remember_folder;
        if checkbox(ui, remember, false, REMEMBER).changed() && !*remember {
            self.draft.last_folder = None;
        }
        if let Some(last) = self.draft.last_folder.as_ref() {
            note(
                ui,
                &format!("The next torrent starts with {}", last.display()),
            );
        }
        checkbox(
            ui,
            &mut self.use_temp,
            false,
            "Keep unfinished downloads in another folder",
        );
        if self.use_temp {
            folder(ui, &mut self.temp_dir);
        }
        note(
            ui,
            "Teal moves a torrent to the download folder when it is complete. A change also \
             works for torrents that are downloading now. Right-click a torrent to choose \
             another folder for it.",
        );
        if self.host.windowless {
            return;
        }
        heading(ui, "Window");
        checkbox(
            ui,
            &mut self.draft.close_to_tray,
            false,
            "Keep running in the tray when I close the window",
        );
        if cfg!(feature = "window") {
            checkbox(ui, &mut self.startup, false, "Start with Windows");
            note(
                ui,
                "Teal then starts in the tray, without a window. Only for your Windows account.",
            );
        }
        #[cfg(feature = "window")]
        if let Err(e) = self.links.show(ui) {
            self.error = Some(format!("{e:#}"));
        }
    }

    fn speed(&mut self, ui: &mut Ui) {
        let s = &mut self.draft;
        egui::Grid::new("limits")
            .spacing(vec2(16.0, 10.0))
            .show(ui, |ui| {
                for (name, value) in [
                    ("Download limit", &mut s.down_limit),
                    ("Upload limit", &mut s.up_limit),
                ] {
                    ui.label(name);
                    ui.add(
                        DragValue::new(value)
                            .range(0..=4_000_000)
                            .speed(10)
                            .suffix(" KB/s"),
                    );
                    if *value == 0 {
                        ui.label(dim("No limit"));
                    }
                    ui.end_row();
                }
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let mut on = s.max_downloads > 0;
            if checkbox(ui, &mut on, false, "Download at most").changed() {
                s.max_downloads = if on { 5 } else { 0 };
            }
            let mut n = s.max_downloads.max(1);
            if ui
                .add_enabled(on, DragValue::new(&mut n).range(1..=100).speed(0.1))
                .changed()
            {
                s.max_downloads = n;
            }
            ui.label("torrents at the same time");
        });
        note(
            ui,
            "The others wait. Torrents with a high priority go first, then the ones you added \
             first. A torrent that receives nothing for a minute does not keep others waiting.",
        );
        ui.label(
            dim(
                "A very low upload limit can also slow down downloads, because others give \
                 more to those who share.",
            )
            .small(),
        );
    }

    fn sharing(&mut self, ui: &mut Ui) {
        let s = &mut self.draft;
        for (sharing, name) in [
            (Sharing::Always, "Keep sharing after a download finishes"),
            (Sharing::UntilDone, "Stop sharing when a download finishes"),
            (Sharing::Never, "Never share"),
        ] {
            if radio(ui, s.sharing == sharing, name).clicked() {
                s.sharing = sharing;
            }
            if sharing == Sharing::Always {
                ui.add_enabled_ui(s.sharing == Sharing::Always, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(26.0);
                        checkbox(ui, &mut s.stop_at_ratio, false, "Until the share ratio is");
                        ui.add_enabled(
                            s.stop_at_ratio,
                            DragValue::new(&mut s.ratio)
                                .range(0.1..=100.0)
                                .speed(0.05)
                                .fixed_decimals(1),
                        );
                    });
                    note(
                        ui,
                        "A ratio of 2 means that Teal sent twice the size of the torrent. \
                         Right-click a torrent to give it a limit of its own.",
                    );
                });
            }
        }
        if s.sharing == Sharing::Never {
            note(
                ui,
                "Nothing is uploaded, even while downloading. Downloads can be slower, and \
                 private trackers may not allow it. Others can still see your IP address.",
            );
        }
    }

    fn privacy(&mut self, ui: &mut Ui) {
        let s = &mut self.draft;
        ui.label(dim(
            "People you share a torrent with can always see your IP address.",
        ));
        heading(ui, "Finding peers");
        checkbox(
            ui,
            &mut s.discovery,
            false,
            "Search publicly for more peers",
        );
        note(
            ui,
            "Teal only does this while a torrent is running or a magnet link is opened. Off means \
             fewer people can see what you download, but some magnet links won't work.",
        );
        checkbox(
            ui,
            &mut s.peer_exchange,
            false,
            "Share lists of peers with peers",
        );
        note(
            ui,
            "Off means your address is not passed on this way, but Teal finds fewer peers.",
        );
        checkbox(
            ui,
            &mut s.local_discovery,
            false,
            "Search in my own network",
        );
        note(
            ui,
            "Off means that others on your Wi-Fi or cable network are not told what you download.",
        );
        heading(ui, "What peers are told");
        checkbox(
            ui,
            &mut s.hide_program,
            false,
            "Don't tell which program I use",
        );
        note(
            ui,
            "Teal then has no name and a random number. Some trackers, above all private ones, \
             refuse that.",
        );
        checkbox(ui, &mut s.report_less, false, "Report less than I have");
        note(
            ui,
            "Peers hear about nine out of ten parts, so you never look like somebody with the \
             whole torrent. Nobody can get the other parts from you. Trackers still get true \
             numbers.",
        );
        heading(ui, "Proxy");
        checkbox(ui, &mut s.proxy.on, false, "Use a SOCKS5 proxy");
        if s.proxy.on {
            let width = ui.available_width();
            field(
                ui,
                &mut s.proxy.address,
                "Address and port, such as 127.0.0.1:9050",
                width - 24.0,
            );
            ui.horizontal(|ui| {
                field(ui, &mut s.proxy.user, "Name (optional)", width / 2.0 - 28.0);
                password(ui, &mut s.proxy.password, "Password", width / 2.0 - 28.0);
            });
        }
        note(
            ui,
            "Peers and trackers then see the address of the proxy. Nobody can connect to you \
             first, and the public search, your own network and UDP trackers are not used. The \
             password is kept in Teal's settings file.",
        );
        heading(ui, "Network adapter");
        egui::ComboBox::from_id_salt("adapter")
            .width(280.0)
            .selected_text(s.adapter.as_deref().unwrap_or("Any"))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut s.adapter, None, "Any");
                for (name, addresses) in &self.adapters {
                    let text = match addresses.first() {
                        Some(ip) => format!("{name} ({ip})"),
                        None => name.clone(),
                    };
                    ui.selectable_value(&mut s.adapter, Some(name.clone()), text);
                }
            });
        note(
            ui,
            "Teal uses only this one, for example that of a VPN, and stays offline when it is \
             not connected.",
        );
        heading(ui, "Connections");
        checkbox(ui, &mut s.open_port, false, "Ask my router to open a port");
        note(
            ui,
            "Can improve speed. Lets other people start connections to this PC.",
        );
        ui.horizontal(|ui| {
            ui.label("Port");
            ui.add(DragValue::new(&mut s.port));
            if s.port == 0 {
                ui.label(dim("A new one each time"));
            }
        });
        heading(ui, "Details about peers");
        checkbox(
            ui,
            &mut s.ip_details,
            false,
            "Show the country, provider and VPN use of peers",
        );
        note(
            ui,
            "Downloads about 11 MB from DB-IP and GitHub, and a new copy each month. \
             Addresses are looked up on this PC and never sent anywhere.",
        );
    }

    fn blocked(&mut self, ui: &mut Ui) {
        if let Some(old) = self.draft.blocklist.clone() {
            let text = format!(
                "The list {} is missing, so Teal stays offline.",
                old.display()
            );
            ui.add(egui::Label::new(RichText::new(text).color(DANGER)).wrap());
            if secondary(ui, "Go on without this list", true).clicked() {
                self.draft.blocklist = None;
            }
        }
        self.blocked.show(ui, &self.blocks);
    }
}
