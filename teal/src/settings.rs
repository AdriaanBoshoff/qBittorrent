use crate::{
    model::{EXAMPLE_FOLDER, full_path},
    web::WebPanel,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sharing {
    /// Share while downloading and afterwards.
    #[default]
    Always,
    /// Share only while downloading.
    UntilDone,
    /// Never send any part of a torrent to anyone.
    Never,
}

/// A SOCKS5 server between this PC and everyone else.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Proxy {
    pub on: bool,
    /// Such as 127.0.0.1:9050.
    pub address: String,
    pub user: String,
    pub password: String,
}

// Without the password, so that it can't end up in a report about an error.
impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Proxy({}, {})", self.on, self.address)
    }
}

impl Proxy {
    /// The proxy also looks up names, so that this PC doesn't have to.
    pub fn url(&self) -> Result<Option<String>> {
        if !self.on {
            return Ok(None);
        }
        let wrong = "Write the proxy as a name and a port, such as 127.0.0.1:9050.";
        let mut url =
            url::Url::parse(&format!("socks5h://{}", self.address.trim())).context(wrong)?;
        let plain = url.host_str().is_some_and(|h| !h.is_empty())
            && url.username().is_empty()
            && matches!(url.path(), "" | "/")
            && url.query().is_none();
        anyhow::ensure!(plain && url.port().is_some(), wrong);
        if !self.user.is_empty() {
            let set = url.set_username(&self.user).is_ok()
                && url.set_password(Some(&self.password)).is_ok();
            anyhow::ensure!(set, "The name or password of the proxy can't be used.");
        }
        Ok(Some(url.to_string()))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_dir: PathBuf,
    /// The next torrent starts with the folder of the last one.
    pub remember_folder: bool,
    pub last_folder: Option<PathBuf>,
    /// Unfinished torrents stay in this folder, and move when they are complete.
    pub temp_dir: Option<PathBuf>,
    /// In KB/s. Zero means no limit.
    pub down_limit: u32,
    pub up_limit: u32,
    /// How many torrents download at the same time. Zero means all of them.
    pub max_downloads: u32,
    /// Finds peers through the public DHT network.
    pub discovery: bool,
    pub local_discovery: bool,
    /// Gives lists of peers to other peers, and uses theirs.
    pub peer_exchange: bool,
    /// Doesn't tell others which program this is.
    pub hide_program: bool,
    /// Tells peers about fewer pieces than there are.
    pub report_less: bool,
    pub proxy: Proxy,
    /// Uses only this network adapter, and stays offline without it.
    pub adapter: Option<String>,
    pub web: WebPanel,
    /// Asks the router to open a port.
    pub open_port: bool,
    /// Zero picks a new port at each start.
    pub port: u16,
    pub blocklist: Option<PathBuf>,
    pub sharing: Sharing,
    /// Ends the sharing of a finished torrent at `ratio`.
    pub stop_at_ratio: bool,
    pub ratio: f32,
    /// Shows the country, provider and network type of peers.
    pub ip_details: bool,
    /// Closing the window keeps Teal running in the tray.
    pub close_to_tray: bool,
    /// Peers to try first. Only used by tests.
    #[serde(skip)]
    pub first_peers: Vec<SocketAddr>,
    /// Moves files as if every folder was on another drive. Only used by tests.
    #[serde(skip)]
    pub always_copy: bool,
}

impl Default for Settings {
    fn default() -> Self {
        #[cfg(feature = "engine")]
        let downloads = directories::UserDirs::new()
            .map(|d| match d.download_dir() {
                Some(folder) => folder.to_owned(),
                // Servers have no such folder.
                None => d.home_dir().join("Downloads"),
            })
            .unwrap_or_else(|| PathBuf::from("."));
        #[cfg(not(feature = "engine"))]
        let downloads = PathBuf::new();
        Self {
            download_dir: downloads.join("Torrents"),
            remember_folder: false,
            last_folder: None,
            temp_dir: None,
            down_limit: 0,
            up_limit: 0,
            max_downloads: 5,
            discovery: true,
            local_discovery: true,
            peer_exchange: true,
            hide_program: false,
            report_less: false,
            proxy: Proxy::default(),
            adapter: None,
            web: WebPanel::default(),
            open_port: false,
            port: 0,
            blocklist: None,
            sharing: Sharing::Always,
            stop_at_ratio: false,
            ratio: 2.0,
            ip_details: false,
            close_to_tray: true,
            first_peers: Vec::new(),
            always_copy: false,
        }
    }
}

impl Settings {
    /// What the add dialog suggests.
    pub fn next_folder(&self) -> &Path {
        let last = self.last_folder.as_ref().filter(|_| self.remember_folder);
        last.unwrap_or(&self.download_dir)
    }

    /// After a torrent was added. Tells whether something changed.
    pub fn used_folder(&mut self, folder: &Path, remember: bool) -> bool {
        let last = remember.then(|| folder.to_owned());
        let changed = self.remember_folder != remember || self.last_folder != last;
        (self.remember_folder, self.last_folder) = (remember, last);
        changed
    }

    pub fn check(&self) -> Result<()> {
        let folders = [
            Some(&self.download_dir),
            self.last_folder.as_ref(),
            self.temp_dir.as_ref(),
        ];
        anyhow::ensure!(
            folders.into_iter().flatten().all(|f| full_path(f)),
            "Choose a full folder path, such as {EXAMPLE_FOLDER}."
        );
        self.proxy.url()?;
        self.web.check()
    }
}

/// Where settings and the torrent list are kept. TEAL_DATA_DIR overrides it.
#[cfg(feature = "engine")]
pub fn data_path() -> Result<PathBuf> {
    Ok(match std::env::var_os("TEAL_DATA_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => directories::ProjectDirs::from("", "", "Teal")
            .context("There is no folder for app data.")?
            .data_local_dir()
            .to_owned(),
    })
}

#[cfg(feature = "engine")]
pub fn data_dir() -> Result<PathBuf> {
    let dir = data_path()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("Could not create {}", dir.display()))?;
    Ok(dir)
}

/// A missing file gives the defaults. A damaged one is an error, so that
/// privacy settings are never silently reset.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("{} is damaged. Fix or delete it.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("Could not read {}", path.display())),
    }
}

/// Loads the settings, including those saved by the first version.
pub fn load_settings(path: &Path) -> Result<Settings> {
    let mut settings: Settings = load(path)?;
    let raw: serde_json::Value = load(path)?;
    if raw.get("sharing").is_none() && raw["seed_when_done"] == false {
        settings.sharing = Sharing::UntilDone;
    }
    // This used to be one setting.
    if raw.get("local_discovery").is_none() {
        settings.local_discovery = settings.discovery;
    }
    Ok(settings)
}

/// Writes to a temporary file first, so a crash can't leave half a file.
/// A browser has no files. Teal saves the settings when it gets them.
#[cfg(not(feature = "engine"))]
pub fn save<T: Serialize>(_: &Path, _: &T) -> Result<()> {
    Ok(())
}

#[cfg(feature = "engine")]
pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, serde_json::to_vec_pretty(value)?)
        .and_then(|_| std::fs::rename(&temp, path))
        .with_context(|| format!("Could not save {}", path.display()))
}

/// Used by version 0.4.2 and older.
const OLD_REQUEST: &str = "open.json";
/// A folder with a file for each request, because Windows starts Teal once for every file.
const REQUESTS: &str = "open";
/// A request that nobody took is of no use later.
const OLD: std::time::Duration = std::time::Duration::from_secs(120);
const QUIT: &str = "quit";

/// Everything Teal keeps in its data folder.
pub const DATA_FILES: [&str; 16] = [
    "settings.json",
    "layouts.json",
    "uploaded.json",
    "usage.json",
    "crash.log",
    crate::web::CERTIFICATE,
    crate::blocks::FILE,
    crate::blocks::FOLDER,
    "history.json",
    "drawing",
    OLD_REQUEST,
    REQUESTS,
    QUIT,
    "session",
    "ip-details",
    // Only for a moment, while a block list arrives from a browser.
    "import",
];

/// Two copies using the same torrent list would damage it, so one holds this lock.
/// Gives nothing while another copy runs.
pub fn lock(data_dir: &Path) -> Result<Option<std::fs::File>> {
    let file = std::fs::File::create(data_dir.join("lock"))
        .context("Could not open the app data folder")?;
    Ok(file.try_lock().is_ok().then_some(file))
}

/// Asks the running copy of Teal to quit, for the installer. Version 0.2.0 and older ignore it.
pub fn send_quit(data_dir: &Path) -> Result<()> {
    std::fs::write(data_dir.join(QUIT), []).context("Could not ask Teal to quit")
}

pub fn take_quit(settings_file: &Path) -> bool {
    std::fs::remove_file(settings_file.with_file_name(QUIT)).is_ok()
}

/// Asks the running copy of Teal to show its window and open `what`, which may be empty.
pub fn send_request(data_dir: &Path, what: &str) -> Result<()> {
    let folder = data_dir.join(REQUESTS);
    std::fs::create_dir_all(&folder).context("Could not reach the running Teal")?;
    let now = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!("{now:024}-{}.json", std::process::id());
    save(&folder.join(name), &what)
}

/// What other starts of Teal asked for, the oldest first.
pub fn take_requests(settings_file: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(settings_file.with_file_name(REQUESTS)) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    files.retain(|f| f.extension().is_some_and(|e| e == "json"));
    files.sort();
    files
        .iter()
        .filter_map(|file| {
            let age = std::fs::metadata(file).ok()?.modified().ok()?.elapsed();
            let bytes = std::fs::read(file).ok()?;
            std::fs::remove_file(file).ok()?;
            // A time in the future gives an error, and is new enough.
            let fresh = age.map_or(true, |a| a < OLD);
            fresh.then(|| serde_json::from_slice(&bytes).ok())?
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_last_folder_only_when_asked() {
        let mut s = Settings::default();
        let (usual, films) = (s.download_dir.clone(), Path::new("D:\\Films"));
        assert!(!s.used_folder(films, false));
        assert_eq!(s.next_folder(), usual);
        assert!(s.used_folder(films, true) && !s.used_folder(films, true));
        assert_eq!(s.next_folder(), films);
        assert_eq!(s.download_dir, usual);
        assert!(s.used_folder(films, false));
        assert_eq!(s.next_folder(), usual);
    }

    #[test]
    fn passes_every_request_once() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        assert!(take_requests(&settings).is_empty());
        let sent = ["magnet:?x", "", "C:\\b.torrent", "C:\\a.torrent"];
        for what in sent {
            send_request(dir.path(), what).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(take_requests(&settings), sent);
        assert!(take_requests(&settings).is_empty());

        // From an hour ago.
        send_request(dir.path(), "magnet:?old").unwrap();
        let file = std::fs::read_dir(dir.path().join(REQUESTS)).unwrap().next();
        let file = std::fs::File::options()
            .write(true)
            .open(file.unwrap().unwrap().path())
            .unwrap();
        file.set_modified(std::time::SystemTime::now() - 30 * OLD)
            .unwrap();
        drop(file);
        assert!(take_requests(&settings).is_empty());
        let left = std::fs::read_dir(dir.path().join(REQUESTS)).unwrap();
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn one_copy_runs_and_can_be_asked_to_quit() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(dir.path()).unwrap();
        assert!(first.is_some() && lock(dir.path()).unwrap().is_none());
        drop(first);
        assert!(lock(dir.path()).unwrap().is_some());
        let settings = dir.path().join("settings.json");
        assert!(!take_quit(&settings));
        send_quit(dir.path()).unwrap();
        assert!(take_quit(&settings) && !take_quit(&settings));
    }

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(load::<Settings>(&path).unwrap(), Settings::default());
        let changed = Settings {
            discovery: false,
            local_discovery: false,
            up_limit: 50,
            ..Default::default()
        };
        save(&path, &changed).unwrap();
        assert_eq!(load::<Settings>(&path).unwrap(), changed);
        std::fs::write(&path, r#"{"seed_when_done":false,"port":7}"#).unwrap();
        let old = load_settings(&path).unwrap();
        assert_eq!((old.sharing, old.port), (Sharing::UntilDone, 7));
        std::fs::write(&path, "{ broken").unwrap();
        assert!(load::<Settings>(&path).is_err());
    }
}
