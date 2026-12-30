//! What the engine tells the interface, and what the interface asks for. Also used by the
//! interface in a browser, so nothing here needs the engine itself.

use crate::{
    history::History,
    safety::{self, Review},
    settings::Settings,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
#[cfg(feature = "engine")]
use {
    crate::stream,
    tokio::sync::{oneshot, watch},
};

pub struct NewTorrent {
    pub review: Review,
    pub download_dir: PathBuf,
    /// The torrent's own folder, if it has one.
    pub folder: Option<String>,
    pub paths: Vec<String>,
    pub wanted: Vec<usize>,
    /// Continue from files that already exist instead of refusing.
    pub reuse_files: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Command {
    // A browser may not send the skipped ones. The server has its own way for them.
    #[serde(skip)]
    ReviewFile(PathBuf),
    #[serde(skip)]
    ReviewMagnet(String),
    #[serde(skip)]
    ReviewBytes(Vec<u8>),
    /// From a browser, this only stops the search that the same user started.
    CancelReview,
    #[serde(skip)]
    Add(Box<NewTorrent>),
    /// The same for the web panel, which gets its own answer.
    #[cfg(feature = "engine")]
    #[serde(skip)]
    /// The search ends when nobody holds the other side of the first channel any more.
    ReviewFor(
        String,
        watch::Sender<Option<Lookup>>,
        oneshot::Sender<Result<Review, String>>,
    ),
    #[cfg(feature = "engine")]
    #[serde(skip)]
    AddFor(Box<NewTorrent>, oneshot::Sender<Result<String, String>>),
    /// Somebody in a browser looks at the peers of a torrent, and at one of them.
    #[serde(skip)]
    Look(u64, Option<(String, Option<SocketAddr>)>),
    Pause(String),
    Resume(String),
    Remove {
        id: String,
        delete_files: bool,
    },
    /// Starts or stops downloading some files of a torrent.
    Select {
        id: String,
        files: Vec<usize>,
        on: bool,
    },
    /// Reads one file for the player.
    #[cfg(feature = "engine")]
    #[serde(skip)]
    Read {
        id: String,
        file: usize,
        requests: stream::Requests,
    },
    SetRatio(String, Ratio),
    /// Where the torrent is while it is unfinished.
    SetTemp(String, Temp),
    SetPriority(String, Priority),
    SetFilePriority {
        id: String,
        files: Vec<usize>,
        priority: Priority,
    },
    /// Gives a file or folder another name, see `moving::with_name`.
    Rename {
        id: String,
        files: Vec<usize>,
        part: Option<usize>,
        name: String,
    },
    /// Asks the trackers of a torrent for peers again.
    Reannounce(String),
    /// Checks all files of a torrent again.
    Recheck(String),
    /// Lists the peers of one torrent in the snapshot, or of none.
    #[serde(skip)]
    Watch(Option<String>),
    /// Says in the snapshot what one of these peers has of each file.
    #[serde(skip)]
    WatchPeer(Option<SocketAddr>),
    Apply(Box<Settings>),
    #[serde(skip)]
    Stop,
}

pub enum Event {
    /// A file was chosen in the browser.
    Checking(Vec<u8>),
    Reviewed(Result<Review, String>),
    Added(Result<String, String>),
    Problem(String),
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Checking,
    Downloading,
    Seeding,
    Paused,
    /// Waits until fewer torrents are downloading.
    Queued,
    Finished,
    Error,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct FileRow {
    pub path: String,
    pub len: u64,
    pub wanted: bool,
    pub priority: Priority,
    /// Filler between files. It is never saved or shown.
    pub padding: bool,
}

/// Files on their way to another drive.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Moving {
    pub to: PathBuf,
    pub done: u64,
    pub total: u64,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Torrent {
    pub id: String,
    pub name: String,
    pub status: Status,
    pub error: Option<String>,
    pub size: u64,
    pub have: u64,
    pub down: u64,
    pub up: u64,
    pub uploaded: u64,
    pub ratio_rule: Ratio,
    /// Sharing ends at this ratio.
    pub ratio_limit: Option<f32>,
    pub peers: usize,
    /// How many of the peers have the whole torrent.
    pub seeders: usize,
    /// Everyone that was found since the start, also when they never answered.
    pub found: usize,
    pub connecting: usize,
    pub trackers: Vec<Tracker>,
    pub private: bool,
    /// Where the files are now.
    pub folder: PathBuf,
    /// Where they go when the torrent is complete, if that is not `folder`.
    pub later: Option<PathBuf>,
    /// The name of the torrent's own folder.
    pub own_folder: Option<String>,
    pub temp_choice: Temp,
    pub priority: Priority,
    /// It was complete before, so the temporary folder is not used any more.
    pub settled: bool,
    pub moving: Option<Moving>,
    pub files: Arc<Vec<FileRow>>,
    pub file_have: Vec<u64>,
    pub history: Arc<History>,
}

impl Torrent {
    pub fn progress(&self) -> f32 {
        if self.size == 0 {
            1.0
        } else {
            (self.have as f64 / self.size as f64) as f32
        }
    }

    pub fn seconds_left(&self) -> Option<u64> {
        (self.status == Status::Downloading && self.down > 0)
            .then(|| self.size.saturating_sub(self.have) / self.down)
    }

    pub fn ratio(&self) -> f64 {
        if self.size == 0 {
            0.0
        } else {
            self.uploaded as f64 / self.size as f64
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackerState {
    #[default]
    Waiting,
    Asking,
    Working,
    Failed(String),
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Tracker {
    /// Without the part that can hold a personal key.
    pub name: String,
    pub address: String,
    /// The name leaves out a part of the address.
    pub secret: bool,
    pub state: TrackerState,
    pub peers: Option<u32>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    /// In seconds since 1970.
    pub last: Option<u64>,
    pub next: Option<u64>,
}

/// Someone this PC is connected to for a torrent.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Peer {
    pub address: SocketAddr,
    /// Has the whole torrent. Others are still downloading it.
    pub seeding: bool,
    pub progress: f32,
    pub client: String,
    pub down: u64,
    pub up: u64,
    pub received: u64,
    pub sent: u64,
    /// `None` while there is no IP data.
    pub details: Option<Details>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub enum Health {
    #[default]
    Starting,
    Running,
    Failed(String),
}

/// Bytes received from and sent to other people.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub down: u64,
    pub up: u64,
}

impl std::ops::Add for Usage {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            down: self.down.saturating_add(other.down),
            up: self.up.saturating_add(other.up),
        }
    }
}

/// This PC, as the peers of the watched torrent see it.
#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Me {
    /// Empty when Teal doesn't tell.
    pub program: String,
    /// The part of the torrent that peers know about.
    pub progress: f32,
    /// From the address that peers report. None until enough of them did.
    pub details: Option<Details>,
}

/// A closer look at one torrent.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub torrent: String,
    pub peers: Arc<Vec<Peer>>,
    pub me: Me,
    pub peer_files: Option<(SocketAddr, Vec<u64>)>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct Snapshot {
    /// Since Teal was started.
    pub session: Usage,
    pub all_time: Usage,
    pub health: Health,
    pub torrents: Vec<Torrent>,
    /// The torrent that `peers` belongs to.
    pub watched: Option<String>,
    pub peers: Arc<Vec<Peer>>,
    pub me: Me,
    /// How many bytes of each file the watched peer has.
    pub peer_files: Option<(SocketAddr, Vec<u64>)>,
    /// The same for those who look in a browser, by their number.
    #[serde(skip)]
    pub views: HashMap<u64, View>,
    /// The latest mistakes, numbered.
    #[serde(skip)]
    pub problems: VecDeque<(u64, String)>,
    pub geo: GeoState,
    /// How many computers the public peer search knows. `None` when it is off.
    pub search: Option<usize>,
    /// The magnet link that the viewer adds now.
    pub lookup: Option<Lookup>,
}

/// The search for the file list of a magnet link.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct Lookup {
    pub seconds: u64,
    /// Peers with different addresses.
    pub found: u32,
    pub answered: u32,
    pub connected: u32,
    pub failed: u32,
    /// How much of the list has arrived.
    pub percent: u32,
    pub trackers: u32,
    pub trackers_working: u32,
    /// Those that refused, or could not be reached.
    pub trackers_failed: u32,
    /// The highest number that a tracker gave. `None` when none of them told.
    pub seeders: Option<u32>,
}

impl Lookup {
    /// Before this, silence means little.
    const PATIENCE: u64 = 30;

    pub fn peers_text(&self) -> String {
        match (self.found, self.answered) {
            (0, _) => "No peers found yet".into(),
            (found, 0) => format!("{}, none answered yet", count(found, "peer")),
            (found, answered) => format!("{}, {answered} answered", count(found, "peer")),
        }
    }

    pub fn trackers_text(&self) -> Option<String> {
        let all = count(self.trackers, "tracker");
        Some(match (self.trackers, self.trackers_working) {
            (0, _) => return None,
            (_, 0) if self.trackers_failed == self.trackers => format!("{all}, none works"),
            (_, 0) => format!("{all}, none answered yet"),
            (_, working) => {
                let who = match self.seeders {
                    None => String::new(),
                    Some(0) => ", nobody has the whole torrent".into(),
                    Some(1) => ", 1 person has the whole torrent".into(),
                    Some(n) => format!(", {n} people have the whole torrent"),
                };
                format!("{all}, {working} answered{who}")
            }
        })
    }

    /// What this means, and whether it looks bad.
    pub fn verdict(&self) -> Option<(&'static str, bool)> {
        let known = self.seeders.is_some_and(|n| n > 0);
        Some(match self {
            l if l.percent > 0 => ("The file list is arriving.", false),
            l if l.connected > 0 => ("Connected. Waiting for the file list.", false),
            l if l.seconds < Self::PATIENCE => return None,
            _ if known => (
                "This torrent is alive, but the peers are hard to reach. Waiting can help.",
                false,
            ),
            l if l.answered > 0 => ("Peers answered, but none of them had the file list.", true),
            l if l.found > 0 => ("Nobody answers. This torrent may be dead.", true),
            _ => (
                "Nobody seems to share this torrent. It is probably dead.",
                true,
            ),
        })
    }

    /// When the time is up, or everybody was asked.
    pub fn gave_up(&self) -> String {
        let end = match self {
            l if l.found == 0 => "No peers were found, so this torrent is probably dead.",
            l if l.answered == 0 => "None of the peers answered, so this torrent may be dead.",
            _ => "Peers answered, but none of them sent it.",
        };
        format!("Teal did not get the file list. {end}")
    }
}

fn count(n: u32, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Turns the choices from the add dialog into checked paths.
pub fn plan(
    review: &Review,
    download_dir: &Path,
    folder: Option<String>,
    paths: Vec<String>,
    wanted: Vec<usize>,
) -> Result<Layout> {
    ensure!(
        paths.len() == review.files.len(),
        "The file list is incomplete."
    );
    ensure!(
        folder.is_some() == review.folder.is_some(),
        "This torrent needs a folder name."
    );
    ensure!(
        full_path(download_dir),
        "Choose a full folder path, such as {}.",
        EXAMPLE_FOLDER
    );
    let wanted: Vec<usize> = wanted
        .into_iter()
        .filter(|i| review.files.get(*i).is_some_and(|f| !f.padding))
        .collect();
    ensure!(!wanted.is_empty(), "Choose at least one file to download.");
    if let Some(folder) = &folder {
        safety::check_name(folder)?;
    }
    safety::check_paths(
        paths
            .iter()
            .zip(&review.files)
            .filter(|(_, f)| !f.padding)
            .map(|(p, _)| p.as_str()),
    )?;
    Ok(Layout {
        title: folder.clone().unwrap_or_else(|| paths[0].clone()),
        root: folder.map_or_else(|| download_dir.to_owned(), |f| download_dir.join(f)),
        paths,
        wanted,
        ..Default::default()
    })
}
/// When sharing a finished torrent ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Ratio {
    #[default]
    AsInSettings,
    NoLimit,
    At(f32),
}

/// How one torrent is laid out on disk, and what the user chose for it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Layout {
    pub title: String,
    pub root: PathBuf,
    /// Path of each file under `root`, in torrent order.
    pub paths: Vec<String>,
    pub wanted: Vec<usize>,
    /// Set while files move after a changed choice. `wanted` then holds the old and new files.
    #[serde(default)]
    pub moving: bool,
    #[serde(default)]
    pub ratio: Ratio,
    /// Where the files are while the torrent is unfinished, if that is not `root`.
    #[serde(default)]
    pub temp: Option<PathBuf>,
    #[serde(default)]
    pub temp_choice: Temp,
    /// The torrent was complete before, so it never goes back to the temporary folder.
    #[serde(default)]
    pub settled: bool,
    /// Set during a move: how the layout will be afterwards.
    #[serde(default)]
    pub going: Option<Box<Layout>>,
    /// Set after a copy to another drive: the originals that must still be deleted.
    #[serde(default)]
    pub leftover: Option<Box<Layout>>,
    /// Which torrents download first when there are more than the settings allow.
    #[serde(default)]
    pub priority: Priority,
    /// Teal paused the torrent until it is its turn.
    #[serde(default)]
    pub queued: bool,
    /// For each file. Empty while all are normal.
    #[serde(default)]
    pub file_priority: Vec<Priority>,
    /// Teal paused the torrent for a move, not the user.
    #[serde(default)]
    pub resume: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Priority {
    High,
    #[default]
    Normal,
    Low,
}

impl Priority {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::High, "High"),
        (Self::Normal, "Normal"),
        (Self::Low, "Low"),
    ];
}

/// Where the files of a torrent are while it is unfinished.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Temp {
    #[default]
    AsInSettings,
    /// In their final folder.
    Off,
    At(PathBuf),
}

impl Layout {
    pub fn file_ranks(&self) -> Vec<i8> {
        self.file_priority.iter().map(|p| *p as i8 - 1).collect()
    }

    /// The folder that has the files now.
    pub fn place(&self) -> &Path {
        self.temp.as_deref().unwrap_or(&self.root)
    }

    /// Takes over where the files are, and their names.
    pub fn take_place(&mut self, from: Layout) {
        (self.title, self.root, self.temp) = (from.title, from.root, from.temp);
        self.paths = from.paths;
        (self.going, self.leftover) = (None, None);
    }

    /// The chosen download folder, and the name of the torrent's own folder in it.
    pub fn dir(&self) -> (&Path, Option<&str>) {
        let own = self.root.file_name().and_then(|n| n.to_str());
        let single = self.paths.len() == 1 && self.paths[0] == self.title;
        match (own, self.root.parent()) {
            (Some(own), Some(parent)) if own == self.title && !single => (parent, Some(own)),
            _ => (&self.root, None),
        }
    }

    /// Pieces can span two files, so parts of an unwanted file may still arrive.
    /// They go into a neutral file that can't be opened by accident.
    pub fn on_disk(&self, id: usize) -> String {
        if self.wanted.contains(&id) {
            self.paths[id].clone()
        } else {
            skipped(id)
        }
    }
}

pub fn skipped(id: usize) -> String {
    format!(".teal-skipped\\{id}.part")
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Network {
    Vpn,
    Datacenter,
    Local,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub country: String,
    pub provider: String,
    pub network: Option<Network>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
pub enum GeoState {
    #[default]
    Off,
    Loading,
    Ready,
    Failed(String),
}

/// The interface in a browser may run on another system than Teal, so there both kinds count.
pub fn full_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let text = text.as_bytes();
    path.is_absolute()
        || cfg!(not(feature = "engine"))
            && (text.first() == Some(&b'/')
                || text.starts_with(b"\\\\")
                || text.len() > 2 && text[0].is_ascii_alphabetic() && &text[1..3] == b":\\")
}

/// Inside Teal, the parts of a file's path always have a backslash between them.
pub fn local(path: &str) -> PathBuf {
    path.split('\\').collect()
}

/// The other way around.
pub fn stored(path: &Path) -> String {
    let parts: Vec<_> = path.iter().map(|p| p.to_string_lossy()).collect();
    parts.join("\\")
}

/// Shown where a folder can be typed.
pub const EXAMPLE_FOLDER: &str = if cfg!(windows) || cfg!(not(feature = "engine")) {
    "D:\\Downloads"
} else {
    "/srv/downloads"
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_tells_dead_from_alive() {
        let bad = |l: &Lookup| l.verdict().map(|v| v.1);
        let mut l = Lookup {
            trackers: 2,
            ..Default::default()
        };
        // Too early to tell.
        assert_eq!(bad(&l), None);
        l.seconds = 30;
        assert_eq!(bad(&l), Some(true));
        assert!(l.gave_up().contains("No peers were found"));
        assert_eq!(l.trackers_text().unwrap(), "2 trackers, none answered yet");
        l.trackers_failed = 2;
        assert_eq!(l.trackers_text().unwrap(), "2 trackers, none works");
        (l.trackers_failed, l.trackers_working, l.seeders) = (1, 1, Some(0));
        assert_eq!(bad(&l), Some(true));
        assert!(l.trackers_text().unwrap().contains("nobody has"));
        // A tracker knows better than silence.
        l.seeders = Some(1);
        assert_eq!(bad(&l), Some(false));
        assert!(
            l.trackers_text()
                .unwrap()
                .ends_with("1 person has the whole torrent")
        );
        (l.seeders, l.found, l.failed) = (None, 5, 5);
        assert_eq!(l.peers_text(), "5 peers, none answered yet");
        assert_eq!(bad(&l), Some(true));
        (l.answered, l.connected) = (2, 1);
        assert_eq!(l.peers_text(), "5 peers, 2 answered");
        assert_eq!(bad(&l), Some(false));
        l.connected = 0;
        assert_eq!(bad(&l), Some(true));
    }
}
