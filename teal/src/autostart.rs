//! Starts Teal together with Windows, for this Windows user only.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

/// Opens Teal in the tray, without a window.
pub const HIDDEN: &str = "--hidden";
const NAME: &str = "Teal";
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion";

/// The place in the registry. Tests use another one.
pub struct Autostart {
    run: RegKeyPath,
    approved: RegKeyPath,
}

struct RegKeyPath(String);

impl RegKeyPath {
    fn read(&self) -> Option<RegKey> {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(&self.0).ok()
    }

    fn delete(&self, name: &str) -> Result<()> {
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(&self.0, winreg::enums::KEY_SET_VALUE);
        match key.and_then(|k| k.delete_value(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).context("Windows did not allow a change to the programs that start with it")
            }
            _ => Ok(()),
        }
    }
}

impl Default for Autostart {
    fn default() -> Self {
        Self::at(EXPLORER)
    }
}

impl Autostart {
    fn at(root: &str) -> Self {
        Self {
            run: RegKeyPath(format!(r"{root}\Run")),
            approved: RegKeyPath(format!(r"{root}\Explorer\StartupApproved\Run")),
        }
    }

    fn program(&self) -> Option<PathBuf> {
        let line: String = self.run.read()?.get_value(NAME).ok()?;
        Some(line.strip_prefix('"')?.split_once('"')?.0.into())
    }

    /// Also false when the user turned it off in the Task Manager.
    pub fn is_on(&self) -> bool {
        let off = self
            .approved
            .read()
            .and_then(|k| k.get_raw_value(NAME).ok())
            .and_then(|v| v.bytes.first().copied())
            .is_some_and(|first| first & 1 == 1);
        !off && self.program().is_some_and(|p| p.is_file())
    }

    pub fn turn(&self, on: bool, program: &Path) -> Result<()> {
        self.approved.delete(NAME)?;
        if !on {
            return self.run.delete(NAME);
        }
        let line = format!("\"{}\" {HIDDEN}", program.display());
        RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(&self.run.0)
            .and_then(|(key, _)| key.set_value(NAME, &line))
            .context("Windows did not allow Teal to start with it")
    }

    /// For the uninstaller. A copy of Teal in another folder keeps its own entry.
    pub fn forget(&self, folder: &Path) {
        if self.program().is_some_and(|p| p.starts_with(folder)) {
            let _ = self.approved.delete(NAME);
            let _ = self.run.delete(NAME);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_task_manager_and_the_uninstaller() {
        let root = format!(r"Software\TealTest{}", std::process::id());
        let start = Autostart::at(&root);
        let program = std::env::current_exe().unwrap();
        let folder = program.parent().unwrap();
        assert!(!start.is_on());
        start.turn(false, &program).unwrap();
        start.turn(true, &program).unwrap();
        assert!(start.is_on());

        let user = RegKey::predef(HKEY_CURRENT_USER);
        let (approved, _) = user.create_subkey(&start.approved.0).unwrap();
        let set = |first: u8| {
            let mut bytes = vec![0; 12];
            bytes[0] = first;
            let value = winreg::RegValue {
                bytes: bytes.into(),
                vtype: winreg::enums::REG_BINARY,
            };
            approved.set_raw_value(NAME, &value).unwrap();
        };
        set(2);
        assert!(start.is_on());
        set(3);
        assert!(!start.is_on());
        start.turn(true, &program).unwrap();
        assert!(start.is_on());

        start.forget(Path::new(r"C:\Somewhere else"));
        assert!(start.is_on());
        start.forget(folder);
        assert!(!start.is_on());
        user.delete_subkey_all(&root).unwrap();
    }
}
