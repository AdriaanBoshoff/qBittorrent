//! Runs the BitTorrent library on its own threads. The interface sends it
//! commands and reads a snapshot of the torrents.

use crate::{
    safety::{self, Review},
    settings::{self, Settings},
    storage::{Layout, Layouts, SafeStorageFactory},
};
use anyhow::{Context, Result, bail, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerOptions,
    ManagedTorrent, Session, SessionOptions, SessionPersistenceConfig, TorrentStatsState,
    api::TorrentIdOrHash, limits::LimitsConfig, storage::StorageFactoryExt,
};
use std::{
    collections::{HashMap, VecDeque},
    net::Ipv6Addr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    task::JoinHandle,
};

const MAGNET_TIMEOUT: Duration = Duration::from_secs(180);
/// Five minutes of speed history, one value per second.
pub const HISTORY: usize = 300;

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
    Pause(String),
    Resume(String),
    Remove { id: String, delete_files: bool },
    Apply(Settings),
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
    Finished,
    Error,
}

#[derive(Clone, Debug)]
pub struct FileRow {
    pub path: String,
    pub len: u64,
    pub wanted: bool,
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
    pub peers: usize,
    pub private: bool,
    pub folder: PathBuf,
    pub files: Arc<Vec<FileRow>>,
    pub file_have: Vec<u64>,
    pub history: VecDeque<u64>,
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

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Health {
    #[default]
    Starting,
    Running,
    Failed(String),
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub health: Health,
    pub torrents: Vec<Torrent>,
}

pub struct Engine {
    commands: UnboundedSender<Command>,
    pub events: mpsc::Receiver<Event>,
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
        let (commands, rx) = unbounded_channel();
        let (events_tx, events) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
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
                runtime.block_on(run(data_dir, settings, rx, out));
                runtime.shutdown_timeout(Duration::from_secs(3));
            })?;
        Ok(Self {
            commands,
            events,
            snapshot,
            thread: Some(thread),
        })
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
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
) -> Result<Arc<Session>> {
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
            dht: s.discovery.then_some(DhtSessionConfig {
                persistence: None,
                ..Default::default()
            }),
            disable_local_service_discovery: !s.discovery,
            fastresume: true,
            persistence: Some(SessionPersistenceConfig::Json {
                folder: Some(data_dir.join("session")),
            }),
            listen: Some(ListenerOptions {
                listen_addr: (Ipv6Addr::UNSPECIFIED, s.port).into(),
                enable_upnp_port_forwarding: s.open_port,
                ..Default::default()
            }),
            // A unique name would make this client easy to follow between swarms, so
            // peers see the same library name as many others, without a version.
            client_name_and_version: Some("rqbit".into()),
            peer_id: Some(librqbit::generate_azereus_style(*b"rQ", (0, 0, 0, 0))),
            ratelimits: limits(s),
            blocklist_url,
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

/// Upload totals survive restarts; the library only counts the current run.
#[derive(Default)]
struct Totals {
    total: HashMap<String, u64>,
    last: HashMap<String, u64>,
}

impl Totals {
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
    mut commands: UnboundedReceiver<Command>,
    out: Output,
) {
    let totals_file = data_dir.join("uploaded.json");
    let mut totals = Totals {
        total: settings::load(&totals_file).unwrap_or_default(),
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

    loop {
        out.health(Health::Starting);
        totals.last.clear();
        let session = match open_session(&data_dir, &settings, layouts.clone()).await {
            Ok(session) => session,
            Err(e) => {
                out.health(Health::Failed(explain(e)));
                // Offline until the settings change.
                loop {
                    match commands.recv().await {
                        Some(Command::Apply(new)) => {
                            settings = new;
                            break;
                        }
                        None | Some(Command::Stop) => return,
                        Some(Command::CancelReview) => {}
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
            history: HashMap::new(),
        };
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ticks = 0u32;
        let restart = loop {
            tokio::select! {
                _ = tick.tick() => {
                    worker.refresh(&mut totals, true).await;
                    ticks += 1;
                    if ticks % 30 == 0 {
                        let _ = settings::save(&totals_file, &totals.total);
                    }
                }
                command = commands.recv() => match command {
                    None | Some(Command::Stop) => break false,
                    Some(Command::Apply(new)) => {
                        let only_live = Settings {
                            down_limit: new.down_limit,
                            up_limit: new.up_limit,
                            seed_when_done: new.seed_when_done,
                            ..settings.clone()
                        } == new;
                        settings = new.clone();
                        if !only_live {
                            break true;
                        }
                        let l = limits(&new);
                        worker.session.ratelimits.set_download_bps(l.download_bps);
                        worker.session.ratelimits.set_upload_bps(l.upload_bps);
                        worker.settings = new;
                    }
                    Some(command) => {
                        worker.handle(command, &mut totals).await;
                        worker.refresh(&mut totals, false).await;
                    }
                }
            }
        };
        worker.cancel_review();
        worker.refresh(&mut totals, false).await;
        let _ = settings::save(&totals_file, &totals.total);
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
    history: HashMap<String, VecDeque<u64>>,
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
            Command::Pause(id) => match self.find(&id) {
                Ok(t) => self.session.pause(&t).await,
                Err(e) => Err(e),
            },
            Command::Resume(id) => match self.find(&id) {
                Ok(t) => self.session.unpause(&t).await,
                Err(e) => Err(e),
            },
            Command::Remove { id, delete_files } => self.remove(&id, delete_files, totals).await,
            Command::Apply(_) | Command::Stop => Ok(()),
        };
        if let Err(e) = result {
            self.out.event(Event::Problem(explain(e)));
        }
    }

    fn not_added_yet(&self, review: Review) -> Result<Review> {
        ensure!(
            self.find(&review.info_hash).is_err(),
            "\"{}\" is already in your list.",
            review.name
        );
        Ok(review)
    }

    fn review_magnet(&mut self, link: String) {
        self.cancel_review();
        let magnet = match safety::review_magnet(&link) {
            Ok(m) if self.find(&m.info_hash).is_ok() => {
                return self.out.event(Event::Reviewed(Err(
                    "This torrent is already in your list.".into(),
                )));
            }
            Ok(m) => m,
            Err(e) => return self.out.event(Event::Reviewed(Err(explain(e)))),
        };
        let (session, out) = (self.session.clone(), self.out.clone());
        let first_peers = self.settings.first_peers.clone();
        self.review = Some(tokio::spawn(async move {
            // Fetches the file list only. Nothing is written to disk.
            let options = AddTorrentOptions {
                list_only: true,
                initial_peers: Some(first_peers),
                ..Default::default()
            };
            let fetch = session.add_torrent(AddTorrent::from_url(magnet.link), Some(options));
            let review = match tokio::time::timeout(MAGNET_TIMEOUT, fetch).await {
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
            };
            out.event(Event::Reviewed(review));
        }));
    }

    async fn add(&mut self, new: NewTorrent) -> Result<String> {
        let review = self.not_added_yet(new.review)?;
        let layout = plan(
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

    async fn remove(&mut self, id: &str, delete_files: bool, totals: &mut Totals) -> Result<()> {
        let torrent = self.find(id)?;
        let result = self
            .session
            .delete(TorrentIdOrHash::Id(torrent.id()), delete_files)
            .await;
        if self.find(id).is_err() {
            totals.total.remove(id);
            totals.last.remove(id);
            self.files.remove(id);
            self.history.remove(id);
            self.layouts.set(id, None)?;
        }
        result
    }

    async fn refresh(&mut self, totals: &mut Totals, record: bool) {
        let mut rows = Vec::new();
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
            if status == Status::Seeding && !self.settings.seed_when_done {
                match self.session.pause(&t).await {
                    Ok(()) => status = Status::Finished,
                    Err(e) => self.out.event(Event::Problem(explain(e))),
                }
            }
            let uploaded = match &stats.live {
                Some(_) => totals.update(&id, stats.uploaded_bytes),
                None => {
                    totals.last.remove(&id);
                    totals.total.get(&id).copied().unwrap_or(0)
                }
            };
            let layout = self.layouts.get(&id);
            let files = match self.files.get(&id) {
                Some(files) => files.clone(),
                None => {
                    let files = Arc::new(file_rows(&t, layout.as_ref()));
                    self.files.insert(id.clone(), files.clone());
                    files
                }
            };
            let (down, up, peers) = stats.live.as_ref().map_or((0, 0, 0), |l| {
                (
                    l.download_speed.as_bytes(),
                    l.upload_speed.as_bytes(),
                    l.snapshot.peer_stats.live as usize,
                )
            });
            let history = self.history.entry(id.clone()).or_default();
            if record {
                history.push_back(down);
                if history.len() > HISTORY {
                    history.pop_front();
                }
            }
            rows.push((
                t.id(),
                Torrent {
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
                    peers,
                    private: t.with_metadata(|m| m.info.info().private).unwrap_or(false),
                    folder: t.output_folder().to_owned(),
                    files,
                    file_have: stats.file_progress,
                    history: history.clone(),
                },
            ));
        }
        rows.sort_by_key(|(order, _)| std::cmp::Reverse(*order));
        self.out.snapshot.lock().unwrap().torrents = rows.into_iter().map(|(_, t)| t).collect();
        (self.out.wake)();
    }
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
    })
}
