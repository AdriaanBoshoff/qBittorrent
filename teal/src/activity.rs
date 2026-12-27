//! Says in plain words what a torrent is doing, and why nothing seems to happen.

use crate::engine::{Status, Torrent, TrackerState};

pub struct Activity {
    /// Two words at most, for the list.
    pub short: &'static str,
    pub long: String,
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// `search` is true when the public peer search is on.
pub fn activity(t: &Torrent, search: bool) -> Activity {
    let is = |short, long: String| Activity { short, long };
    if let Some(m) = &t.moving {
        let share = (m.done as f64 / m.total.max(1) as f64 * 100.0) as u64;
        return is(
            "Moving files",
            format!(
                "Moving files to {}, {}% done",
                m.to.display(),
                share.min(100)
            ),
        );
    }
    match t.status {
        Status::Checking if t.have == 0 => is("Checking", "Waiting to check the files".into()),
        Status::Checking => is(
            "Checking",
            "Checking which parts of the files are already here".into(),
        ),
        Status::Paused => is("Paused", "Paused".into()),
        Status::Queued => is(
            "Queued",
            "Waiting until another download is done. A high priority puts it first".into(),
        ),
        Status::Finished => is("Finished", "Finished. Teal does not share it now.".into()),
        Status::Error => is("Error", "Stopped by an error".into()),
        Status::Downloading => downloading(t, search),
        Status::Seeding if t.up > 0 => is(
            "Sharing",
            format!("Complete. Sharing with {}", count(t.peers, "peer")),
        ),
        Status::Seeding if t.peers > 0 => is(
            "Seeding",
            format!(
                "Complete. Connected to {}, but nobody needs a part right now",
                count(t.peers, "peer")
            ),
        ),
        Status::Seeding => is("Seeding", "Complete. Waiting for others who need it".into()),
    }
}

fn downloading(t: &Torrent, search: bool) -> Activity {
    let is = |short, long: String| Activity { short, long };
    let search = search && !t.private;
    if t.down > 0 {
        return is(
            "Downloading",
            format!("Downloading from {}", count(t.peers, "peer")),
        );
    }
    if t.peers > 0 {
        let peers = count(t.peers, "peer");
        return if t.seeders == 0 {
            is(
                "No seeders",
                format!(
                    "Connected to {peers}, but none has the whole torrent. \
                     It goes on when somebody has a part that is missing here"
                ),
            )
        } else {
            is(
                "Waiting",
                format!("Connected to {peers}. Waiting for a turn to receive data"),
            )
        };
    }
    if t.connecting > 0 {
        return is(
            "Connecting",
            format!(
                "Found {}. Connecting to {}",
                count(t.found, "peer"),
                t.connecting
            ),
        );
    }
    if t.found > 0 {
        return is(
            "No answer",
            format!(
                "Found {}, but none answers. Teal keeps trying",
                count(t.found, "peer")
            ),
        );
    }
    let trackers = &t.trackers;
    let all = |f: fn(&TrackerState) -> bool| trackers.iter().all(|t| f(&t.state));
    if trackers
        .iter()
        .any(|t| matches!(t.state, TrackerState::Asking))
    {
        return is(
            "Searching",
            format!("Asking {} for peers", count(trackers.len(), "tracker")),
        );
    }
    if trackers.is_empty() && !search {
        return is(
            "No peers",
            "This torrent has no trackers, and the public peer search is not used for it. \
             Teal has nowhere to look for peers"
                .into(),
        );
    }
    let failed = all(|s| matches!(s, TrackerState::Failed(_)));
    match (trackers.is_empty(), failed, search) {
        (false, true, false) => is(
            "No tracker",
            "No tracker answers, so Teal can't find peers. See the Trackers tab".into(),
        ),
        (false, true, true) => is(
            "Searching",
            "No tracker answers. Looking for peers with the public search".into(),
        ),
        (false, false, _) => is(
            "No peers",
            "The trackers know nobody who shares this now. Teal keeps asking".into(),
        ),
        _ => is(
            "Searching",
            "Looking for peers with the public search".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Tracker;

    fn tracker(state: TrackerState) -> Tracker {
        Tracker {
            name: String::new(),
            address: String::new(),
            secret: false,
            state,
            peers: None,
            seeders: None,
            leechers: None,
            last: None,
            next: None,
        }
    }

    #[test]
    fn explains_why_nothing_arrives() {
        let mut t = Torrent {
            id: String::new(),
            name: String::new(),
            status: Status::Downloading,
            error: None,
            size: 100,
            have: 0,
            down: 0,
            up: 0,
            uploaded: 0,
            peers: 0,
            seeders: 0,
            ratio_rule: Default::default(),
            ratio_limit: None,
            found: 0,
            connecting: 0,
            trackers: Vec::new(),
            private: false,
            folder: Default::default(),
            later: None,
            own_folder: None,
            temp_choice: Default::default(),
            priority: Default::default(),
            settled: false,
            moving: None,
            files: Default::default(),
            file_have: Vec::new(),
            history: Default::default(),
        };
        let short = |t: &Torrent, search| activity(t, search).short;
        assert_eq!(short(&t, false), "No peers");
        assert_eq!(short(&t, true), "Searching");
        t.private = true;
        assert_eq!(short(&t, true), "No peers");
        t.trackers = vec![tracker(TrackerState::Failed("x".into()))];
        assert_eq!(short(&t, true), "No tracker");
        t.trackers.push(tracker(TrackerState::Asking));
        assert_eq!(short(&t, true), "Searching");
        t.found = 3;
        assert_eq!(short(&t, true), "No answer");
        t.connecting = 1;
        assert_eq!(short(&t, true), "Connecting");
        t.peers = 1;
        assert_eq!(short(&t, true), "No seeders");
        t.seeders = 1;
        assert_eq!(short(&t, true), "Waiting");
        t.down = 5000;
        assert_eq!(activity(&t, true).long, "Downloading from 1 peer");
    }
}
