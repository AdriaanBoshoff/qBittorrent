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
    blocks::{Rule, person},
    engine::{Command, Engine, Event, Health, NewTorrent, Status, Torrent},
    safety::Review,
    settings::{Proxy, Settings, Sharing},
    storage::Priority,
    storage::Ratio,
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
        local_discovery: false,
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
    std::fs::write(root.join("Films/My film.mkv"), "mine").unwrap();
    engine.send(new(&review, "Renamed"));
    assert!(added(&engine).unwrap_err().contains("already exists"));
    assert_eq!(
        std::fs::read(root.join("Films/My film.mkv")).unwrap(),
        b"mine"
    );
    std::fs::remove_dir_all(&root).unwrap();

    engine.send(new(&review, "Renamed"));
    assert_eq!(added(&engine).unwrap(), "Renamed");
    let t = wait_for(&engine, Status::Seeding);
    assert_eq!((t.name.as_str(), t.progress()), ("Renamed", 1.0));
    assert_eq!(std::fs::read(root.join("Films/My film.mkv")).unwrap(), film);
    assert_eq!(std::fs::read(root.join("extras/notes.txt")).unwrap(), notes);
    assert!(!root.join("setup.exe").exists() && !root.join("film.mkv").exists());
    #[cfg(windows)]
    {
        let mark = root.join("Films/My film.mkv:Zone.Identifier");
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
        local_discovery: false,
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
        local_discovery: false,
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
    engine.send(Command::Apply(Box::new(settings)));
    wait("engine to start", || {
        (engine.snapshot().health == Health::Running).then_some(())
    });
    engine.stop();
}

/// Starts a client that only knows the address of Teal, and returns how much it got.
fn leech(folder: &Path, torrent: &[u8], teal: SocketAddr, time: Duration, enough: u64) -> u64 {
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
        while start.elapsed() < time && t.stats().progress_bytes < enough {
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
        local_discovery: false,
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
            .iter()
            .find(|p| p.down > 0 && s.torrents[0].have > 2_000_000)
            .cloned()
    });
    assert_eq!(peer.address, seeder.address);
    assert!(peer.seeding && peer.progress == 1.0 && peer.received > 0);
    assert_eq!(engine.snapshot().torrents[0].seeders, 1);

    let got = leech(
        &temp.path().join("other"),
        &seeder.torrent,
        (Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_secs(5),
        1,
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

    // A banned peer goes at once, and can't come back.
    engine
        .blocks
        .add(Rule::new(person(seeder.address.ip()), "test", None))
        .unwrap();
    let peers = || engine.snapshot().torrents[0].peers;
    wait("the ban", || (peers() == 0).then_some(()));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(peers(), 0);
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

#[test]
fn files_can_be_chosen_and_dropped_during_a_download() {
    change_the_choice(false);
}

#[test]
fn a_changed_choice_survives_a_restart() {
    change_the_choice(true);
}

fn change_the_choice(restart: bool) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Pack");
    std::fs::create_dir_all(source.join("more")).unwrap();
    // Not multiples of the piece size, so pieces span two files.
    let parts = [
        content(7, 5_300_001),
        content(8, 2_100_003),
        content(9, 900_005),
    ];
    let names = ["a.bin", "more\\b.bin", "more\\c.bin"];
    for (name, bytes) in names.iter().zip(&parts) {
        std::fs::write(source.join(name.replace("\\", "/")), bytes).unwrap();
    }
    let seeder = seed(&source);
    let file = temp.path().join("pack.torrent");
    std::fs::write(&file, &seeder.torrent).unwrap();
    let downloads = temp.path().join("Downloads");
    let settings = Settings {
        download_dir: downloads.clone(),
        discovery: false,
        local_discovery: false,
        down_limit: 900,
        sharing: Sharing::UntilDone,
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    let data = temp.path().join("data");
    let mut engine = start(&data, settings.clone());
    engine.send(Command::ReviewFile(file));
    let review = reviewed(&engine).unwrap();
    let index = |name: &str| review.files.iter().position(|f| f.path == name).unwrap();
    let [a, b, c] = names.map(index);
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: downloads.clone(),
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: vec![a],
        reuse_files: false,
        review: review.clone(),
    })));
    added(&engine).unwrap();
    let root = downloads.join("Pack");
    let id = review.info_hash.clone();
    let select = |engine: &Engine, files: Vec<usize>, on: bool| {
        engine.send(Command::Select {
            id: id.clone(),
            files,
            on,
        });
    };
    let wanted = |engine: &Engine| -> Vec<usize> {
        let t = engine.snapshot().torrents.remove(0);
        (0..t.files.len()).filter(|i| t.files[*i].wanted).collect()
    };
    let sorted = |mut list: Vec<usize>| {
        list.sort_unstable();
        list
    };

    // Halfway through the first file, swap it for the folder with the other two.
    wait("half of the first file", || {
        (*engine.snapshot().torrents.first()?.file_have.get(a)? > 1_500_000).then_some(())
    });
    assert!(!root.join("more").exists());
    select(&engine, vec![b, c], true);
    select(&engine, vec![a], false);
    let others = sorted(vec![b, c]);
    wait("the new choice", || {
        (wanted(&engine) == others).then_some(())
    });
    assert!(root.join("more/b.bin").exists() && !root.join("a.bin").exists());
    // At least one file must stay.
    select(&engine, vec![b, c], false);
    wait("a refusal", || match engine.events.try_recv() {
        Ok(Event::Problem(p)) => {
            assert!(p.contains("at least one"), "{p}");
            Some(())
        }
        _ => None,
    });
    let t = wait_for(&engine, Status::Finished);
    assert!(t.file_have[a] < parts[0].len() as u64, "it was not stopped");
    let kept = t.file_have[a];
    assert_eq!(std::fs::read(root.join("more/b.bin")).unwrap(), parts[1]);
    assert_eq!(std::fs::read(root.join("more/c.bin")).unwrap(), parts[2]);

    // Finished files stay when their box is cleared, also after a restart.
    select(&engine, vec![b], false);
    let usage = engine.snapshot().all_time;
    assert!(usage.down >= parts[1].len() as u64 && usage == engine.snapshot().session);
    if restart {
        engine.stop();
        engine = start(&data, settings);
        wait_for(&engine, Status::Finished);
        assert_eq!(wanted(&engine), others);
        let s = engine.snapshot();
        assert!(s.all_time.down >= usage.down && s.session.down == 0);
        assert!(
            s.torrents[0].file_have[a] >= kept,
            "received parts were lost"
        );
    }

    // Choosing the first file again starts the finished torrent.
    select(&engine, vec![a], true);
    if restart {
        // The address of the other client is not saved, so this only shows that it started.
        let t = wait_for(&engine, Status::Downloading);
        assert!(t.files[a].wanted && t.file_have[a] >= kept);
        assert!(root.join("a.bin").exists());
        return engine.stop();
    }
    wait("the first file", || {
        let t = engine.snapshot().torrents.remove(0);
        (t.status == Status::Finished && t.files[a].wanted).then_some(())
    });
    assert_eq!(std::fs::read(root.join("a.bin")).unwrap(), parts[0]);
    assert!(!root.join(".teal-skipped").exists());
    #[cfg(windows)]
    assert!(std::fs::read_to_string(root.join("a.bin:Zone.Identifier")).is_ok());

    engine.send(Command::Remove {
        id: id.clone(),
        delete_files: true,
    });
    wait("files to go", || (!root.exists()).then_some(()));
    engine.stop();
}

#[test]
fn a_film_can_be_read_while_it_downloads() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Film");
    std::fs::create_dir_all(&source).unwrap();
    let film = content(3, 12_000_007);
    std::fs::write(source.join("film.mkv"), &film).unwrap();
    std::fs::write(source.join("other.bin"), content(4, 1_000_003)).unwrap();
    let seeder = seed(&source);
    let file = temp.path().join("film.torrent");
    std::fs::write(&file, &seeder.torrent).unwrap();
    let downloads = temp.path().join("Downloads");
    let settings = Settings {
        download_dir: downloads.clone(),
        discovery: false,
        local_discovery: false,
        down_limit: 2000,
        sharing: Sharing::UntilDone,
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    let mut engine = start(&temp.path().join("data"), settings);
    engine.send(Command::ReviewFile(file));
    let review = reviewed(&engine).unwrap();
    let index = |name: &str| review.files.iter().position(|f| f.path == name).unwrap();
    let (film_id, other) = (index("film.mkv"), index("other.bin"));
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: downloads.clone(),
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: vec![film_id],
        reuse_files: false,
        review: review.clone(),
    })));
    added(&engine).unwrap();
    let id = review.info_hash.clone();

    // The end comes first when the player asks for it, long before the download is done.
    let (reader, open) = engine.link.read(&id, film_id);
    let at = film.len() - 1000;
    assert_eq!(reader.read(at as u64, 4000), film[at..]);
    let have = engine.snapshot().torrents[0].have;
    assert!(have < film.len() as u64, "it was already complete");

    // Closing ends a read that waits for a part, also when the torrent is paused.
    engine.send(Command::Pause(id.clone()));
    wait_for(&engine, Status::Paused);
    let begin = Instant::now();
    let waiting = std::thread::spawn(move || reader.read(6_000_000, 10));
    std::thread::sleep(Duration::from_millis(400));
    assert!(!waiting.is_finished());
    drop(open);
    assert!(waiting.join().unwrap().is_empty());
    assert!(begin.elapsed() < Duration::from_secs(2));

    // A read that started while paused goes on after the torrent is resumed.
    let (reader, open) = engine.link.read(&id, film_id);
    let waiting = std::thread::spawn(move || {
        let mut all = Vec::new();
        loop {
            let part = reader.read(all.len() as u64, 300_000);
            if part.is_empty() {
                return all;
            }
            all.extend(part);
        }
    });
    std::thread::sleep(Duration::from_millis(400));
    engine.send(Command::Resume(id.clone()));
    assert!(waiting.join().unwrap() == film, "the film came out changed");
    drop(open);

    // A skipped file is not opened, because reading would download it.
    let (reader, _open) = engine.link.read(&id, other);
    assert!(reader.read(0, 10).is_empty());
    engine.stop();
}

/// Windows starts a program only when nobody has it open for writing. This asks the same.
#[cfg(windows)]
fn can_start(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const READ_OR_DELETE: u32 = 1 | 4;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(READ_OR_DELETE)
        .open(path)
        .is_ok()
}

#[cfg(windows)]
#[test]
fn finished_files_can_be_used_while_teal_shares_them() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source/Pack");
    std::fs::create_dir_all(&source).unwrap();
    for (i, name) in ["setup.exe", "data.bin"].iter().enumerate() {
        std::fs::write(source.join(name), content(i as u32, 900_000)).unwrap();
    }
    let seeder = seed(&source);
    let data = temp.path().join("data");
    let settings = Settings {
        download_dir: temp.path().join("downloads"),
        discovery: false,
        local_discovery: false,
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    let engine = start(&data, settings.clone());
    engine.send(Command::ReviewMagnet(seeder.magnet.clone()));
    let review = reviewed(&engine).unwrap();
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: settings.download_dir.clone(),
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: vec![0, 1],
        reuse_files: false,
        review,
    })));
    added(&engine).unwrap();
    let t = wait_for(&engine, Status::Seeding);
    let files = ["setup.exe", "data.bin"].map(|n| t.folder.join(n));
    assert!(files.iter().all(|f| can_start(f)), "after the download");
    drop(engine);
    let engine = start(&data, settings);
    wait_for(&engine, Status::Seeding);
    assert!(files.iter().all(|f| can_start(f)), "after a restart");
}

#[test]
fn tells_how_the_search_for_a_magnet_link_goes() {
    let temp = tempfile::tempdir().unwrap();
    // One that takes connections but never says anything.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = Settings {
        download_dir: temp.path().join("downloads"),
        discovery: false,
        local_discovery: false,
        first_peers: vec![silent.local_addr().unwrap()],
        ..Default::default()
    };
    let engine = start(&temp.path().join("data"), settings);
    assert_eq!(engine.snapshot().lookup, None);
    let link = format!("magnet:?xt=urn:btih:{}", "ab".repeat(20));
    engine.send(Command::ReviewMagnet(link.clone()));
    let seen = wait("search", || {
        engine.snapshot().lookup.filter(|l| l.found == 1)
    });
    assert_eq!((seen.answered, seen.connected, seen.percent), (0, 0, 0));
    assert_eq!(seen.peers_text(), "1 peer, none answered yet");
    engine.send(Command::CancelReview);
    wait("the end", || {
        engine.snapshot().lookup.is_none().then_some(())
    });
    // Nobody is there any more, so it ends early and says why.
    drop(silent);
    engine.send(Command::ReviewMagnet(link));
    let why = reviewed(&engine).unwrap_err();
    assert!(why.contains("None of the peers answered"), "{why}");
}

#[test]
fn sharing_ends_at_the_chosen_ratio() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Pack");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.bin"), content(6, 3_000_000)).unwrap();
    let seeder = seed(&source);
    let port = std::net::TcpListener::bind("[::]:0")
        .and_then(|l| l.local_addr())
        .unwrap()
        .port();
    let settings = Settings {
        download_dir: temp.path().join("Downloads"),
        discovery: false,
        local_discovery: false,
        port,
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    let engine = start(&temp.path().join("data"), settings.clone());
    engine.send(Command::ReviewMagnet(seeder.magnet.clone()));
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
    wait_for(&engine, Status::Seeding);
    engine.send(Command::SetRatio(id.clone(), Ratio::At(0.01)));
    // Sharing can end before the first part is complete.
    leech(
        &temp.path().join("other"),
        &seeder.torrent,
        (Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_secs(4),
        1,
    );
    let t = wait_for(&engine, Status::Finished);
    assert!(t.ratio() >= 0.01 && t.ratio_limit == Some(0.01));

    engine.send(Command::Resume(id.clone()));
    let why = wait("the reason", || match engine.events.try_recv() {
        Ok(Event::Problem(p)) => Some(p),
        _ => None,
    });
    assert!(why.contains("ratio"), "{why}");
    engine.send(Command::SetRatio(id.clone(), Ratio::NoLimit));
    engine.send(Command::Resume(id));
    wait_for(&engine, Status::Seeding);
}

#[test]
fn files_move_and_get_other_names_during_a_download() {
    move_and_rename(false);
}

#[test]
fn files_move_between_drives_during_a_download() {
    move_and_rename(true);
}

fn move_and_rename(always_copy: bool) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source/Pack");
    std::fs::create_dir_all(source.join("sub")).unwrap();
    let parts = [content(21, 6_000_000), content(22, 1_500_000)];
    std::fs::write(source.join("a.bin"), &parts[0]).unwrap();
    std::fs::write(source.join("sub/b.bin"), &parts[1]).unwrap();
    let seeder = seed(&source);
    let data = temp.path().join("data");
    let mut settings = Settings {
        download_dir: temp.path().join("Downloads"),
        down_limit: 700,
        discovery: false,
        local_discovery: false,
        first_peers: vec![seeder.address],
        always_copy,
        ..Default::default()
    };
    let engine = start(&data, settings.clone());
    engine.send(Command::ReviewMagnet(seeder.magnet.clone()));
    let review = reviewed(&engine).unwrap();
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: settings.download_dir.clone(),
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: vec![0, 1],
        reuse_files: false,
        review,
    })));
    added(&engine).unwrap();
    let running = |engine: &Engine, what: &str, check: &dyn Fn(&Torrent) -> bool| {
        wait(what, || {
            while let Ok(event) = engine.events.try_recv() {
                if let Event::Problem(p) = event {
                    panic!("{what}: {p}");
                }
            }
            let t = engine.snapshot().torrents.pop()?;
            assert_ne!(t.status, Status::Error, "{:?}", t.error);
            (t.moving.is_none() && check(&t)).then_some(t)
        })
    };
    let t = running(&engine, "some data", &|t| t.have > 500_000);
    assert_eq!(t.folder, settings.download_dir.join("Pack"));

    // The temporary folder is chosen halfway.
    let unfinished = temp.path().join("Unfinished");
    settings.temp_dir = Some(unfinished.clone());
    engine.send(Command::Apply(Box::new(settings.clone())));
    let t = running(&engine, "the first move", &|t| {
        t.folder.starts_with(&unfinished) && t.status == Status::Downloading
    });
    assert!(t.folder.join("a.bin").exists() && t.have < t.size);
    assert!(!settings.download_dir.join("Pack").exists());
    assert_eq!(t.later, Some(settings.download_dir.join("Pack")));

    let row = |name: &str| t.files.iter().position(|f| f.path.ends_with(name)).unwrap();
    for (files, part, name) in [
        (vec![row("b.bin")], Some(0), "extra"),
        (vec![row("a.bin")], Some(0), "better.bin"),
        (vec![0, 1], None, "Renamed"),
    ] {
        engine.send(Command::Rename {
            id: t.id.clone(),
            files,
            part,
            name: name.into(),
        });
    }
    let t = running(&engine, "the new names", &|t| t.name == "Renamed");
    assert!(t.folder.join("better.bin").exists() && t.folder.join("extra/b.bin").exists());
    assert!(t.have < t.size, "it finished too early to test anything");
    settings.down_limit = 0;
    engine.send(Command::Apply(Box::new(settings.clone())));
    let done = settings.download_dir.join("Renamed");
    let t = running(&engine, "the last move", &|t| {
        t.folder == done && t.status == Status::Seeding
    });
    assert_eq!((t.later, t.settled), (None, true));
    assert!(std::fs::read(done.join("better.bin")).unwrap() == parts[0]);
    assert!(std::fs::read(done.join("extra/b.bin")).unwrap() == parts[1]);
    assert_eq!(std::fs::read_dir(&unfinished).unwrap().count(), 0);
    drop(engine);
    let engine = start(&data, settings.clone());
    let t = running(&engine, "the restart", &|t| t.status == Status::Seeding);
    assert!(t.folder == done && t.have == t.size);

    // Everything still belongs to the torrent.
    engine.send(Command::Remove {
        id: t.id,
        delete_files: true,
    });
    wait("the files to go", || (!done.exists()).then_some(()));
}

#[test]
fn important_torrents_and_files_come_first() {
    let temp = tempfile::tempdir().unwrap();
    let seeders = ["One", "Two"].map(|name| {
        let source = temp.path().join("source").join(name);
        std::fs::create_dir_all(&source).unwrap();
        for (i, file) in ["a.bin", "b.bin", "c.bin"].iter().enumerate() {
            let seed = 30 + i as u32 + name.len() as u32 * name.as_bytes()[0] as u32;
            std::fs::write(source.join(file), content(seed, 9_000_000)).unwrap();
        }
        seed(&source)
    });
    let mut settings = Settings {
        download_dir: temp.path().join("Downloads"),
        down_limit: 4000,
        max_downloads: 1,
        discovery: false,
        local_discovery: false,
        first_peers: seeders.iter().map(|s| s.address).collect(),
        ..Default::default()
    };
    let engine = start(&temp.path().join("data"), settings.clone());
    let ids = seeders.each_ref().map(|s| {
        engine.send(Command::ReviewMagnet(s.magnet.clone()));
        let review = reviewed(&engine).unwrap();
        let id = review.info_hash.clone();
        engine.send(Command::Add(Box::new(NewTorrent {
            download_dir: settings.download_dir.clone(),
            folder: review.folder.clone(),
            paths: review.files.iter().map(|f| f.path.clone()).collect(),
            wanted: vec![0, 1, 2],
            reuse_files: false,
            review,
        })));
        added(&engine).unwrap();
        id
    });
    let states = |first: Status, second: Status| {
        wait(&format!("{first:?} and {second:?}"), || {
            let all = engine.snapshot().torrents;
            let status = |id: &String| all.iter().find(|t| t.id == *id).map(|t| t.status);
            (status(&ids[0]) == Some(first) && status(&ids[1]) == Some(second)).then_some(())
        })
    };
    states(Status::Downloading, Status::Queued);
    engine.send(Command::SetPriority(ids[1].clone(), Priority::High));
    states(Status::Queued, Status::Downloading);

    let file = |name: &str| {
        let all = engine.snapshot().torrents;
        let t = all.into_iter().find(|t| t.id == ids[1]).unwrap();
        let i = t.files.iter().position(|f| f.path == name).unwrap();
        (i, t.file_have[i], t.files[i].len)
    };
    let last = file("c.bin").0;
    engine.send(Command::SetFilePriority {
        id: ids[1].clone(),
        files: vec![last],
        priority: Priority::High,
    });
    wait("the important file", || {
        let (_, have, len) = file("c.bin");
        (have == len).then_some(())
    });
    let (_, have, len) = file("b.bin");
    assert!(have < len, "b.bin should have come later");

    // A queued torrent can be paused, and then stays so when it is its turn.
    engine.send(Command::Pause(ids[0].clone()));
    settings.down_limit = 0;
    engine.send(Command::Apply(Box::new(settings)));
    states(Status::Paused, Status::Seeding);
    engine.send(Command::Resume(ids[0].clone()));
    states(Status::Seeding, Status::Seeding);
}

/// Adds a torrent with all its files.
fn add(engine: &Engine, settings: &Settings, magnet: &str) {
    engine.send(Command::ReviewMagnet(magnet.into()));
    let review = reviewed(engine).unwrap();
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: settings.download_dir.clone(),
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: (0..review.files.len()).collect(),
        reuse_files: false,
        review,
    })));
    added(engine).unwrap();
}

/// A SOCKS5 server that asks for a name and password. Returns its port and a list of the
/// addresses that were asked for.
fn proxy() -> (u16, Arc<std::sync::Mutex<Vec<SocketAddr>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let list = asked.clone();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (mut client, list) = (client.unwrap(), list.clone());
            std::thread::spawn(move || -> std::io::Result<()> {
                let mut b = [0; 256];
                client.read_exact(&mut b[..2])?;
                let methods = b[1] as usize;
                client.read_exact(&mut b[..methods])?;
                client.write_all(&[5, 2])?;
                for _ in 0..2 {
                    client.read_exact(&mut b[..1])?;
                    let len = match b[0] {
                        // The version comes before the length of the name.
                        1 => {
                            client.read_exact(&mut b[..1])?;
                            b[0]
                        }
                        len => len,
                    } as usize;
                    client.read_exact(&mut b[..len])?;
                    if !matches!(&b[..len], b"me" | b"p@ss:w/rd") {
                        client.write_all(&[1, 1])?;
                        return Ok(());
                    }
                }
                client.write_all(&[1, 0])?;
                client.read_exact(&mut b[..10])?;
                assert_eq!(b[..4], [5, 1, 0, 1], "an IPv4 connection");
                let to: SocketAddr =
                    ([b[4], b[5], b[6], b[7]], u16::from_be_bytes([b[8], b[9]])).into();
                list.lock().unwrap().push(to);
                let mut server = std::net::TcpStream::connect(to)?;
                client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
                let (mut a, mut b) = (client.try_clone()?, server.try_clone()?);
                std::thread::spawn(move || std::io::copy(&mut a, &mut b));
                std::io::copy(&mut server, &mut client)?;
                Ok(())
            });
        }
    });
    (port, asked)
}

#[test]
fn a_proxy_carries_every_connection() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source/Pack");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.bin"), content(40, 2_000_000)).unwrap();
    let seeder = seed(&source);
    let (port, asked) = proxy();
    let mut settings = Settings {
        download_dir: temp.path().join("Downloads"),
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    settings.proxy = Proxy {
        on: true,
        address: format!("127.0.0.1:{port}"),
        user: "me".into(),
        password: "p@ss:w/rd".into(),
    };
    let engine = start(&temp.path().join("data"), settings.clone());
    add(&engine, &settings, &seeder.magnet);
    wait_for(&engine, Status::Seeding);
    let asked = asked.lock().unwrap();
    assert!(asked.len() >= 2 && asked.iter().all(|a| *a == seeder.address));
    // The public search can't use a proxy.
    assert_eq!(engine.snapshot().search, None);
}

#[test]
fn a_wrong_proxy_or_a_missing_adapter_keeps_teal_offline() {
    let temp = tempfile::tempdir().unwrap();
    let mut settings = Settings {
        download_dir: temp.path().join("Downloads"),
        discovery: false,
        local_discovery: false,
        adapter: Some("No such adapter".into()),
        ..Default::default()
    };
    let engine = Engine::start(temp.path().to_owned(), settings.clone(), || {}).unwrap();
    let failure = |part: &str| {
        wait(part, || match engine.snapshot().health {
            Health::Failed(why) => why.contains(part).then_some(()),
            _ => None,
        })
    };
    failure("No such adapter");
    settings.adapter = None;
    settings.proxy.on = true;
    settings.proxy.address = "http://127.0.0.1".into();
    engine.send(Command::Apply(Box::new(settings)));
    failure("Write the proxy");
}

#[test]
fn one_adapter_is_enough() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source/Pack");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.bin"), content(41, 2_000_000)).unwrap();
    let seeder = seed(&source);
    let local = teal::adapters::all()
        .into_iter()
        .find(|(_, addresses)| addresses.iter().any(|a| a.is_loopback()))
        .unwrap();
    let settings = Settings {
        download_dir: temp.path().join("Downloads"),
        discovery: false,
        local_discovery: false,
        first_peers: vec![seeder.address],
        adapter: Some(local.0),
        ..Default::default()
    };
    let engine = start(&temp.path().join("data"), settings.clone());
    add(&engine, &settings, &seeder.magnet);
    wait_for(&engine, Status::Seeding);
}

/// Waits for a connection and returns the peer ID and the handshake with more details.
fn greeting(listener: &std::net::TcpListener) -> (Vec<u8>, Vec<u8>) {
    use std::io::{Read, Write};
    let (mut peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut hello = [0; 68];
    peer.read_exact(&mut hello).unwrap();
    let id = hello[48..].to_vec();
    hello[48..].fill(b'x');
    peer.write_all(&hello).unwrap();
    let mut len = [0; 4];
    peer.read_exact(&mut len).unwrap();
    let mut more = vec![0; u32::from_be_bytes(len) as usize];
    peer.read_exact(&mut more).unwrap();
    (id, more)
}

#[test]
fn peers_are_told_as_little_as_chosen() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source/Pack");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("a.bin"), content(42, 9_000_000)).unwrap();
    let seeder = seed(&source);
    let file = temp.path().join("pack.torrent");
    std::fs::write(&file, &seeder.torrent).unwrap();
    let has = |all: &[u8], part: &[u8]| all.windows(part.len()).any(|w| w == part);

    let mut ids = Vec::new();
    for hide in [false, false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let name = |what: &str| temp.path().join(format!("{what}{}", ids.len()));
        let settings = Settings {
            download_dir: name("Downloads"),
            discovery: false,
            local_discovery: false,
            peer_exchange: !hide,
            hide_program: hide,
            first_peers: vec![listener.local_addr().unwrap()],
            ..Default::default()
        };
        let engine = start(&name("data"), settings.clone());
        engine.send(Command::ReviewFile(file.clone()));
        let review = reviewed(&engine).unwrap();
        engine.send(Command::Add(Box::new(NewTorrent {
            download_dir: settings.download_dir,
            folder: review.folder.clone(),
            paths: review.files.iter().map(|f| f.path.clone()).collect(),
            wanted: vec![0],
            reuse_files: false,
            review,
        })));
        let (id, more) = greeting(&listener);
        assert_eq!(id.starts_with(b"-rQ0000-"), !hide);
        assert_eq!(has(&more, b"5:rqbit"), !hide);
        assert_eq!(has(&more, b"6:ut_pexi0e"), hide);
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);

    // Someone who only knows Teal never gets everything, although Teal has it.
    let port = std::net::TcpListener::bind("[::]:0")
        .and_then(|l| l.local_addr())
        .unwrap()
        .port();
    let settings = Settings {
        download_dir: temp.path().join("Downloads"),
        discovery: false,
        local_discovery: false,
        report_less: true,
        down_limit: 3000,
        port,
        first_peers: vec![seeder.address],
        ..Default::default()
    };
    let engine = start(&temp.path().join("data"), settings.clone());
    add(&engine, &settings, &seeder.magnet);
    // What a peer has of each file is known: the seeder has everything.
    let t = wait_for(&engine, Status::Downloading);
    engine.send(Command::Watch(Some(t.id)));
    engine.send(Command::WatchPeer(Some(seeder.address)));
    wait("its files", || {
        let (peer, have) = engine.snapshot().peer_files?;
        (peer == seeder.address && have == [9_000_000]).then_some(())
    });
    wait_for(&engine, Status::Seeding);
    let told = wait("what peers are told", || {
        let me = engine.snapshot().me;
        (me.progress > 0.3).then_some(me.progress)
    });
    assert!((0.3..1.0).contains(&told), "{told}");
    drop(seeder);
    let teal = (Ipv4Addr::LOCALHOST, port).into();
    let torrent = std::fs::read(&file).unwrap();
    let other = temp.path().join("other");
    let got = leech(&other, &torrent, teal, Duration::from_secs(6), u64::MAX);
    assert!(got > 0 && got < 9_000_000, "{got}");
    assert!(
        (got as f32 / 9_000_000.0 - told).abs() < 0.2,
        "{got} {told}"
    );
}
