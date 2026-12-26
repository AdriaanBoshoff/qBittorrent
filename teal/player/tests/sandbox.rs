//! Checks that the sandbox really keeps a program in.
#![cfg(windows)]

use std::{io::Read, net::*, path::Path, time::Duration};
use teal_player::sandbox;

#[test]
fn nothing_gets_out() {
    let probe = Path::new(env!("CARGO_TARGET_TMPDIR")).join("../debug/examples/probe.exe");
    let temp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sandbox test");
    let (program, private) = (temp.join("program"), temp.join("private"));
    std::fs::create_dir_all(&program).unwrap();
    std::fs::create_dir_all(&private).unwrap();
    std::fs::copy(probe, program.join("probe.exe")).unwrap();
    let secret = private.join("secret.txt");
    std::fs::write(&secret, "secret").unwrap();

    let server = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = server.local_addr().unwrap().port();
    // Only picks the address of this PC in the home network. Nothing is sent.
    let own = UdpSocket::bind("0.0.0.0:0").unwrap();
    own.connect("192.0.2.1:9").unwrap();
    let home = SocketAddr::new(own.local_addr().unwrap().ip(), port);
    assert!(TcpStream::connect_timeout(&home, Duration::from_secs(2)).is_ok());

    let quoted = |p: &Path| format!("\"{}\"", p.display());
    let arguments = format!(
        "127.0.0.1:{port} {home} {} {}",
        quoted(&secret),
        quoted(&private)
    );
    let (process, mut output, _input) = sandbox::start(&program, "probe.exe", &arguments).unwrap();
    let mut text = String::new();
    output.read_to_string(&mut text).unwrap();
    drop(process);
    println!("{text}");
    let (own, others) = text.split_once('\n').unwrap();
    assert_eq!(own, "read its own folder: true");
    assert_eq!(others.lines().count(), 9);
    assert!(!others.contains("true"), "{text}");
}
