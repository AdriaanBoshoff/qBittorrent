//! Gives the Windows program its icon and name, and finds the interface for browsers.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/teal.ico");
    #[cfg(windows)]
    if Path::new("assets/teal.ico").exists()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/teal.ico");
        resource.set("ProductName", "Teal");
        resource.set("FileDescription", "Teal");
        resource.compile().expect("could not add the icon");
    }
    if std::env::var_os("CARGO_FEATURE_ENGINE").is_some() {
        web();
    }
}

/// Made by web/build.sh or web\build.ps1. Without it, Teal works, but browsers only get the
/// simple page.
fn web() {
    let folder = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let mut made = Path::new(&folder).join("web").join("made");
    println!("cargo:rerun-if-changed=web/made");
    if !made.join("teal.wasm.gz").exists() {
        made = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        std::fs::write(made.join("teal.wasm.gz"), []).unwrap();
        std::fs::write(made.join("teal.js"), []).unwrap();
    }
    println!("cargo:rustc-env=TEAL_WEB={}", made.display());
}
