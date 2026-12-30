//! Teal: tells how far the search for the file list of a magnet link is.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU32, Ordering},
};

use tracker_comms::{TrackerBoard, TrackerStatus};

#[derive(Default)]
pub struct LookupProgress {
    found: AtomicU32,
    answered: AtomicU32,
    /// Answered, and then left or had nothing to give.
    left: AtomicU32,
    failed: AtomicU32,
    percent: AtomicU32,
    board: OnceLock<Arc<TrackerBoard>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LookupCounts {
    /// Different addresses.
    pub found: u32,
    /// Those that were connected at some moment.
    pub answered: u32,
    /// Those of `answered` that are gone.
    pub left: u32,
    /// Those that never answered.
    pub failed: u32,
    /// How much of the file list the best peer has sent.
    pub percent: u32,
}

impl LookupProgress {
    pub fn counts(&self) -> LookupCounts {
        let get = |n: &AtomicU32| n.load(Ordering::Relaxed);
        LookupCounts {
            found: get(&self.found),
            answered: get(&self.answered),
            left: get(&self.left),
            failed: get(&self.failed),
            percent: get(&self.percent),
        }
    }

    pub fn trackers(&self) -> Vec<TrackerStatus> {
        self.board.get().map(|b| b.rows()).unwrap_or_default()
    }

    pub(crate) fn set_board(&self, board: Arc<TrackerBoard>) {
        let _ = self.board.set(board);
    }

    pub(crate) fn found(&self) {
        self.found.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn answered(&self) {
        self.answered.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn ended(&self, had_answered: bool) {
        let count = if had_answered {
            &self.left
        } else {
            &self.failed
        };
        count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn received(&self, pieces: usize, all: usize) {
        let percent = (pieces * 100 / all.max(1)) as u32;
        self.percent.fetch_max(percent, Ordering::Relaxed);
    }
}
