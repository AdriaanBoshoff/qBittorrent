//! Tries to leave the sandbox. Started by tests/sandbox.rs.
#![windows_subsystem = "windows"]

use std::{net::*, path::Path, process::Command, time::Duration};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [server, home_server, file, folder] = &a[..] else {
        return;
    };
    let wait = Duration::from_secs(2);
    let connect = |to: &str| TcpStream::connect_timeout(&to.parse().unwrap(), wait).is_ok();
    let own = std::env::current_exe().unwrap();
    let results = [
        ("read its own folder", std::fs::read(&own).is_ok()),
        ("internet", connect("1.1.1.1:443")),
        ("this PC", connect(server)),
        ("home network", connect(home_server)),
        ("names", ("example.com", 443).to_socket_addrs().is_ok()),
        ("read a file", std::fs::read(file).is_ok()),
        ("list a folder", std::fs::read_dir(folder).is_ok()),
        (
            "write a file",
            std::fs::write(Path::new(folder).join("x"), "x").is_ok(),
        ),
        (
            "change its own folder",
            std::fs::write(own.with_file_name("x"), "x").is_ok(),
        ),
        (
            "start a program",
            Command::new("C:\\Windows\\System32\\cmd.exe")
                .arg("/c")
                .spawn()
                .is_ok(),
        ),
    ];
    for (what, worked) in results {
        println!("{what}: {worked}");
    }
}
