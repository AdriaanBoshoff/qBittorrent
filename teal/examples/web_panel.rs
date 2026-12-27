//! Runs only the engine and the web panel, to look at the page in a browser.
//! Usage: web_panel <empty folder> <port>. The user is "sam", the password "only for testing".

use std::{path::PathBuf, time::Duration};
use teal::{
    engine::{Command, Engine, NewTorrent},
    safety,
    settings::Settings,
    web::set_user,
};

fn main() -> anyhow::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let dir = PathBuf::from(arguments.next().unwrap_or("web-panel-test".into()));
    let downloads = dir.join("downloads");
    let mut settings = Settings {
        download_dir: downloads.clone(),
        discovery: false,
        local_discovery: false,
        ..Default::default()
    };
    settings.web.on = true;
    settings.web.https = std::env::var_os("TEAL_HTTP").is_none();
    settings.web.port = arguments.next().unwrap_or("8443".into()).parse()?;
    set_user(&mut settings.web, "sam", "only for testing", true)?;
    set_user(&mut settings.web, "guest", "only for testing", false)?;
    std::fs::create_dir_all(dir.join("data"))?;
    let engine = Engine::start(dir.join("data"), settings, || {})?;

    let runtime = tokio::runtime::Runtime::new()?;
    let _inside = runtime.enter();
    for (name, complete) in [("Holiday photos", true), ("Old radio plays", false)] {
        let source = if complete { &downloads } else { &dir }.join(name);
        std::fs::create_dir_all(&source)?;
        for i in 1..=4 {
            std::fs::write(source.join(format!("Part {i}.dat")), vec![i; 700_000])?;
        }
        let spawner = librqbit::spawn_utils::BlockingSpawner::new(1);
        let made = librqbit::create_torrent(&source, Default::default(), &spawner);
        let review = safety::review_torrent(&runtime.block_on(made)?.as_bytes()?, &[])?;
        engine.send(Command::Add(Box::new(NewTorrent {
            download_dir: downloads.clone(),
            folder: review.folder.clone(),
            paths: review.files.iter().map(|f| f.path.clone()).collect(),
            wanted: (0..review.files.len()).collect(),
            reuse_files: complete,
            review,
        })));
    }
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}
