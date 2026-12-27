use std::collections::HashSet;
use std::net::SocketAddr;
use std::net::SocketAddrV4;
use std::net::SocketAddrV6;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context;
use anyhow::bail;
use futures::StreamExt;
use futures::stream::BoxStream;
use futures::stream::FuturesUnordered;
use parking_lot::Mutex;
use tracing::Instrument;
use tracing::debug;
use tracing::trace;
use tracing::trace_span;
use url::Url;

use crate::board::Answer;
use crate::board::TrackerBoard;
use crate::tracker_comms_http;
use crate::tracker_comms_http::TrackerRequestEvent as Event;
use crate::tracker_comms_udp;
use crate::tracker_comms_udp::UdpTrackerClient;
use librqbit_core::hash_id::Id20;

pub struct TrackerComms {
    info_hash: Id20,
    peer_id: Id20,
    stats: Box<dyn TorrentStatsProvider>,
    force_tracker_interval: Option<Duration>,
    tx: Sender,
    // This MUST be set as trackers don't work with 0 port.
    announce_port: u16,
    reqwest_client: reqwest::Client,
    key: u32,
    board: Arc<TrackerBoard>,
    udp_client: UdpTrackerClient,
    seen: Mutex<Seen>,
}

/// The totals must stay right after the torrent stopped, when `stats` has none.
#[derive(Default)]
struct Seen {
    downloaded_at_start: Option<u64>,
    last: TrackerCommsStats,
    /// Trackers that know about this download.
    started: HashSet<Url>,
}

/// A tracker never needs more than this for its answer.
const MAX_ANSWER: usize = 2 << 20;
const PATIENCE: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(5);

static GOODBYES: AtomicUsize = AtomicUsize::new(0);

/// How many trackers are still being told that a torrent stopped.
pub fn pending_goodbyes() -> usize {
    GOODBYES.load(Ordering::Acquire)
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum TrackerCommsStatsState {
    #[default]
    None,
    Initializing,
    Paused,
    Live,
}

#[derive(Clone, Default)]
pub struct TrackerCommsStats {
    pub uploaded_bytes: u64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub torrent_state: TrackerCommsStatsState,
}

impl TrackerCommsStats {
    pub fn get_left_to_download_bytes(&self) -> u64 {
        let total = self.total_bytes;
        let down = self.downloaded_bytes;
        if total == 0 {
            // The size is not known yet. Zero would mean that this PC has everything.
            return 16 * 1024;
        }
        if total >= down {
            return total - down;
        }
        0
    }

    pub fn is_completed(&self) -> bool {
        self.total_bytes > 0 && self.downloaded_bytes >= self.total_bytes
    }
}

pub trait TorrentStatsProvider: Send + Sync {
    fn get(&self) -> TrackerCommsStats;
}

impl TorrentStatsProvider for () {
    fn get(&self) -> TrackerCommsStats {
        Default::default()
    }
}

type Sender = tokio::sync::mpsc::Sender<SocketAddr>;

enum SupportedTracker {
    Udp(Url),
    Http(Url),
}

impl SupportedTracker {
    fn url(&self) -> &Url {
        match self {
            Self::Udp(u) | Self::Http(u) => u,
        }
    }
}

impl std::fmt::Debug for SupportedTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SupportedTracker::Udp(u) => std::fmt::Display::fmt(u, f),
            SupportedTracker::Http(u) => std::fmt::Display::fmt(u, f),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum UdpTrackerResolveResult {
    One(SocketAddr),
    Two(SocketAddrV4, SocketAddrV6),
}

async fn udp_tracker_to_socket_addrs(
    host: url::Host<&str>,
    port: u16,
) -> anyhow::Result<UdpTrackerResolveResult> {
    let res = match host {
        url::Host::Domain(name) => {
            // Use the first IPv4 and the first IPv6 addresses only.

            let mut v4: Option<SocketAddrV4> = None;
            let mut v6: Option<SocketAddrV6> = None;
            for addr in tokio::net::lookup_host((name, port))
                .await
                .with_context(|| format!("error looking up hostname {name}"))?
            {
                match (v4, v6, addr) {
                    (None, _, SocketAddr::V4(addr)) => v4 = Some(addr),
                    (_, None, SocketAddr::V6(addr)) => v6 = Some(addr),
                    _ => continue,
                }
            }
            let res = match (v4, v6) {
                (Some(v4), Some(v6)) => UdpTrackerResolveResult::Two(v4, v6),
                (Some(v4), None) => UdpTrackerResolveResult::One(v4.into()),
                (None, Some(v6)) => UdpTrackerResolveResult::One(v6.into()),
                _ => anyhow::bail!("zero addresses returned looking up {name}"),
            };
            trace!(?res, "resolved");
            res
        }
        url::Host::Ipv4(addr) => UdpTrackerResolveResult::One((addr, port).into()),
        url::Host::Ipv6(addr) => UdpTrackerResolveResult::One((addr, port).into()),
    };
    Ok(res)
}

impl TrackerComms {
    // TODO: fix too many args
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        info_hash: Id20,
        peer_id: Id20,
        trackers: HashSet<Url>,
        stats: Box<dyn TorrentStatsProvider>,
        force_interval: Option<Duration>,
        announce_port: u16,
        reqwest_client: reqwest::Client,
        udp_client: UdpTrackerClient,
        board: Arc<TrackerBoard>,
    ) -> Option<BoxStream<'static, SocketAddr>> {
        let trackers = trackers
            .into_iter()
            .filter_map(|t| match t.scheme() {
                "http" | "https" => Some(SupportedTracker::Http(t)),
                "udp" => Some(SupportedTracker::Udp(t)),
                _ => {
                    debug!("unsupported tracker URL: {}", t);
                    None
                }
            })
            .collect::<Vec<_>>();
        if trackers.is_empty() {
            debug!(?info_hash, "trackers list is empty");
            return None;
        }

        tracing::trace!(?trackers);

        let (tx, mut rx) = tokio::sync::mpsc::channel::<SocketAddr>(16);

        let s = async_stream::stream! {
            use futures::StreamExt;
            let comms = Goodbye(Arc::new(Self {
                info_hash,
                peer_id,
                stats,
                force_tracker_interval: force_interval,
                tx,
                announce_port,
                reqwest_client,
                key: rand::random(),
                board,
                udp_client,
                seen: Default::default(),
            }));
            let mut futures = FuturesUnordered::new();
            for tracker in trackers {
                futures.push(comms.0.monitor(tracker))
            }
            while !(futures.is_empty()) {
                tokio::select! {
                    addr = rx.recv() => {
                        if let Some(addr) = addr {
                            yield addr;
                        }
                    }
                    e = futures.next(), if !futures.is_empty() => {
                        if let Some(Err(e)) = e {
                            debug!("error: {e}");
                        }
                    }
                }
            }
        };

        Some(s.boxed())
    }

    fn stats(&self) -> TrackerCommsStats {
        let now = self.stats.get();
        let mut seen = self.seen.lock();
        if now.torrent_state == TrackerCommsStatsState::Live {
            seen.downloaded_at_start.get_or_insert(now.downloaded_bytes);
            seen.last = now;
        }
        seen.last.clone()
    }

    /// Only what arrived since this start, as trackers expect.
    fn downloaded(&self, stats: &TrackerCommsStats) -> u64 {
        let before = self.seen.lock().downloaded_at_start.unwrap_or(0);
        stats.downloaded_bytes.saturating_sub(before)
    }

    async fn monitor(&self, tracker: SupportedTracker) -> anyhow::Result<()> {
        let url = tracker.url().clone();
        let mut event = Some(Event::Started);
        let mut failures = 0u32;
        let mut complete = false;
        loop {
            self.board.asking(&url);
            let stats = self.stats();
            if event.is_some() {
                complete = stats.is_completed();
            }
            let result = tokio::time::timeout(PATIENCE, self.ask(&tracker, event, &stats))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer")));
            match result {
                Ok(answer) => {
                    failures = 0;
                    event = None;
                    self.seen.lock().started.insert(url.clone());
                    let wait = self.force_tracker_interval.unwrap_or(answer.interval);
                    self.board.answered(&url, &answer, wait);
                    for peer in answer.peers {
                        self.tx.send(peer).await.context("rx closed")?;
                    }
                }
                Err(e) => {
                    debug!(%url, "error calling tracker: {e:#}");
                    let wait = Duration::from_secs((10u64 << failures.min(6)).min(600));
                    failures += 1;
                    let wait = wait.mul_f32(1.0 + rand::random::<f32>() / 2.0);
                    self.board.failed(&url, format!("{e:#}"), wait);
                }
            }
            loop {
                let again = self.board.again.notified();
                let left = self
                    .board
                    .next(&url)
                    .map_or(Duration::ZERO, |n| n.saturating_duration_since(Instant::now()));
                if left.is_zero() {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep(left.min(CHECK_EVERY)) => {}
                    _ = again => {}
                }
                // Tells the tracker once, right when the download completes.
                let stats = self.stats();
                if !complete && stats.is_completed() && event.is_none() {
                    complete = true;
                    event = Some(Event::Completed);
                    break;
                }
            }
        }
    }

    async fn ask(
        &self,
        tracker: &SupportedTracker,
        event: Option<Event>,
        stats: &TrackerCommsStats,
    ) -> anyhow::Result<Answer> {
        match tracker {
            SupportedTracker::Http(url) => self.ask_http(url, event, stats).await,
            SupportedTracker::Udp(url) => self.ask_udp(url, event, stats).await,
        }
    }

    async fn ask_http(
        &self,
        tracker_url: &Url,
        event: Option<Event>,
        stats: &TrackerCommsStats,
    ) -> anyhow::Result<Answer> {
        let request = tracker_comms_http::TrackerRequest {
            info_hash: &self.info_hash,
            peer_id: &self.peer_id,
            port: self.announce_port,
            uploaded: stats.uploaded_bytes,
            downloaded: self.downloaded(stats),
            left: stats.get_left_to_download_bytes(),
            compact: true,
            no_peer_id: false,
            event,
            ip: None,
            numwant: None,
            key: Some(self.key),
            trackerid: None,
        };

        let mut url = tracker_url.clone();

        let mut queries = request.as_querystring();
        if let Some(url_query) = url.query() {
            queries.push_str(&format!("&{}", url_query));
        }
        url.set_query(Some(&queries));

        // The address can hold a personal key, so it stays out of the message.
        let mut response = self
            .reqwest_client
            .get(url)
            .send()
            .await
            .map_err(|e| e.without_url())?;
        let status = response.status();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
            if bytes.len() + chunk.len() > MAX_ANSWER {
                bail!("the answer is too long");
            }
            bytes.extend_from_slice(&chunk);
        }
        // Some trackers explain the problem together with an error status.
        if let Ok((error, _)) =
            bencode::from_bytes_with_rest::<tracker_comms_http::TrackerError>(&bytes)
        {
            bail!("the tracker says: {}", error.failure_reason)
        };
        if !status.is_success() {
            bail!("the server answered with error {status}");
        }
        let response = bencode::from_bytes_with_rest::<tracker_comms_http::TrackerResponse>(&bytes)
            .map_err(|e| {
                tracing::trace!("error deserializing TrackerResponse: {e:#}");
                anyhow::anyhow!("the answer can't be read")
            })?
            .0;
        Ok(Answer {
            interval: Duration::from_secs(response.interval.clamp(30, 86_400)),
            min_interval: response.min_interval.map(Duration::from_secs),
            seeders: response.complete.map(|n| n.min(u32::MAX as u64) as u32),
            leechers: response.incomplete.map(|n| n.min(u32::MAX as u64) as u32),
            peers: response.iter_peers().collect(),
        })
    }

    async fn ask_udp(
        &self,
        url: &Url,
        event: Option<Event>,
        stats: &TrackerCommsStats,
    ) -> anyhow::Result<Answer> {
        let host = url.host().context("the address has no host")?;
        let port = url.port().context("the address has no port")?;
        let addrs = udp_tracker_to_socket_addrs(host.clone(), port)
            .instrument(trace_span!("resolve", ?host))
            .await?;
        match addrs {
            UdpTrackerResolveResult::One(addr) => self.ask_udp_at(addr, event, stats).await,
            UdpTrackerResolveResult::Two(v4, v6) => {
                let (r4, r6) = tokio::join!(
                    self.ask_udp_at(v4.into(), event, stats),
                    self.ask_udp_at(v6.into(), event, stats)
                );
                match (r4, r6) {
                    (Ok(mut a), Ok(b)) => {
                        a.peers.extend(b.peers);
                        a.seeders = a.seeders.max(b.seeders);
                        a.leechers = a.leechers.max(b.leechers);
                        Ok(a)
                    }
                    (Ok(a), Err(_)) | (Err(_), Ok(a)) => Ok(a),
                    (Err(e), Err(_)) => Err(e),
                }
            }
        }
    }

    async fn ask_udp_at(
        &self,
        addr: SocketAddr,
        event: Option<Event>,
        stats: &TrackerCommsStats,
    ) -> anyhow::Result<Answer> {
        use tracker_comms_udp::*;

        let request = AnnounceFields {
            info_hash: self.info_hash,
            peer_id: self.peer_id,
            downloaded: self.downloaded(stats),
            left: stats.get_left_to_download_bytes(),
            uploaded: stats.uploaded_bytes,
            event: match event {
                None => EVENT_NONE,
                Some(Event::Started) => EVENT_STARTED,
                Some(Event::Stopped) => EVENT_STOPPED,
                Some(Event::Completed) => EVENT_COMPLETED,
            },
            key: self.key,
            port: self.announce_port,
        };
        let response = self
            .udp_client
            .announce(addr, request)
            .instrument(trace_span!("udp request", ?addr))
            .await?;
        trace!(len = response.addrs.len(), "received announce response");
        Ok(Answer {
            interval: Duration::from_secs(response.interval.clamp(30, 86_400) as u64),
            min_interval: None,
            seeders: Some(response.seeders),
            leechers: Some(response.leechers),
            peers: response.addrs,
        })
    }
}

/// Tells the trackers that the torrent stopped, so that they don't send others here.
struct Goodbye(Arc<TrackerComms>);

impl Drop for Goodbye {
    fn drop(&mut self) {
        let comms = self.0.clone();
        comms.board.stopped();
        let started = std::mem::take(&mut comms.seen.lock().started);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        for url in started {
            let comms = comms.clone();
            GOODBYES.fetch_add(1, Ordering::AcqRel);
            runtime.spawn(async move {
                let stats = comms.stats();
                let tracker = if url.scheme() == "udp" {
                    SupportedTracker::Udp(url)
                } else {
                    SupportedTracker::Http(url)
                };
                let goodbye = comms.ask(&tracker, Some(Event::Stopped), &stats);
                let _ = tokio::time::timeout(Duration::from_secs(5), goodbye).await;
                GOODBYES.fetch_sub(1, Ordering::AcqRel);
            });
        }
    }
}
