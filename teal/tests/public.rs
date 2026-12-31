//! A check against the real BitTorrent network. It is skipped unless asked for:
//! TEAL_TEST_TORRENT=<torrent file> cargo test --test public -- --ignored --nocapture

use std::time::{Duration, Instant};
use teal::{
    engine::{Command, Engine, Event, NewTorrent, Status, read_torrent_file},
    settings::Settings,
};

fn wait<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = check() {
            println!("{what}: {:.1} s", start.elapsed().as_secs_f32());
            return found;
        }
        assert!(
            start.elapsed() < Duration::from_secs(75),
            "gave up waiting: {what}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "uses the internet"]
fn finds_and_downloads_a_public_torrent() {
    let file = std::env::var_os("TEAL_TEST_TORRENT").expect("set TEAL_TEST_TORRENT");
    let id = read_torrent_file(file.as_ref()).unwrap().info_hash;
    let temp = tempfile::tempdir().unwrap();
    let settings = Settings {
        download_dir: temp.path().join("Downloads"),
        up_limit: 10,
        ..Default::default()
    };
    let mut engine = Engine::start(temp.path().to_owned(), settings.clone(), || {}).unwrap();

    // Only the ID, so peers must be found without a tracker.
    engine.send(Command::ReviewMagnet(format!("magnet:?xt=urn:btih:{id}")));
    let review = wait("file list from a magnet link", || {
        match engine.events.try_recv() {
            Ok(Event::Reviewed(r)) => Some(r.unwrap()),
            _ => None,
        }
    });
    println!("{} ({} bytes)", review.name, review.total);
    // The original file, so its trackers are used too.
    let review = read_torrent_file(file.as_ref()).unwrap_or(review);
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: settings.download_dir.clone(),
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: (0..review.files.len()).collect(),
        reuse_files: false,
        review,
    })));
    let t = wait("20 MB downloaded and verified", || {
        engine
            .snapshot()
            .torrents
            .into_iter()
            .find(|t| t.status == Status::Downloading && t.have > 20_000_000)
    });
    println!("{} peers, {} bytes/s", t.peers, t.down);
    engine.send(Command::Remove {
        id,
        delete_files: true,
    });
    wait("removal", || {
        engine.snapshot().torrents.is_empty().then_some(())
    });
    engine.stop();
}

/// cargo test --test public sleeps -- --ignored --nocapture
#[test]
#[ignore = "uses the internet"]
fn public_search_sleeps_while_nothing_needs_it() {
    // Big Buck Bunny and Sintel, both free films.
    let links = [
        "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c",
        "magnet:?xt=urn:btih:08ada5a7a6183aae1e09d831df6748d566095a10",
    ];
    let temp = tempfile::tempdir().unwrap();
    let settings = Settings {
        download_dir: temp.path().join("Downloads"),
        open_port: false,
        local_discovery: false,
        up_limit: 10,
        down_limit: 100,
        ..Default::default()
    };
    let mut engine = Engine::start(temp.path().to_owned(), settings.clone(), || {}).unwrap();
    let look_up = |engine: &mut Engine, link: &str| {
        engine.send(Command::ReviewMagnet(link.into()));
        wait("file list", || match engine.events.try_recv() {
            Ok(Event::Reviewed(r)) => Some(r.unwrap()),
            _ => None,
        })
    };
    std::thread::sleep(Duration::from_secs(8));
    assert_eq!(engine.snapshot().search, Some(0));

    let review = look_up(&mut engine, links[0]);
    println!("knows {:?} computers", engine.snapshot().search);
    engine.send(Command::Add(Box::new(NewTorrent {
        download_dir: settings.download_dir.clone(),
        folder: review.folder.clone(),
        paths: review.files.iter().map(|f| f.path.clone()).collect(),
        wanted: (0..review.files.len()).collect(),
        reuse_files: false,
        review,
    })));
    let id = wait("download", || {
        let all = engine.snapshot().torrents;
        all.iter()
            .find(|t| t.status == Status::Downloading)
            .map(|t| t.id.clone())
    });
    engine.send(Command::Pause(id));
    wait("asleep", || {
        (engine.snapshot().search == Some(0)).then_some(())
    });
    look_up(&mut engine, links[1]);
    assert!(engine.snapshot().search > Some(0));
}
