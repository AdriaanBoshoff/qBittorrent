# Teal

A small BitTorrent client for you and a few friends, written in Rust. It is a new program that takes
qBittorrent as its example. It does not share code with the C++ project around it.

## Run

```powershell
cargo run --release
```

The finished program is `target\release\teal.exe`. You can pass it a magnet link or a torrent file.
Closing the window keeps it running in the tray. Starting it again brings the window back.

The player needs some files from VLC. This gets them once (145 MB download, 42 MB kept):

```powershell
powershell -ExecutionPolicy Bypass -File player\get-vlc.ps1
```

Play only works in the packaged program below, where those files sit in `player` next to `Teal.exe`.

## Share it with friends

```powershell
powershell -ExecutionPolicy Bypass -File package.ps1
```

This makes two files. Neither is signed, so Windows warns about them on other PCs. There is no
automatic update, but a newer installer updates an older copy.

* `dist\Teal-Setup-<version>.exe` installs Teal for one Windows account, without administrator
  rights. It closes a running Teal first, and either replaces all files or none. Removing Teal in
  Windows Settings keeps the downloads. It also keeps the settings, unless you choose otherwise.
* `dist\Teal-<version>.zip` is the same program without an installer.

## Make it yours

* Colours, sizes and fonts: `src/ui/theme.rs`
* Window and dialogs: `src/ui/mod.rs` and `src/ui/add.rs`
* Player window: `src/ui/player.rs`
* Installer: `installer/src/ui.rs`, with pictures from
  `cargo run -p teal-setup --example preview -- pictures`
* Web panel: `assets/web`. To see it with sample data, run
  `cargo run --example web_panel -- some-empty-folder 8443`.
* App icon: `src/ui/icon.rs`, then `cargo run --example icon`
* Pictures of every screen, with sample data: `cargo run --example preview -- pictures`

## How it protects you

* A torrent is checked and shown to you before anything is written to disk.
* Names that could write outside the download folder are refused. This includes `..`, drive names
  such as `D:file.exe`, Windows device names, hidden characters and links. Names you type are
  checked in the same way.
* Files that can run code start unselected, and disguised ones such as `film.mp4.exe` are pointed out.
* Windows is told that new files came from the internet, so SmartScreen checks programs.
* Films and music are read by a separate program, `teal-player.exe`, that Windows keeps in a sandbox.
  It can't reach the internet, your files or other programs, and gets no file names. Teal checks
  every picture and request it sends. A test tries to get out of this sandbox in nine ways.
* Only the VLC files that playing needs are included. Everything for network streams, discs,
  scripts and playlists is left out.
* Outside its player, Teal opens folders but never a downloaded file.
* Existing files are not overwritten unless you ask for it.
* Tracker addresses that point to this PC or the home network are removed.
* There is no telemetry, update check or web content.
* The web panel is off until you turn it on, and then only this PC can open it, unless you allow
  other devices. It uses HTTPS with its own certificate, which is renewed by itself. Passwords are
  stored as Argon2id hashes. Five wrong ones in a row mean a wait of 15 minutes. Addresses outside
  your home network get no answer, unless you change the list. Keep it off the public internet:
  don't open its port in your router.
* Country, provider and VPN details of peers are looked up on your PC. Teal downloads the data only
  if you turn this on, so no website learns who you connect to.
* Sharing can stop when a download finishes, or be off completely. "Never share" also refuses
  uploads while downloading.
* Router port opening is off by default. If a chosen blocklist can't be read, Teal stays offline.

## What it can't do

* Hide your IP address from the people you share a torrent with.
* Encrypt peer connections. The BitTorrent library (librqbit) does not support that, so an internet
  provider can recognise BitTorrent traffic.
* Turn off public peer search for one torrent. The setting covers all torrents. Torrents marked as
  private by their maker never use it.
* Check host names of trackers for local addresses. Only addresses written as numbers and
  well-known local names are removed.
* Know for certain who uses a VPN. The label comes from public lists of address ranges, which are
  never complete. "Datacenter" can also mean a VPN or a rented server.
* Show everyone in a torrent. The Peers tab lists the people you are connected to.
* Protect the saved proxy password from other programs in your Windows account. It is in Teal's
  settings file as plain text.
* Update VLC by itself. When VLC fixes a security problem, change the version and checksum in
  `player/get-vlc.ps1` and make a new package.
* Show HDR films with their full colours, or use subtitles from a separate file.

## Test

```powershell
cargo test --workspace
```

These play small films in the real sandbox, and need the VLC files. One plays a soft tone:

```powershell
cargo test -p teal-player --test playback -- --ignored --test-threads=1
```

The download tests run between two clients on this PC and do not use the internet. Two more checks
do, and only run when asked:

```powershell
cargo test --lib -- --ignored
$env:TEAL_TEST_TORRENT = "some.torrent"; cargo test --test public -- --ignored
```

## Thanks to

* librqbit, Apache-2.0. `vendor/librqbit` is a copy with small changes, listed in its `TEAL.md`.
* [VLC](https://www.videolan.org) 3.0.24 by VideoLAN, LGPL 2.1 or later. Not part of this repository.
* IP Geolocation by [DB-IP](https://db-ip.com), CC BY 4.0. Downloaded by the app, not included.
* VPN and datacenter lists by [X4BNet](https://github.com/X4BNet/lists_vpn). Also not included.
* Font: Hanken Grotesk, under the SIL Open Font License (`assets/OFL.txt`).
