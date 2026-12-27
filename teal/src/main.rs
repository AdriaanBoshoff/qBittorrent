#![forbid(unsafe_code)]
// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Result, anyhow};
use eframe::egui;
use teal::{
    autostart::HIDDEN,
    blocks::Blocks,
    engine::Engine,
    firewall, settings,
    ui::{App, icon, theme, tray::Tray, window},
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
    window::report_crashes("Teal", data.join("crash.log"));
    let argument = std::env::args().nth(1).unwrap_or_default();
    let hidden = argument == HIDDEN;
    let argument = if hidden || argument.is_empty() {
        String::new()
    } else {
        full_path(argument)
    };
    let Some(_lock) = settings::lock(&data)? else {
        if hidden {
            return Ok(());
        }
        return settings::send_request(&data, &argument);
    };
    let file = data.join("settings.json");
    let mut settings = settings::load_settings(&file)?;
    // Older versions used the list where it was. Now Teal keeps its own copy.
    if let Some(list) = &settings.blocklist
        && list.is_file()
        && Blocks::open(&data).import(list).is_ok()
    {
        settings.blocklist = None;
        settings::save(&file, &settings)?;
    }
    let _ = settings::take_request(&file);
    settings::take_quit(&file);

    let drawing = window::Drawing::choose(Some(data.join("drawing")));
    let mut viewport = egui::ViewportBuilder::default();
    if hidden {
        // The window library always shows the first picture. Nobody sees it there.
        viewport = viewport
            .with_position([-32_000.0, -32_000.0])
            .with_active(false);
    }
    let options = drawing.options(
        viewport
            .with_title("Teal")
            .with_icon(icon::data())
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0]),
    );
    eframe::run_native(
        "Teal",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let engine = Engine::start(data, settings.clone(), move || ctx.request_repaint())?;
            let mut app = App::new(Some(engine), file, settings);
            app.drawing = Some(drawing);
            // Without a tray icon, closing the window simply quits.
            app.tray = Tray::new(&cc.egui_ctx).ok();
            if hidden && app.tray.is_some() {
                app.start_hidden();
            } else if hidden {
                app.show_window(&cc.egui_ctx);
            }
            if !argument.is_empty() {
                app.open(&argument);
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow!("The window could not open: {e}"))
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() == Some(firewall::ALLOW) {
        let done = firewall::allow(&arguments.next().unwrap_or_default());
        std::process::exit(done.is_err().into());
    }
    window::check_graphics_if_asked();
    if let Err(e) = run() {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Teal")
            .set_description(format!("{e:#}"))
            .show();
        std::process::exit(1);
    }
}
