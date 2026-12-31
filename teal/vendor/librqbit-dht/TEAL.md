# About this copy

This is librqbit-dht 9.1.0 from <https://github.com/ikatson/rqbit>, licensed under
Apache-2.0 (<https://www.apache.org/licenses/LICENSE-2.0>).

Changes made for Teal, all in `src/dht.rs` and `src/error.rs`:

* `DhtConfig::sleep_after`: without anybody asking for peers, nothing is sent or answered. It wakes
  up for `get_peers`, and sleeps again some time after the last search ended. The computers it knew
  are then asked first, next to the usual starting points.
* `DhtConfig::blocked`: nothing is sent to these addresses, and nothing from them is read.

The example is left out.
