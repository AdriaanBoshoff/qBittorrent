//! Saves a picture of every page: cargo run -p teal-setup --example preview -- <folder>

use eframe::egui::{self, ViewportCommand};
use std::path::PathBuf;
use teal_setup::{
    install::Places,
    ui::{Page, SIZE, Setup, Task},
};

const PAGES: [&str; 9] = [
    "install", "running", "error", "working", "ready", "update", "remove", "removing", "removed",
];

struct Preview {
    setup: Setup,
    out: PathBuf,
    page: usize,
    frame: u32,
}

fn set(setup: &mut Setup, name: &str) {
    let removing = name.starts_with("remov");
    setup.task = if removing {
        Task::Remove {
            folder: r"C:\Users\Sam\AppData\Local\Programs\Teal".into(),
            with_settings: false,
        }
    } else {
        Task::Install {
            version: env!("CARGO_PKG_VERSION").into(),
            size: 71_300_000,
        }
    };
    setup.folder = r"C:\Users\Sam\AppData\Local\Programs\Teal".into();
    setup.before = (removing || name == "update").then(|| "0.2.0".into());
    setup.running = matches!(name, "running" | "update" | "remove");
    setup.error = (name == "error").then(|| {
        "Teal is still running. Right-click its icon next to the clock, choose Quit Teal, and \
         try again."
            .into()
    });
    setup.page = match name {
        "working" | "removing" => Page::Working(0.63),
        "ready" | "removed" => Page::Done,
        _ => Page::Start,
    };
}

impl eframe::App for Preview {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let Some(name) = PAGES.get(self.page) else {
            // The last picture is still being written.
            std::thread::sleep(std::time::Duration::from_secs(1));
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            return;
        };
        set(&mut self.setup, name);
        self.setup.ui(ui, frame);
        self.frame += 1;
        if self.frame == 10 {
            let file = self.out.join(format!("{name}.png"));
            let save = egui::ScreenshotCallback::new(move |image| {
                let bytes: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
                let [w, h] = image.resolution().map(|n| n as u32);
                image::save_buffer(file, &bytes, w, h, image::ColorType::Rgba8).unwrap();
            });
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::Screenshot(save));
        }
        if self.frame == 16 {
            (self.page, self.frame) = (self.page + 1, 0);
        }
        ui.ctx().request_repaint();
    }
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("give a folder"));
    std::fs::create_dir_all(&out).unwrap();
    let places = Places::inside(&out, out.join("data"));
    let task = Task::Install {
        version: String::new(),
        size: 0,
    };
    let setup = Setup::new(places, task);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(SIZE),
        ..Default::default()
    };
    eframe::run_native(
        "Teal setup preview",
        options,
        Box::new(|cc| {
            teal::ui::theme::apply(&cc.egui_ctx);
            Ok(Box::new(Preview {
                setup,
                out,
                page: 0,
                frame: 0,
            }))
        }),
    )
    .unwrap();
}
