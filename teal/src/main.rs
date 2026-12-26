#![forbid(unsafe_code)]
// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result, anyhow, bail};
use eframe::egui;
use teal::{
    engine::Engine,
    settings::{self, Settings},
    ui::{App, theme},
};

fn run() -> Result<()> {
    let data = settings::data_dir()?;
    // Two copies using the same torrent list would damage it.
    let lock =
        std::fs::File::create(data.join("lock")).context("Could not open the app data folder")?;
    if lock.try_lock().is_err() {
        bail!("Teal is already running.");
    }
    let file = data.join("settings.json");
    let settings: Settings = settings::load(&file)?;
    let argument = std::env::args().nth(1);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Teal")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Teal",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let engine = Engine::start(data, settings.clone(), move || ctx.request_repaint())?;
            let mut app = App::new(Some(engine), file, settings);
            if let Some(argument) = argument {
                app.open(&argument);
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow!("The window could not open: {e}"))
}

fn main() {
    if let Err(e) = run() {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Teal")
            .set_description(format!("{e:#}"))
            .show();
        std::process::exit(1);
    }
}
