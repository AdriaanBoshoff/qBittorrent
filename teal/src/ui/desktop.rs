//! What only the window on this computer has: the tray icon, the player and folders.

use super::{
    App,
    parts::*,
    player::{self, Playback},
    tray::TrayAction,
};
use crate::{
    model::{Status, Torrent},
    settings::{take_quit, take_requests},
};
use eframe::egui::{Context, ViewportCommand, pos2};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

impl App {
    /// Teal starts in the tray, together with Windows.
    pub fn start_hidden(&mut self) {
        self.hidden = true;
        self.outside = true;
        if let Some(mut drawing) = self.drawing.take() {
            drawing.works();
        }
    }

    pub(super) fn choose_file(&mut self) {
        if let Some(file) = rfd::FileDialog::new()
            .add_filter("Torrent files", &["torrent"])
            .pick_file()
        {
            self.open(&file.to_string_lossy());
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
    pub(super) fn close_player(&mut self) -> bool {
        let Some(playback) = self.playback.take() else {
            return false;
        };
        let mut playback = playback.lock().unwrap();
        self.volume = playback.volume.clone();
        playback.stop();
        playback.full_screen
    }

    /// Keeps the player up to date with its torrent.
    pub(super) fn check_player(&mut self, ctx: &Context) {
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

    pub fn show_window(&mut self, ctx: &Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        if std::mem::take(&mut self.outside) {
            ctx.send_viewport_cmd(
                ViewportCommand::center_on_screen(ctx)
                    .unwrap_or(ViewportCommand::OuterPosition(pos2(80.0, 60.0))),
            );
        }
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn quit(&mut self, ctx: &Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// Closing, the tray icon, and requests from a second start of Teal.
    pub(super) fn window_events(&mut self, ctx: &Context) {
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
        if take_quit(&self.settings_file) {
            self.quit(ctx);
        }
        let requests = take_requests(&self.settings_file);
        if !requests.is_empty() {
            self.show_window(ctx);
        }
        for what in requests {
            if !what.is_empty() && !self.waiting.contains(&what) {
                self.waiting.push_back(what);
            }
        }
        // One at a time. An open dialog is never lost.
        if self.dialog.is_none()
            && self.adding.is_none()
            && let Some(what) = self.waiting.pop_front()
        {
            self.open(&what);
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
    }

    /// Opens only the folder, never a downloaded file.
    pub(super) fn open_folder(&mut self, folder: &Path) {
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
    }

    /// What the window needs before each picture.
    pub(super) fn draw_window(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        // The first pictures are on the screen by now.
        self.drawn = self.drawn.saturating_add(1);
        if self.drawn == 2 && self.hidden {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        if self.drawn == 5
            && let Some(mut drawing) = self.drawing.take()
        {
            drawing.works();
        }
        self.target_format = frame.wgpu_render_state().map(|s| s.target_format);
        if let Some(playback) = &self.playback {
            player::window(ctx, playback);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Settings, send_request};

    #[test]
    fn opens_one_request_after_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(None, dir.path().join("settings.json"), Settings::default());
        let ctx = Context::default();
        for what in ["magnet:?a", "C:\\b.torrent", "magnet:?a", ""] {
            send_request(dir.path(), what).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        app.window_events(&ctx);
        assert!(app.dialog.is_some());
        assert_eq!(app.waiting, ["C:\\b.torrent"]);
        // Nothing happens while the first one is open.
        app.window_events(&ctx);
        assert_eq!(app.waiting.len(), 1);
        app.dialog = None;
        app.window_events(&ctx);
        assert!(app.dialog.is_some() && app.waiting.is_empty());
    }
}
