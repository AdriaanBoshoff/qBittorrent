#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result, anyhow, bail};
use eframe::egui::ViewportBuilder;
use teal::ui::{icon, theme, window};
use teal_setup::{
    install::{Places, is_teal},
    payload::Payload,
    ui::{INCOMPLETE, SIZE, Setup, Task},
};

fn run() -> Result<()> {
    window::report_crashes(
        "Teal setup",
        std::env::temp_dir().join("teal-setup-crash.log"),
    );
    let program = std::env::current_exe()?;
    let own = program.parent().context("no folder")?.to_owned();
    let (title, task) = match Payload::open(&program)? {
        Some(p) => (
            "Teal setup",
            Task::Install {
                version: p.version,
                size: p.size,
            },
        ),
        None if is_teal(&own) => (
            "Remove Teal",
            Task::Remove {
                folder: own.clone(),
                with_settings: false,
            },
        ),
        None => bail!(INCOMPLETE),
    };
    let removing = matches!(task, Task::Remove { .. });
    // Windows can't delete a folder that a program works in.
    let _ = std::env::set_current_dir(std::env::temp_dir());
    let mut options = window::Drawing::choose(None).options(
        ViewportBuilder::default()
            .with_title(title)
            .with_icon(icon::data())
            .with_inner_size(SIZE)
            .with_resizable(false)
            .with_maximize_button(false),
    );
    options.centered = true;
    let setup = Setup::new(Places::find()?, task);
    eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(setup))
        }),
    )
    .map_err(|e| anyhow!("The window could not open: {e}"))?;
    if removing && !is_teal(&own) {
        // This program is the last file.
        self_replace::self_delete_outside_path(&own)?;
        let _ = std::fs::remove_dir(&own);
    }
    Ok(())
}

fn main() {
    window::check_graphics_if_asked();
    if let Err(e) = run() {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Teal setup")
            .set_description(format!("{e:#}"))
            .show();
        std::process::exit(1);
    }
}
