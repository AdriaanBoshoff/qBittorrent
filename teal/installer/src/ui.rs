//! The setup window, in the look of Teal.

use crate::{
    install::{self, Choices, Places},
    payload::Payload,
};
use eframe::egui::{
    self, Align, CentralPanel, Color32, ColorImage, Context, CornerRadius, Frame, Label, Layout,
    Margin, Panel, Pos2, Rect, RichText, Role, Sense, TextureHandle, TextureOptions, Ui, Vec2,
    ViewportCommand, WidgetInfo, pos2, vec2,
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::Duration,
};
use teal::ui::{
    icon,
    parts::{checkbox, dim, field, primary, secondary, size},
    theme::*,
};

pub const SIZE: egui::Vec2 = vec2(760.0, 460.0);
const SIDE: f32 = 240.0;
/// In pixels. Twice its place in the window, for sharp screens.
const DUCK: usize = 288;

pub enum Task {
    /// The version and size in this installer.
    Install { version: String, size: u64 },
    Remove {
        folder: PathBuf,
        with_settings: bool,
    },
}

pub enum Page {
    Start,
    Closing,
    Working(f32),
    Done,
}

pub enum News {
    Closed,
    Progress(f32),
    Finished(Result<(), String>),
}

pub struct Setup {
    pub places: Places,
    pub task: Task,
    pub page: Page,
    pub folder: String,
    pub choices: Choices,
    /// Version that is installed already.
    pub before: Option<String>,
    pub running: bool,
    pub error: Option<String>,
    news: Option<mpsc::Receiver<News>>,
    duck: Option<TextureHandle>,
}

impl Setup {
    pub fn new(places: Places, task: Task) -> Self {
        let installed = places.installed();
        let folder = installed.as_ref().map_or(&places.folder, |e| &e.folder);
        Self {
            folder: folder.display().to_string(),
            choices: Choices {
                desktop: installed.as_ref().is_none_or(|e| e.desktop),
                links: places.opens_links(),
            },
            before: installed.map(|e| e.version),
            running: install::is_running(&places.data),
            places,
            task,
            page: Page::Start,
            error: None,
            news: None,
            duck: None,
        }
    }

    fn begin(&mut self, ctx: &Context) {
        self.error = None;
        let folder = PathBuf::from(self.folder.trim());
        if matches!(self.task, Task::Install { .. })
            && let Err(e) = install::check_folder(&folder)
        {
            self.error = Some(format!("{e:#}"));
            return;
        }
        self.page = Page::Closing;
        let (sender, news) = mpsc::channel();
        self.news = Some(news);
        let (places, choices, ctx) = (self.places.clone(), self.choices, ctx.clone());
        let remove = match &self.task {
            Task::Install { .. } => None,
            Task::Remove {
                folder,
                with_settings,
            } => Some((folder.clone(), *with_settings)),
        };
        std::thread::spawn(move || {
            let tell = |news| {
                let _ = sender.send(news);
                ctx.request_repaint();
            };
            let work = || -> anyhow::Result<()> {
                let _lock = install::close_teal(&places.data, Duration::from_secs(15))?;
                tell(News::Closed);
                let progress = |f| tell(News::Progress(f));
                match remove {
                    Some((folder, with_settings)) => {
                        install::remove(&places, &folder, with_settings, &progress)
                    }
                    None => {
                        let payload = Payload::open(&std::env::current_exe()?)?;
                        let payload = payload.ok_or_else(|| anyhow::anyhow!(INCOMPLETE))?;
                        install::install(&places, &folder, choices, payload, &progress)
                    }
                }
            };
            tell(News::Finished(work().map_err(|e| format!("{e:#}"))));
        });
    }

    fn listen(&mut self) {
        let news: Vec<News> = self.news.iter().flat_map(|n| n.try_iter()).collect();
        for item in news {
            match item {
                News::Closed => self.page = Page::Working(0.0),
                News::Progress(f) => self.page = Page::Working(f),
                News::Finished(Ok(())) => self.page = Page::Done,
                News::Finished(Err(e)) => {
                    (self.page, self.error) = (Page::Start, Some(e));
                    self.running = install::is_running(&self.places.data);
                }
            }
        }
    }

    fn busy(&self) -> bool {
        matches!(self.page, Page::Closing | Page::Working(_))
    }

    fn removing(&self) -> bool {
        matches!(self.task, Task::Remove { .. })
    }

    /// The duck from Teal's icon. The water it swims on is the progress bar.
    fn side(&mut self, ui: &mut Ui) {
        let all = ui.max_rect();
        let done = match self.page {
            Page::Start => 1.0,
            Page::Closing => 0.0,
            Page::Working(f) => f,
            Page::Done => 1.0,
        };
        // An app that is being removed drains instead of filling.
        let level = match self.page {
            Page::Start => 1.0,
            _ if self.removing() => 1.0 - done,
            _ => done,
        };
        let gone = self.removing() && matches!(self.page, Page::Done);
        let duck = self.duck.get_or_insert_with(|| {
            let image =
                ColorImage::from_rgba_unmultiplied([DUCK; 2], &icon::duck_rgba(DUCK as u32));
            ui.ctx().load_texture("duck", image, TextureOptions::LINEAR)
        });
        let middle = all.center() - vec2(0.0, 12.0);
        // The picture has more room on the left than on the right.
        let place = Rect::from_center_size(middle - vec2(10.0, 8.0), Vec2::splat(144.0));
        let tint = Color32::WHITE.gamma_multiply(if gone { 0.3 } else { 1.0 });
        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        let p = ui.painter();
        p.image(duck.id(), place, whole, tint);
        let line = Rect::from_center_size(pos2(middle.x, place.bottom() + 11.0), vec2(132.0, 10.0));
        p.rect_filled(line, CornerRadius::same(5), TRACK);
        if level > 0.0 {
            let width = (line.width() * level).max(line.height());
            let water = Rect::from_min_size(line.min, vec2(width, line.height()));
            p.rect_filled(water, CornerRadius::same(5), TEAL);
        }
        if self.busy() {
            let bar = ui.interact(line, ui.scope_id().with("progress"), Sense::hover());
            bar.widget_info(|| {
                let mut info = WidgetInfo::labeled(Role::ProgressIndicator, true, "Progress");
                info.value = Some(f64::from(done));
                info
            });
        }
    }

    fn start(&mut self, ui: &mut Ui) {
        let mut begin = false;
        let Task::Install { version, size: all } = &self.task else {
            return self.start_removing(ui);
        };
        let mut button = "Install";
        match &self.before {
            Some(before) => {
                button = if before == version {
                    "Reinstall"
                } else {
                    "Update"
                };
                heading(ui, &format!("{button} Teal"));
                let text = if before == version {
                    format!("Version {version} is already installed. This replaces its files.")
                } else {
                    format!("This replaces version {before} with {version}.")
                };
                para(ui, &format!("{text} Your torrents and settings stay."));
                ui.add_space(12.0);
                para(ui, &self.folder);
            }
            None => {
                heading(ui, "Install Teal");
                para(
                    ui,
                    "A small, private torrent client with a built-in player. Only for your \
                     Windows account, so no administrator is needed.",
                );
                ui.add_space(12.0);
                ui.label("Install in");
                ui.horizontal(|ui| {
                    let width = ui.available_width() - 96.0;
                    field(ui, &mut self.folder, "D:\\Apps\\Teal", width);
                    if secondary(ui, "Browse…", true).clicked()
                        && let Some(folder) = rfd::FileDialog::new().pick_folder()
                    {
                        self.folder = install::own_folder(&folder).display().to_string();
                    }
                });
                ui.label(dim(format!("Needs {}", size(*all))).small());
            }
        }
        ui.add_space(8.0);
        checkbox(
            ui,
            &mut self.choices.desktop,
            false,
            "Shortcut on the desktop",
        );
        checkbox(
            ui,
            &mut self.choices.links,
            false,
            "Open magnet links and torrent files with Teal",
        );
        self.notes(
            ui,
            "Teal is running. It closes first, and downloads continue when you start it again.",
        );
        bottom(ui, |ui| {
            begin = primary(ui, button, !self.folder.trim().is_empty()).clicked();
            if secondary(ui, "Cancel", true).clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        });
        if begin {
            self.begin(ui.ctx());
        }
    }

    fn start_removing(&mut self, ui: &mut Ui) {
        let mut begin = false;
        let Task::Remove {
            folder,
            with_settings,
        } = &mut self.task
        else {
            return;
        };
        heading(ui, "Remove Teal");
        para(ui, "Everything you downloaded stays on this PC.");
        ui.add_space(12.0);
        para(ui, &folder.display().to_string());
        ui.add_space(8.0);
        checkbox(
            ui,
            with_settings,
            false,
            "Also delete my settings and torrent list",
        );
        self.notes(ui, "Teal is running. It closes first.");
        bottom(ui, |ui| {
            begin = teal::ui::parts::danger(ui, "Remove").clicked();
            if secondary(ui, "Cancel", true).clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        });
        if begin {
            self.begin(ui.ctx());
        }
    }

    fn notes(&self, ui: &mut Ui, running: &str) {
        ui.add_space(8.0);
        if let Some(error) = &self.error {
            ui.add(Label::new(RichText::new(error).color(DANGER)).wrap());
        } else if self.running {
            ui.add(Label::new(RichText::new(running).color(WARNING)).wrap());
        }
    }

    fn done(&mut self, ui: &mut Ui) {
        if self.removing() {
            heading(ui, "Teal is removed");
            para(ui, "Your downloads are still where you saved them.");
            bottom(ui, |ui| {
                if primary(ui, "Close", true).clicked() {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
            });
            return;
        }
        heading(ui, "Teal is ready");
        para(ui, "You can find it in the Start menu.");
        if self.before.is_none() {
            ui.add_space(12.0);
            para(
                ui,
                "Good to know: everyone you share a torrent with can see your IP address. \
                 Settings has choices to share less.",
            );
        }
        self.notes(ui, "");
        bottom(ui, |ui| {
            if primary(ui, "Start Teal", true).clicked() {
                match start_teal(Path::new(self.folder.trim())) {
                    Ok(()) => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
                    Err(e) => self.error = Some(format!("Teal did not start: {e}")),
                }
            }
            if secondary(ui, "Close", true).clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        });
    }
}

pub const INCOMPLETE: &str = "This installer is incomplete. Download it again.";

fn start_teal(folder: &Path) -> std::io::Result<()> {
    Command::new(folder.join("Teal.exe"))
        .current_dir(folder)
        .spawn()
        .map(drop)
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).font(semibold(28.0)).color(TEXT));
    ui.add_space(4.0);
}

fn para(ui: &mut Ui, text: &str) {
    ui.add(Label::new(dim(text)).wrap());
}

fn bottom(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| add(ui));
    });
}

impl eframe::App for Setup {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.listen();
        // Stopping halfway would leave a mess, and it only takes a moment.
        if ui.input(|i| i.viewport().close_requested()) && self.busy() {
            ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
        }
        let panel = |fill: Color32, margin| Frame::new().fill(fill).inner_margin(margin);
        Panel::left("side")
            .exact_size(SIDE)
            .resizable(false)
            .show_separator_line(false)
            .frame(panel(SIDEBAR, Margin::ZERO))
            .show(ui, |ui| {
                self.side(ui);
                let version = match &self.task {
                    Task::Install { version, .. } => Some(version.clone()),
                    Task::Remove { .. } => self.before.clone(),
                };
                if let Some(version) = version {
                    let place = pos2(ui.max_rect().left() + 16.0, ui.max_rect().bottom() - 14.0);
                    ui.painter().text(
                        place,
                        egui::Align2::LEFT_BOTTOM,
                        format!("Teal {version}"),
                        egui::FontId::proportional(13.0),
                        TEXT_DIM,
                    );
                }
            });
        CentralPanel::default()
            .frame(panel(GROUND, Margin::same(24)))
            .show(ui, |ui| match self.page {
                Page::Start => self.start(ui),
                Page::Closing => {
                    heading(ui, "Closing Teal…");
                    para(ui, "It saves your torrents first.");
                }
                Page::Working(f) => {
                    let word = if self.removing() {
                        "Removing"
                    } else {
                        "Installing"
                    };
                    heading(ui, &format!("{word} Teal…"));
                    para(ui, &format!("{:.0}%", f * 100.0));
                }
                Page::Done => self.done(ui),
            });
    }
}
