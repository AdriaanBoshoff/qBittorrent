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
