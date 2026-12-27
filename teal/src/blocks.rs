//! Addresses Teal never talks to: bans and ranges chosen by hand, and imported lists.
//! Every change works at once, also for connections that are already open.

use crate::history::now;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const FILE: &str = "blocks.json";
pub const FOLDER: &str = "blocklists";
/// After unpacking. The largest public lists are about 30 MB.
#[cfg(feature = "engine")]
const MAX_LIST: u64 = 300_000_000;

/// The first and last address of a range.
pub type Range = (IpAddr, IpAddr);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub first: IpAddr,
    pub last: IpAddr,
    #[serde(default)]
    pub reason: String,
    /// In seconds since 1970.
    #[serde(default)]
    pub added: u64,
    /// `None` keeps it until the user removes it.
    #[serde(default)]
    pub until: Option<u64>,
    /// For a banned peer: the torrent it was found in, and its program.
    #[serde(default)]
    pub torrent: String,
    #[serde(default)]
    pub program: String,
}

impl Rule {
    pub fn new(range: Range, reason: &str, until: Option<u64>) -> Self {
        Self {
            first: range.0,
            last: range.1,
            reason: reason.trim().to_owned(),
            added: now(),
            until,
            torrent: String::new(),
            program: String::new(),
        }
    }

    pub fn name(&self) -> String {
        range_name((self.first, self.last))
    }

    #[cfg(feature = "engine")]
    fn holds(&self, ip: IpAddr, now: u64) -> bool {
        self.until.is_none_or(|u| now < u)
            && ip.is_ipv4() == self.first.is_ipv4()
            && (self.first..=self.last).contains(&ip)
    }
}

/// An imported list. Its ranges are in a file of their own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct List {
    pub name: String,
    pub file: String,
    pub ranges: usize,
    pub added: u64,
    pub on: bool,
}

#[cfg(not(feature = "engine"))]
pub use crate::engine::Blocks;
#[cfg(feature = "engine")]
pub use real::Blocks;

/// The lists themselves, on the computer that Teal runs on.
#[cfg(feature = "engine")]
mod real {
    use super::*;
    use crate::settings;
    use anyhow::Context;
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader, Read, Write},
        path::{Path, PathBuf},
        sync::{
            RwLock,
            atomic::{AtomicU64, Ordering},
        },
    };
    #[derive(Clone, Default, Serialize, Deserialize)]
    #[serde(default)]
    struct Saved {
        rules: Vec<Rule>,
        lists: Vec<List>,
    }

    /// Sorted ranges that don't overlap, so that a search is quick.
    #[derive(Default)]
    struct Ranges {
        v4: Vec<(u32, u32)>,
        v6: Vec<(u128, u128)>,
    }

    fn merge<T: Copy + Ord>(mut all: Vec<(T, T)>) -> Vec<(T, T)> {
        all.sort_unstable();
        let mut out: Vec<(T, T)> = Vec::with_capacity(all.len());
        for (first, last) in all {
            match out.last_mut() {
                Some(before) if first <= before.1 => before.1 = before.1.max(last),
                _ => out.push((first, last)),
            }
        }
        out
    }

    fn has<T: Copy + Ord>(all: &[(T, T)], value: T) -> bool {
        let after = all.partition_point(|r| r.0 <= value);
        after > 0 && value <= all[after - 1].1
    }

    impl Ranges {
        fn new(all: impl IntoIterator<Item = Range>) -> Self {
            let (mut v4, mut v6) = (Vec::new(), Vec::new());
            for range in all {
                match range {
                    (IpAddr::V4(a), IpAddr::V4(b)) => v4.push((a.to_bits(), b.to_bits())),
                    (IpAddr::V6(a), IpAddr::V6(b)) => v6.push((a.to_bits(), b.to_bits())),
                    _ => {}
                }
            }
            Self {
                v4: merge(v4),
                v6: merge(v6),
            }
        }

        fn has(&self, ip: IpAddr) -> bool {
            match ip {
                IpAddr::V4(a) => has(&self.v4, a.to_bits()),
                IpAddr::V6(a) => has(&self.v6, a.to_bits()),
            }
        }

        fn iter(&self) -> impl Iterator<Item = Range> {
            let v4 = |b| IpAddr::V4(Ipv4Addr::from_bits(b));
            let v6 = |b| IpAddr::V6(Ipv6Addr::from_bits(b));
            let first = self.v4.iter().map(move |r| (v4(r.0), v4(r.1)));
            first.chain(self.v6.iter().map(move |r| (v6(r.0), v6(r.1))))
        }

        fn len(&self) -> usize {
            self.v4.len() + self.v6.len()
        }
    }

    #[derive(Default)]
    struct State {
        saved: Saved,
        lists: HashMap<String, Ranges>,
        /// Why the lists can't be trusted. Teal stays offline while this is set.
        problem: Option<String>,
    }

    #[derive(Default)]
    pub struct Blocks {
        folder: PathBuf,
        state: RwLock<State>,
        /// Goes up with every change.
        version: AtomicU64,
    }

    impl Blocks {
        pub fn open(folder: &Path) -> Self {
            let mut state = State::default();
            match settings::load::<Saved>(&folder.join(FILE)) {
                Ok(saved) => state.saved = saved,
                Err(e) => state.problem = Some(format!("{e:#}")),
            }
            for list in &state.saved.lists {
                match read_list(&folder.join(FOLDER).join(&list.file)) {
                    Ok(ranges) => {
                        state.lists.insert(list.file.clone(), ranges);
                    }
                    Err(_) if list.on => {
                        state.problem = Some(format!(
                            "The block list \"{}\" can't be read. Remove it or import it again \
                         under Settings, Block list.",
                            list.name
                        ));
                    }
                    Err(_) => {}
                }
            }
            Self {
                folder: folder.to_owned(),
                state: RwLock::new(state),
                version: AtomicU64::new(0),
            }
        }

        pub fn problem(&self) -> Option<String> {
            self.state.read().unwrap().problem.clone()
        }

        pub fn version(&self) -> u64 {
            self.version.load(Ordering::Acquire)
        }

        pub fn has(&self, ip: IpAddr) -> bool {
            let ip = ip.to_canonical();
            let now = now();
            let state = self.state.read().unwrap();
            state.saved.rules.iter().any(|r| r.holds(ip, now))
                || state.saved.lists.iter().any(|l| {
                    l.on && state
                        .lists
                        .get(&l.file)
                        .is_some_and(|ranges| ranges.has(ip))
                })
        }

        pub fn rules(&self) -> Vec<Rule> {
            self.state.read().unwrap().saved.rules.clone()
        }

        pub fn lists(&self) -> Vec<List> {
            self.state.read().unwrap().saved.lists.clone()
        }

        /// Bans and ranges chosen by hand, and ranges from lists that are on.
        pub fn count(&self) -> (usize, usize) {
            let state = self.state.read().unwrap();
            let lists = state.saved.lists.iter().filter(|l| l.on);
            (state.saved.rules.len(), lists.map(|l| l.ranges).sum())
        }

        fn change<T>(&self, f: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
            let mut state = self.state.write().unwrap();
            let before = state.saved.clone();
            let result = f(&mut state).and_then(|value| {
                settings::save(&self.folder.join(FILE), &state.saved)?;
                Ok(value)
            });
            if result.is_err() {
                state.saved = before;
            } else {
                let broken = state
                    .saved
                    .lists
                    .iter()
                    .any(|l| l.on && !state.lists.contains_key(&l.file));
                if !broken {
                    state.problem = None;
                }
                self.version.fetch_add(1, Ordering::AcqRel);
            }
            result
        }

        /// Adds a rule. An older one for the same addresses is replaced.
        pub fn add(&self, rule: Rule) -> Result<()> {
            self.change(|s| {
                let time = now();
                s.saved.rules.retain(|r| {
                    (r.first, r.last) != (rule.first, rule.last) && r.until.is_none_or(|u| time < u)
                });
                s.saved.rules.push(rule);
                Ok(())
            })
        }

        pub fn remove(&self, range: Range) -> Result<()> {
            self.change(|s| {
                s.saved.rules.retain(|r| (r.first, r.last) != range);
                Ok(())
            })
        }

        pub fn turn_list(&self, file: &str, on: bool) -> Result<()> {
            self.change(|s| {
                let list = s.saved.lists.iter_mut().find(|l| l.file == file);
                list.context("This list is gone.")?.on = on;
                Ok(())
            })
        }

        pub fn remove_list(&self, file: &str) -> Result<()> {
            self.change(|s| {
                s.saved.lists.retain(|l| l.file != file);
                s.lists.remove(file);
                Ok(())
            })?;
            let _ = std::fs::remove_file(self.folder.join(FOLDER).join(file));
            Ok(())
        }

        /// Copies the ranges of a list, so that the original file may go. Returns how many.
        pub fn import(&self, path: &Path) -> Result<usize> {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let name = crate::safety::clean(&name);
            let ranges = read_list(path).with_context(|| format!("{name} can't be imported"))?;
            let folder = self.folder.join(FOLDER);
            std::fs::create_dir_all(&folder)?;
            let lists = self.lists();
            let old = lists.iter().find(|l| l.name == name);
            let file = match old {
                Some(old) => old.file.clone(),
                None => (1..)
                    .map(|n| format!("{n}.txt"))
                    .find(|f| lists.iter().all(|l| l.file != *f))
                    .context("no free name")?,
            };
            let temp = folder.join(format!("{file}.tmp"));
            let mut out = std::io::BufWriter::new(std::fs::File::create(&temp)?);
            for (first, last) in ranges.iter() {
                writeln!(out, "{first}-{last}")?;
            }
            out.into_inner()?.sync_all()?;
            std::fs::rename(&temp, folder.join(&file))?;
            let count = ranges.len();
            self.change(|s| {
                s.saved.lists.retain(|l| l.file != file);
                s.saved.lists.push(List {
                    name,
                    file: file.clone(),
                    ranges: count,
                    added: now(),
                    on: true,
                });
                s.lists.insert(file, ranges);
                Ok(())
            })?;
            Ok(count)
        }
    }

    fn read_list(path: &Path) -> Result<Ranges> {
        let mut file = BufReader::new(std::fs::File::open(path)?);
        let packed = file.fill_buf()?.starts_with(&[0x1f, 0x8b]);
        let text: Box<dyn Read> = if packed {
            Box::new(flate2::read::MultiGzDecoder::new(file))
        } else {
            Box::new(file)
        };
        let mut text = BufReader::new(text.take(MAX_LIST));
        let (mut ranges, mut line) = (Vec::new(), Vec::new());
        let mut read = 0;
        loop {
            line.clear();
            let n = text.by_ref().take(10_000).read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            read += n as u64;
            ranges.extend(list_line(&String::from_utf8_lossy(&line)));
        }
        ensure!(read < MAX_LIST, "The list is too large.");
        ensure!(
            !ranges.is_empty(),
            "It has no address ranges that Teal can read."
        );
        Ok(Ranges::new(ranges))
    }

    /// Reads one line of a P2P list, an eMule list, or a plain list of addresses.
    pub(super) fn list_line(line: &str) -> Option<Range> {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';', '/']) {
            return None;
        }
        if let Ok(range) = parse(line) {
            return Some(range);
        }
        // eMule: "001.002.004.000 - 001.002.004.255 , 000 , name". Above 127 means allowed.
        let mut parts = line.split(',');
        if let (Some(range), Some(level)) = (parts.next(), parts.next())
            && let Ok(level) = level.trim().parse::<u32>()
        {
            return parse(range).ok().filter(|_| level <= 127);
        }
        // P2P: "name:1.2.4.0-1.2.4.255". The name can have colons, and so has IPv6.
        line.match_indices(':')
            .find_map(|(i, _)| parse(&line[i + 1..]).ok())
    }
}

/// Reads "1.2.3.4", "1.2.3.0-1.2.3.255" or "1.2.3.0/24", and the same with IPv6.
pub fn parse(text: &str) -> Result<Range> {
    let text = text.trim();
    let range = if let Some((ip, bits)) = text.split_once('/') {
        let bits: u32 = bits
            .trim()
            .parse()
            .with_context(|| format!("\"{text}\" is not a range."))?;
        network(address(ip)?, bits)?
    } else if let Some((first, last)) = text.split_once('-') {
        (address(first)?, address(last)?)
    } else {
        let ip = address(text)?;
        (ip, ip)
    };
    ensure!(
        range.0.is_ipv4() == range.1.is_ipv4() && range.0 <= range.1,
        "The first address of a range must come before the last one."
    );
    Ok(range)
}

fn address(text: &str) -> Result<IpAddr> {
    let text = text.trim();
    // Some lists write 001.002.003.004, which Rust refuses.
    let plain: Vec<_> = text
        .split('.')
        .map(|part| match part.trim_start_matches('0') {
            "" if !part.is_empty() => "0",
            rest => rest,
        })
        .collect();
    let ip: IpAddr = if plain.len() == 4 && !text.contains(':') {
        plain.join(".").parse()
    } else {
        text.parse()
    }
    .with_context(|| format!("\"{text}\" is not an IP address."))?;
    Ok(ip.to_canonical())
}

fn network(ip: IpAddr, bits: u32) -> Result<Range> {
    Ok(match ip {
        IpAddr::V4(ip) if bits <= 32 => {
            let rest = u32::MAX.checked_shr(bits).unwrap_or(0);
            let first = ip.to_bits() & !rest;
            (
                Ipv4Addr::from_bits(first).into(),
                Ipv4Addr::from_bits(first | rest).into(),
            )
        }
        IpAddr::V6(ip) if bits <= 128 => {
            let rest = u128::MAX.checked_shr(bits).unwrap_or(0);
            let first = ip.to_bits() & !rest;
            (
                Ipv6Addr::from_bits(first).into(),
                Ipv6Addr::from_bits(first | rest).into(),
            )
        }
        _ => bail!("/{bits} is too large for this address."),
    })
}

/// What to block for one person. With IPv6 a connection has a whole network of its own, and
/// changes its address all the time.
pub fn person(ip: IpAddr) -> Range {
    match ip.to_canonical() {
        ip @ IpAddr::V6(_) => network(ip, 64).unwrap_or((ip, ip)),
        ip => (ip, ip),
    }
}

pub fn range_name((first, last): Range) -> String {
    if first == last {
        return first.to_string();
    }
    // Shorter, when it is a whole network.
    let bits = if first.is_ipv4() { 32 } else { 128 };
    (0..bits)
        .find(|b| network(first, *b).is_ok_and(|n| n == (first, last)))
        .map_or_else(|| format!("{first} - {last}"), |b| format!("{first}/{b}"))
}

#[cfg(all(test, feature = "engine"))]
mod tests {
    use super::real::list_line;
    use super::*;
    use std::io::Write;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn reads_every_kind_of_list() {
        let name = |line: &str| list_line(line).map(range_name);
        for (line, range) in [
            ("Some Company:1.2.4.0-1.2.4.255", "1.2.4.0/24"),
            ("Odd: name: 7:1.2.4.1-1.2.4.9", "1.2.4.1 - 1.2.4.9"),
            (
                "001.002.004.000 - 001.002.004.255 , 000 , Bad",
                "1.2.4.0/24",
            ),
            ("v6 net:2001:db8::-2001:db8::ffff", "2001:db8::/112"),
            ("10.0.0.0/8", "10.0.0.0/8"),
            ("8.8.8.8", "8.8.8.8"),
            ("0.0.0.0-255.255.255.255", "0.0.0.0/0"),
        ] {
            assert_eq!(name(line).as_deref(), Some(range), "{line}");
        }
        for line in [
            "",
            "# 1.2.3.4",
            "1.2.4.0 - 1.2.4.255 , 200 , Good",
            "name:1.2.4.9-1.2.4.1",
            "300.1.1.1",
            "1.2.3.4/40",
            "words",
        ] {
            assert_eq!(name(line), None, "{line}");
        }
    }

    #[test]
    fn blocks_until_it_is_removed_or_ends() {
        let dir = tempfile::tempdir().unwrap();
        let blocks = Blocks::open(dir.path());
        assert_eq!(blocks.problem(), None);
        assert!(!blocks.has(ip("1.2.3.4")));
        blocks
            .add(Rule::new(person(ip("1.2.3.4")), " rude ", None))
            .unwrap();
        blocks
            .add(Rule::new(person(ip("2001:db8::7")), "", Some(now() + 60)))
            .unwrap();
        blocks
            .add(Rule::new(person(ip("5.5.5.5")), "", Some(now() - 1)))
            .unwrap();
        let check = |blocks: &Blocks| {
            assert!(blocks.has(ip("1.2.3.4")) && blocks.has(ip("::ffff:1.2.3.4")));
            assert!(!blocks.has(ip("1.2.3.5")) && !blocks.has(ip("5.5.5.5")));
            assert!(blocks.has(ip("2001:db8::9")) && !blocks.has(ip("2001:db8:1::")));
        };
        check(&blocks);
        let blocks = Blocks::open(dir.path());
        check(&blocks);
        assert_eq!(blocks.rules()[0].reason, "rude");
        blocks.remove(person(ip("1.2.3.4"))).unwrap();
        assert!(!blocks.has(ip("1.2.3.4")));
    }

    #[test]
    fn imported_lists_survive_without_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("level1.gz");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        gz.write_all(
            b"a:1.0.0.0-1.0.0.99\nb:1.0.0.50-1.0.0.200\nc:255.255.255.255-255.255.255.255\n",
        )
        .unwrap();
        std::fs::write(&file, gz.finish().unwrap()).unwrap();
        let blocks = Blocks::open(dir.path());
        assert_eq!(blocks.import(&file).unwrap(), 2);
        std::fs::remove_file(&file).unwrap();
        let blocks = Blocks::open(dir.path());
        assert!(blocks.has(ip("1.0.0.150")) && !blocks.has(ip("1.0.0.201")));
        assert!(blocks.has(ip("255.255.255.255")));
        let list = blocks.lists().remove(0);
        blocks.turn_list(&list.file, false).unwrap();
        assert!(!blocks.has(ip("1.0.0.150")));
        blocks.turn_list(&list.file, true).unwrap();

        // Without its list Teal must not go online.
        std::fs::write(dir.path().join(FOLDER).join(&list.file), "").unwrap();
        let blocks = Blocks::open(dir.path());
        assert!(blocks.problem().unwrap().contains("level1.gz"));
        blocks.remove_list(&list.file).unwrap();
        assert_eq!(blocks.problem(), None);
    }
}
