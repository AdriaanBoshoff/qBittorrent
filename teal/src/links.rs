//! Lets Windows open magnet links and torrent files with Teal, for this Windows user only.
//!
//! Windows lets nobody but the user replace a program that they chose before. So this offers
//! Teal, and `taken` tells what still opens with another program.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

const TORRENT: &str = "Teal.Torrent";
const MAGNET: &str = "Teal.Magnet";
const NAME: &str = "Teal";
/// What was there before Teal, to put it back later.
const OLD_TORRENT: &str = "TorrentBefore";
const OLD_MAGNET: &str = "MagnetBefore";
const COMMAND: &str = r"shell\open\command";

/// The places in the registry. Tests use others.
pub struct Links {
    classes: String,
    registered: String,
    own: String,
    link_choice: String,
    file_choice: String,
}

/// What Windows opens with another program.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Taken {
    pub links: bool,
    pub files: bool,
}

impl Default for Links {
    fn default() -> Self {
        Self::at("Software")
    }
}

fn user() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

fn read(key: &str, name: &str) -> Option<String> {
    user().open_subkey(key).ok()?.get_value(name).ok()
}

fn write(key: &str, values: &[(&str, &str)]) -> std::io::Result<()> {
    let (key, _) = user().create_subkey(key)?;
    values.iter().try_for_each(|(n, v)| key.set_value(n, v))
}

fn delete_value(key: &str, name: &str) {
    if let Ok(key) = user().open_subkey_with_flags(key, winreg::enums::KEY_SET_VALUE) {
        let _ = key.delete_value(name);
    }
}

/// The program in a command such as `"C:\Teal.exe" "%1"`.
fn program_in(command: &str) -> Option<PathBuf> {
    Some(command.strip_prefix('"')?.split_once('"')?.0.into())
}

impl Links {
    pub fn at(root: &str) -> Self {
        let windows = format!(r"{root}\Microsoft\Windows");
        Self {
            classes: format!(r"{root}\Classes"),
            registered: format!(r"{root}\RegisteredApplications"),
            own: format!(r"{root}\Teal"),
            link_choice: format!(r"{windows}\Shell\Associations\UrlAssociations\magnet"),
            file_choice: format!(r"{windows}\CurrentVersion\Explorer\FileExts\.torrent"),
        }
    }

    fn class(&self, name: &str) -> String {
        format!(r"{}\{name}", self.classes)
    }

    fn command(&self, class: &str) -> Option<String> {
        read(&format!(r"{}\{COMMAND}", self.class(class)), "")
    }

    fn program(&self) -> Option<PathBuf> {
        program_in(&self.command(MAGNET)?)
    }

    pub fn is_on(&self) -> bool {
        self.program().is_some_and(|p| p.is_file())
    }

    pub fn turn(&self, on: bool, program: &Path) -> Result<()> {
        if !on {
            self.clear();
            return Ok(());
        }
        self.offer(program)
            .context("Windows did not allow Teal to open links and torrent files")
    }

    fn offer(&self, program: &Path) -> std::io::Result<()> {
        let program = program.display();
        // One argument only. Teal ignores the others.
        let command = format!("\"{program}\" \"%1\"");
        let icon = format!("\"{program}\",0");

        // Before anything changes.
        let file_before = read(&self.class(".torrent"), "").filter(|c| c != TORRENT);
        let link_before = self
            .command("magnet")
            .filter(|c| Some(c) != self.command(MAGNET).as_ref() && *c != command);
        if let Some(before) = file_before {
            write(&self.own, &[(OLD_TORRENT, &before)])?;
        }
        if let Some(before) = link_before {
            write(&self.own, &[(OLD_MAGNET, &before)])?;
        }

        for (class, name) in [(TORRENT, "Torrent file"), (MAGNET, "Magnet link")] {
            let key = self.class(class);
            write(&key, &[("", name)])?;
            write(&format!(r"{key}\DefaultIcon"), &[("", &icon)])?;
            write(&format!(r"{key}\{COMMAND}"), &[("", &command)])?;
        }
        write(&self.class(MAGNET), &[("URL Protocol", "")])?;

        // Used while the user has not chosen a program in Windows.
        let extension = self.class(".torrent");
        write(&extension, &[("", TORRENT)])?;
        write(&format!(r"{extension}\OpenWithProgids"), &[(TORRENT, "")])?;
        let magnet = self.class("magnet");
        write(&magnet, &[("", "URL:Magnet link"), ("URL Protocol", "")])?;
        write(&format!(r"{magnet}\{COMMAND}"), &[("", &command)])?;

        // For the list of default apps in Windows Settings.
        let about = format!(r"{}\Capabilities", self.own);
        write(
            &about,
            &[
                ("ApplicationName", NAME),
                ("ApplicationDescription", "A small, private torrent client"),
                ("ApplicationIcon", &icon),
            ],
        )?;
        write(
            &format!(r"{about}\FileAssociations"),
            &[(".torrent", TORRENT)],
        )?;
        write(&format!(r"{about}\UrlAssociations"), &[("magnet", MAGNET)])?;
        write(&self.registered, &[(NAME, &about)])
    }

    /// Removes only what belongs to Teal.
    fn clear(&self) {
        let extension = self.class(".torrent");
        if read(&extension, "").as_deref() == Some(TORRENT) {
            match read(&self.own, OLD_TORRENT) {
                Some(before) => drop(write(&extension, &[("", &before)])),
                None => delete_value(&extension, ""),
            }
        }
        delete_value(&format!(r"{extension}\OpenWithProgids"), TORRENT);
        let ours = self.command(MAGNET);
        if ours.is_some() && self.command("magnet") == ours {
            let magnet = self.class("magnet");
            match read(&self.own, OLD_MAGNET) {
                Some(before) => {
                    drop(write(&format!(r"{magnet}\{COMMAND}"), &[("", &before)]));
                }
                None => drop(user().delete_subkey_all(magnet)),
            }
        }
        delete_value(&self.registered, NAME);
        for key in [&self.class(TORRENT), &self.class(MAGNET), &self.own] {
            let _ = user().delete_subkey_all(key);
        }
        // Go only when nothing is left in them.
        for key in [format!(r"{extension}\OpenWithProgids"), extension] {
            let empty = user()
                .open_subkey(&key)
                .is_ok_and(|k| k.enum_keys().next().is_none() && k.enum_values().next().is_none());
            if empty {
                let _ = user().delete_subkey(&key);
            }
        }
    }

    /// For the uninstaller. A copy of Teal in another folder keeps its own entry.
    pub fn forget(&self, folder: &Path) {
        if self.program().is_some_and(|p| p.starts_with(folder)) {
            self.clear();
        }
    }

    /// Looks for a program that the user chose in Windows, or one that came after Teal.
    pub fn taken(&self) -> Taken {
        // Newer versions of Windows keep the choice in another place.
        let chosen = |key: &str| {
            read(&format!(r"{key}\UserChoiceLatest\ProgId"), "ProgId")
                .or_else(|| read(&format!(r"{key}\UserChoice"), "ProgId"))
        };
        let other = |choice: Option<String>, own: &str, default: bool| match choice {
            // Windows uses the second name after a choice by file name.
            Some(c) => c != own && !c.eq_ignore_ascii_case(r"Applications\Teal.exe"),
            None => self.is_on() && !default,
        };
        Taken {
            links: other(
                chosen(&self.link_choice),
                MAGNET,
                self.command("magnet") == self.command(MAGNET),
            ),
            files: other(
                chosen(&self.file_choice),
                TORRENT,
                read(&self.class(".torrent"), "").as_deref() == Some(TORRENT),
            ),
        }
    }
}

/// Opens Teal's page in the default apps of Windows.
pub fn choose_in_windows() -> Result<()> {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::process::Command::new(Path::new(&windows).join("explorer.exe"))
        .arg("ms-settings:defaultapps?registeredAppUser=Teal")
        .spawn()
        .map(drop)
        .context("Could not open Windows Settings")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Test(String);

    impl Drop for Test {
        fn drop(&mut self) {
            let _ = user().delete_subkey_all(&self.0);
        }
    }

    fn test(name: &str) -> (Test, Links) {
        let root = format!(r"Software\TealTest{name}{}", std::process::id());
        let links = Links::at(&root);
        user().create_subkey(&root).unwrap();
        (Test(root), links)
    }

    #[test]
    fn registers_and_leaves_nothing() {
        let (_test, links) = test("Links");
        let program = std::env::current_exe().unwrap();
        assert!(!links.is_on() && links.taken() == Taken::default());
        links.turn(false, &program).unwrap();
        // Twice, as after an update.
        links.turn(true, &program).unwrap();
        links.turn(true, &program).unwrap();
        assert!(links.is_on() && links.taken() == Taken::default());
        let command = format!("\"{}\" \"%1\"", program.display());
        assert_eq!(links.command("magnet").unwrap(), command);
        assert_eq!(links.command(TORRENT).unwrap(), command);
        assert_eq!(read(&links.class("magnet"), "URL Protocol").unwrap(), "");
        assert_eq!(read(&links.class(".torrent"), "").unwrap(), TORRENT);
        let about = read(&links.registered, NAME).unwrap();
        let magnet = read(&format!(r"{about}\UrlAssociations"), "magnet");
        assert_eq!(magnet.as_deref(), Some(MAGNET));

        links.forget(Path::new(r"C:\Somewhere else"));
        assert!(links.is_on());
        links.forget(program.parent().unwrap());
        assert!(!links.is_on());
        let classes = user().open_subkey(&links.classes).unwrap();
        assert_eq!(classes.enum_keys().count(), 0);
        assert!(user().open_subkey(&links.own).is_err());
        assert!(read(&links.registered, NAME).is_none());
    }

    #[test]
    fn respects_other_programs() {
        let (_test, links) = test("Others");
        let program = std::env::current_exe().unwrap();
        let magnet = format!(r"{}\{COMMAND}", links.class("magnet"));
        let (theirs, newer) = ("\"C:\\Other.exe\" \"%1\"", "\"C:\\Newer.exe\" \"%1\"");
        write(&magnet, &[("", theirs)]).unwrap();
        write(&links.class(".torrent"), &[("", "Other.File")]).unwrap();
        links.turn(true, &program).unwrap();
        links.turn(true, &program).unwrap();
        assert_eq!(links.taken(), Taken::default());
        links.turn(false, &program).unwrap();
        assert_eq!(links.command("magnet").unwrap(), theirs);
        assert_eq!(read(&links.class(".torrent"), "").unwrap(), "Other.File");

        // One that came later stays, also when Teal goes.
        links.turn(true, &program).unwrap();
        write(&magnet, &[("", newer)]).unwrap();
        assert!(links.taken().links && !links.taken().files);
        links.turn(false, &program).unwrap();
        assert_eq!(links.command("magnet").unwrap(), newer);

        // The user's own choice in Windows.
        links.turn(true, &program).unwrap();
        let choose = |key: &str, id: &str| write(key, &[("ProgId", id)]).unwrap();
        let old = format!(r"{}\UserChoice", links.file_choice);
        choose(&old, "Other.File");
        assert!(links.taken().files && !links.taken().links);
        choose(&old, "Applications\\teal.exe");
        assert!(!links.taken().files);
        let latest = format!(r"{}\UserChoiceLatest\ProgId", links.file_choice);
        choose(&latest, "Other.File");
        assert!(links.taken().files);
        choose(&latest, TORRENT);
        assert!(!links.taken().files);
    }
}
