//! Country, provider and VPN details for peer addresses. The data is downloaded
//! once and searched on this PC, so no website learns who the peers are.

use crate::safety;
use anyhow::{Context, Result, bail, ensure};
use maxminddb::Reader;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::Read,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::task::JoinHandle;

const COUNTRY: &str = "country.mmdb";
const PROVIDER: &str = "provider.mmdb";
const VPN: [&str; 2] = ["vpn-ipv4.txt", "vpn-ipv6.txt"];
const DATACENTER: [&str; 2] = ["datacenter-ipv4.txt", "datacenter-ipv6.txt"];
const LISTS: &str = "https://raw.githubusercontent.com/X4BNet/lists_vpn/main/output";

const MAX_DOWNLOAD: usize = 40_000_000;
const MAX_UNPACKED: u64 = 150_000_000;
/// The country data is published once a month.
const MAX_AGE: Duration = Duration::from_secs(32 * 86_400);
const RECHECK: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Network {
    Vpn,
    Datacenter,
    Local,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub country: String,
    pub provider: String,
    pub network: Option<Network>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum GeoState {
    #[default]
    Off,
    Loading,
    Ready,
    Failed(String),
}

#[derive(Deserialize)]
struct CountryRecord {
    country: Option<Country>,
}

#[derive(Deserialize)]
struct Country {
    iso_code: Option<String>,
    #[serde(default)]
    names: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct ProviderRecord {
    autonomous_system_organization: Option<String>,
}

/// Address ranges, sorted and without overlaps.
#[derive(Default)]
struct Ranges(Vec<(u128, u128)>);

fn number(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(ip) => ip.to_ipv6_mapped().to_bits(),
        IpAddr::V6(ip) => ip.to_bits(),
    }
}

impl Ranges {
    fn parse<'a>(texts: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        let mut all = Vec::new();
        for line in texts.into_iter().flat_map(str::lines) {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let (ip, bits) = line.split_once('/').unwrap_or((line, ""));
            let ip: IpAddr = ip.parse().context("An address list can't be read")?;
            let width = if ip.is_ipv4() { 32 } else { 128 };
            let bits = if bits.is_empty() {
                width
            } else {
                bits.parse::<u32>()?
            };
            ensure!(bits <= width, "An address list can't be read");
            let host = u128::MAX.checked_shr(128 - (width - bits)).unwrap_or(0);
            let start = number(ip) & !host;
            all.push((start, start | host));
        }
        all.sort_unstable();
        let mut merged: Vec<(u128, u128)> = Vec::new();
        for (start, end) in all {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        Ok(Self(merged))
    }

    fn contains(&self, ip: IpAddr) -> bool {
        let n = number(ip);
        let after = self.0.partition_point(|(start, _)| *start <= n);
        after > 0 && self.0[after - 1].1 >= n
    }
}

fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

struct Data {
    country: Reader<Vec<u8>>,
    provider: Reader<Vec<u8>>,
    vpn: Ranges,
    datacenter: Ranges,
}

impl Data {
    fn open(folder: &Path) -> Result<Self> {
        let database = |name| {
            Reader::from_source(std::fs::read(folder.join(name))?)
                .context("The IP details can't be read")
        };
        let ranges = |names: [&str; 2]| {
            let texts = names.map(|n| std::fs::read_to_string(folder.join(n)));
            let [a, b] = texts;
            Ranges::parse([a?.as_str(), b?.as_str()])
        };
        let data = Self {
            country: database(COUNTRY)?,
            provider: database(PROVIDER)?,
            vpn: ranges(VPN)?,
            datacenter: ranges(DATACENTER)?,
        };
        ensure!(
            !data.vpn.0.is_empty() && !data.datacenter.0.is_empty(),
            "An address list is empty"
        );
        Ok(data)
    }

    fn look_up(&self, ip: IpAddr) -> Details {
        let ip = ip.to_canonical();
        if is_local(ip) {
            return Details {
                network: Some(Network::Local),
                ..Default::default()
            };
        }
        let country = self
            .country
            .lookup(ip)
            .ok()
            .and_then(|r| r.decode::<CountryRecord>().ok().flatten())
            .and_then(|r| r.country)
            .and_then(|mut c| c.names.remove("en").or(c.iso_code))
            .unwrap_or_default();
        let provider = self
            .provider
            .lookup(ip)
            .ok()
            .and_then(|r| r.decode::<ProviderRecord>().ok().flatten())
            .and_then(|r| r.autonomous_system_organization)
            .unwrap_or_default();
        Details {
            country: safety::clean(&country),
            provider: safety::clean(&provider),
            network: if self.vpn.contains(ip) {
                Some(Network::Vpn)
            } else if self.datacenter.contains(ip) {
                Some(Network::Datacenter)
            } else {
                None
            },
        }
    }
}

#[derive(Default)]
struct Shared {
    state: GeoState,
    data: Option<Arc<Data>>,
}

pub struct Geo {
    folder: PathBuf,
    shared: Arc<Mutex<Shared>>,
    task: Option<JoinHandle<()>>,
}

impl Geo {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            shared: Arc::default(),
            task: None,
        }
    }

    pub fn state(&self) -> GeoState {
        self.shared.lock().unwrap().state.clone()
    }

    /// `None` while there is no data.
    pub fn look_up(&self, ip: IpAddr) -> Option<Details> {
        let data = self.shared.lock().unwrap().data.clone()?;
        Some(data.look_up(ip))
    }

    /// Must be called inside the async runtime.
    pub fn turn(&mut self, on: bool) {
        let failed = matches!(self.state(), GeoState::Failed(_));
        if on == self.task.is_some() && !failed {
            return;
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        *self.shared.lock().unwrap() = Shared::default();
        if on {
            self.shared.lock().unwrap().state = GeoState::Loading;
            self.task = Some(tokio::spawn(keep_current(
                self.folder.clone(),
                self.shared.clone(),
            )));
        }
    }
}

impl Drop for Geo {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn open(folder: &Path) -> Result<Arc<Data>> {
    let folder = folder.to_owned();
    tokio::task::spawn_blocking(move || Data::open(&folder).map(Arc::new)).await?
}

fn is_old(folder: &Path) -> bool {
    std::fs::metadata(folder.join(COUNTRY))
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().unwrap_or_default() > MAX_AGE)
        .unwrap_or(true)
}

async fn keep_current(folder: PathBuf, shared: Arc<Mutex<Shared>>) {
    loop {
        let missing = shared.lock().unwrap().data.is_none();
        if missing && let Ok(data) = open(&folder).await {
            let mut s = shared.lock().unwrap();
            (s.data, s.state) = (Some(data), GeoState::Ready);
        }
        let missing = shared.lock().unwrap().data.is_none();
        if missing || is_old(&folder) {
            let result = match download(&folder).await {
                Ok(()) => open(&folder).await,
                Err(e) => Err(e),
            };
            let mut s = shared.lock().unwrap();
            match result {
                Ok(data) => (s.data, s.state) = (Some(data), GeoState::Ready),
                // Older data is better than none.
                Err(_) if s.data.is_some() => {}
                Err(e) => s.state = GeoState::Failed(safety::clean(&format!("{e:#}"))),
            }
        }
        tokio::time::sleep(RECHECK).await;
    }
}

/// The year and month, in UTC. `months_ago` counts back.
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

fn month(now: SystemTime, months_ago: i64) -> String {
    let days = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
        / 86_400;
    let (y, m, _) = civil(days);
    let index = y * 12 + m - 1 - months_ago;
    format!("{}-{:02}", index.div_euclid(12), index.rem_euclid(12) + 1)
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= MAX_DOWNLOAD,
            "A download is larger than expected"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn unpack(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .take(MAX_UNPACKED + 1)
        .read_to_end(&mut out)?;
    ensure!(
        out.len() as u64 <= MAX_UNPACKED,
        "A download is larger than expected"
    );
    Ok(out)
}

async fn fetch_database(client: &reqwest::Client, kind: &str) -> Result<Vec<u8>> {
    let mut problem = None;
    // At the start of a month the new file may not be there yet.
    for months_ago in 0..2 {
        let month = month(SystemTime::now(), months_ago);
        let url = format!("https://download.db-ip.com/free/dbip-{kind}-lite-{month}.mmdb.gz");
        match fetch(client, &url).await {
            Ok(bytes) => return unpack(&bytes),
            Err(e) => problem = Some(e),
        }
    }
    match problem {
        Some(e) => Err(e),
        None => bail!("Nothing to download"),
    }
}

async fn download(folder: &Path) -> Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::limited(3))
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .build()?;
    let list = |path: &'static str| {
        let client = client.clone();
        async move { fetch(&client, &format!("{LISTS}/{path}")).await }
    };
    let (country, provider, vpn4, vpn6, dc4, dc6) = tokio::try_join!(
        fetch_database(&client, "country"),
        fetch_database(&client, "asn"),
        list("vpn/ipv4.txt"),
        list("vpn/ipv6.txt"),
        list("datacenter/ipv4.txt"),
        list("datacenter/ipv6.txt"),
    )
    .context("Could not download the IP details")?;
    let files = [
        (PROVIDER, provider),
        (VPN[0], vpn4),
        (VPN[1], vpn6),
        (DATACENTER[0], dc4),
        (DATACENTER[1], dc6),
        // Last, because its date tells how old the data is.
        (COUNTRY, country),
    ];
    let folder = folder.to_owned();
    tokio::task::spawn_blocking(move || {
        // Everything is checked in a separate folder before it replaces working files.
        let new = folder.join("new");
        std::fs::create_dir_all(&new)?;
        for (name, bytes) in &files {
            std::fs::write(new.join(name), bytes)?;
        }
        Data::open(&new)?;
        for (name, _) in &files {
            std::fs::rename(new.join(name), folder.join(name))?;
        }
        let _ = std::fs::remove_dir(&new);
        Ok(())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_addresses_in_ranges() {
        let r = Ranges::parse([
            "10.1.0.0/16\n10.1.2.0/24 # inside\n192.0.2.7\n",
            "2001:db8::/32\n",
        ])
        .unwrap();
        assert_eq!(r.0.len(), 3);
        for (ip, found) in [
            ("10.1.0.0", true),
            ("10.1.255.255", true),
            ("10.2.0.0", false),
            ("10.0.255.255", false),
            ("192.0.2.7", true),
            ("192.0.2.8", false),
            ("2001:db8:ffff::1", true),
            ("2001:db9::", false),
        ] {
            assert_eq!(r.contains(ip.parse().unwrap()), found, "{ip}");
        }
        let everything = Ranges::parse(["::/0"]).unwrap();
        assert!(everything.contains("192.0.2.8".parse().unwrap()));
        for bad in ["<html>", "10.0.0.0/33", "10.0.0.0/x"] {
            assert!(Ranges::parse([bad]).is_err(), "{bad}");
        }
    }

    #[test]
    fn counts_months() {
        let day = |d: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(d * 86_400);
        assert_eq!(month(day(0), 0), "1970-01");
        assert_eq!(civil(19_782), (2024, 2, 29));
        assert_eq!(civil(20_819), (2027, 1, 1));
        // 2024-02-29, 2026-12-31 and 2027-01-01
        assert_eq!(month(day(19_782), 0), "2024-02");
        assert_eq!(month(day(20_818), 0), "2026-12");
        assert_eq!(month(day(20_819), 0), "2027-01");
        assert_eq!(month(day(20_819), 1), "2026-12");
    }

    #[test]
    #[ignore = "uses the internet"]
    fn downloads_and_looks_up() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(download(folder.path())).unwrap();
        assert!(!folder.path().join("new").exists() && !is_old(folder.path()));
        let data = Data::open(folder.path()).unwrap();
        println!(
            "{} VPN ranges, {} datacenter",
            data.vpn.0.len(),
            data.datacenter.0.len()
        );
        for ip in [
            "8.8.8.8",
            "::ffff:8.8.8.8",
            "193.0.6.139",
            "2a00:1450:4009::1",
            "192.168.1.4",
        ] {
            println!("{ip}: {:?}", data.look_up(ip.parse().unwrap()));
        }
        let d = data.look_up("::ffff:8.8.8.8".parse().unwrap());
        assert_eq!(d.country, "United States");
        assert!(d.provider.contains("Google"));
        assert_eq!(
            data.look_up("192.168.1.4".parse().unwrap()).network,
            Some(Network::Local)
        );
    }
}
