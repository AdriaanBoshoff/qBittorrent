//! Runs the BitTorrent library on its own threads. The interface sends it
//! commands and reads a snapshot of the torrents.

use crate::{
    adapters,
    blocks::Blocks,
    geo::{Details, Geo, GeoState},
    history::{self, History},
    moving::{self, Progress},
    safety::{self, Review, SafeMagnet},
    settings::{self, Settings, Sharing},
    storage::{Layout, Layouts, Priority, Ratio, SafeStorageFactory, Temp},
    stream, web,
};
use anyhow::{Context, Result, bail, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, DhtSessionConfig,
    ListenerOptions, ManagedTorrent, Session, SessionOptions, SessionPersistenceConfig,
    TorrentStatsState, api::TorrentIdOrHash, limits::LimitsConfig, storage::StorageFactoryExt,
    tracker_comms,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::{Ipv6Addr, SocketAddr},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};
use tokio::{
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot,
    },
    task::JoinHandle,
};
pub use tracker_comms::TrackerState;

const MAGNET_TIMEOUT: Duration = Duration::from_secs(180);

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

pub enum Command {
    ReviewFile(PathBuf),
    ReviewMagnet(String),
    CancelReview,
    Add(Box<NewTorrent>),
    /// The same for the web panel, which gets its own answer.
    ReviewFor(String, oneshot::Sender<Result<Review, String>>),
    AddFor(Box<NewTorrent>, oneshot::Sender<Result<String, String>>),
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
    Watch(Option<String>),
    /// Says in the snapshot what one of these peers has of each file.
    WatchPeer(Option<SocketAddr>),
    Apply(Box<Settings>),
    Stop,
}

pub enum Event {
    Reviewed(Result<Review, String>),
    Added(Result<String, String>),
    Problem(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

#[derive(Clone, Debug)]
pub struct FileRow {
    pub path: String,
    pub len: u64,
    pub wanted: bool,
    pub priority: Priority,
    /// Filler between files. It is never saved or shown.
    pub padding: bool,
}

/// Files on their way to another drive.
#[derive(Clone, Debug)]
pub struct Moving {
    pub to: PathBuf,
    pub done: u64,
    pub total: u64,
}

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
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
    pub last: Option<Instant>,
    pub next: Option<Instant>,
}

fn tracker(t: tracker_comms::TrackerStatus) -> Tracker {
    let known = matches!(t.url.path(), "" | "/" | "/announce" | "/announce.php");
    let secret = !known || t.url.query().is_some() || !t.url.username().is_empty();
    let port = t.url.port().map_or(String::new(), |p| format!(":{p}"));
    let host = t.url.host_str().unwrap_or_default();
    let rest = if secret { "/…" } else { "" };
    Tracker {
        name: safety::clean(&format!("{}://{host}{port}{rest}", t.url.scheme())),
        address: t.url.to_string(),
        secret,
        state: match t.state {
            // The tracker chooses this text.
            TrackerState::Failed(why) => {
                TrackerState::Failed(safety::clean(&why).chars().take(200).collect())
            }
            other => other,
        },
        peers: t.peers,
        seeders: t.seeders,
        leechers: t.leechers,
        last: t.last,
        next: t.next,
    }
}

/// Someone this PC is connected to for a torrent.
#[derive(Clone, Debug)]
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

#[derive(Clone, Debug, Default, PartialEq)]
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
#[derive(Clone, Debug, Default)]
pub struct Me {
    /// Empty when Teal doesn't tell.
    pub program: String,
    /// The part of the torrent that peers know about.
    pub progress: f32,
    /// From the address that peers report. None until enough of them did.
    pub details: Option<Details>,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    /// Since Teal was started.
    pub session: Usage,
    pub all_time: Usage,
    pub health: Health,
    pub torrents: Vec<Torrent>,
    /// The torrent that `peers` belongs to.
    pub watched: Option<String>,
    pub peers: Vec<Peer>,
    pub me: Me,
    /// How many bytes of each file the watched peer has.
    pub peer_files: Option<(SocketAddr, Vec<u64>)>,
    pub geo: GeoState,
    /// How many computers the public peer search knows. `None` when it is off.
    pub search: Option<usize>,
}

/// Sends commands to the engine, also from another window.
#[derive(Clone)]
pub struct Link(UnboundedSender<Command>);

impl Link {
    pub fn send(&self, command: Command) {
        let _ = self.0.send(command);
    }

    /// Opens a file of a torrent for the player, finished or not.
    pub fn read(&self, id: &str, file: usize) -> (stream::Reader, stream::Open) {
        let (requests, reader, open) = stream::channel();
        self.send(Command::Read {
            id: id.to_owned(),
            file,
            requests,
        });
        (reader, open)
    }
}

pub struct Engine {
    pub link: Link,
    pub events: mpsc::Receiver<Event>,
    pub blocks: Arc<Blocks>,
    pub web: Arc<web::Server>,
    snapshot: Arc<Mutex<Snapshot>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Engine {
    /// `wake` is called whenever there is something new to show.
    pub fn start(
        data_dir: PathBuf,
        settings: Settings,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let blocks = Arc::new(Blocks::open(&data_dir));
        let used = blocks.clone();
        let (commands, rx) = unbounded_channel();
        let (events_tx, events) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
        let link = Link(commands);
        let web = web::Server::new(&data_dir, &settings, link.clone(), snapshot.clone());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(4)
            .thread_name("teal-engine")
            .build()?;
        let out = Output {
            events: events_tx,
            snapshot: snapshot.clone(),
            wake: Arc::new(wake),
        };
        let thread = std::thread::Builder::new()
            .name("teal-engine-main".into())
            .spawn(move || {
                runtime.block_on(run(data_dir, settings, used, rx, out));
                runtime.shutdown_timeout(Duration::from_secs(3));
            })?;
        Ok(Self {
            link,
            events,
            blocks,
            web: Arc::new(web),
            snapshot,
            thread: Some(thread),
        })
    }

    pub fn send(&self, command: Command) {
        if let Command::Apply(settings) = &command {
            self.web.apply(settings);
        }
        self.link.send(command);
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.lock().unwrap().clone()
    }

    pub fn stop(&mut self) {
        self.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
struct Output {
    events: mpsc::Sender<Event>,
    snapshot: Arc<Mutex<Snapshot>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Output {
    fn event(&self, event: Event) {
        let _ = self.events.send(event);
        (self.wake)();
    }

    fn waits_for_adapter(&self) -> bool {
        let health = &self.snapshot.lock().unwrap().health;
        matches!(health, Health::Failed(why) if why.contains("network adapter"))
    }

    fn health(&self, health: Health) {
        let mut s = self.snapshot.lock().unwrap();
        s.health = health;
        s.torrents.clear();
        drop(s);
        (self.wake)();
    }
}

fn explain(e: anyhow::Error) -> String {
    safety::clean(&format!("{e:#}"))
}

fn limits(s: &Settings) -> LimitsConfig {
    let bytes = |kb: u32| NonZeroU32::new(kb.saturating_mul(1000));
    LimitsConfig {
        download_bps: bytes(s.down_limit),
        upload_bps: bytes(s.up_limit),
    }
}

async fn open_session(
    data_dir: &Path,
    s: &Settings,
    layouts: Arc<Layouts>,
    blocks: Arc<Blocks>,
) -> Result<Arc<Session>> {
    if let Some(problem) = blocks.problem() {
        bail!("{problem}");
    }
    let proxy_url = s.proxy.url()?;
    let direct = proxy_url.is_none();
    let listen_ip = match &s.adapter {
        Some(name) => adapters::address(name).with_context(|| {
            format!(
                "The network adapter \"{name}\" is not connected, so Teal stays offline. \
                 It goes on by itself when the adapter is back."
            )
        })?,
        None => Ipv6Addr::UNSPECIFIED.into(),
    };
    std::fs::create_dir_all(&s.download_dir)
        .with_context(|| format!("Could not create {}", s.download_dir.display()))?;
    let blocklist_url = match &s.blocklist {
        Some(path) => {
            // Without its blocklist Teal stays offline rather than connecting unprotected.
            ensure!(
                path.is_file(),
                "The blocklist {} is missing, so Teal stayed offline.",
                path.display()
            );
            Some(
                url::Url::from_file_path(path)
                    .ok()
                    .context("The blocklist path is not valid.")?
                    .to_string(),
            )
        }
        None => None,
    };
    let session = Session::new_with_opts(
        s.download_dir.clone(),
        SessionOptions {
            // These can't use a proxy, so they would show the address of this PC.
            dht: (s.discovery && direct).then_some(DhtSessionConfig {
                persistence: None,
                ..Default::default()
            }),
            disable_local_service_discovery: !s.local_discovery || !direct,
            disable_pex: !s.peer_exchange,
            hide_percent: if s.report_less { 10 } else { 0 },
            bind_device_name: s.adapter.clone(),
            connect: Some(ConnectionOptions {
                proxy_url,
                ..Default::default()
            }),
            fastresume: true,
            persistence: Some(SessionPersistenceConfig::Json {
                folder: Some(data_dir.join("session")),
            }),
            listen: direct.then(|| ListenerOptions {
                listen_addr: (listen_ip, s.port).into(),
                enable_upnp_port_forwarding: s.open_port,
                ..Default::default()
            }),
            // A unique name would make this client easy to follow between swarms, so
            // peers see the same library name as many others, without a version.
            client_name_and_version: Some(match s.hide_program {
                true => String::new(),
                false => "rqbit".into(),
            }),
            peer_id: Some(librqbit::generate_azereus_style(*b"rQ", (0, 0, 0, 0))),
            ratelimits: limits(s),
            blocklist_url,
            blocked: Some(Arc::new(move |ip| blocks.has(ip))),
            disable_upload: s.sharing == Sharing::Never,
            default_storage_factory: Some(SafeStorageFactory(layouts).boxed()),
            ..Default::default()
        },
    )
    .await?;
    if s.blocklist.is_some() && session.blocklist.len() == 0 {
        session.stop().await;
        bail!("The blocklist has no address ranges Teal can read, so Teal stayed offline.");
    }
    Ok(session)
}

const UPLOADED: &str = "uploaded.json";
const USAGE: &str = "usage.json";
const HISTORY: &str = "history.json";

/// Upload totals survive restarts; the library only counts the current run.
#[derive(Default)]
struct Totals {
    total: HashMap<String, u64>,
    last: HashMap<String, u64>,
    /// Everything before this start of Teal.
    before: Usage,
    /// This start, without the library session that runs now.
    earlier: Usage,
    now: Usage,
    history: HashMap<String, Arc<History>>,
}

impl Totals {
    fn session(&self) -> Usage {
        self.earlier + self.now
    }

    fn all_time(&self) -> Usage {
        self.before + self.session()
    }

    /// The library starts counting from zero again.
    fn new_session(&mut self) {
        self.last.clear();
        self.earlier = self.session();
        self.now = Usage::default();
    }

    fn save(&self, data_dir: &Path) {
        let _ = settings::save(&data_dir.join(UPLOADED), &self.total);
        let _ = settings::save(&data_dir.join(USAGE), &self.all_time());
    }

    fn save_history(&self, data_dir: &Path) {
        let _ = settings::save(&data_dir.join(HISTORY), &self.history);
    }

    fn update(&mut self, id: &str, now: u64) -> u64 {
        let last = self.last.insert(id.to_owned(), now).unwrap_or(0);
        let total = self.total.entry(id.to_owned()).or_default();
        *total += if now >= last { now - last } else { now };
        *total
    }
}

async fn run(
    data_dir: PathBuf,
    mut settings: Settings,
    blocks: Arc<Blocks>,
    mut commands: UnboundedReceiver<Command>,
    out: Output,
) {
    let total: HashMap<String, u64> = settings::load(&data_dir.join(UPLOADED)).unwrap_or_default();
    let usage_file = data_dir.join(USAGE);
    let before = if usage_file.exists() {
        settings::load(&usage_file).unwrap_or_default()
    } else {
        // Older versions only counted uploads.
        Usage {
            down: 0,
            up: total.values().sum(),
        }
    };
    let mut totals = Totals {
        total,
        before,
        history: settings::load(&data_dir.join(HISTORY)).unwrap_or_default(),
        ..Default::default()
    };
    let layouts = match Layouts::open(data_dir.join("layouts.json")) {
        Ok(l) => l,
        Err(e) => {
            out.health(Health::Failed(explain(e)));
            while !matches!(commands.recv().await, None | Some(Command::Stop)) {}
            return;
        }
    };

    let mut geo = Geo::new(data_dir.join("ip-details"));
    geo.turn(settings.ip_details);
    let mut watched = None;

    loop {
        out.health(Health::Starting);
        totals.new_session();
        moving::recover(&layouts);
        let session = open_session(&data_dir, &settings, layouts.clone(), blocks.clone());
        let session = match session.await {
            Ok(session) => session,
            Err(e) => {
                out.health(Health::Failed(explain(e)));
                // Offline until the settings change.
                loop {
                    let command = tokio::select! {
                        command = commands.recv() => command,
                        _ = tokio::time::sleep(Duration::from_secs(5)) => {
                            let adapter = settings.adapter.as_deref();
                            if out.waits_for_adapter() && adapter.and_then(adapters::address).is_some() {
                                break;
                            }
                            continue;
                        }
                    };
                    match command {
                        Some(Command::Apply(new)) => {
                            let new = *new;
                            geo.turn(new.ip_details);
                            settings = new;
                            break;
                        }
                        None | Some(Command::Stop) => return,
                        Some(Command::CancelReview) => {}
                        Some(Command::Watch(id)) => watched = id,
                        // The web panel hears that its answer won't come.
                        Some(
                            Command::WatchPeer(_) | Command::ReviewFor(..) | Command::AddFor(..),
                        ) => {}
                        Some(Command::ReviewFile(_) | Command::ReviewMagnet(_)) => {
                            out.event(Event::Reviewed(Err(
                                "Teal is offline. Check the settings first.".into(),
                            )))
                        }
                        Some(_) => out.event(Event::Problem("Teal is offline.".into())),
                    }
                }
                continue;
            }
        };
        out.snapshot.lock().unwrap().health = Health::Running;

        let mut worker = Worker {
            session,
            settings: settings.clone(),
            layouts: layouts.clone(),
            out: out.clone(),
            review: None,
            files: HashMap::new(),
            moves: HashMap::new(),
            failed: HashSet::new(),
            last_data: HashMap::new(),
            watched: watched.clone(),
            watched_peer: None,
            traffic: HashMap::new(),
        };
        out.snapshot.lock().unwrap().geo = geo.state();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ticks = 0u32;
        let mut blocked = blocks.version();
        let own_address = settings.adapter.as_deref().and_then(adapters::address);
        let restart = loop {
            tokio::select! {
                           _ = tick.tick() => {
                               if blocked != blocks.version() {
                                   blocked = blocks.version();
                                   worker.torrents().iter().for_each(|t| t.disconnect_blocked());
                               }
                               if let Some(name) = &settings.adapter
                                   && adapters::address(name) != own_address
                               {
                                   break true;
                               }
                               worker.refresh(&mut totals, &geo, true).await;
                               ticks += 1;
                               if ticks % 30 == 0 {
                                   totals.save(&data_dir);
                               }
                               if ticks % 300 == 0 {
                                   totals.save_history(&data_dir);
                               }
                           }
                           command = commands.recv() => match command {
                               None | Some(Command::Stop) => break false,
                               Some(Command::Apply(new)) => {
            let new = *new;
                                   let only_live = Settings {
                                       down_limit: new.down_limit,
                                       up_limit: new.up_limit,
                                       // Turning all uploads on or off needs a new session.
                                       sharing: if settings.sharing == Sharing::Never
                                           || new.sharing == Sharing::Never
                                       {
                                           settings.sharing
                                       } else {
                                           new.sharing
                                       },
                                       web: new.web.clone(),
                                       temp_dir: new.temp_dir.clone(),
                                       max_downloads: new.max_downloads,
                                       stop_at_ratio: new.stop_at_ratio,
                                       ratio: new.ratio,
                                       ip_details: new.ip_details,
                                       close_to_tray: new.close_to_tray,
                                       ..settings.clone()
                                   } == new;
                                   settings = new.clone();
                                   geo.turn(new.ip_details);
                                   if !only_live {
                                       break true;
                                   }
                                   let l = limits(&new);
                                   worker.session.ratelimits.set_download_bps(l.download_bps);
                                   worker.session.ratelimits.set_upload_bps(l.upload_bps);
                                   worker.settings = new;
                                   worker.failed.clear();
                               }
                               Some(Command::Watch(id)) => {
                                   if watched != id {
                                       watched = id;
                                       worker.watched = watched.clone();
                                       worker.traffic.clear();
                                       worker.refresh(&mut totals, &geo, false).await;
                                   }
                               }
                               Some(command) => {
                                   worker.handle(command, &mut totals).await;
                                   worker.refresh(&mut totals, &geo, false).await;
                               }
                           }
                       }
        };
        worker.cancel_review();
        worker.stop_moves().await;
        worker.refresh(&mut totals, &geo, false).await;
        totals.save(&data_dir);
        totals.save_history(&data_dir);
        worker.session.stop().await;
        if !restart {
            return;
        }
    }
}

struct Worker {
    session: Arc<Session>,
    settings: Settings,
    layouts: Arc<Layouts>,
    out: Output,
    review: Option<JoinHandle<()>>,
    files: HashMap<String, Arc<Vec<FileRow>>>,
    moves: HashMap<String, Move>,
    /// Torrents that could not be moved. Teal tries again after a change.
    failed: HashSet<String>,
    /// When a downloading torrent received something, or when it started.
    last_data: HashMap<String, Instant>,

    watched: Option<String>,
    watched_peer: Option<SocketAddr>,
    /// Bytes received and sent per peer at the last tick, and the speeds since the one before.
    traffic: HashMap<SocketAddr, Traffic>,
}

/// After this time without any data a torrent does not keep others waiting.
const STALLED: Duration = Duration::from_secs(60);

/// A copy to another drive. The torrent is paused meanwhile.
struct Move {
    task: JoinHandle<Result<()>>,
    progress: Arc<Progress>,
    to: PathBuf,
    /// Go on with the torrent afterwards.
    resume: bool,
}

/// The folder of one torrent in the temporary folder. The number keeps two torrents with
/// the same name apart.
fn temp_folder(temp: &Path, title: &str, id: &str) -> PathBuf {
    let title: String = title.chars().take(100).collect();
    temp.join(format!("{} ({})", title.trim_end(), &id[..8.min(id.len())]))
}

#[derive(Clone, Copy)]
struct Traffic {
    at: Instant,
    received: u64,
    sent: u64,
    down: u64,
    up: u64,
}

impl Traffic {
    fn next(self, now: Instant, received: u64, sent: u64) -> Self {
        let seconds = now.duration_since(self.at).as_secs_f64();
        let rate = |new: u64, old: u64| (new.saturating_sub(old) as f64 / seconds) as u64;
        if seconds < 0.5 {
            return self;
        }
        // Averaged with the last value, because blocks arrive in bursts.
        Self {
            at: now,
            received,
            sent,
            down: (self.down + rate(received, self.received)) / 2,
            up: (self.up + rate(sent, self.sent)) / 2,
        }
    }
}

impl Worker {
    fn torrents(&self) -> Vec<Arc<ManagedTorrent>> {
        self.session
            .with_torrents(|all| all.map(|(_, t)| t.clone()).collect())
    }

    fn find(&self, id: &str) -> Result<Arc<ManagedTorrent>> {
        self.torrents()
            .into_iter()
            .find(|t| t.info_hash().as_string() == id)
            .context("This torrent is no longer in the list.")
    }

    fn cancel_review(&mut self) {
        if let Some(task) = self.review.take() {
            task.abort();
        }
    }

    async fn handle(&mut self, command: Command, totals: &mut Totals) {
        let result = match command {
            Command::ReviewFile(path) => {
                let review = read_torrent_file(&path).and_then(|r| self.not_added_yet(r));
                self.out.event(Event::Reviewed(review.map_err(explain)));
                Ok(())
            }
            Command::ReviewMagnet(link) => {
                self.review_magnet(link);
                Ok(())
            }
            Command::CancelReview => {
                self.cancel_review();
                Ok(())
            }
            Command::Add(new) => {
                let result = self.add(*new).await;
                self.out.event(Event::Added(result.map_err(explain)));
                Ok(())
            }
            Command::AddFor(new, reply) => {
                let _ = reply.send(self.add(*new).await.map_err(explain));
                Ok(())
            }
            Command::ReviewFor(link, reply) => {
                match self.check_magnet(&link) {
                    Ok(magnet) => {
                        let session = self.session.clone();
                        let first_peers = self.settings.first_peers.clone();
                        tokio::spawn(async move {
                            let _ = reply.send(fetch(session, magnet, first_peers).await);
                        });
                    }
                    Err(e) => {
                        let _ = reply.send(Err(explain(e)));
                    }
                }
                Ok(())
            }
            Command::Pause(id) if self.moves.contains_key(&id) => self.resume_later(&id, false),
            Command::Resume(id) if self.moves.contains_key(&id) => self.resume_later(&id, true),
            Command::Recheck(id) | Command::Select { id, .. } | Command::Rename { id, .. }
                if self.moves.contains_key(&id) =>
            {
                Err(anyhow::anyhow!("Wait until Teal has moved the files."))
            }
            Command::Pause(id) => match self.find(&id) {
                Ok(_) if self.queued(&id) => self.layouts.change(&id, |l| l.queued = false),
                Ok(t) => self.session.pause(&t).await,
                Err(e) => Err(e),
            },
            Command::Resume(id) => match self.find(&id) {
                Ok(t) => match self.why_not_share(&t, totals) {
                    None => self.session.unpause(&t).await,
                    Some(why) => Err(why),
                },
                Err(e) => Err(e),
            },
            Command::SetRatio(id, ratio) => self.layouts.change(&id, |l| l.ratio = ratio),
            Command::SetTemp(id, temp) => {
                self.failed.remove(&id);
                self.layouts.change(&id, |l| l.temp_choice = temp)
            }
            Command::SetPriority(id, p) => self.layouts.change(&id, |l| l.priority = p),
            Command::SetFilePriority {
                id,
                files,
                priority,
            } => self.set_file_priority(&id, &files, priority),
            Command::Rename {
                id,
                files,
                part,
                name,
            } => self.rename(&id, &files, part, &name),
            Command::Reannounce(id) => self.find(&id).map(|t| t.shared().board.ask_again()),
            Command::Recheck(id) => self.find(&id).and_then(|t| self.session.recheck(&t)),
            Command::Select { id, files, on } => self.select(&id, &files, on).await,
            Command::Read { id, file, requests } => self.read(&id, file, requests),
            Command::Remove { id, delete_files } => self.remove(&id, delete_files, totals).await,
            Command::WatchPeer(peer) => {
                self.watched_peer = peer;
                Ok(())
            }
            Command::Apply(_) | Command::Watch(_) | Command::Stop => Ok(()),
        };
        if let Err(e) = result {
            self.out.event(Event::Problem(explain(e)));
        }
    }

    fn rename(&mut self, id: &str, files: &[usize], part: Option<usize>, name: &str) -> Result<()> {
        let state = self.find(id)?.stats().state;
        ensure!(
            !matches!(state, TorrentStatsState::Initializing { .. }),
            "Wait until Teal has checked the files."
        );
        let layout = self.layouts.get(id);
        let layout = layout.context("The files of this torrent can't be renamed.")?;
        let new = moving::with_name(&layout, files, part, name)?;
        let done = tokio::task::block_in_place(|| moving::rename(&self.layouts, id, new))?;
        self.files.remove(id);
        ensure!(done, "This folder is a link to another drive.");
        Ok(())
    }

    fn set_file_priority(&mut self, id: &str, files: &[usize], priority: Priority) -> Result<()> {
        let torrent = self.find(id)?;
        self.layouts.change(id, |l| {
            l.file_priority.resize(l.paths.len(), Priority::Normal);
            for i in files {
                if let Some(p) = l.file_priority.get_mut(*i) {
                    *p = priority;
                }
            }
        })?;
        if let Some(layout) = self.layouts.get(id) {
            torrent.set_file_ranks(layout.file_ranks());
        }
        self.files.remove(id);
        Ok(())
    }

    fn queued(&self, id: &str) -> bool {
        self.layouts.get(id).is_some_and(|l| l.queued)
    }

    /// Lets the first torrents download and the others wait. One that receives nothing for a
    /// while goes on, but does not keep others waiting.
    async fn queue(&mut self) -> Result<()> {
        let mut list = Vec::new();
        for t in self.torrents() {
            let id = t.info_hash().as_string();
            let Some(layout) = self.layouts.get(&id) else {
                continue;
            };
            let stats = t.stats();
            let live = matches!(stats.state, TorrentStatsState::Live) && !stats.finished;
            if live {
                let down = stats.live.map_or(0, |l| l.download_speed.as_bytes());
                let last = self
                    .last_data
                    .entry(id.clone())
                    .or_insert_with(Instant::now);
                if down > 0 {
                    *last = Instant::now();
                }
            } else {
                self.last_data.remove(&id);
            }
            let waits = layout.queued && matches!(stats.state, TorrentStatsState::Paused);
            if live || waits {
                let first = waits && stats.finished;
                list.push((!first, layout.priority, t.id(), waits, id, t));
            }
        }
        list.sort_by_key(|(first, priority, order, ..)| (*first, *priority, *order));
        let mut free = match self.settings.max_downloads {
            0 => u32::MAX,
            n => n,
        };
        for (_, _, _, waits, id, t) in list {
            let slow = |at: &Instant| at.elapsed() > STALLED;
            if !waits && self.last_data.get(&id).is_some_and(slow) {
                continue;
            }
            if free > 0 {
                free -= 1;
                if waits {
                    self.layouts.change(&id, |l| l.queued = false)?;
                    self.session.unpause(&t).await?;
                }
            } else if !waits {
                self.layouts.change(&id, |l| l.queued = true)?;
                self.session.pause(&t).await?;
            }
        }
        Ok(())
    }

    fn resume_later(&mut self, id: &str, resume: bool) -> Result<()> {
        if let Some(m) = self.moves.get_mut(id) {
            m.resume = resume;
        }
        self.layouts.change(id, |l| l.resume = resume)
    }

    /// Stops copies. They start again when the torrent is back.
    async fn stop_moves(&mut self) {
        for m in self.moves.values() {
            m.progress.stop.store(true, Ordering::Relaxed);
        }
        for (id, m) in self.moves.drain() {
            if matches!(m.task.await, Ok(Ok(()))) {
                let _ = moving::go_back(&self.layouts, &id);
            }
        }
    }

    /// Where the files of an unfinished torrent belong, if that is not their final folder.
    fn temp(&self, layout: &Layout, id: &str) -> Option<PathBuf> {
        let folder = match &layout.temp_choice {
            Temp::AsInSettings => self.settings.temp_dir.as_ref()?,
            Temp::Off => return None,
            Temp::At(folder) => folder,
        };
        match &layout.temp {
            Some(now) if now.parent() == Some(folder) => Some(now.clone()),
            _ => Some(temp_folder(folder, &layout.title, id)),
        }
    }

    /// Moves the files of a torrent to where they belong now.
    async fn tend(&mut self, t: &Arc<ManagedTorrent>, id: &str) -> Result<()> {
        if let Some(m) = self.moves.get(id) {
            if !m.task.is_finished() {
                return Ok(());
            }
            let m = self.moves.remove(id).context("no move")?;
            let result = m.task.await.context("Moving the files failed")?;
            if let Err(e) = result {
                self.failed.insert(id.to_owned());
                return Err(e.context("The files could not be moved"));
            }
            if let Err(e) = t.reopen_files() {
                self.failed.insert(id.to_owned());
                moving::go_back(&self.layouts, id)?;
                return Err(e.context("The files could not be moved"));
            }
            tokio::task::block_in_place(|| moving::forget_old(&self.layouts, id))?;
        }
        let stats = t.stats();
        let live = match stats.state {
            TorrentStatsState::Live => true,
            TorrentStatsState::Paused => false,
            _ => return Ok(()),
        };
        let Some(layout) = self.layouts.get(id) else {
            return Ok(());
        };
        if stats.finished && !layout.settled {
            self.layouts.change(id, |l| l.settled = true)?;
        }
        let temp = if stats.finished || layout.settled {
            None
        } else {
            self.temp(&layout, id)
        };
        if temp != layout.temp && !self.failed.contains(id) {
            let resume = layout.resume || live;
            let new = Layout { temp, ..layout };
            let started = self.start_move(t, id, new, live, resume).await;
            if started.is_err() {
                self.failed.insert(id.to_owned());
            }
            return started.context("The files could not be moved");
        }
        if layout.resume {
            self.layouts.change(id, |l| l.resume = false)?;
            if !live {
                self.session.unpause(t).await?;
            }
        }
        Ok(())
    }

    async fn start_move(
        &mut self,
        t: &Arc<ManagedTorrent>,
        id: &str,
        new: Layout,
        live: bool,
        resume: bool,
    ) -> Result<()> {
        // Left over from an earlier move, because another program used a file.
        tokio::task::block_in_place(|| moving::forget_old(&self.layouts, id))?;
        let to = new.place().to_owned();
        if !self.settings.always_copy
            && tokio::task::block_in_place(|| moving::rename(&self.layouts, id, new.clone()))?
        {
            return Ok(());
        }
        self.layouts.change(id, |l| l.resume = resume)?;
        if live {
            self.session.pause(t).await?;
        }
        let progress = Arc::new(Progress::default());
        let (layouts, shared) = (self.layouts.clone(), progress.clone());
        let name = id.to_owned();
        let task = tokio::task::spawn_blocking(move || moving::copy(&layouts, &name, new, &shared));
        let new = Move {
            task,
            progress,
            to,
            resume,
        };
        self.moves.insert(id.to_owned(), new);
        Ok(())
    }

    fn ratio_limit(&self, rule: Ratio) -> Option<f32> {
        match rule {
            Ratio::AsInSettings => self.settings.stop_at_ratio.then_some(self.settings.ratio),
            Ratio::NoLimit => None,
            Ratio::At(limit) => Some(limit),
        }
    }

    /// A finished torrent would stop again at once, so say why.
    fn why_not_share(&self, t: &ManagedTorrent, totals: &Totals) -> Option<anyhow::Error> {
        let stats = t.stats();
        if !stats.finished || !matches!(stats.state, TorrentStatsState::Paused) {
            return None;
        }
        if self.settings.sharing != Sharing::Always {
            return Some(anyhow::anyhow!(
                "This torrent is complete, and your settings end sharing then. \
                 Change that under Settings, Sharing."
            ));
        }
        let id = t.info_hash().as_string();
        let limit = self.ratio_limit(self.layouts.get(&id)?.ratio)?;
        let uploaded = totals.total.get(&id).copied().unwrap_or(0);
        reached(uploaded, stats.total_bytes, limit).then(|| {
            anyhow::anyhow!(
                "This torrent has reached its share ratio of {limit:.1}. \
                 Right-click it and choose another sharing limit to go on."
            )
        })
    }

    fn not_added_yet(&self, review: Review) -> Result<Review> {
        ensure!(
            self.find(&review.info_hash).is_err(),
            "\"{}\" is already in your list.",
            review.name
        );
        Ok(review)
    }

    fn check_magnet(&self, link: &str) -> Result<SafeMagnet> {
        let magnet = safety::review_magnet(link)?;
        ensure!(
            self.find(&magnet.info_hash).is_err(),
            "This torrent is already in your list."
        );
        Ok(magnet)
    }

    fn review_magnet(&mut self, link: String) {
        self.cancel_review();
        let magnet = match self.check_magnet(&link) {
            Ok(m) => m,
            Err(e) => return self.out.event(Event::Reviewed(Err(explain(e)))),
        };
        let (session, out) = (self.session.clone(), self.out.clone());
        let first_peers = self.settings.first_peers.clone();
        self.review = Some(tokio::spawn(async move {
            out.event(Event::Reviewed(fetch(session, magnet, first_peers).await));
        }));
    }

    async fn add(&mut self, new: NewTorrent) -> Result<String> {
        let review = self.not_added_yet(new.review)?;
        let mut layout = plan(
            &review,
            &new.download_dir,
            new.folder,
            new.paths,
            new.wanted,
        )?;
        if !new.reuse_files {
            for id in &layout.wanted {
                let path = layout.root.join(&layout.paths[*id]);
                ensure!(
                    std::fs::symlink_metadata(&path).is_err(),
                    "{} already exists. Rename it, or choose to continue from existing files.",
                    path.display()
                );
            }
        }
        let id = review.info_hash;
        // Files that are there already are used where they are.
        layout.settled = new.reuse_files;
        if !new.reuse_files {
            layout.temp = self.temp(&layout, &id);
        }
        let options = AddTorrentOptions {
            only_files: Some(layout.wanted.clone()),
            overwrite: new.reuse_files,
            output_folder: Some(
                layout
                    .root
                    .to_str()
                    .context("The download folder's name can't be used.")?
                    .to_owned(),
            ),
            initial_peers: Some(self.settings.first_peers.clone()),
            ..Default::default()
        };
        let title = layout.title.clone();
        self.layouts.set(&id, Some(layout))?;
        match self
            .session
            .add_torrent(AddTorrent::from_bytes(review.bytes), Some(options))
            .await
        {
            Ok(_) => Ok(title),
            Err(e) => {
                let _ = self.layouts.set(&id, None);
                Err(e.context("The torrent could not be added"))
            }
        }
    }

    async fn select(&mut self, id: &str, files: &[usize], on: bool) -> Result<()> {
        let torrent = self.find(id)?;
        let stats = torrent.stats();
        ensure!(
            !matches!(stats.state, TorrentStatsState::Initializing { .. }),
            "Wait until Teal has checked the files."
        );
        let layout = self
            .layouts
            .get(id)
            .context("The files of this torrent can't be changed.")?;
        let rows = file_rows(&torrent, Some(&layout));
        let old: HashSet<usize> = layout.wanted.iter().copied().collect();
        let mut wanted = old.clone();
        for &i in files {
            let Some(row) = rows.get(i).filter(|r| !r.padding) else {
                continue;
            };
            let have = stats.file_progress.get(i).copied().unwrap_or(0);
            if on {
                wanted.insert(i);
            } else if have < row.len {
                // Finished files stay. There is nothing left to stop.
                wanted.remove(&i);
            }
        }
        if wanted == old {
            return Ok(());
        }
        ensure!(
            !wanted.is_empty(),
            "Keep at least one file selected. To stop the download, pause or remove the torrent."
        );
        let sorted = |set: &HashSet<usize>| {
            let mut list: Vec<usize> = set.iter().copied().collect();
            list.sort_unstable();
            list
        };
        self.layouts.select(id, sorted(&wanted))?;
        if let Err(e) = self.session.update_only_files(&torrent, &wanted).await {
            self.layouts.select(id, sorted(&old))?;
            return Err(e);
        }
        self.files.remove(id);
        // It had stopped because it was done, and now there is more to do.
        let stopped = matches!(stats.state, TorrentStatsState::Paused) && stats.finished;
        if stopped && !torrent.stats().finished {
            self.session.unpause(&torrent).await?;
        }
        Ok(())
    }

    fn read(&self, id: &str, file: usize, requests: stream::Requests) -> Result<()> {
        let torrent = self.find(id)?;
        // Reading a file downloads it, so a skipped one stays closed.
        let rows = file_rows(&torrent, self.layouts.get(id).as_ref());
        ensure!(
            rows.get(file).is_some_and(|f| f.wanted),
            "Select this file in the Files tab first."
        );
        tokio::spawn(stream::serve(torrent, file, requests));
        Ok(())
    }

    async fn remove(&mut self, id: &str, delete_files: bool, totals: &mut Totals) -> Result<()> {
        let torrent = self.find(id)?;
        if let Some(m) = self.moves.remove(id) {
            m.progress.stop.store(true, Ordering::Relaxed);
            if matches!(m.task.await, Ok(Ok(()))) {
                moving::go_back(&self.layouts, id)?;
            }
        }
        let result = self
            .session
            .delete(TorrentIdOrHash::Id(torrent.id()), delete_files)
            .await;
        if self.find(id).is_err() {
            totals.total.remove(id);
            totals.last.remove(id);
            self.files.remove(id);
            totals.history.remove(id);
            self.layouts.set(id, None)?;
        }
        result
    }

    async fn refresh(&mut self, totals: &mut Totals, geo: &Geo, record: bool) {
        if record && let Err(e) = self.queue().await {
            self.out.event(Event::Problem(explain(e)));
        }
        let mut rows = Vec::new();
        let mut peers_now = Vec::new();
        let mut me = Me::default();
        let mut peer_files = None;
        for t in self.torrents() {
            let id = t.info_hash().as_string();
            let stats = t.stats();
            let mut status = match stats.state {
                TorrentStatsState::Initializing { .. } => Status::Checking,
                TorrentStatsState::Live if stats.finished => Status::Seeding,
                TorrentStatsState::Live => Status::Downloading,
                TorrentStatsState::Paused if stats.finished => Status::Finished,
                TorrentStatsState::Paused => Status::Paused,
                TorrentStatsState::Error => Status::Error,
            };

            let uploaded = match &stats.live {
                Some(_) => totals.update(&id, stats.uploaded_bytes),
                None => {
                    totals.last.remove(&id);
                    totals.total.get(&id).copied().unwrap_or(0)
                }
            };
            let layout = self.layouts.get(&id);
            if status == Status::Paused && layout.as_ref().is_some_and(|l| l.queued) {
                status = Status::Queued;
            }
            let ratio_rule = layout.as_ref().map(|l| l.ratio).unwrap_or_default();
            let ratio_limit = self.ratio_limit(ratio_rule);
            let enough = ratio_limit.is_some_and(|l| reached(uploaded, stats.total_bytes, l));
            if status == Status::Seeding && (enough || self.settings.sharing != Sharing::Always) {
                match self.session.pause(&t).await {
                    Ok(()) => status = Status::Finished,
                    Err(e) => self.out.event(Event::Problem(explain(e))),
                }
            }
            if record && let Err(e) = self.tend(&t, &id).await {
                self.out.event(Event::Problem(explain(e)));
            }
            let moving = self.moves.get(&id).map(|m| {
                if m.resume {
                    status = match stats.finished {
                        true => Status::Seeding,
                        false => Status::Downloading,
                    };
                }
                Moving {
                    to: m.to.clone(),
                    done: m.progress.done.load(Ordering::Relaxed),
                    total: m.progress.total.load(Ordering::Relaxed),
                }
            });
            let layout = self.layouts.get(&id);
            if self.watched.as_ref() == Some(&id) {
                peers_now = self.peers(&t, geo);
                me = self.me(&t, geo);
                peer_files = self.peer_files(&t);
            }
            let files = match self.files.get(&id) {
                Some(files) => files.clone(),
                None => {
                    let files = Arc::new(file_rows(&t, layout.as_ref()));
                    self.files.insert(id.clone(), files.clone());
                    files
                }
            };
            let live = stats.live.as_ref();
            let down = live.map_or(0, |l| l.download_speed.as_bytes());
            let up = live.map_or(0, |l| l.upload_speed.as_bytes());
            let (mut peers, mut seeders, mut found, mut connecting) = (0, 0, 0, 0);
            if let Some(p) = live.map(|l| &l.snapshot.peer_stats) {
                (peers, seeders) = (p.live as usize, p.live_seeders as usize);
                (found, connecting) = (p.seen as usize, (p.connecting + p.queued) as usize);
            }
            let history = totals.history.entry(id.clone()).or_default();
            if record {
                Arc::make_mut(history).add(history::now(), down);
            }
            rows.push((
                t.id(),
                Torrent {
                    folder: layout
                        .as_ref()
                        .map_or(t.output_folder(), |l| l.place())
                        .to_owned(),
                    later: layout
                        .as_ref()
                        .filter(|l| l.temp.is_some())
                        .map(|l| l.root.clone()),
                    own_folder: layout.as_ref().and_then(|l| l.dir().1.map(str::to_owned)),
                    temp_choice: layout
                        .as_ref()
                        .map(|l| l.temp_choice.clone())
                        .unwrap_or_default(),
                    priority: layout.as_ref().map(|l| l.priority).unwrap_or_default(),
                    settled: layout.as_ref().is_none_or(|l| l.settled),
                    moving,
                    name: layout
                        .map(|l| l.title)
                        .unwrap_or_else(|| safety::clean(&t.name().unwrap_or_else(|| id.clone()))),
                    id,
                    status,
                    error: stats
                        .error
                        .map(|e| safety::clean(e.lines().next().unwrap_or_default())),
                    size: stats.total_bytes,
                    have: stats.progress_bytes,
                    down,
                    up,
                    uploaded,
                    ratio_rule,
                    ratio_limit,
                    peers,
                    seeders,
                    found,
                    connecting,
                    trackers: t.shared().board.rows().into_iter().map(tracker).collect(),
                    private: t.with_metadata(|m| m.info.info().private).unwrap_or(false),
                    files,
                    file_have: stats.file_progress,
                    history: history.clone(),
                },
            ));
        }
        rows.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
        let counters = self.session.stats_snapshot().counters;
        totals.now = Usage {
            down: counters.fetched_bytes,
            up: counters.uploaded_bytes,
        };
        let mut s = self.out.snapshot.lock().unwrap();
        s.session = totals.session();
        s.all_time = totals.all_time();
        s.torrents = rows.into_iter().map(|(_, t)| t).collect();
        s.peers = peers_now;
        s.me = me;
        s.peer_files = peer_files;
        s.watched = self.watched.clone();
        s.geo = geo.state();
        s.search = self.session.get_dht().map(|dht| {
            let stats = dht.stats();
            stats.routing_table_size + stats.routing_table_size_v6
        });
        drop(s);
        (self.out.wake)();
    }

    fn me(&self, t: &ManagedTorrent, geo: &Geo) -> Me {
        let pieces = t.with_metadata(|m| m.lengths().total_pieces()).unwrap_or(0);
        let reported = t.live().map_or(0, |l| l.reported_pieces());
        Me {
            program: self.session.client_name_and_version().to_owned(),
            progress: reported as f32 / pieces.max(1) as f32,
            details: self.session.own_ip().and_then(|ip| geo.look_up(ip)),
        }
    }

    fn peer_files(&self, t: &ManagedTorrent) -> Option<(SocketAddr, Vec<u64>)> {
        let peer = self.watched_peer?;
        // The library may know an IPv4 address in its IPv6 form.
        let key = self
            .traffic
            .keys()
            .find(|a| a.port() == peer.port() && a.ip().to_canonical() == peer.ip())?;
        Some((peer, t.live()?.peer_file_bytes(*key)?))
    }

    fn peers(&mut self, t: &ManagedTorrent, geo: &Geo) -> Vec<Peer> {
        let Some(live) = t.live() else {
            self.traffic.clear();
            return Vec::new();
        };
        let now = Instant::now();
        let pieces = t
            .with_metadata(|m| m.lengths().total_pieces())
            .unwrap_or(0)
            .max(1);
        let before = std::mem::take(&mut self.traffic);
        live.per_peer_stats_snapshot(Default::default())
            .peers
            .into_iter()
            .filter_map(|(address, p)| {
                let address: SocketAddr = address.parse().ok()?;
                let (received, sent) = (p.counters.fetched_bytes, p.counters.uploaded_bytes);
                let traffic = match before.get(&address) {
                    Some(old) => old.next(now, received, sent),
                    None => Traffic {
                        at: now,
                        received,
                        sent,
                        down: 0,
                        up: 0,
                    },
                };
                self.traffic.insert(address, traffic);
                let address = SocketAddr::new(address.ip().to_canonical(), address.port());
                Some(Peer {
                    address,
                    seeding: p.seeder,
                    progress: (p.pieces as f32 / pieces as f32).min(1.0),
                    // Other people choose this text, so it is cleaned and kept short.
                    client: safety::clean(&p.client_name.unwrap_or_default())
                        .chars()
                        .take(60)
                        .collect(),
                    down: traffic.down,
                    up: traffic.up,
                    received,
                    sent,
                    details: geo.look_up(address.ip()),
                })
            })
            .collect()
    }
}

/// Gets the file list of a magnet link from other people.
async fn fetch(
    session: Arc<Session>,
    magnet: SafeMagnet,
    first_peers: Vec<SocketAddr>,
) -> Result<Review, String> {
    // Fetches the file list only. Nothing is written to disk.
    let options = AddTorrentOptions {
        list_only: true,
        initial_peers: Some(first_peers),
        ..Default::default()
    };
    let fetch = session.add_torrent(AddTorrent::from_url(magnet.link), Some(options));
    match tokio::time::timeout(MAGNET_TIMEOUT, fetch).await {
        Err(_) => Err("Nobody sharing this torrent answered within 3 minutes.".into()),
        Ok(Err(e)) => Err(explain(e)),
        Ok(Ok(AddTorrentResponse::ListOnly(found))) => {
            safety::review_torrent(&found.torrent_bytes, &magnet.trackers)
                .and_then(|mut r| {
                    ensure!(
                        r.info_hash == magnet.info_hash,
                        "The torrent doesn't match its link."
                    );
                    r.dropped_trackers += magnet.dropped_trackers;
                    Ok(r)
                })
                .map_err(explain)
        }
        Ok(Ok(_)) => Err("This torrent is already in your list.".into()),
    }
}

fn reached(uploaded: u64, size: u64, limit: f32) -> bool {
    uploaded as f64 >= size as f64 * limit as f64
}

fn file_rows(t: &ManagedTorrent, layout: Option<&Layout>) -> Vec<FileRow> {
    t.with_metadata(|m| {
        m.file_infos
            .iter()
            .enumerate()
            .map(|(i, f)| FileRow {
                path: layout
                    .and_then(|l| l.paths.get(i).cloned())
                    .unwrap_or_else(|| safety::clean(&f.relative_filename.to_string_lossy())),
                len: f.len,
                priority: layout
                    .and_then(|l| l.file_priority.get(i).copied())
                    .unwrap_or_default(),
                padding: f.attrs.padding,
                wanted: !f.attrs.padding && layout.is_none_or(|l| l.wanted.contains(&i)),
            })
            .collect()
    })
    .unwrap_or_default()
}

pub fn read_torrent_file(path: &Path) -> Result<Review> {
    let shown = path.file_name().unwrap_or_default().to_string_lossy();
    let size = std::fs::metadata(path)
        .with_context(|| format!("Could not open {shown}"))?
        .len();
    ensure!(
        size <= safety::MAX_TORRENT_BYTES as u64,
        "{shown} is too large to be a torrent file."
    );
    safety::review_torrent(
        &std::fs::read(path).with_context(|| format!("Could not read {shown}"))?,
        &[],
    )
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
        download_dir.is_absolute(),
        "Choose a full folder path, such as D:\\Downloads."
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
