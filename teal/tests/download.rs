//! Downloads between two clients on this PC. Nothing leaves the computer.

use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use teal::{
    engine::{Command, Engine, Event, Health, NewTorrent, Status, Torrent},
    safety::Review,
    settings::{Settings, Sharing},
};

const PATIENCE: Duration = Duration::from_secs(40);

fn wait<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(start.elapsed() < PATIENCE, "gave up waiting: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Seeder {
    _runtime: tokio::runtime::Runtime,
    _session: Arc<Session>,
    address: SocketAddr,
    magnet: String,
    torrent: Vec<u8>,
}

fn seed(folder: &Path) -> Seeder {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (session, address, magnet, torrent) = runtime.block_on(async {
        let made = librqbit::create_torrent(
            folder,
            CreateTorrentOptions::default(),
            &librqbit::spawn_utils::BlockingSpawner::new(4),
        )
        .await
        .unwrap();
        let bytes = made.as_bytes().unwrap();
        let session = Session::new_with_opts(
            folder.to_owned(),
            SessionOptions {
                dht: None,
                disable_local_service_discovery: true,
                listen: Some(ListenerOptions {
                    listen_addr: (Ipv4Addr::LOCALHOST, 0).into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let t = session
            .add_torrent(
                AddTorrent::from_bytes(bytes.clone()),
                Some(AddTorrentOptions {
                    overwrite: true,
                    output_folder: Some(folder.to_str().unwrap().into()),
                    ..Default::default()
                }),
            )
            .await
            .unwrap()
            .into_handle()
            .unwrap();
        t.wait_until_completed().await.unwrap();
        let port = session.listen_addr().unwrap().port();
        let magnet = format!("magnet:?xt=urn:btih:{}", t.info_hash().as_string());
        (
            session,
            (Ipv4Addr::LOCALHOST, port).into(),
            magnet,
            bytes.to_vec(),
        )
    });
    Seeder {
        _runtime: runtime,
        _session: session,
        address,
        magnet,
        torrent,
    }
}

fn start(data: &Path, settings: Settings) -> Engine {
    std::fs::create_dir_all(data).unwrap();
    let engine = Engine::start(data.to_owned(), settings, || {}).unwrap();
    wait("engine to start", || {
        (engine.snapshot().health == Health::Running).then_some(())
    });
    engine
}

fn reviewed(engine: &Engine) -> Result<Review, String> {
    wait("review", || match engine.events.try_recv() {
        Ok(Event::Reviewed(r)) => Some(r),
        Ok(Event::Problem(p)) => panic!("{p}"),
        _ => None,
    })
}

fn added(engine: &Engine) -> Result<String, String> {
    wait("add", || match engine.events.try_recv() {
        Ok(Event::Added(r)) => Some(r),
        _ => None,
    })
}

fn wait_for(engine: &Engine, status: Status) -> Torrent {
    wait(&format!("{status:?}"), || {
        engine.snapshot().torrents.into_iter().find(|t| {
            assert_ne!(t.status, Status::Error, "{:?}", t.error);
            t.status == status
        })
    })
}

fn content(seed: u32, len: usize) -> Vec<u8> {
    let mut x = seed;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

#[test]
fn downloads_renames_skips_resumes_and_removes() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Original");
    std::fs::create_dir_all(source.join("extras")).unwrap();
    let film = content(1, 5_000_000);
    let notes = content(2, 70_001);
    std::fs::write(source.join("film.mkv"), &film).unwrap();
    std::fs::write(source.join("setup.exe"), content(3, 900_000)).unwrap();
    std::fs::write(source.join("extras").join("notes.txt"), &notes).unwrap();
    let seeder = seed(&source);

    let downloads = temp.path().join("Downloads");
    let settings = Settings {
        download_dir: downloads.clone(),
        discovery: false,
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    let data = temp.path().join("data");
    let mut engine = start(&data, settings.clone());

    // A magnet link is reviewed before anything is written.
    engine.send(Command::ReviewMagnet(seeder.magnet.clone()));
    let review = reviewed(&engine).unwrap();
    assert_eq!(review.files.len(), 3);
    assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 0);

    // Rename the folder and the film, and leave out the program.
    let paths: Vec<String> = review
        .files
        .iter()
        .map(|f| match f.path.as_str() {
            "film.mkv" => "Films\\My film.mkv".into(),
            other => other.to_owned(),
        })
        .collect();
    let wanted: Vec<usize> = (0..3).filter(|i| review.files[*i].risk.is_none()).collect();
    assert_eq!(wanted.len(), 2);
    let new = |review: &Review, folder: &str| {
        Command::Add(Box::new(NewTorrent {
            review: review.clone(),
            download_dir: downloads.clone(),
            folder: Some(folder.into()),
            paths: paths.clone(),
            wanted: wanted.clone(),
            reuse_files: false,
        }))
    };

    // Unsafe names typed by hand are refused too.
    for bad in ["..", "C:", "a\\..\\b", "CON"] {
        engine.send(new(&review, bad));
        assert!(added(&engine).is_err(), "{bad}");
    }
    // Existing files are never overwritten silently.
    let root = downloads.join("Renamed");
    std::fs::create_dir_all(root.join("Films")).unwrap();
    std::fs::write(root.join("Films\\My film.mkv"), "mine").unwrap();
    engine.send(new(&review, "Renamed"));
    assert!(added(&engine).unwrap_err().contains("already exists"));
    assert_eq!(
        std::fs::read(root.join("Films\\My film.mkv")).unwrap(),
        b"mine"
    );
    std::fs::remove_dir_all(&root).unwrap();

    engine.send(new(&review, "Renamed"));
    assert_eq!(added(&engine).unwrap(), "Renamed");
    let t = wait_for(&engine, Status::Seeding);
    assert_eq!((t.name.as_str(), t.progress()), ("Renamed", 1.0));
    assert_eq!(
        std::fs::read(root.join("Films\\My film.mkv")).unwrap(),
        film
    );
    assert_eq!(
        std::fs::read(root.join("extras\\notes.txt")).unwrap(),
        notes
    );
    assert!(!root.join("setup.exe").exists() && !root.join("film.mkv").exists());
    #[cfg(windows)]
    {
        let mark = root.join("Films\\My film.mkv:Zone.Identifier");
        assert!(std::fs::read_to_string(mark).unwrap().contains("ZoneId=3"));
    }

    // The same torrent can't be added twice.
    engine.send(Command::ReviewMagnet(seeder.magnet.clone()));
    assert!(
        reviewed(&engine)
            .unwrap_err()
            .contains("already in your list")
    );

    // Pausing and a restart keep the names and the progress.
    engine.send(Command::Pause(t.id.clone()));
    wait_for(&engine, Status::Finished);
    engine.stop();
    let mut engine = start(&data, settings);
    let t = wait_for(&engine, Status::Finished);
    assert_eq!(t.name, "Renamed");
    engine.send(Command::Resume(t.id.clone()));
    wait_for(&engine, Status::Seeding);
    assert!(!root.join("film.mkv").exists());

    // Removing with files clears only this torrent's files.
    std::fs::write(downloads.join("keep.txt"), "mine").unwrap();
    engine.send(Command::Remove {
        id: t.id,
        delete_files: true,
    });
    wait("removal", || {
        engine.snapshot().torrents.is_empty().then_some(())
    });
    wait("files to go", || (!root.exists()).then_some(()));
    assert!(downloads.join("keep.txt").exists());
    engine.stop();
}

#[test]
fn removing_keeps_files_that_do_not_belong_to_the_torrent() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Pack");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.bin"), content(4, 200_000)).unwrap();
    std::fs::write(source.join("b.bin"), content(5, 200_000)).unwrap();
    let seeder = seed(&source);
    let file = temp.path().join("pack.torrent");
    std::fs::write(&file, &seeder.torrent).unwrap();

    let downloads = temp.path().join("Downloads");
    let settings = Settings {
        download_dir: downloads.clone(),
        discovery: false,
        sharing: Sharing::UntilDone,
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    let mut engine = start(&temp.path().join("data"), settings);
    engine.send(Command::ReviewFile(file));
    let review = reviewed(&engine).unwrap();
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: downloads.clone(),
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: vec![0, 1],
        reuse_files: false,
        review,
    })));
    let name = added(&engine).unwrap();
    // Seeding is off, so it stops by itself.
    let t = wait_for(&engine, Status::Finished);
    std::fs::write(downloads.join(&name).join("my notes.txt"), "mine").unwrap();
    engine.send(Command::Remove {
        id: t.id,
        delete_files: true,
    });
    wait("removal", || {
        engine.snapshot().torrents.is_empty().then_some(())
    });
    wait("files to go", || {
        (!downloads.join(&name).join("a.bin").exists()).then_some(())
    });
    assert!(downloads.join(&name).join("my notes.txt").exists());
    engine.stop();
}

#[test]
fn a_missing_blocklist_keeps_the_client_offline() {
    let temp = tempfile::tempdir().unwrap();
    let list = temp.path().join("list.txt");
    let settings = Settings {
        download_dir: temp.path().join("Downloads"),
        discovery: false,
        blocklist: Some(list.clone()),
        ..Default::default()
    };
    let mut engine = Engine::start(temp.path().to_owned(), settings.clone(), || {}).unwrap();
    let failure = |engine: &Engine| {
        wait("failure", || match engine.snapshot().health {
            Health::Failed(why) => Some(why),
            _ => None,
        })
    };
    assert!(failure(&engine).contains("missing"));
    std::fs::write(&list, "Example:192.0.2.0-192.0.2.255\n").unwrap();
    engine.send(Command::Apply(settings));
    wait("engine to start", || {
        (engine.snapshot().health == Health::Running).then_some(())
    });
    engine.stop();
}

/// Starts a client that only knows the address of Teal, and returns how much it got.
fn leech(folder: &Path, torrent: &[u8], teal: SocketAddr, time: Duration) -> u64 {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let session = Session::new_with_opts(
            folder.to_owned(),
            SessionOptions {
                dht: None,
                disable_local_service_discovery: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let t = session
            .add_torrent(
                AddTorrent::from_bytes(torrent.to_vec()),
                Some(AddTorrentOptions {
                    initial_peers: Some(vec![teal]),
                    ..Default::default()
                }),
            )
            .await
            .unwrap()
            .into_handle()
            .unwrap();
        let start = Instant::now();
        while start.elapsed() < time && t.stats().progress_bytes == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let got = t.stats().progress_bytes;
        session.stop().await;
        got
    })
}

/// Downloads slowly while a second client asks Teal for parts of the same torrent.
fn shares_while_downloading(sharing: Sharing) -> (u64, u64) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Pack");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.bin"), content(6, 12_000_000)).unwrap();
    let seeder = seed(&source);
    let port = std::net::TcpListener::bind("[::]:0")
        .and_then(|l| l.local_addr())
        .unwrap()
        .port();
    let settings = Settings {
        download_dir: temp.path().join("Downloads"),
        discovery: false,
        down_limit: 700,
        port,
        sharing,
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    let mut engine = start(&temp.path().join("data"), settings.clone());
    let file = temp.path().join("pack.torrent");
    std::fs::write(&file, &seeder.torrent).unwrap();
    engine.send(Command::ReviewFile(file));
    let review = reviewed(&engine).unwrap();
    let id = review.info_hash.clone();
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: settings.download_dir,
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: vec![0],
        reuse_files: false,
        review,
    })));
    added(&engine).unwrap();
    engine.send(Command::Watch(Some(id.clone())));
    let peer = wait("some data and a speed for the peer", || {
        let s = engine.snapshot();
        if s.watched.as_ref() != Some(&id) {
            return None;
        }
        s.peers
            .into_iter()
            .find(|p| p.down > 0 && s.torrents[0].have > 2_000_000)
    });
    assert_eq!(peer.address, seeder.address);
    assert!(peer.seeding && peer.progress == 1.0 && peer.received > 0);
    assert_eq!(engine.snapshot().torrents[0].seeders, 1);

    let got = leech(
        &temp.path().join("other"),
        &seeder.torrent,
        (Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_secs(5),
    );
    let t = engine.snapshot().torrents.remove(0);
    assert_eq!(
        t.status,
        Status::Downloading,
        "it finished too early to tell"
    );
    // Nothing is listed when no torrent is watched.
    engine.send(Command::Watch(None));
    wait("the list to empty", || {
        engine.snapshot().peers.is_empty().then_some(())
    });
    engine.stop();
    (got, t.uploaded)
}

#[test]
fn never_sharing_uploads_nothing_while_downloading() {
    assert_eq!(shares_while_downloading(Sharing::Never), (0, 0));
}

#[test]
fn sharing_uploads_while_downloading() {
    let (got, _) = shares_while_downloading(Sharing::Always);
    assert!(got > 0);
}
