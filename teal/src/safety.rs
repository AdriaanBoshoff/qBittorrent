//! Every torrent passes through this file before the BitTorrent library sees it.
//! Torrent files, magnet links and the names inside them are written by strangers.

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

pub const MAX_TORRENT_BYTES: usize = 20 * 1024 * 1024;
#[cfg(feature = "engine")]
const MAX_MAGNET_LEN: usize = 16 * 1024;
#[cfg(feature = "engine")]
const MAX_DEPTH: usize = 32;
#[cfg(feature = "engine")]
const MAX_FILES: usize = 50_000;
#[cfg(feature = "engine")]
const MAX_TRACKERS: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewFile {
    pub path: String,
    pub len: u64,
    /// Filler that some torrents contain. It is never written to disk.
    pub padding: bool,
    /// Why this file could be dangerous to open, if it could be.
    pub risk: Option<String>,
}

/// A checked torrent that is ready to show to the user. Nothing is on disk yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Review {
    pub info_hash: String,
    pub name: String,
    /// Torrents with several files get a folder of their own.
    pub folder: Option<String>,
    pub files: Vec<ReviewFile>,
    pub total: u64,
    pub private: bool,
    pub dropped_trackers: usize,
    /// The torrent rebuilt from checked parts only.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

impl Review {
    pub fn root(&self, download_dir: &Path) -> PathBuf {
        match &self.folder {
            Some(folder) => download_dir.join(folder),
            None => download_dir.to_owned(),
        }
    }
}

// ---- File names ----------------------------------------------------------

/// Characters that hide text or change its direction, so that a name such as
/// "gpj.exe" can be made to look like "exe.jpg".
fn is_deceptive(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Makes text from a torrent safe to display.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if is_deceptive(c) { '\u{fffd}' } else { c })
        .collect()
}

/// One folder or file name. Windows gives special meaning to many names, for
/// example "D:x" is a path on another drive and "CON" is a device.
fn check_component(name: &str) -> Result<()> {
    let problem = if name.is_empty() || name == "." || name == ".." {
        "it points outside the download folder"
    } else if name.contains(['/', '\\', ':']) {
        "it could write outside the download folder"
    } else if name.chars().any(is_deceptive) {
        "it contains hidden characters"
    } else if name.contains(['<', '>', '"', '|', '?', '*']) {
        "it contains characters Windows does not allow"
    } else if name.ends_with(['.', ' ']) {
        "it ends with a dot or space, which Windows removes"
    } else if name.encode_utf16().count() > 255 {
        "it is too long"
    } else if is_device(name) {
        "Windows reserves it for a device"
    } else {
        return Ok(());
    };
    let shown: String = clean(name).chars().take(80).collect();
    bail!("Blocked: the name \"{shown}\" is not safe because {problem}.")
}

fn is_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    let mut end = stem.chars();
    let last = end.next_back();
    ["COM", "LPT"].contains(&end.as_str())
        && last.is_some_and(|c| matches!(c, '0'..='9' | '¹' | '²' | '³'))
}

/// Checks a full set of file paths, including names the user typed.
pub fn check_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut files = HashSet::new();
    let mut folders = HashSet::new();
    for path in paths {
        path.split('\\').try_for_each(check_component)?;
        let path = path.to_lowercase();
        for (i, _) in path.match_indices('\\') {
            folders.insert(path[..i].to_owned());
        }
        ensure!(
            files.insert(path.clone()),
            "Two files would have the same name: {}",
            clean(&path)
        );
    }
    if let Some(both) = files.intersection(&folders).next() {
        bail!(
            "A file and a folder would have the same name: {}",
            clean(both)
        );
    }
    Ok(())
}

/// Checks one file or folder name.
pub fn check_name(name: &str) -> Result<()> {
    check_component(name)
}

const PROGRAMS: &[&str] = &[
    "exe",
    "scr",
    "com",
    "pif",
    "bat",
    "cmd",
    "msi",
    "msp",
    "mst",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "ps1",
    "psm1",
    "psd1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "wsc",
    "hta",
    "lnk",
    "url",
    "scf",
    "reg",
    "dll",
    "ocx",
    "sys",
    "drv",
    "cpl",
    "msc",
    "jar",
    "chm",
    "inf",
    "gadget",
    "xll",
    "docm",
    "dotm",
    "xlsm",
    "xltm",
    "xlam",
    "pptm",
    "potm",
    "ppsm",
    "library-ms",
    "search-ms",
    "settingcontent-ms",
    "diagcab",
];
const HARMLESS_LOOKING: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "webm", "mp3", "flac", "wav", "m4a", "ogg", "jpg", "jpeg",
    "png", "gif", "webp", "pdf", "epub", "txt", "doc", "docx", "xls", "xlsx", "zip", "rar", "7z",
    "srt", "iso",
];

/// Explains why a file could harm the PC when opened.
pub fn risk(name: &str) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    let ext = ext.trim().to_ascii_lowercase();
    if !PROGRAMS.contains(&ext.as_str()) {
        return None;
    }
    let inner = stem
        .trim_end()
        .rsplit_once('.')
        .map(|(_, e)| e.trim().to_ascii_lowercase());
    match inner.filter(|e| HARMLESS_LOOKING.contains(&e.as_str())) {
        Some(fake) => Some(format!("Program disguised as a .{fake} file")),
        None => Some(format!("Can run code (.{ext})")),
    }
}

/// Tells Windows that a file came from the internet, so SmartScreen and Office
/// treat it with care.
pub fn mark_from_internet(path: &Path) -> std::io::Result<()> {
    if cfg!(windows) && path.is_file() {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")?;
    }
    Ok(())
}

#[cfg(feature = "engine")]
mod torrent {
    use super::*;
    use anyhow::Context;
    use std::{
        net::{IpAddr, Ipv4Addr, Ipv6Addr},
        ops::Range,
    };
    use url::{Host, Url};
    // ---- Torrent files -------------------------------------------------------

    pub fn review_torrent(bytes: &[u8], extra_trackers: &[String]) -> Result<Review> {
        ensure!(
            bytes.len() <= MAX_TORRENT_BYTES,
            "This torrent file is too large."
        );
        let outline = scan(bytes).context("This is not a valid torrent file.")?;
        let (trackers, dropped_trackers) = safe_trackers(
            outline
                .trackers
                .iter()
                .chain(extra_trackers)
                .map(String::as_str),
        );
        let bytes = rebuild(&bytes[outline.info], &trackers);

        let torrent =
            librqbit::torrent_from_bytes(&bytes).context("This torrent file could not be read.")?;
        let info_hash = torrent.info_hash.as_string();
        let info = torrent
            .info
            .data
            .validate()
            .context("This torrent is not safe to add.")?;

        let single = info.info().files.is_none();
        let raw_name = info.name().map(|n| n.into_owned());
        let folder = if single {
            None
        } else {
            let folder = raw_name.clone().unwrap_or_else(|| info_hash.clone());
            check_component(&folder)?;
            Some(folder)
        };

        let mut files = Vec::new();
        let mut total = 0u64;
        for file in info.iter_file_details() {
            ensure!(files.len() < MAX_FILES, "This torrent has too many files.");
            ensure!(
                !file.attrs().symlink,
                "This torrent contains links to other files."
            );
            let parts = file.filename.to_vec();
            for part in &parts {
                check_component(part)?;
            }
            let path = parts.join("\\");
            total = total
                .checked_add(file.len)
                .context("This torrent reports an impossible size.")?;
            files.push(ReviewFile {
                padding: file.attrs().padding,
                risk: parts.last().and_then(|n| risk(n)),
                path: clean(&path),
                len: file.len,
            });
        }

        check_paths(files.iter().filter(|f| !f.padding).map(|f| f.path.as_str()))?;

        let name = clean(&raw_name.unwrap_or_else(|| "Unnamed torrent".into()));
        let private = info.info().private;
        Ok(Review {
            info_hash,
            name,
            folder,
            files,
            total,
            private,
            dropped_trackers,
            bytes,
        })
    }

    pub(super) struct Outline {
        info: Range<usize>,
        trackers: Vec<String>,
    }

    /// Reads the outer layer of a torrent file. It uses no recursion, so deeply
    /// nested input cannot overflow the stack here or in the library later.
    pub(super) fn scan(b: &[u8]) -> Result<Outline> {
        ensure!(b.first() == Some(&b'd'), "not a dictionary");
        let (mut pos, mut info, mut trackers) = (1, None, Vec::new());
        loop {
            if *b.get(pos).context("cut short")? == b'e' {
                ensure!(pos + 1 == b.len(), "unexpected data at the end");
                break;
            }
            let key = string(b, &mut pos)?;
            let start = pos;
            let strings = skip_value(b, &mut pos)?;
            match key {
                b"info" => {
                    ensure!(info.is_none() && b[start] == b'd', "bad info section");
                    info = Some(start..pos);
                }
                b"announce" | b"announce-list" => trackers.extend(
                    strings
                        .into_iter()
                        .filter_map(|r| std::str::from_utf8(&b[r]).ok())
                        .map(str::to_owned),
                ),
                _ => {}
            }
        }
        Ok(Outline {
            info: info.context("no info section")?,
            trackers,
        })
    }

    pub(super) fn string<'a>(b: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
        let colon = b[*pos..]
            .iter()
            .take(12)
            .position(|c| *c == b':')
            .context("bad string")?
            + *pos;
        let digits = &b[*pos..colon];
        ensure!(
            !digits.is_empty() && digits.iter().all(u8::is_ascii_digit),
            "bad string length"
        );
        let len: usize = std::str::from_utf8(digits)?.parse()?;
        let end = (colon + 1)
            .checked_add(len)
            .filter(|e| *e <= b.len())
            .context("cut short")?;
        *pos = end;
        Ok(&b[colon + 1..end])
    }

    /// Steps over one value and returns where the strings inside it are.
    pub(super) fn skip_value(b: &[u8], pos: &mut usize) -> Result<Vec<Range<usize>>> {
        let (mut depth, mut strings) = (0usize, Vec::new());
        loop {
            match *b.get(*pos).context("cut short")? {
                b'd' | b'l' => {
                    depth += 1;
                    ensure!(depth <= MAX_DEPTH, "nested too deeply");
                    *pos += 1;
                }
                b'e' => {
                    depth = depth.checked_sub(1).context("unexpected end")?;
                    *pos += 1;
                }
                b'i' => {
                    let len = b[*pos..]
                        .iter()
                        .take(24)
                        .position(|c| *c == b'e')
                        .context("bad number")?;
                    *pos += len + 1;
                }
                _ => {
                    let len = string(b, pos)?.len();
                    strings.push(*pos - len..*pos);
                }
            }
            if depth == 0 {
                return Ok(strings);
            }
        }
    }

    pub(super) fn rebuild(info: &[u8], trackers: &[String]) -> Vec<u8> {
        let mut out = b"d".to_vec();
        if let Some(first) = trackers.first() {
            out.extend(format!("8:announce{}:{first}", first.len()).bytes());
            out.extend(b"13:announce-listl");
            for t in trackers {
                out.extend(format!("l{}:{t}e", t.len()).bytes());
            }
            out.push(b'e');
        }
        out.extend(b"4:info");
        out.extend(info);
        out.push(b'e');
        out
    }

    // ---- Magnet links and trackers -------------------------------------------

    pub struct SafeMagnet {
        pub link: String,
        pub info_hash: String,
        pub trackers: Vec<String>,
        pub dropped_trackers: usize,
    }

    /// Keeps only the torrent's ID and its public trackers. Everything else in the
    /// link, such as peer addresses chosen by its author, is thrown away.
    pub fn review_magnet(link: &str) -> Result<SafeMagnet> {
        let link = link.trim();
        ensure!(
            link.len() <= MAX_MAGNET_LEN,
            "This magnet link is too long."
        );
        ensure!(
            link.get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("magnet:")),
            "Paste a link that starts with magnet:"
        );
        let magnet = librqbit::Magnet::parse(link).context("This magnet link is not valid.")?;
        let id = magnet
            .as_id20()
            .context("This magnet link uses a torrent version Teal can't download.")?;
        let (trackers, dropped_trackers) =
            safe_trackers(magnet.trackers.iter().map(String::as_str));
        Ok(SafeMagnet {
            link: librqbit::Magnet::from_id20(id, trackers.clone(), None).to_string(),
            info_hash: id.as_string(),
            trackers,
            dropped_trackers,
        })
    }

    pub(super) fn safe_trackers<'a>(all: impl Iterator<Item = &'a str>) -> (Vec<String>, usize) {
        let (mut kept, mut seen, mut dropped) = (Vec::new(), HashSet::new(), 0);
        for tracker in all {
            if !seen.insert(tracker) {
                continue;
            }
            if kept.len() < MAX_TRACKERS && is_public_tracker(tracker) {
                kept.push(tracker.to_owned());
            } else {
                dropped += 1;
            }
        }
        (kept, dropped)
    }

    /// A torrent must not be able to make this PC send requests to itself, the
    /// router, or other devices at home.
    pub(super) fn is_public_tracker(tracker: &str) -> bool {
        let Some((scheme, rest)) = tracker.split_once("://") else {
            return false;
        };
        if !["http", "https", "udp"].contains(&scheme.to_ascii_lowercase().as_str()) {
            return false;
        }
        // Reading it as http also decodes disguised addresses such as 0x7f.1.
        let Ok(url) = Url::parse(&format!("http://{rest}")) else {
            return false;
        };
        match url.host() {
            Some(Host::Ipv4(ip)) => is_public(IpAddr::V4(ip)),
            Some(Host::Ipv6(ip)) => is_public(IpAddr::V6(ip)),
            Some(Host::Domain(d)) => {
                let d = d.trim_end_matches('.').to_ascii_lowercase();
                d.contains('.')
                    && ![".localhost", ".local", ".lan", ".internal", ".home.arpa"]
                        .iter()
                        .any(|s| d.ends_with(s))
            }
            None => false,
        }
    }

    pub(super) fn is_public(ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(ip) => {
                let [a, b, ..] = ip.octets();
                !(ip.is_private()
                    || ip.is_loopback()
                    || ip.is_link_local()
                    || ip.is_multicast()
                    || ip == Ipv4Addr::BROADCAST
                    || a == 0
                    || (a == 100 && (64..128).contains(&b)))
            }
            IpAddr::V6(ip) => match ip.to_ipv4() {
                Some(v4) if ip != Ipv6Addr::LOCALHOST => is_public(IpAddr::V4(v4)),
                _ => {
                    let s = ip.segments()[0];
                    !(ip.is_loopback()
                        || ip.is_multicast()
                        || (s & 0xfe00) == 0xfc00
                        || (s & 0xffc0) == 0xfe80)
                }
            },
        }
    }
}
#[cfg(feature = "engine")]
pub use torrent::{SafeMagnet, review_magnet, review_torrent};

#[cfg(all(test, feature = "engine"))]
mod tests {
    use super::torrent::is_public_tracker;
    use super::*;

    fn s(v: &str) -> String {
        format!("{}:{v}", v.len())
    }

    fn info(name: &str, files: &[&[&str]]) -> String {
        let pieces = "20:aaaaaaaaaaaaaaaaaaaa";
        if files.is_empty() {
            return format!(
                "d6:lengthi10e4:name{}12:piece lengthi16384e6:pieces{pieces}e",
                s(name)
            );
        }
        let list: String = files
            .iter()
            .map(|p| {
                format!(
                    "d6:lengthi1e4:pathl{}ee",
                    p.iter().map(|c| s(c)).collect::<String>()
                )
            })
            .collect();
        format!(
            "d5:filesl{list}e4:name{}12:piece lengthi16384e6:pieces{pieces}e",
            s(name)
        )
    }

    fn single(name: &str) -> Result<Review> {
        review_torrent(format!("d4:info{}e", info(name, &[])).as_bytes(), &[])
    }

    fn multi(name: &str, files: &[&[&str]]) -> Result<Review> {
        review_torrent(format!("d4:info{}e", info(name, files)).as_bytes(), &[])
    }

    #[test]
    fn accepts_ordinary_torrents() {
        let r = single("ubuntu-26.04.iso").unwrap();
        assert_eq!(
            (r.name.as_str(), r.total, r.folder),
            ("ubuntu-26.04.iso", 10, None)
        );
        let r = multi("Sintel", &[&["film.mkv"], &["subs", "日本語.srt"]]).unwrap();
        assert_eq!(r.folder.as_deref(), Some("Sintel"));
        assert_eq!(r.files[1].path, "subs\\日本語.srt");
    }

    #[test]
    #[cfg(windows)]
    fn a_drive_prefix_really_would_escape() {
        // The reason check_component refuses colons.
        assert_eq!(
            Path::new("C:\\Downloads").join("D:evil.exe"),
            PathBuf::from("D:evil.exe")
        );
    }

    #[test]
    fn blocks_names_that_escape_or_mislead() {
        for bad in [
            "..",
            ".",
            "a/b",
            "a\\b",
            "C:evil.exe",
            "D:",
            "file.txt:hidden",
            "CON",
            "nul.txt",
            "com1.log",
            "LPT¹",
            "name.",
            "name ",
            "a\0b",
            "a\nb",
            "photo\u{202e}gpj.exe",
            "what?",
        ] {
            assert!(single(bad).is_err(), "single {bad:?}");
            assert!(multi(bad, &[&["ok"]]).is_err(), "folder {bad:?}");
            assert!(multi("ok", &[&[bad, "x"]]).is_err(), "subfolder {bad:?}");
            assert!(multi("ok", &[&["x", bad]]).is_err(), "file {bad:?}");
        }
        assert!(single(&"x".repeat(256)).is_err());
        assert!(multi("ok", &[&["Read.txt"], &["read.TXT"]]).is_err());
    }

    #[test]
    fn refuses_broken_or_hostile_files() {
        let deep = format!(
            "d1:x{}{}4:info{}e",
            "l".repeat(100_000),
            "e".repeat(100_000),
            info("a", &[])
        );
        for bad in [
            &b""[..],
            b"d",
            b"de",
            b"i1e",
            b"d4:infoi1ee",
            b"d4:info99999999999:xe",
            b"<html>",
            b"d-1:xe",
            deep.as_bytes(),
        ] {
            assert!(review_torrent(bad, &[]).is_err());
        }
        assert!(review_torrent(&vec![b'd'; MAX_TORRENT_BYTES + 1], &[]).is_err());
    }

    #[test]
    fn every_truncation_is_an_error_not_a_crash() {
        let whole = format!(
            "d8:announce{}4:info{}e",
            s("udp://t.example.org:80"),
            info("a", &[&["b"]])
        );
        for end in 0..whole.len() {
            assert!(review_torrent(&whole.as_bytes()[..end], &[]).is_err());
        }
        assert!(review_torrent(whole.as_bytes(), &[]).is_ok());
    }

    #[test]
    fn rebuilding_keeps_the_id_and_drops_local_trackers() {
        let raw = info("a", &[]);
        let plain = review_torrent(format!("d4:info{raw}e").as_bytes(), &[]).unwrap();
        let t = format!(
            "d8:announce{}13:announce-listll{}el{}ee7:comment{}4:info{raw}e",
            s("http://192.168.1.1/admin"),
            s("udp://tracker.example.org:1337"),
            s("http://0x7f.1/x"),
            s("hello"),
        );
        let r = review_torrent(t.as_bytes(), &[]).unwrap();
        assert_eq!(r.info_hash, plain.info_hash);
        assert_eq!(r.dropped_trackers, 2);
        let out = String::from_utf8_lossy(&r.bytes);
        assert!(
            out.contains("tracker.example.org")
                && !out.contains("192.168")
                && !out.contains("hello")
        );
    }

    #[test]
    fn only_public_trackers_are_allowed() {
        for ok in [
            "udp://tracker.example.org:1337/announce",
            "https://t.example.com/a",
            "http://8.8.8.8/a",
        ] {
            assert!(is_public_tracker(ok), "{ok}");
        }
        for bad in [
            "http://localhost/a",
            "http://127.0.0.1/a",
            "udp://127.0.0.1:80",
            "udp://2130706433:80",
            "http://10.0.0.1/",
            "http://192.168.0.1/",
            "http://169.254.169.254/latest",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[fd00::1]/",
            "http://router/",
            "http://nas.local/",
            "http://localhost./",
            "file:///c:/x",
            "ftp://example.org/",
            "nonsense",
            "http://100.64.0.1/",
        ] {
            assert!(!is_public_tracker(bad), "{bad}");
        }
    }

    #[test]
    fn magnets_are_stripped_to_essentials() {
        let hash = "cab507494d02ebb1178b38f2e9d7be299c86b862";
        let m = review_magnet(&format!(
            "magnet:?xt=urn:btih:{hash}&dn=x&tr=udp%3A%2F%2Ft.example.org%3A80&tr=http%3A%2F%2F127.0.0.1%2F&x.pe=10.0.0.5:22"
        ))
        .unwrap();
        assert_eq!(
            (m.info_hash.as_str(), m.trackers.len(), m.dropped_trackers),
            (hash, 1, 1)
        );
        assert!(!m.link.contains("127.0.0.1") && !m.link.contains("x.pe"));
        for bad in [
            "",
            "http://example.org/a.torrent",
            "magnet:?xt=nope",
            "C:\\x.torrent",
        ] {
            assert!(review_magnet(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn spots_risky_files() {
        assert_eq!(
            risk("movie.mp4.exe").unwrap(),
            "Program disguised as a .mp4 file"
        );
        assert_eq!(
            risk("movie.mkv       .SCR").unwrap(),
            "Program disguised as a .mkv file"
        );
        assert_eq!(risk("setup.exe").unwrap(), "Can run code (.exe)");
        for fine in ["movie.mp4", "readme", "archive.tar.gz", "ubuntu.iso"] {
            assert!(risk(fine).is_none());
        }
    }

    #[test]
    #[cfg(windows)]
    fn marks_downloads_without_changing_them() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.exe");
        std::fs::write(&file, "content").unwrap();
        mark_from_internet(&file).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"content");
        let mark = std::fs::read_to_string(format!("{}:Zone.Identifier", file.display())).unwrap();
        assert!(mark.contains("ZoneId=3"));
    }
}
