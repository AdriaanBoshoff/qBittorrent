//! The settings of the web panel, and what it and Teal send each other.

use crate::{
    blocks::{self, List, Range, Rule},
    model::Snapshot,
    safety,
    settings::Settings,
};
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::IpAddr, path::PathBuf};

pub const CERTIFICATE: &str = "web-certificate.json";
pub const MIN_PASSWORD: usize = 10;

/// The addresses of home networks, and of this PC.
pub const HOME: &str = "10.0.0.0/8\n172.16.0.0/12\n192.168.0.0/16\n169.254.0.0/16\n127.0.0.0/8\n\
                        ::1\nfc00::/7\nfe80::/10";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub name: String,
    /// Made with Argon2id. The password itself is not kept.
    pub hash: String,
    /// Others can only look.
    pub admin: bool,
    /// From a browser: a new password, that Teal still has to turn into `hash`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl std::fmt::Debug for User {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "User({}, {})", self.name, self.admin)
    }
}

impl User {
    pub fn new(name: &str, password: &str, admin: bool) -> Result<Self> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 40 && name == safety::clean(name),
            "Choose a name of at most 40 characters."
        );
        ensure!(
            password.chars().count() >= MIN_PASSWORD && password.len() <= 1000,
            "The password needs at least {MIN_PASSWORD} characters."
        );
        Ok(Self {
            name: name.to_owned(),
            #[cfg(feature = "engine")]
            hash: crate::server::hash(password)?,
            #[cfg(feature = "engine")]
            password: None,
            #[cfg(not(feature = "engine"))]
            hash: String::new(),
            #[cfg(not(feature = "engine"))]
            password: Some(password.to_owned()),
            admin,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebPanel {
    pub on: bool,
    pub port: u16,
    /// Without it, others in the network can read passwords.
    pub https: bool,
    /// Also for other devices. Otherwise only this PC can open it.
    pub network: bool,
    pub users: Vec<User>,
    /// One address or range in each line.
    pub allow: String,
    pub block: String,
}

impl Default for WebPanel {
    fn default() -> Self {
        Self {
            on: false,
            port: 8443,
            https: true,
            network: false,
            users: Vec::new(),
            allow: HOME.into(),
            block: String::new(),
        }
    }
}

fn ranges(text: &str) -> Result<Vec<blocks::Range>> {
    text.split([',', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(blocks::parse)
        .collect()
}

impl WebPanel {
    pub fn check(&self) -> Result<()> {
        ranges(&self.allow).context("Allowed addresses")?;
        ranges(&self.block).context("Blocked addresses")?;
        if self.on {
            ensure!(self.port > 0, "Choose a port for the web panel.");
            ensure!(
                !self.users.is_empty(),
                "Add a user for the web panel first."
            );
            ensure!(
                self.users.iter().any(|u| u.admin),
                "One user of the web panel must be an admin."
            );
        }
        Ok(())
    }

    /// A list that can't be read allows nobody.
    pub fn lets_in(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        let within = |text: &str| {
            let all = ranges(text).ok()?;
            Some(all.iter().any(|(a, b)| (*a..=*b).contains(&ip)))
        };
        within(&self.block) == Some(false) && within(&self.allow) == Some(true)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Status {
    #[default]
    Off,
    Running {
        port: u16,
        /// Of the certificate, with HTTPS.
        fingerprint: Option<String>,
    },
    Failed(String),
}

/// Stands for a password that Teal has, but does not send.
pub const KEPT: &str = "kept by Teal";

impl Settings {
    /// For a browser. Password hashes and the proxy's password stay on this computer.
    pub fn without_secrets(&self) -> Self {
        let mut s = self.clone();
        s.web.users.iter_mut().for_each(|u| u.hash.clear());
        if !s.proxy.password.is_empty() {
            s.proxy.password = KEPT.into();
        }
        s
    }

    /// Only what the main window shows, for somebody who can't change anything.
    pub fn for_viewer(&self) -> Self {
        let mut s = self.clone();
        (s.download_dir, s.temp_dir, s.blocklist) = (PathBuf::new(), None, None);
        s.last_folder = None;
        (s.adapter, s.web) = (None, WebPanel::default());
        s.proxy = crate::settings::Proxy {
            on: s.proxy.on,
            ..Default::default()
        };
        s
    }

    /// Takes settings from a browser, which never saw the secrets of these ones.
    pub fn changed_to(&self, mut new: Self) -> Result<Self> {
        if new.proxy.password == KEPT {
            new.proxy.password = self.proxy.password.clone();
        }
        let users = std::mem::take(&mut new.web.users);
        ensure!(users.len() <= 50, "There can be at most 50 users.");
        for user in users {
            let old = self.web.users.iter().find(|u| u.name == user.name);
            let user = match (&user.password, old) {
                (Some(password), _) => User::new(&user.name, password, user.admin)?,
                (None, Some(old)) => User {
                    admin: user.admin,
                    ..old.clone()
                },
                (None, None) => bail!("{} needs a password.", safety::clean(&user.name)),
            };
            if new.web.users.iter().all(|u| u.name != user.name) {
                new.web.users.push(user);
            }
        }
        (new.first_peers, new.always_copy) = (self.first_peers.clone(), self.always_copy);
        new.blocklist = self.blocklist.clone();
        new.check()?;
        Ok(new)
    }
}

/// About the computer that Teal runs on.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Host {
    pub windows: bool,
    /// Teal has no window there, so the web panel is the only way to control it.
    pub windowless: bool,
    pub adapters: BTreeMap<String, Vec<IpAddr>>,
}

/// The block lists, without the ranges of the imported ones.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BlocksView {
    pub version: u64,
    pub rules: Vec<Rule>,
    pub lists: Vec<List>,
    pub count: (usize, usize),
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum BlockChange {
    Add(Rule),
    Remove(Range),
    TurnList(String, bool),
    RemoveList(String),
}

/// What the browser asks for every second. It names what it already has.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Ask {
    /// Chosen by the browser, so that two tabs can look at different torrents.
    pub tab: u64,
    /// The selected torrent. Only this one comes with its files and graph.
    pub torrent: Option<String>,
    pub peers: bool,
    pub peer: Option<std::net::SocketAddr>,
    /// `Answer::files_mark` of the files it has.
    pub files: u64,
    pub settings: Option<u64>,
    pub blocks: Option<u64>,
    pub problem: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Answer {
    pub user: String,
    pub admin: bool,
    pub snapshot: Snapshot,
    pub files_mark: u64,
    pub status: Status,
    /// The rest only when it is new.
    pub settings: Option<(u64, Settings, Host)>,
    pub blocks: Option<BlocksView>,
    pub problems: Vec<(u64, String)>,
}

/// A folder of the computer that Teal runs on, for the folder browser.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Folders {
    /// Empty for the list of drives.
    pub path: String,
    /// The folder above this one.
    pub up: Option<String>,
    pub folders: Vec<Folder>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    pub path: String,
}

/// A torrent that was looked at before, with the choices from the add dialog.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chosen {
    pub download_dir: PathBuf,
    pub folder: Option<String>,
    pub paths: Vec<String>,
    pub wanted: Vec<usize>,
    pub reuse_files: bool,
}

/// For the settings: where other devices find the panel.
pub fn addresses(web: &WebPanel) -> Vec<String> {
    let mut hosts = vec!["localhost".to_owned()];
    if web.network {
        let all = crate::adapters::all().into_values().flatten();
        hosts.extend(
            all.filter(|ip| matches!(ip, IpAddr::V4(ip) if ip.is_private()))
                .map(|ip| ip.to_string()),
        );
    }
    hosts
        .iter()
        .map(|h| {
            let kind = if web.https { "https" } else { "http" };
            format!("{kind}://{h}:{}", web.port)
        })
        .collect()
}

/// For the settings: adds a user, or changes the password and role of one.
pub fn set_user(web: &mut WebPanel, name: &str, password: &str, admin: bool) -> Result<()> {
    let user = User::new(name, password, admin)?;
    if web.users.len() >= 50 {
        bail!("There can be at most 50 users.");
    }
    match web.users.iter_mut().find(|u| u.name == user.name) {
        Some(old) => *old = user,
        None => web.users.push(user),
    }
    Ok(())
}

#[cfg(all(test, feature = "engine"))]
mod tests {
    use super::*;
    use crate::server;

    #[test]
    fn lets_in_only_who_is_allowed() {
        let mut web = WebPanel::default();
        let ip = |t: &str| t.parse().unwrap();
        for good in [
            "192.168.1.9",
            "127.0.0.1",
            "::1",
            "::ffff:10.0.0.4",
            "fe80::5",
        ] {
            assert!(web.lets_in(ip(good)), "{good}");
        }
        assert!(!web.lets_in(ip("8.8.8.8")) && !web.lets_in(ip("2001:db8::1")));
        web.block = "192.168.1.0/24".into();
        assert!(!web.lets_in(ip("192.168.1.9")) && web.lets_in(ip("192.168.2.9")));
        web.block = "nonsense".into();
        assert!(!web.lets_in(ip("192.168.2.9")) && web.check().is_err());
        (web.block, web.allow) = (String::new(), String::new());
        assert!(!web.lets_in(ip("127.0.0.1")));
    }

    #[test]
    fn needs_a_good_user() {
        assert!(User::new("sam", "short", true).is_err());
        assert!(User::new(" ", "long enough 1", true).is_err());
        let user = User::new("sam", "long enough 1", true).unwrap();
        assert!(
            server::right("long enough 1", &user.hash)
                && !server::right("long enough 2", &user.hash)
        );
        assert!(user.hash.starts_with("$argon2id$") && !format!("{user:?}").contains("argon"));
        let web = WebPanel {
            on: true,
            ..Default::default()
        };
        assert!(web.check().is_err());
    }
}
