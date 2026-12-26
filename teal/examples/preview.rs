//! Saves a picture of every screen, filled with sample torrents. It uses no network.
//! Run with: cargo run --example preview -- <folder>

use eframe::egui::{self, ViewportCommand};
use std::{path::PathBuf, sync::Arc};
use teal::{
    engine::{FileRow, Health, Snapshot, Status, Torrent},
    safety::{Review, ReviewFile, risk},
    settings::Settings,
    ui::{
        App, Dialog,
        add::{AddDialog, Draft},
        theme,
    },
};

fn torrent(
    name: &str,
    gb: f64,
    have: f64,
    status: Status,
    down: f64,
    up: f64,
    ratio: f64,
) -> Torrent {
    let size = (gb * 1e9) as u64;
    let history = (0..300)
        .map(|i| {
            let x = i as f64;
            (down
                * 1e6
                * (0.35 + x / 460.0 + 0.09 * (x / 9.0).sin() + 0.05 * (x / 3.7).cos()).min(1.0))
                as u64
        })
        .collect();
    let file = |path: &str, share: f64, wanted| FileRow {
        path: path.into(),
        len: (size as f64 * share) as u64,
        wanted,
    };
    let files = vec![
        file(name, 0.97, true),
        file("Extras\\SHA256SUMS", 0.0, true),
        file("Extras\\setup.exe", 0.03, false),
    ];
    Torrent {
        id: name.into(),
        name: name.into(),
        status,
        error: None,
        size,
        have: (size as f64 * have) as u64,
        down: (down * 1e6) as u64,
        up: (up * 1e6) as u64,
        uploaded: (size as f64 * ratio) as u64,
        peers: 48,
        private: false,
        folder: PathBuf::from("C:\\Users\\me\\Downloads\\Torrents"),
        file_have: files.iter().map(|f| (f.len as f64 * have) as u64).collect(),
        files: Arc::new(files),
        history,
    }
}

fn sample() -> Snapshot {
    use Status::*;
    Snapshot {
        health: Health::Running,
        torrents: vec![
            torrent(
                "ubuntu-26.04-desktop-amd64.iso",
                6.2,
                0.64,
                Downloading,
                18.4,
                1.2,
                0.08,
            ),
            torrent("Sintel (2010) 4K", 5.1, 0.31, Downloading, 6.7, 0.4, 0.02),
            torrent(
                "debian-13.2.0-amd64-DVD-1.iso",
                3.9,
                1.0,
                Seeding,
                0.0,
                2.1,
                1.84,
            ),
            torrent(
                "archlinux-2026.12.01-x86_64.iso",
                1.4,
                1.0,
                Seeding,
                0.0,
                0.6,
                3.2,
            ),
            torrent(
                "Tears of Steel (2012) 4K, director's cut with every bonus feature",
                6.7,
                0.48,
                Paused,
                0.0,
                0.0,
                0.1,
            ),
            torrent(
                "コスモス・ランドロマット (2015) 2K",
                1.1,
                1.0,
                Finished,
                0.0,
                0.0,
                1.02,
            ),
        ],
    }
}

fn draft() -> Draft {
    let files = [
        ("Sintel.2010.4K.mkv", 4_900_000_000u64),
        ("Subtitles\\English.srt", 84_000),
        ("Subtitles\\Nederlands.srt", 86_000),
        ("Extras\\Making of.mp4", 210_000_000),
        ("Extras\\Poster.jpg.exe", 1_900_000),
    ]
    .map(|(path, len)| ReviewFile {
        path: path.into(),
        len,
        padding: false,
        risk: risk(path),
    });
    let review = Review {
        info_hash: "0".repeat(40),
        name: "Sintel.2010.4K.UHD".into(),
        folder: Some("Sintel.2010.4K.UHD".into()),
        total: files.iter().map(|f| f.len).sum(),
        files: files.into(),
        private: false,
        dropped_trackers: 1,
        bytes: Vec::new(),
    };
    Draft::new(
        review,
        std::path::Path::new("C:\\Users\\me\\Downloads\\Torrents"),
    )
}

struct Preview {
    app: App,
    out: PathBuf,
    scene: usize,
    frame: u32,
}

const SCENES: [&str; 8] = [
    "main", "files", "add", "choose", "rename", "settings", "remove", "empty",
];

impl Preview {
    fn set_scene(&mut self) {
        let app = &mut self.app;
        app.snapshot = sample();
        app.selected = Some(app.snapshot.torrents[0].id.clone());
        app.show_files = SCENES[self.scene] == "files";
        app.dialog = None;
        match SCENES[self.scene] {
            "add" => app.dialog = Some(Dialog::Add(AddDialog::ask())),
            "choose" => app.dialog = Some(Dialog::Add(AddDialog::Choose(Box::new(draft())))),
            "rename" => {
                let mut d = draft();
                d.start_rename(0);
                app.dialog = Some(Dialog::Add(AddDialog::Choose(Box::new(d))));
            }
            "settings" => app.open_settings(),
            "remove" => {
                let t = &app.snapshot.torrents[0];
                app.dialog = Some(Dialog::Remove {
                    id: t.id.clone(),
                    name: t.name.clone(),
                    delete_files: true,
                });
            }
            "empty" => (app.snapshot.torrents, app.selected) = (Vec::new(), None),
            _ => {}
        }
    }
}

impl eframe::App for Preview {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.frame == 0 {
            self.set_scene();
        }
        self.app.ui(ui, frame);
        self.frame += 1;
        let ctx = ui.ctx();
        if self.frame == 20 {
            let file = self.out.join(format!("{}.png", SCENES[self.scene]));
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::ScreenshotCallback::new(
                move |image| {
                    let bytes: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
                    let (w, h) = (image.resolution()[0] as u32, image.resolution()[1] as u32);
                    image::save_buffer(file, &bytes, w, h, image::ColorType::Rgba8).unwrap();
                },
            )));
        }
        if self.frame == 30 {
            (self.scene, self.frame) = (self.scene + 1, 0);
            if self.scene == SCENES.len() {
                self.scene = 0;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        ctx.request_repaint();
    }
}

fn main() -> eframe::Result {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("give a folder for the pictures"),
    );
    std::fs::create_dir_all(&out).unwrap();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Teal preview")
            .with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Teal preview",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let settings = Settings {
                download_dir: "C:\\Users\\me\\Downloads\\Torrents".into(),
                ..Default::default()
            };
            Ok(Box::new(Preview {
                app: App::new(None, PathBuf::new(), settings),
                out,
                scene: 0,
                frame: 0,
            }))
        }),
    )
}
