//! Lets other devices through the Windows firewall to the web panel.
//!
//! Everybody may read the rules, but only an administrator may change them. So Teal starts itself
//! once more with that right. Windows asks the user first, and that copy does nothing else.

use anyhow::{Context, Result, ensure};
use std::{os::windows::process::CommandExt, path::Path};
use winreg::{RegKey, enums::HKEY_LOCAL_MACHINE};

pub const ALLOW: &str = "--allow-web-panel";
const RULES: &str =
    r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
const NAME: &str = "Teal-Web-Panel";
const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Access {
    /// In every kind of network.
    Open,
    Closed,
    /// A rule forbids it, for example because the user once chose "Cancel" when Windows asked.
    Blocked,
}

struct Rule {
    id: String,
    allow: bool,
    /// For every kind of network, not only some.
    everywhere: bool,
}

/// The switched-on rules for connections to this program and port.
fn matching(all: impl Iterator<Item = (String, String)>, program: &Path, port: u16) -> Vec<Rule> {
    let program = program.to_string_lossy().to_lowercase();
    all.filter_map(|(id, text)| {
        let get = |key: &str| {
            text.split('|')
                .filter_map(|part| part.split_once('='))
                .find(|(k, _)| *k == key)
                .map(|(_, value)| value)
        };
        let ours = get("Dir") == Some("In")
            && get("Active") == Some("TRUE")
            && get("App")?.to_lowercase() == program
            && get("Protocol").is_none_or(|p| p == "6")
            && get("LPort").is_none_or(|p| p == port.to_string());
        ours.then(|| Rule {
            id,
            allow: get("Action") == Some("Allow"),
            everywhere: ["Profile", "RA4", "RA6", "LA4", "LA6", "IF", "IFType"]
                .iter()
                .all(|k| get(k).is_none()),
        })
    })
    .collect()
}

fn rules(program: &Path, port: u16) -> Vec<Rule> {
    let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(RULES) else {
        return Vec::new();
    };
    let names = key
        .enum_values()
        .filter_map(|v| v.ok())
        .map(|(name, _)| name);
    let all: Vec<_> = names
        .filter_map(|name| key.get_value(&name).ok().map(|text| (name, text)))
        .collect();
    matching(all.into_iter(), program, port)
}

fn judge(rules: &[Rule]) -> Access {
    if rules.iter().any(|r| !r.allow) {
        Access::Blocked
    } else if rules.iter().any(|r| r.everywhere) {
        Access::Open
    } else {
        Access::Closed
    }
}

pub fn access(port: u16) -> Access {
    std::env::current_exe().map_or(Access::Closed, |program| judge(&rules(&program, port)))
}

/// Windows asks the user, and this waits for the answer. So it needs a thread of its own.
pub fn ask(port: u16) -> Result<()> {
    let program = std::env::current_exe()?;
    let done = runas::Command::new(program)
        .args(&[ALLOW, &port.to_string()])
        .gui(true)
        .status();
    ensure!(
        done.is_ok_and(|s| s.success()) && access(port) == Access::Open,
        "The Windows firewall was not changed. Other devices may not reach the web panel."
    );
    Ok(())
}

/// What the copy with the rights of an administrator does.
pub fn allow(port: &str) -> Result<()> {
    let port: u16 = port.parse().context("No port")?;
    ensure!(port > 0, "No port");
    let program = std::env::current_exe()?;
    let blocking: Vec<String> = rules(&program, port)
        .into_iter()
        .filter(|r| !r.allow)
        .map(|r| r.id)
        .collect();
    let root = std::env::var("SystemRoot").context("No Windows folder")?;
    let shell = format!(r"{root}\System32\WindowsPowerShell\v1.0");
    let status = std::process::Command::new(format!(r"{shell}\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        // Only what belongs to Windows, nothing that another program could have put in between.
        .env("PSModulePath", format!(r"{shell}\Modules"))
        .env("TEAL_NAME", NAME)
        .env("TEAL_PORT", port.to_string())
        .env("TEAL_PROGRAM", &program)
        .env("TEAL_BLOCKING", blocking.join("\n"))
        .creation_flags(NO_WINDOW)
        .status()?;
    ensure!(status.success(), "The rule could not be added");
    Ok(())
}

/// Rules that block are switched off, not deleted, so the user can switch them on again.
const SCRIPT: &str = "$ErrorActionPreference = 'Stop'
foreach ($id in ($env:TEAL_BLOCKING -split \"`n\")) { if ($id) { Set-NetFirewallRule -Name $id -Enabled False } }
Remove-NetFirewallRule -Name $env:TEAL_NAME -ErrorAction SilentlyContinue
$null = New-NetFirewallRule -Name $env:TEAL_NAME -DisplayName 'Teal web panel' -Direction Inbound -Action Allow -Program $env:TEAL_PROGRAM -Protocol TCP -LocalPort $env:TEAL_PORT -Profile Any
exit 0";

#[cfg(test)]
mod tests {
    use super::*;

    fn check(rules: &[&str]) -> Access {
        let all = rules.iter().map(|r| ("id".to_owned(), r.to_string()));
        judge(&matching(all, Path::new(r"C:\Apps\Teal\Teal.exe"), 8443))
    }

    #[test]
    fn understands_the_rules_of_windows() {
        let app = r"App=C:\apps\teal\teal.exe|Name=x|";
        let ours = format!("v2.33|Action=Allow|Active=TRUE|Dir=In|Protocol=6|LPort=8443|{app}");
        assert_eq!(check(&[&ours]), Access::Open);
        assert_eq!(check(&[]), Access::Closed);
        for (from, to) in [
            ("8443", "8444"),
            ("TRUE", "FALSE"),
            ("Dir=In", "Dir=Out"),
            ("Protocol=6", "Protocol=17"),
            ("teal.exe", "other.exe"),
            ("LPort", "Profile=Public|LPort"),
        ] {
            assert_eq!(check(&[&ours.replace(from, to)]), Access::Closed, "{to}");
        }
        let block =
            format!("v2.10|Action=Block|Active=TRUE|Dir=In|Protocol=6|Profile=Public|{app}");
        assert_eq!(check(&[&ours, &block]), Access::Blocked);
    }
}
