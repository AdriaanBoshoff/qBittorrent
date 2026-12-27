//! A download that finds its peer through a tracker on this PC.

use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
    TorrentStatsState, tracker_comms::TrackerState,
};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Answers every question with one peer, and keeps the questions.
fn tracker(peer: SocketAddr) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}/key/announce", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buffer = [0; 4096];
            let n = stream.read(&mut buffer).unwrap_or(0);
            let text = String::from_utf8_lossy(&buffer[..n]);
            let line = text.lines().next().unwrap_or_default().to_owned();
            if line.is_empty() {
                continue;
            }
            log.lock().unwrap().push(line);
            let SocketAddr::V4(peer) = peer else { panic!() };
            let mut body =
                b"d8:completei5e10:incompletei2e8:intervali1800e12:min intervali1e5:peers6:"
                    .to_vec();
            body.extend(peer.ip().octets());
            body.extend(peer.port().to_be_bytes());
            body.push(b'e');
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&[head.as_bytes(), &body].concat());
        }
    });
    (url, asked)
}

async fn session(folder: &Path) -> Arc<Session> {
    let options = SessionOptions {
        dht: None,
        disable_local_service_discovery: true,
        listen: Some(ListenerOptions {
            listen_addr: (Ipv4Addr::LOCALHOST, 0).into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    Session::new_with_opts(folder.to_owned(), options)
        .await
        .unwrap()
}

async fn until(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..600 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("gave up waiting: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn trackers_hear_everything_once_and_files_can_be_checked_again() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.bin"), vec![7; 3_000_000]).unwrap();
    std::fs::write(source.join("b.bin"), vec![9; 100_000]).unwrap();
    let made = librqbit::create_torrent(
        &source,
        CreateTorrentOptions::default(),
        &librqbit::spawn_utils::BlockingSpawner::new(2),
    )
    .await
    .unwrap();
    let bytes = made.as_bytes().unwrap();
    let seeder = session(&source).await;
    let add = |folder: &Path, trackers| AddTorrentOptions {
        overwrite: true,
        output_folder: Some(folder.to_str().unwrap().into()),
        trackers,
        ..Default::default()
    };
    seeder
        .add_torrent(
            AddTorrent::from_bytes(bytes.clone()),
            Some(add(&source, None)),
        )
        .await
        .unwrap();
    let port = seeder.listen_addr().unwrap().port();
    let (url, asked) = tracker((Ipv4Addr::LOCALHOST, port).into());

    let target = temp.path().join("target");
    let client = session(&target).await;
    // Files that are made by Teal itself may exist when they are checked again.
    let mut options = add(&target, Some(vec![url]));
    options.overwrite = false;
    let t = client
        .add_torrent(AddTorrent::from_bytes(bytes), Some(options))
        .await
        .unwrap()
        .into_handle()
        .unwrap();
    t.wait_until_completed().await.unwrap();
    let count = |what: &str| {
        let asked = asked.lock().unwrap();
        asked.iter().filter(|l| l.contains(what)).count()
    };
    until("completed", || count("event=completed") == 1).await;
    let row = t.shared().board.rows().remove(0);
    assert_eq!(row.state, TrackerState::Working);
    assert_eq!(
        (row.peers, row.seeders, row.leechers),
        (Some(1), Some(5), Some(2))
    );
    assert_eq!(count("event=started"), 1);
    assert!(asked.lock().unwrap()[0].contains("left=3100000"));

    let before = asked.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    t.shared().board.ask_again();
    until("asked again", || asked.lock().unwrap().len() == before + 1).await;
    assert!(!asked.lock().unwrap()[before].contains("event="));

    // A damaged file is found and repaired.
    let file = target.join("a.bin");
    let mut damaged = std::fs::read(&file).unwrap();
    damaged[1_000_000] = 0;
    std::fs::write(&file, damaged).unwrap();
    client.recheck(&t).unwrap();
    until("checked", || {
        matches!(t.stats().state, TorrentStatsState::Live) && t.stats().finished
    })
    .await;
    until("repaired", || {
        std::fs::read(&file).unwrap() == vec![7; 3_000_000]
    })
    .await;
    assert_eq!(count("event=stopped"), 1);
    until("started again", || count("event=started") == 2).await;
    // Only the repaired part counts as downloaded in this start.
    client.stop().await;
    let asked = asked.lock().unwrap();
    let last = asked.last().unwrap();
    assert!(last.contains("event=stopped"), "{last}");
    assert!(!last.contains("downloaded=3100000"), "{last}");
}
