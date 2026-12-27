//! How the windows of Teal and its installer are drawn, and what happens when that fails.

use eframe::{
    NativeOptions,
    egui::ViewportBuilder,
    egui_wgpu::{WgpuSetup, WgpuSetupCreateNew},
    wgpu::{Adapter, Backends, DeviceType, Instance, RequestAdapterOptions},
};
use std::{
    io::Write,
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

const CHECK: &str = "TEAL_GRAPHICS_CHECK";

/// Only DirectX 12. Loading Vulkan is enough to crash the program with some old graphics
/// drivers, and no error handling can catch that. WGPU_BACKEND overrides it.
fn setup(software: bool) -> WgpuSetupCreateNew {
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = Backends::from_env().unwrap_or(Backends::DX12);
    if software {
        // Windows can draw without a graphics card.
        setup.native_adapter_selector = Some(Arc::new(|adapters: &[Adapter], _| {
            adapters
                .iter()
                .find(|a| a.get_info().device_type == DeviceType::Cpu)
                .cloned()
                .ok_or_else(|| "Windows offers no software drawing.".into())
        }));
    }
    setup
}

/// Must be the first thing in `main`. A graphics driver can take the whole program down, so
/// a second copy of the program tries it first. That copy ends here.
pub fn check_graphics_if_asked() {
    if std::env::var_os(CHECK).is_none() {
        return;
    }
    let works = tokio::runtime::Builder::new_current_thread()
        .build()
        .is_ok_and(|runtime| {
            runtime.block_on(async {
                let setup = setup(false);
                let instance = Instance::new(setup.instance_descriptor);
                let options = RequestAdapterOptions::default();
                let Ok(adapter) = instance.request_adapter(&options).await else {
                    return false;
                };
                let wanted = (setup.device_descriptor)(&adapter);
                adapter.request_device(&wanted).await.is_ok()
            })
        });
    std::process::exit(if works { 0 } else { 1 });
}

fn graphics_work() -> bool {
    let start = || -> std::io::Result<bool> {
        let mut child = Command::new(std::env::current_exe()?)
            .env(CHECK, "1")
            .spawn()?;
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_secs(15) {
            if let Some(status) = child.try_wait()? {
                return Ok(status.success());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill()?;
        Ok(false)
    };
    // If the check itself can't start, that says nothing about the graphics card.
    start().unwrap_or(true)
}

/// Remembers in a file how this PC can draw, so that the check runs once for each version.
/// While the window opens, the file says "trying". Finding that at the next start means the
/// driver failed at a point the check did not reach.
pub struct Drawing {
    memory: Option<PathBuf>,
    software: bool,
}

impl Drawing {
    pub fn choose(memory: Option<PathBuf>) -> Self {
        let version = env!("CARGO_PKG_VERSION");
        let before = memory
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .unwrap_or_default();
        if std::env::var_os("TEAL_SOFTWARE_DRAWING").is_some() {
            return Self {
                memory: None,
                software: true,
            };
        }
        let software = {
            match before.strip_prefix(version).map(str::trim) {
                Some("card") => false,
                Some("trying" | "software") => true,
                _ => !graphics_work(),
            }
        };
        let drawing = Self { memory, software };
        drawing.remember(if software { "software" } else { "trying" });
        drawing
    }

    fn remember(&self, what: &str) {
        if let Some(file) = &self.memory {
            let _ = std::fs::write(file, format!("{} {what}", env!("CARGO_PKG_VERSION")));
        }
    }

    /// The window has been drawn, so the choice was right.
    pub fn works(&mut self) {
        if !self.software {
            self.remember("card");
        }
        self.memory = None;
    }

    pub fn options(&self, viewport: ViewportBuilder) -> NativeOptions {
        let mut options = NativeOptions {
            viewport,
            ..Default::default()
        };
        options.wgpu_options.wgpu_setup = WgpuSetup::CreateNew(setup(self.software));
        options
    }
}

/// Without this, a crash closes the program without a word, because it has no console.
pub fn report_crashes(title: &'static str, log: PathBuf) {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        let text = format!("{title} {}: {info}\n", env!("CARGO_PKG_VERSION"));
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .and_then(|mut f| f.write_all(text.as_bytes()));
        // Teal goes on when a task in the background fails.
        if std::thread::current().name() == Some("main") {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title(title)
                .set_description(format!(
                    "{title} has to close because of a mistake in the program.\n\n{info}\n\n\
                     This is also saved in {}",
                    log.display()
                ))
                .show();
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_while_opening_switches_to_software() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("drawing");
        let version = env!("CARGO_PKG_VERSION");
        let choose = |before: &str| {
            std::fs::write(&file, format!("{version} {before}")).unwrap();
            Drawing::choose(Some(file.clone()))
        };
        let mut card = choose("card");
        assert!(!card.software);
        // Ended before the window was drawn.
        assert!(Drawing::choose(Some(file.clone())).software);
        assert!(Drawing::choose(Some(file.clone())).software);
        card.works();
        assert!(!Drawing::choose(Some(file.clone())).software);
    }
}
