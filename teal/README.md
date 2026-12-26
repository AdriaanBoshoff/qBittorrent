# Teal

A small BitTorrent client for personal use, written in Rust. It is a new program that takes
qBittorrent as its example. It does not share code with the C++ project around it.

## Run

```powershell
cargo run --release
```

The finished program is `target\release\teal.exe`. You can pass it a magnet link or a torrent file.

## Make it yours

* Colours, sizes and fonts: `src/ui/theme.rs`
* Window and dialogs: `src/ui/mod.rs` and `src/ui/add.rs`
* Pictures of every screen, with sample data: `cargo run --example preview -- pictures`

## How it protects you

* A torrent is checked and shown to you before anything is written to disk.
* Names that could write outside the download folder are refused. This includes `..`, drive names
  such as `D:file.exe`, Windows device names, hidden characters and links. Names you type are
  checked in the same way.
* Files that can run code start unselected, and disguised ones such as `film.mp4.exe` are pointed out.
* Windows is told that new files came from the internet, so SmartScreen checks programs.
* Teal opens folders, but never a downloaded file.
* Existing files are not overwritten unless you ask for it.
* Tracker addresses that point to this PC or the home network are removed.
* There is no remote control, telemetry, update check or web content.
* Router port opening is off by default. If a chosen blocklist can't be read, Teal stays offline.

## What it can't do

* Hide your IP address from the people you share a torrent with.
* Encrypt peer connections. The BitTorrent library (librqbit) does not support that, so an internet
  provider can recognise BitTorrent traffic.
* Turn off public peer search for one torrent. The setting covers all torrents. Torrents marked as
  private by their maker never use it.
* Check host names of trackers for local addresses. Only addresses written as numbers and
  well-known local names are removed.
* Change the file selection or names after a torrent is added.

## Test

```powershell
cargo test
```

The download tests run between two clients on this PC and do not use the internet.

Font: Hanken Grotesk, under the SIL Open Font License (`assets/OFL.txt`).
