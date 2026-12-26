#![forbid(unsafe_code)]
// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result, anyhow};
use eframe::egui;
use teal::{
    engine::Engine,
    settings,
    ui::{App, icon, theme, tray::Tray},
};

/// Another copy of Teal may run in a different folder, so file names are made complete.
fn full_path(argument: String) -> String {
    if argument
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
    {
        return argument;
    }
    std::path::absolute(&argument).map_or(argument, |p| p.display().to_string())
}

fn run() -> Result<()> {
    let data = settings::data_dir()?;
    let argument = std::env::args().nth(1).map(full_path).unwrap_or_default();
    // Two copies using the same torrent list would damage it.
    let lock =
        std::fs::File::create(data.join("lock")).context("Could not open the app data folder")?;
    if lock.try_lock().is_err() {
        return settings::send_request(&data, &argument);
    }
    let file = data.join("settings.json");
    let settings = settings::load_settings(&file)?;
    let _ = settings::take_request(&file);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Teal")
            .with_icon(egui::IconData {
                rgba: icon::rgba(64),
                width: 64,
                height: 64,
            })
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
            // Without a tray icon, closing the window simply quits.
            app.tray = Tray::new(&cc.egui_ctx).ok();
            if !argument.is_empty() {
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
