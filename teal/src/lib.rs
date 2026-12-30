#![forbid(unsafe_code)]
//! Teal can be built in three ways. `window` is the program for Windows. `engine` alone has no
//! window, for servers. `remote` alone is the interface in a browser, where the engine is far away.

pub mod activity;
pub mod adapters;
#[cfg(windows)]
pub mod autostart;
pub mod blocks;
#[cfg(feature = "engine")]
pub mod engine;
#[cfg(not(feature = "engine"))]
#[path = "remote.rs"]
pub mod engine;
#[cfg(all(windows, feature = "engine"))]
pub mod firewall;
#[cfg(feature = "engine")]
mod folders;
#[cfg(feature = "engine")]
pub mod geo;
pub mod history;
#[cfg(windows)]
pub mod links;
pub mod model;
#[cfg(feature = "engine")]
pub mod moving;
pub mod safety;
#[cfg(feature = "engine")]
pub mod server;
pub mod settings;
#[cfg(feature = "engine")]
pub mod storage;
#[cfg(feature = "engine")]
pub mod stream;
#[cfg(feature = "ui")]
pub mod ui;
pub mod web;
