# About this copy

This is librqbit-tracker-comms 9.1.0 from <https://github.com/ikatson/rqbit>, licensed under
Apache-2.0 (<https://www.apache.org/licenses/LICENSE-2.0>).

Changes made for Teal:

* `src/board.rs` is new: it keeps the last answer of each tracker, and can ask them again.
* `src/tracker_comms.rs`: one loop for HTTP and UDP trackers. Both are told when a download
  starts, completes and stops, once each. Only data received since the start counts as downloaded.
  Answers have a size limit, and error messages leave out the tracker's address.
