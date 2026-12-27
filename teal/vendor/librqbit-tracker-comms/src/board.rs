//! Added for Teal: what every tracker of a torrent answered last, and a way to ask again.

use parking_lot::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use url::Url;

/// Trackers that name no minimum are asked again at most this often.
const MIN_WAIT: Duration = Duration::from_secs(60);
const MIN_WAIT_AFTER_ERROR: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TrackerState {
    #[default]
    Waiting,
    Asking,
    Working,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct TrackerStatus {
    pub url: Url,
    pub state: TrackerState,
    /// From the last good answer.
    pub peers: Option<u32>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    /// When the tracker was asked last.
    pub last: Option<Instant>,
    pub next: Option<Instant>,
    /// Asking earlier would annoy the tracker.
    pub earliest: Option<Instant>,
}

pub(crate) struct Answer {
    pub interval: Duration,
    pub min_interval: Option<Duration>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub peers: Vec<std::net::SocketAddr>,
}

#[derive(Default)]
pub struct TrackerBoard {
    rows: Mutex<Vec<TrackerStatus>>,
    pub(crate) again: Notify,
}

impl TrackerBoard {
    pub fn new<'a>(urls: impl IntoIterator<Item = &'a Url>) -> Self {
        let mut rows: Vec<_> = urls
            .into_iter()
            .map(|url| TrackerStatus {
                url: url.clone(),
                state: TrackerState::Waiting,
                peers: None,
                seeders: None,
                leechers: None,
                last: None,
                next: None,
                earliest: None,
            })
            .collect();
        rows.sort_by(|a, b| a.url.cmp(&b.url));
        Self {
            rows: Mutex::new(rows),
            again: Notify::new(),
        }
    }

    pub fn rows(&self) -> Vec<TrackerStatus> {
        self.rows.lock().clone()
    }

    /// Asks all trackers again, each as soon as it allows it.
    pub fn ask_again(&self) {
        for row in self.rows.lock().iter_mut().filter(|r| r.next.is_some()) {
            row.next = row.next.min(row.earliest.max(Some(Instant::now())));
        }
        self.again.notify_waiters();
    }

    pub(crate) fn next(&self, url: &Url) -> Option<Instant> {
        let rows = self.rows.lock();
        rows.iter().find(|r| r.url == *url).and_then(|r| r.next)
    }

    fn change(&self, url: &Url, f: impl FnOnce(&mut TrackerStatus)) {
        if let Some(row) = self.rows.lock().iter_mut().find(|r| r.url == *url) {
            f(row);
        }
    }

    pub(crate) fn asking(&self, url: &Url) {
        self.change(url, |r| {
            r.state = TrackerState::Asking;
            r.last = Some(Instant::now());
            r.next = None;
        });
    }

    pub(crate) fn answered(&self, url: &Url, answer: &Answer, wait: Duration) {
        let now = Instant::now();
        self.change(url, |r| {
            r.state = TrackerState::Working;
            r.peers = Some(answer.peers.len() as u32);
            r.seeders = answer.seeders;
            r.leechers = answer.leechers;
            r.next = Some(now + wait);
            r.earliest = Some(now + answer.min_interval.unwrap_or(MIN_WAIT).min(wait));
        });
    }

    pub(crate) fn failed(&self, url: &Url, why: String, wait: Duration) {
        let now = Instant::now();
        self.change(url, |r| {
            r.state = TrackerState::Failed(why);
            r.next = Some(now + wait);
            r.earliest = Some(now + MIN_WAIT_AFTER_ERROR.min(wait));
        });
    }

    /// The torrent stopped, so nothing is planned anymore.
    pub(crate) fn stopped(&self) {
        for row in self.rows.lock().iter_mut() {
            row.state = TrackerState::Waiting;
            row.next = None;
        }
    }
}
