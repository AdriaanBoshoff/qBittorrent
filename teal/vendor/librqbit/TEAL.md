# About this copy

This is librqbit 9.1.0 from <https://github.com/ikatson/rqbit>, licensed under Apache-2.0
(<https://www.apache.org/licenses/LICENSE-2.0>).

Changes made for Teal:

* `src/torrent_state/live/peer/stats/snapshot.rs`: `PeerStats` also reports `pieces` and `seeder`.
* `src/storage`, `src/torrent_state/live/mod.rs`: a finished file is reopened read-only, so that
  Windows can start it while Teal shares it.
* `FilesystemStorageFactory::root` overrides the folder of a torrent, and
  `ManagedTorrent::reopen_files` opens the files of a paused torrent again, for moving them.
* Each torrent has a peer ID of its own, see `Session::peer_id_for`. An empty
  `client_name_and_version` hides the program, also in the peer ID.
* `SessionOptions::disable_pex` turns the exchange of peer lists off.
* `SessionOptions::hide_percent` reports fewer pieces to peers than there are.
* With a proxy, UDP trackers are left out, because they can't use it.
* `Session::own_ip` is the address that other peers report, and
  `TorrentStateLive::peer_file_bytes` says how much of each file a peer has.
* `ManagedTorrent::set_file_ranks`: files with a lower rank are downloaded first.
* `SessionOptions::blocked` decides about each address, also while a magnet link is looked up,
  and `ManagedTorrent::disconnect_blocked` closes connections that are open already.
* `src/session.rs`, `src/torrent_state/mod.rs`: a torrent keeps a list with the state of its
  trackers, `Session::recheck` checks all files again, and `Session::stop` gives trackers a
  moment to hear that Teal stops.
* `src/lookup.rs`: `AddTorrentOptions::lookup` counts the peers and trackers while the file list
  of a magnet link is fetched.
* Tests, examples, the web interface and the build script were removed.

To update: copy the new version here, apply the first change again, and run `cargo test` in `teal`.
`cargo audit` can't check this folder, so watch the project's releases for security fixes.
