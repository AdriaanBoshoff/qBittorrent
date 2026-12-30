//! Shortcuts and the list of installed apps in Windows.
#![allow(unsafe_code)]

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Security::Isolation::DeleteAppContainerProfile,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            IPersistFile,
        },
        UI::Shell::{IShellLinkW, SHCNE_ASSOCCHANGED, SHCNF_FLUSH, SHChangeNotify, ShellLink},
    },
    core::{HSTRING, Interface, w},
};
use windows_registry::CURRENT_USER;

pub fn shortcut(link: &Path, program: &Path) -> Result<()> {
    let make = || -> windows::core::Result<()> {
        // SAFETY: plain COM calls with strings that live until the calls return.
        unsafe {
            // Fails when this thread already uses COM in another way, which is also fine.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.SetPath(&HSTRING::from(program))?;
            if let Some(folder) = program.parent() {
                shell.SetWorkingDirectory(&HSTRING::from(folder))?;
            }
            shell.SetDescription(w!("A small, private torrent client"))?;
            shell
                .cast::<IPersistFile>()?
                .Save(&HSTRING::from(link), true)
        }
    };
    if let Some(folder) = link.parent() {
        std::fs::create_dir_all(folder)?;
    }
    make().with_context(|| format!("Could not make the shortcut {}", link.display()))
}

/// Windows keeps showing the old icon after an update, unless it is told to look again.
pub fn refresh_icons() {
    // SAFETY: this event takes no pointers.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_FLUSH, None, None) };
}

/// Removes the player's sandbox from Windows. It is made again when needed.
pub fn forget_sandbox() {
    // SAFETY: the name is a constant that ends with a zero.
    let _ = unsafe { DeleteAppContainerProfile(w!("Teal.Player")) };
}

/// What Windows knows about the installed copy.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub folder: PathBuf,
    pub version: String,
    pub desktop: bool,
    /// Opens links and torrent files. Versions up to 0.4.2 did not ask for this.
    pub links: Option<bool>,
}

pub fn read_entry(key: &str) -> Option<Entry> {
    let key = CURRENT_USER.open(key).ok()?;
    Some(Entry {
        folder: key.get_string("InstallLocation").ok()?.into(),
        version: key.get_string("DisplayVersion").ok()?,
        desktop: key.get_u32("DesktopShortcut").is_ok_and(|v| v == 1),
        links: key.get_u32("OpensLinks").ok().map(|v| v == 1),
    })
}

pub fn write_entry(key: &str, entry: &Entry, size: u64) -> Result<()> {
    let write = || -> windows_registry::Result<()> {
        let key = CURRENT_USER.create(key)?;
        let path = |name: &str| entry.folder.join(name).display().to_string();
        key.set_string("DisplayName", "Teal")?;
        key.set_string("DisplayVersion", &entry.version)?;
        key.set_string("Publisher", "Teal")?;
        key.set_string("DisplayIcon", path("Teal.exe"))?;
        key.set_string("InstallLocation", entry.folder.display().to_string())?;
        key.set_string("UninstallString", format!("\"{}\"", path("Uninstall.exe")))?;
        key.set_u32("EstimatedSize", (size / 1024) as u32)?;
        key.set_u32("NoModify", 1)?;
        key.set_u32("NoRepair", 1)?;
        if let Some(links) = entry.links {
            key.set_u32("OpensLinks", links.into())?;
        }
        key.set_u32("DesktopShortcut", entry.desktop.into())
    };
    write().context("Could not add Teal to the list of installed apps")
}

pub fn remove_entry(key: &str) {
    let _ = CURRENT_USER.remove_tree(key);
}
