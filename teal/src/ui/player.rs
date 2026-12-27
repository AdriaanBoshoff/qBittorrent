//! The player's window: the film with its controls. The film itself is read by a
//! separate program in a sandbox, see player/src/lib.rs.

use super::{parts::*, theme::*, video};
use crate::{
    engine::{Command, Link, Status, Torrent},
    safety, stream,
};
use eframe::{
    egui::{
        Align2, Color32, Context, Event, FontId, Id, Key, Modifiers, MouseWheelUnit, Painter,
        PointerButton, Popup, Pos2, Rect, Response, Role, ScrollArea, Sense, Shape, Stroke,
        StrokeKind, Ui, UiBuilder, ViewportBuilder, ViewportCommand, ViewportId, WidgetInfo, pos2,
        vec2,
    },
    wgpu::TextureFormat,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use teal_player::{Control, MAX_VOLUME, Player, State, Track, View};

const VIDEO: [&str; 16] = [
    "mkv", "webm", "mp4", "m4v", "mov", "3gp", "avi", "ts", "m2ts", "mts", "mpg", "mpeg", "vob",
    "ogv", "wmv", "asf",
];
const AUDIO: [&str; 15] = [
    "mp3", "flac", "ogg", "oga", "opus", "m4a", "m4b", "aac", "wav", "wma", "aif", "aiff", "mka",
    "ac3", "dts",
];

const BOTTOM: f32 = 92.0;
/// In full screen the controls hide when the mouse rests this long, in seconds.
const REST: f64 = 2.5;
/// One step of the mouse wheel or an arrow key.
const VOLUME_STEP: i32 = 5;
const JUMP: f64 = 10.0;

fn has_ending(path: &str, list: &[&str]) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, end)| list.iter().any(|e| end.eq_ignore_ascii_case(e)))
}

pub fn can_play(t: &Torrent, file: usize) -> bool {
    !matches!(t.status, Status::Checking | Status::Error)
        && t.files.get(file).is_some_and(|f| {
            f.wanted && f.len > 0 && (has_ending(&f.path, &VIDEO) || has_ending(&f.path, &AUDIO))
        })
}

/// What Play starts for a whole torrent: the film, or the first episode or song.
/// Small extras such as samples and trailers don't count.
pub fn main_file(t: &Torrent) -> Option<usize> {
    let of_kind = |kind: &[&str]| {
        let all = || (0..t.files.len()).filter(|i| can_play(t, *i));
        let files = || all().filter(|i| has_ending(&t.files[*i].path, kind));
        let largest = files().map(|i| t.files[i].len).max()?;
        files()
            .filter(|i| t.files[*i].len >= largest / 3)
            .min_by_key(|i| t.files[*i].path.to_lowercase())
    };
    of_kind(&VIDEO).or_else(|| of_kind(&AUDIO))
}

fn clock(time: Duration) -> String {
    let s = time.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Kept between films.
#[derive(Clone)]
pub struct Volume {
    pub percent: u8,
    muted: bool,
    /// Parts of a wheel step, from a touchpad.
    rest: f32,
    /// When it last changed, to show it over the film.
    pub changed: Option<Instant>,
}

impl Default for Volume {
    fn default() -> Self {
        Self {
            percent: 100,
            muted: false,
            rest: 0.0,
            changed: None,
        }
    }
}

impl Volume {
    fn heard(&self) -> u8 {
        if self.muted { 0 } else { self.percent }
    }

    fn step(&mut self, steps: i32) {
        let new = self.percent as i32 + steps * VOLUME_STEP;
        self.set(new.clamp(0, MAX_VOLUME as i32) as u8);
    }

    fn set(&mut self, percent: u8) {
        (self.percent, self.muted) = (percent, false);
        self.changed = Some(Instant::now());
    }

    /// Drawn from right to left. The line is marked at 100%.
    fn show(&mut self, ui: &mut Ui) {
        let loud = self.heard() > 100;
        let color = if loud { WARNING } else { TEXT };
        let (rect, _) = ui.allocate_exact_size(vec2(46.0, 32.0), Sense::hover());
        ui.painter().text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            format!("{}%", self.heard()),
            FontId::proportional(14.0),
            color,
        );
        let (rect, response) = ui.allocate_exact_size(vec2(130.0, 32.0), Sense::click_and_drag());
        if let Some(p) = response.interact_pointer_pos()
            && (response.dragged() || response.clicked())
        {
            let share = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let percent = (share * MAX_VOLUME as f32).round() as i32;
            // Easy to put exactly at 100.
            self.set(if (percent - 100).abs() <= 4 {
                100
            } else {
                percent
            } as u8);
        }
        let share = |percent: u8| percent as f32 / MAX_VOLUME as f32;
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Slider, true, "Volume");
            info.value = Some(self.heard() as f64);
            info
        });
        let middle = rect.left() + rect.width() * share(100);
        ui.painter().vline(
            middle,
            rect.center().y - 9.0..=rect.center().y + 9.0,
            Stroke::new(1.5, OUTLINE),
        );
        let fill = if loud { WARNING } else { TEAL };
        track(ui, rect, share(self.heard()), fill, &response);
        let name = if self.muted { "Sound on" } else { "Mute" };
        let icon: Icon = if self.heard() == 0 {
            muted_icon
        } else {
            speaker_icon
        };
        if icon_button(ui, name, icon).clicked() {
            self.muted = !self.muted;
        }
    }
}

/// Starting can take seconds the first time, while Windows checks the files.
type Starting = mpsc::Receiver<Result<Player, String>>;

pub struct Playback {
    pub torrent: String,
    pub file: usize,
    size: u64,
    pub name: String,
    video: bool,
    starting: Option<Starting>,
    player: Option<Player>,
    _open: Option<stream::Open>,
    pub view: View,
    error: Option<String>,
    /// Where the slider goes until the player gets there.
    target: Option<(Duration, Instant)>,
    dragging: Option<Duration>,
    pub full_screen: bool,
    moved: f64,
    link: Option<Link>,
    target_format: Option<TextureFormat>,
    pub volume: Volume,
    /// Whether its torrent is paused.
    pub paused: bool,
    /// The user closed the window.
    pub closed: bool,
}

/// The window draws on its own, so Teal's window and the player share this.
pub type Shared = Arc<Mutex<Playback>>;

pub fn window_id() -> ViewportId {
    ViewportId::from_hash_of("player")
}

/// Keeps the window open. Call it each time Teal's own window is drawn.
pub fn window(ctx: &Context, playback: &Shared) {
    let title = format!("{} - Teal", playback.lock().unwrap().name);
    let builder = ViewportBuilder::default()
        .with_title(title)
        .with_icon(super::icon::data())
        .with_inner_size([1100.0, 710.0])
        .with_min_inner_size([620.0, 360.0]);
    let playback = playback.clone();
    ctx.show_viewport_deferred(window_id(), builder, move |ui, _| {
        playback.lock().unwrap().show(ui);
    });
}

impl Playback {
    pub fn new(
        t: &Torrent,
        file: usize,
        volume: Volume,
        link: Option<Link>,
        target_format: Option<TextureFormat>,
    ) -> Self {
        let row = &t.files[file];
        Self {
            torrent: t.id.clone(),
            file,
            size: row.len,
            name: row.path.rsplit('\\').next().unwrap_or_default().to_owned(),
            video: has_ending(&row.path, &VIDEO),
            starting: None,
            player: None,
            _open: None,
            view: View::default(),
            error: None,
            target: None,
            dragging: None,
            full_screen: false,
            moved: 0.0,
            link,
            target_format,
            volume,
            paused: false,
            closed: false,
        }
    }

    /// Ends the player. The window may still be drawn once more after this.
    pub fn stop(&mut self) {
        (self.player, self._open, self.starting) = (None, None, None);
        self.closed = true;
    }

    /// Starts the player, or starts it again at another place.
    pub fn start(&mut self, ctx: &Context, at: Duration) {
        let Some(link) = self.link.clone() else {
            return;
        };
        let ctx = ctx.clone();
        let wake = move || ctx.request_repaint_of(window_id());
        // The last one goes first, so only one ever reads.
        (self.player, self._open, self.starting) = (None, None, None);
        let picture = self.view.frame.take();
        self.view = View {
            frame: picture,
            position: at,
            length: self.view.length,
            ..Default::default()
        };
        (self.error, self.target) = (None, None);
        let (reader, open) = link.read(&self.torrent, self.file);
        let (size, volume) = (self.size, self.volume.heard());
        let (done, starting) = mpsc::channel();
        std::thread::spawn(move || {
            let source = Box::new(move |at, len| reader.read(at, len));
            let started = folder()
                .and_then(|f| Player::start(&f, size, at, volume, source, wake.clone()))
                .map_err(|e| format!("{e:#}"));
            // When nobody waits for it any more, it closes here.
            let _ = done.send(started);
            wake();
        });
        (self._open, self.starting) = (Some(open), Some(starting));
    }

    fn update(&mut self) {
        if let Some(Ok(started)) = self.starting.as_ref().map(|s| s.try_recv()) {
            self.starting = None;
            match started {
                Ok(player) => {
                    // It may have changed in the meantime.
                    player.send(Control::Volume(self.volume.heard()));
                    self.player = Some(player);
                }
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(player) = &self.player {
            let old = std::mem::replace(&mut self.view, player.view());
            // The last picture stays until there is a new one.
            if self.view.frame.is_none() {
                self.view.frame = old.frame;
            }
            if self.view.length.is_zero() {
                self.view.length = old.length;
            }
            if self.view.state == State::Opening {
                self.view.position = old.position;
            }
        }
        // VLC calls it the end when it finds nothing to play at all.
        if self.view.state == State::Ended
            && self.view.frame.is_none()
            && self.view.length.is_zero()
        {
            self.view.state = State::Unplayable;
        }
    }

    fn send(&self, control: Control) {
        if let Some(player) = &self.player {
            player.send(control);
        }
    }

    fn position(&self) -> Duration {
        self.dragging
            .or(self
                .target
                .filter(|(to, since)| {
                    since.elapsed() < Duration::from_millis(1500)
                        && self.view.position.abs_diff(*to) > Duration::from_secs(1)
                })
                .map(|(to, _)| to))
            .unwrap_or(self.view.position)
    }

    fn waits(&self, longer_than: u64) -> bool {
        self.view
            .waiting_since
            .is_some_and(|t| t.elapsed() > Duration::from_millis(longer_than))
    }

    /// Goes to another place. Returns it when the player has to start again for that:
    /// it is done, or stuck waiting for a part that is now no longer needed.
    fn go_to(&mut self, to: Duration) -> Option<Duration> {
        let to = to.min(self.view.length.saturating_sub(Duration::from_millis(500)));
        if self.starting.is_some() {
            return None;
        }
        if self.stopped() || self.waits(400) {
            return Some(to);
        }
        self.target = Some((to, Instant::now()));
        self.send(Control::Seek(to));
        None
    }

    fn stopped(&self) -> bool {
        self.error.is_some()
            || matches!(
                self.view.state,
                State::Ended | State::Unplayable | State::Crashed
            )
    }

    /// Returns where to start again, if the player is no longer running.
    fn play_or_pause(&mut self) -> Option<Duration> {
        match self.view.state {
            _ if self.error.is_some() => Some(self.view.position),
            State::Ended => Some(Duration::ZERO),
            State::Unplayable | State::Crashed => Some(self.view.position),
            state => {
                self.send(Control::Pause(state == State::Playing));
                None
            }
        }
    }

    fn message(&self) -> Option<(&str, bool)> {
        if let Some(e) = &self.error {
            return Some((e, false));
        }
        match self.view.state {
            State::Unplayable => Some(("Teal can't play this file.", false)),
            State::Crashed => Some((
                "The player stopped. The file may be damaged. Press Play to try again.",
                false,
            )),
            State::Ended => None,
            _ if self.waits(500) && self.paused => Some((
                "This part is not downloaded yet, and the torrent is paused.",
                true,
            )),
            _ if self.waits(500) => Some(("Downloading this part first…", false)),
            State::Opening => Some(("Opening…", false)),
            _ => None,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        if self.closed {
            return;
        }
        if ui.input(|i| i.viewport().close_requested()) {
            self.stop();
            // Teal drops the window the next time it draws. It may be hidden in the tray.
            ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
            ui.ctx().request_repaint_of(ViewportId::ROOT);
            return;
        }
        self.update();
        let mut restart = None;
        let ctx = ui.ctx().clone();
        let (now, moving) = ui.input(|i| (i.time, i.pointer.delta().length() > 0.5));
        if moving || self.dragging.is_some() {
            self.moved = now;
        }
        let before = self.volume.heard();

        let all = ui.max_rect();
        // An open list of tracks gets the keys and the mouse wheel first.
        let menu = Popup::is_any_open(&ctx);
        let keys = !menu;
        let playing = self.view.state == State::Playing;
        let bars = !self.full_screen || !playing || now - self.moved < REST || menu;
        let screen = if self.full_screen {
            all
        } else {
            all.with_max_y(all.bottom() - BOTTOM)
        };

        if keys {
            let pressed =
                |key: Key| ctx.input_mut(|i| i.count_and_consume_key(Modifiers::NONE, key) as i32);
            if pressed(Key::Space) > 0 {
                restart = self.play_or_pause();
            }
            let jump = pressed(Key::ArrowRight) - pressed(Key::ArrowLeft);
            if jump != 0 {
                let to = self.position().as_secs_f64() + jump as f64 * JUMP;
                restart = self.go_to(Duration::from_secs_f64(to.max(0.0)));
                self.moved = now;
            }
            let louder = pressed(Key::ArrowUp) - pressed(Key::ArrowDown);
            if louder != 0 {
                self.volume.step(louder);
            }
            if pressed(Key::M) > 0 {
                self.volume.muted = !self.volume.muted;
                self.volume.changed = Some(Instant::now());
            }
            if pressed(Key::F) > 0 {
                self.set_full_screen(ui, !self.full_screen);
            }
            if self.full_screen && pressed(Key::Escape) > 0 {
                self.set_full_screen(ui, false);
            }
        }

        // ---- The film ----

        let ground = if self.video { Color32::BLACK } else { GROUND };
        ui.painter().rect_filled(all, 0, ground);
        let film = ui.interact(screen, Id::unique("film"), Sense::click());
        film.widget_info(|| WidgetInfo::labeled(Role::Image, true, &self.name));
        match (&self.view.frame, self.target_format) {
            (Some(frame), Some(target)) => {
                let (w, h) = (screen.width(), screen.height());
                let size = if w / h > frame.aspect {
                    vec2(h * frame.aspect, h)
                } else {
                    vec2(w, w / frame.aspect)
                };
                let place = Rect::from_center_size(screen.center(), size);
                ui.painter().add(video::paint(place, frame.clone(), target));
            }
            _ if !self.video => note(ui.painter(), screen.center(), 44.0),
            _ => {}
        }
        if film.double_clicked() {
            self.set_full_screen(ui, !self.full_screen);
        }
        if keys && ui.rect_contains_pointer(all) {
            let turned: f32 = ui.input(|i| {
                i.events
                    .iter()
                    .map(|e| match e {
                        Event::MouseWheel { unit, delta, .. } => match unit {
                            MouseWheelUnit::Point => delta.y / 40.0,
                            MouseWheelUnit::Line => delta.y,
                            MouseWheelUnit::Page => delta.y * 4.0,
                        },
                        _ => 0.0,
                    })
                    .sum()
            });
            self.volume.rest += turned;
            let steps = self.volume.rest.trunc();
            if steps != 0.0 {
                self.volume.rest -= steps;
                self.volume.step(steps as i32);
            }
        }

        let mut resumed = false;
        if let Some((text, resume)) = self.message() {
            let width = (screen.width() - 80.0).clamp(100.0, 640.0);
            let font = FontId::proportional(15.0);
            let text = ui
                .painter()
                .layout(text.to_owned(), font, Color32::WHITE, width);
            let down = if self.video { 0.0 } else { 70.0 };
            let size = text.size() + vec2(28.0, 18.0);
            let place = Rect::from_center_size(screen.center() + vec2(0.0, down), size);
            ui.painter()
                .rect_filled(place, RADIUS, Color32::from_black_alpha(190));
            ui.painter()
                .galley(place.min + vec2(14.0, 9.0), text, Color32::WHITE);
            if resume {
                let place = Rect::from_center_size(
                    pos2(place.center().x, place.bottom() + 34.0),
                    vec2(180.0, BUTTON_HEIGHT),
                );
                ui.scope_builder(UiBuilder::new().max_rect(place), |ui| {
                    ui.vertical_centered(|ui| {
                        if secondary(ui, "Resume download", true).clicked() {
                            resumed = true;
                        }
                    });
                });
            }
        }
        if resumed && let Some(link) = &self.link {
            link.send(Command::Resume(self.torrent.clone()));
        }
        if self
            .volume
            .changed
            .is_some_and(|t| t.elapsed() < Duration::from_millis(1300))
        {
            let text = if self.volume.muted {
                "Muted".to_owned()
            } else {
                format!("Volume {}%", self.volume.percent)
            };
            let corner = pos2(all.right() - 20.0, all.top() + 16.0);
            bubble(ui.painter(), corner, &text);
        }

        // ---- The controls ----

        if bars {
            let bottom = all.with_min_y(all.bottom() - BOTTOM);
            let color = if self.full_screen {
                PANEL.gamma_multiply(0.94)
            } else {
                PANEL
            };
            ui.painter().rect_filled(bottom, 0, color);
            // Clicks beside a button don't reach the film.
            ui.interact(bottom, Id::unique("controls"), Sense::click());
            let (line, row) = bottom
                .shrink2(vec2(20.0, 8.0))
                .split_top_bottom_at_fraction(0.32);
            if let Some(to) = self.time_line(ui, line) {
                restart = self.go_to(to);
            }
            if let Some(at) = self.controls(ui, row) {
                restart = Some(at);
            }
        } else {
            ctx.set_cursor_icon(eframe::egui::CursorIcon::None);
        }

        if self.volume.heard() != before {
            self.send(Control::Volume(self.volume.heard()));
        }
        if let Some(at) = restart {
            self.start(&ctx, at);
        }
        // For the hiding controls, the volume text and the waiting message.
        ctx.request_repaint_after(Duration::from_millis(200));
    }

    fn set_full_screen(&mut self, ui: &Ui, on: bool) {
        self.full_screen = on;
        self.moved = ui.input(|i| i.time);
        ui.ctx().send_viewport_cmd(ViewportCommand::Fullscreen(on));
    }

    /// Returns the place that was chosen.
    fn time_line(&mut self, ui: &mut Ui, rect: Rect) -> Option<Duration> {
        let length = self.view.length;
        let sense = if length.is_zero() {
            Sense::hover()
        } else {
            Sense::click_and_drag()
        };
        let response = ui.interact(rect, Id::unique("time line"), sense);
        let at = |p: Pos2| length.mul_f32(((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0));
        let pointer = response.interact_pointer_pos().map(at);
        let mut chosen = None;
        if response.is_pointer_button_down_on() || response.dragged_by(PointerButton::Primary) {
            self.dragging = pointer.or(self.dragging);
        } else if let Some(to) = self.dragging.take() {
            chosen = Some(to);
            self.target = Some((to, Instant::now()));
        }
        let share = if length.is_zero() {
            0.0
        } else {
            (self.position().as_secs_f32() / length.as_secs_f32()).clamp(0.0, 1.0)
        };
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::Slider, true, "Position");
            info.value = Some(self.position().as_secs_f64());
            info
        });
        track(ui, rect, share, TEAL, &response);
        if let Some(p) = response.hover_pos().filter(|_| !length.is_zero()) {
            let text = clock(at(p));
            let half = 24.0;
            let x = p.x.clamp(rect.left() + half, rect.right() - half);
            let place = Rect::from_center_size(pos2(x, rect.top() - 18.0), vec2(half * 2.4, 24.0));
            ui.painter().rect_filled(place, 6, RAISED);
            ui.painter().text(
                place.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(13.0),
                TEXT,
            );
        }
        chosen
    }

    fn controls(&mut self, ui: &mut Ui, row: Rect) -> Option<Duration> {
        let mut restart = None;
        cell_ui(ui, row, |ui| {
            let playing = self.view.state == State::Playing;
            let (name, icon): (_, Icon) = if playing {
                ("Pause", pause_icon)
            } else {
                ("Play", play_icon)
            };
            if icon_button(ui, name, icon).clicked() {
                restart = self.play_or_pause();
            }
            ui.add_space(8.0);
            let length = match self.view.length {
                Duration::ZERO => String::new(),
                l => format!(" / {}", clock(l)),
            };
            ui.label(format!("{}{length}", clock(self.position())));
            ui.with_layout(
                eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                |ui| {
                    let name = if self.full_screen {
                        "Leave full screen"
                    } else {
                        "Full screen"
                    };
                    if icon_button(ui, name, full_screen_icon).clicked() {
                        self.set_full_screen(ui, !self.full_screen);
                    }
                    ui.add_space(4.0);
                    self.volume.show(ui);
                    if let Some(id) = tracks(ui, "Sound", &self.view.sounds, self.view.sound) {
                        self.send(Control::Sound(id));
                    }
                    let v = &self.view;
                    if let Some(id) = tracks(ui, "Subtitles", &v.subtitles, v.subtitle) {
                        self.send(Control::Subtitle(id));
                    }
                },
            );
        });
        restart
    }
}

/// VLC's files sit in their own folder next to Teal.
fn folder() -> anyhow::Result<PathBuf> {
    let program = std::env::current_exe()?;
    Ok(program.with_file_name("player"))
}

/// A button with the list of tracks. Returns the one that was chosen.
fn tracks(ui: &mut Ui, title: &str, list: &[Track], now: i32) -> Option<i32> {
    let count = list.iter().filter(|t| t.id >= 0).count();
    // One sound track leaves nothing to choose. One subtitle can be turned off.
    if count < if title == "Sound" { 2 } else { 1 } {
        return None;
    }
    let mut chosen = None;
    ui.menu_button(title, |ui| {
        ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for track in list {
                let name = if track.id < 0 {
                    "Off".to_owned()
                } else {
                    safety::clean(&track.name)
                };
                if ui.selectable_label(track.id == now, name).clicked() {
                    chosen = Some(track.id);
                    ui.close();
                }
            }
        });
    });
    chosen
}

// ---- Drawing ----

type Icon = fn(&Painter, Pos2, Color32);

fn icon_button(ui: &mut Ui, name: &str, icon: Icon) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(40.0, 36.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    if response.hovered() {
        ui.painter().rect_filled(rect, RADIUS, TRACK);
    }
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect, RADIUS, Stroke::new(1.5, TEAL), StrokeKind::Inside);
    }
    icon(ui.painter(), rect.center(), TEXT);
    response.on_hover_text(name)
}

fn play_icon(p: &Painter, c: Pos2, color: Color32) {
    let points = vec![
        c + vec2(-6.0, -9.0),
        c + vec2(9.0, 0.0),
        c + vec2(-6.0, 9.0),
    ];
    p.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

fn pause_icon(p: &Painter, c: Pos2, color: Color32) {
    for x in [-5.0, 5.0] {
        p.rect_filled(
            Rect::from_center_size(c + vec2(x, 0.0), vec2(5.0, 17.0)),
            1,
            color,
        );
    }
}

fn full_screen_icon(p: &Painter, c: Pos2, color: Color32) {
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let corner = c + vec2(x * 8.0, y * 7.0);
        let line = vec![
            corner - vec2(x * 5.0, 0.0),
            corner,
            corner - vec2(0.0, y * 5.0),
        ];
        p.add(Shape::line(line, Stroke::new(2.0, color)));
    }
}

fn cone(p: &Painter, c: Pos2, color: Color32) {
    p.rect_filled(
        Rect::from_center_size(c + vec2(-7.5, 0.0), vec2(5.0, 7.0)),
        1,
        color,
    );
    let points = vec![
        c + vec2(-6.0, -3.5),
        c + vec2(0.0, -8.5),
        c + vec2(0.0, 8.5),
        c + vec2(-6.0, 3.5),
    ];
    p.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

fn speaker_icon(p: &Painter, c: Pos2, color: Color32) {
    cone(p, c, color);
    for radius in [5.0, 9.5] {
        let arc = (-4..=4).map(|i| {
            let angle = i as f32 * 0.21;
            c + vec2(1.0 + radius * angle.cos(), radius * angle.sin())
        });
        p.add(Shape::line(arc.collect(), Stroke::new(2.0, color)));
    }
}

fn muted_icon(p: &Painter, c: Pos2, color: Color32) {
    cone(p, c, color);
    for y in [-1.0, 1.0] {
        p.line_segment(
            [c + vec2(4.0, -3.5 * y), c + vec2(11.0, 3.5 * y)],
            Stroke::new(2.0, color),
        );
    }
}

/// A note, shown for music.
fn note(p: &Painter, c: Pos2, size: f32) {
    let stroke = Stroke::new(size * 0.09, TEAL);
    let (left, right) = (
        c + vec2(-size * 0.4, size * 0.4),
        c + vec2(size * 0.4, size * 0.2),
    );
    let up = vec2(size * 0.18, -size * 0.95);
    p.circle_filled(left, size * 0.2, TEAL);
    p.circle_filled(right, size * 0.2, TEAL);
    let line = vec![
        left + vec2(size * 0.18, 0.0),
        left + up,
        right + up,
        right + vec2(size * 0.18, 0.0),
    ];
    p.add(Shape::line(line, stroke));
}

/// A slider's line and knob.
fn track(ui: &Ui, rect: Rect, share: f32, color: Color32, response: &Response) {
    let line = Rect::from_center_size(rect.center(), vec2(rect.width(), 5.0));
    let x = rect.left() + rect.width() * share;
    ui.painter().rect_filled(line, 3, TRACK);
    ui.painter().rect_filled(line.with_max_x(x), 3, color);
    let active = response.hovered() || response.is_pointer_button_down_on();
    ui.painter().circle_filled(
        pos2(x, line.center().y),
        if active { 8.0 } else { 6.0 },
        color,
    );
}

fn bubble(p: &Painter, corner: Pos2, text: &str) {
    let galley = p.layout_no_wrap(text.to_owned(), semibold(18.0), Color32::WHITE);
    let size = galley.size() + vec2(28.0, 16.0);
    let rect = Rect::from_min_size(corner - vec2(size.x, 0.0), size);
    p.rect_filled(rect, RADIUS, Color32::from_black_alpha(190));
    p.galley(rect.min + vec2(14.0, 8.0), galley, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::FileRow;

    fn torrent(files: &[(&str, u64, bool)]) -> Torrent {
        let row = |(path, len, wanted): &(&str, u64, bool)| FileRow {
            path: (*path).into(),
            len: *len,
            wanted: *wanted,
            priority: Default::default(),
            padding: false,
        };
        Torrent {
            id: String::new(),
            name: String::new(),
            status: Status::Downloading,
            error: None,
            size: 0,
            have: 0,
            down: 0,
            up: 0,
            uploaded: 0,
            peers: 0,
            seeders: 0,
            private: false,
            folder: PathBuf::new(),
            later: None,
            own_folder: None,
            temp_choice: Default::default(),
            priority: Default::default(),
            settled: false,
            moving: None,
            files: std::sync::Arc::new(files.iter().map(row).collect()),
            file_have: Vec::new(),
            history: Default::default(),
            ratio_rule: Default::default(),
            ratio_limit: None,
            found: 0,
            connecting: 0,
            trackers: Vec::new(),
        }
    }

    #[test]
    fn picks_what_to_play() {
        let film = [
            ("Extras\\Trailer.mp4", 40, true),
            ("Song.mp3", 900, true),
            ("The film.MKV", 700, true),
            ("film.mkv.exe", 800, true),
        ];
        assert_eq!(main_file(&torrent(&film)), Some(2));
        let series = [
            ("S01E02.mkv", 420, true),
            ("s01e01.mkv", 400, true),
            ("S01E03.mkv", 500, true),
            ("Sample.avi", 9, true),
        ];
        assert_eq!(main_file(&torrent(&series)), Some(1));
        // Skipped files are never played, because that would download them.
        let skipped = [("film.mkv", 700, false), ("01.flac", 30, true)];
        assert_eq!(main_file(&torrent(&skipped)), Some(1));
        assert_eq!(main_file(&torrent(&[("notes.txt", 5, true)])), None);
        let mut checking = torrent(&film);
        checking.status = Status::Checking;
        assert_eq!(main_file(&checking), None);
    }

    #[test]
    fn volume_stays_between_0_and_200() {
        let mut volume = Volume::default();
        volume.step(1);
        assert_eq!(volume.heard(), 105);
        volume.step(100);
        assert_eq!(volume.heard(), 200);
        volume.muted = true;
        assert_eq!(volume.heard(), 0);
        volume.step(-1);
        assert_eq!(volume.heard(), 195);
        volume.step(-100);
        assert_eq!(volume.heard(), 0);
    }

    #[test]
    fn shows_times() {
        let shown = [5, 754, 5348].map(|s| clock(Duration::from_secs(s)));
        assert_eq!(shown, ["0:05", "12:34", "1:29:08"]);
    }
}
