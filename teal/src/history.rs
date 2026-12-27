//! The download speed of a torrent over time, also across restarts.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Points in the graph of one period.
pub const POINTS: usize = 300;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Period {
    #[default]
    Minutes,
    Hour,
    Day,
}

impl Period {
    pub const ALL: [Self; 3] = [Self::Minutes, Self::Hour, Self::Day];

    pub fn name(self) -> &'static str {
        match self {
            Self::Minutes => "5 minutes",
            Self::Hour => "1 hour",
            Self::Day => "24 hours",
        }
    }
}

/// Averages over equal steps of time. `None` means that Teal was closed.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Line {
    /// Seconds in one step.
    step: u64,
    /// The number of the newest step, counted from 1970.
    last: u64,
    /// The newest step is the average of these.
    count: u64,
    sum: u64,
    values: VecDeque<Option<u32>>,
}

impl Line {
    fn new(step: u64) -> Self {
        Self {
            step,
            last: 0,
            count: 0,
            sum: 0,
            values: VecDeque::new(),
        }
    }

    fn add(&mut self, now: u64, value: u32) {
        let at = now / self.step;
        let newest = self.values.back().copied().flatten();
        if self.values.is_empty() || at < self.last {
            // Also when the clock was set back: old points would be in the wrong place.
            self.values.clear();
        } else if at == self.last {
            self.count += 1;
            self.sum += value as u64;
            self.values.pop_back();
            self.values.push_back(Some((self.sum / self.count) as u32));
            return;
        } else {
            let missed = (at - self.last - 1) as usize;
            // The engine can be a moment late. That is no gap.
            let filler = if missed as u64 * self.step <= 3 {
                newest
            } else {
                None
            };
            self.values
                .extend(std::iter::repeat_n(filler, missed.min(POINTS)));
        }
        self.values.push_back(Some(value));
        self.last = at;
        self.count = 1;
        self.sum = value as u64;
        while self.values.len() > POINTS {
            self.values.pop_front();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct History {
    lines: [Line; 3],
}

impl Default for History {
    fn default() -> Self {
        Self {
            lines: [1, 12, 288].map(Line::new),
        }
    }
}

impl History {
    /// `now` is in seconds since 1970.
    pub fn add(&mut self, now: u64, speed: u64) {
        let speed = speed.min(u32::MAX as u64) as u32;
        for line in &mut self.lines {
            line.add(now, speed);
        }
    }

    /// The newest value is the last one.
    pub fn values(&self, period: Period) -> &VecDeque<Option<u32>> {
        &self.lines[period as usize].values
    }
}

pub fn now() -> u64 {
    // The usual clock does not work in a browser.
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Year, month and day of a day number since 1970, with Howard Hinnant's algorithm.
pub fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        yoe + era * 400 + i64::from(m <= 2),
        m,
        doy - (153 * mp + 2) / 5 + 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_and_shows_the_time_teal_was_closed() {
        let mut h = History::default();
        let start = 288 * 1000;
        for i in 0..24 {
            h.add(start + i, if i < 12 { 100 } else { 300 });
        }
        assert_eq!(h.values(Period::Minutes).len(), 24);
        assert_eq!(h.values(Period::Hour), &[Some(100), Some(300)]);
        assert_eq!(h.values(Period::Day), &[Some(200)]);
        // One late tick is not a gap, a minute is.
        h.add(start + 25, 300);
        assert!(h.values(Period::Minutes).iter().all(Option::is_some));
        let text = serde_json::to_string(&h).unwrap();
        let mut h: History = serde_json::from_str(&text).unwrap();
        h.add(start + 84, 500);
        assert_eq!(h.values(Period::Minutes).len(), 85);
        assert_eq!(h.values(Period::Minutes)[60], None);
        assert_eq!(h.values(Period::Hour).len(), 8);
        // Closed for a year.
        h.add(start + 31_000_000, 700);
        for period in Period::ALL {
            let values = h.values(period);
            assert_eq!(values.len(), POINTS);
            assert_eq!(values.iter().flatten().count(), 1);
        }
        // The clock was set back.
        h.add(start, 5);
        assert_eq!(h.values(Period::Day), &[Some(5)]);
    }
}
