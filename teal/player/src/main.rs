//! The sandboxed side. VLC's library reads the film through one pipe and the
//! pictures leave through another. This program never gets a path or an address.
#![windows_subsystem = "windows"]

#[cfg(windows)]
mod vlc;

fn main() {
    #[cfg(windows)]
    vlc::main();
}
