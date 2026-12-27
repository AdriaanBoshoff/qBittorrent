//! Teal without a window, for servers. The web panel is its only interface.

#![forbid(unsafe_code)]

use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{IsTerminal, Write},
    path::Path,
};
use teal::{
    blocks::Blocks,
    engine::Engine,
    settings::{self, Settings},
    web::{self, Status},
};

const HELP: &str = "\
Teal without a window. You control it in a browser.

  teal-server setup           Ask for a user, a password and a port
  teal-server run             Start Teal
  teal-server stop            Ask a running Teal to stop, and wait for it
  teal-server user NAME       Add an admin, or give a user a new password
  teal-server fingerprint     Show the SHA-256 fingerprint of the HTTPS certificate
  teal-server users           List the users
  teal-server remove NAME     Remove a user
  teal-server help            Show this text

Settings and the torrent list are in the folder that you name with --data FOLDER before the
command, or with TEAL_DATA_DIR. Without them:
  Windows  %LOCALAPPDATA%\\Teal\\data
  Linux    ~/.local/share/teal
If the service uses another folder, name the same one here.";

fn question(text: &str, usual: &str) -> Result<String> {
    print!("{text} [{usual}]: ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    ensure!(std::io::stdin().read_line(&mut answer)? > 0, "No answer.");
    let answer = answer.trim();
    Ok(if answer.is_empty() { usual } else { answer }.to_owned())
}

fn yes(text: &str, usual: bool) -> Result<bool> {
    let answer = question(text, if usual { "yes" } else { "no" })?;
    Ok(answer.to_lowercase().starts_with('y'))
}

/// From the keyboard without showing it, or one line from another program.
fn password() -> Result<String> {
    if !std::io::stdin().is_terminal() {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).to_owned());
    }
    let hint = format!("Password, at least {} characters: ", web::MIN_PASSWORD);
    let first = rpassword::prompt_password(hint)?;
    let again = rpassword::prompt_password("The same password again: ")?;
    ensure!(first == again, "These passwords are different.");
    Ok(first)
}

fn list(settings: &Settings) {
    for user in &settings.web.users {
        let role = if user.admin { "admin" } else { "can only look" };
        println!("{} ({role})", user.name);
    }
}

/// Changes the settings while Teal does not run. A running one would not notice.
fn change(data: &Path, f: impl FnOnce(&mut Settings) -> Result<()>) -> Result<()> {
    let lock = settings::lock(data)?;
    ensure!(
        lock.is_some(),
        "Teal is running. Change this in the web panel, or stop Teal first."
    );
    private(data)?;
    let file = data.join("settings.json");
    let mut settings = settings::load_settings(&file)?;
    f(&mut settings)?;
    settings.check()?;
    settings::save(&file, &settings)?;
    private(&file)
}

/// The settings hold password hashes, so other users of a server may not read them.
fn private(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if path.is_dir() { 0o700 } else { 0o600 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    let _ = path;
    Ok(())
}

fn setup(data: &Path) -> Result<()> {
    change(data, |s| {
        println!("Teal is controlled in a browser. First, the user who may change everything.\n");
        let known = s.web.users.iter().find(|u| u.admin);
        let known = known.map_or("admin".to_owned(), |u| u.name.clone());
        let name = question("Name", &known)?;
        web::set_user(&mut s.web, &name, &password()?, true)?;
        let port = question("Port", &s.web.port.to_string())?;
        s.web.port = port.parse().context("That is not a port.")?;
        s.web.network = yes("May other devices in your network open it?", true)?;
        s.web.https = yes("Use HTTPS?", s.web.https)?;
        let folder = question("Save downloads in", &s.download_dir.display().to_string())?;
        s.download_dir = folder.into();
        std::fs::create_dir_all(&s.download_dir).context("Could not create that folder")?;
        s.web.on = true;
        Ok(())
    })?;
    let settings = settings::load_settings(&data.join("settings.json"))?;
    println!("\nSaved.");
    #[cfg(windows)]
    if settings.web.network
        && teal::firewall::access(settings.web.port) != teal::firewall::Access::Open
        && yes("Allow the web panel in Windows Firewall?", true)?
        && teal::firewall::allow(&settings.web.port.to_string()).is_err()
    {
        println!("Windows refused. Run this once more as an administrator to allow it.");
    }
    println!(
        "When Teal runs, open {}",
        web::addresses(&settings.web).join(" or ")
    );
    if settings.web.https {
        println!("Your browser will warn once. Compare the certificate's SHA-256 fingerprint:");
        println!("{}", teal::server::fingerprint(data)?);
    }
    Ok(())
}

/// Waits until somebody or the system asks Teal to stop.
async fn stopped() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut end = signal(SignalKind::terminate())?;
        tokio::select! {
            _ = end.recv() => {}
            r = tokio::signal::ctrl_c() => r?,
        }
    }
    #[cfg(windows)]
    {
        let mut shutdown = tokio::signal::windows::ctrl_shutdown()?;
        let mut close = tokio::signal::windows::ctrl_close()?;
        tokio::select! {
            _ = shutdown.recv() => {}
            _ = close.recv() => {}
            r = tokio::signal::ctrl_c() => r?,
        }
    }
    Ok(())
}

fn run(data: &Path) -> Result<()> {
    let Some(_lock) = settings::lock(data)? else {
        bail!("Teal is running already.");
    };
    private(data)?;
    let file = data.join("settings.json");
    let mut settings = settings::load_settings(&file)?;
    ensure!(
        settings.web.users.iter().any(|u| u.admin),
        "Nobody can sign in yet. Run this first: teal-server setup"
    );
    settings.web.on = true;
    if let Some(list) = &settings.blocklist
        && list.is_file()
        && Blocks::open(data).import(list).is_ok()
    {
        settings.blocklist = None;
    }
    settings::save(&file, &settings)?;
    private(&file)?;
    settings::take_quit(&file);
    let mut engine = Engine::start(data.to_owned(), settings.clone(), || {})?;
    engine.web.windowless();
    println!("Teal {} is running.", env!("CARGO_PKG_VERSION"));

    let waiting = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    waiting.block_on(async {
        let mut before = Status::Off;
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        let stopped = stopped();
        tokio::pin!(stopped);
        loop {
            tokio::select! {
                done = &mut stopped => return done,
                _ = tick.tick() => {}
            }
            for event in engine.events.try_iter() {
                if let teal::model::Event::Problem(text) = event {
                    eprintln!("{text}");
                }
            }
            if settings::take_quit(&file) {
                return Ok(());
            }
            let mut seen = 0;
            let now = engine.status();
            if now != before {
                match &now {
                    Status::Running { fingerprint, .. } => {
                        let s = engine.new_settings(&mut seen).unwrap_or(settings.clone());
                        println!("Open {}", web::addresses(&s.web).join(" or "));
                        if let Some(print) = fingerprint {
                            println!("The certificate's SHA-256 fingerprint is {print}");
                        }
                    }
                    Status::Failed(why) => eprintln!("The web panel does not work: {why}"),
                    Status::Off => {}
                }
                before = now;
            }
        }
    })?;
    println!("Stopping…");
    engine.stop();
    Ok(())
}

fn stop(data: &Path) -> Result<()> {
    if settings::lock(data)?.is_some() {
        println!("Teal is not running.");
        return Ok(());
    }
    settings::send_quit(data)?;
    for _ in 0..150 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if settings::lock(data)?.is_some() {
            println!("Teal has stopped.");
            return Ok(());
        }
    }
    bail!("Teal did not stop within 30 seconds.")
}

fn start() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let mut folder = None;
    if let ["--data", chosen, ..] = words[..] {
        folder = Some(std::path::absolute(chosen)?);
        words.drain(..2);
    }
    let data = || match &folder {
        Some(folder) => {
            std::fs::create_dir_all(folder).context("Could not create the data folder")?;
            Ok(folder.clone())
        }
        None => settings::data_dir(),
    };
    match words[..] {
        ["run"] => run(&data()?),
        ["setup"] => setup(&data()?),
        ["stop"] => stop(&data()?),
        ["fingerprint"] => {
            println!("{}", teal::server::fingerprint(&data()?)?);
            Ok(())
        }
        ["user", name] => {
            let password = password()?;
            change(&data()?, |s| {
                let old = s.web.users.iter().find(|u| u.name == name);
                let admin = old.is_none_or(|u| u.admin);
                web::set_user(&mut s.web, name, &password, admin)
            })?;
            println!("Saved.");
            Ok(())
        }
        ["users"] => {
            list(&settings::load_settings(&data()?.join("settings.json"))?);
            Ok(())
        }
        ["remove", name] => change(&data()?, |s| {
            let before = s.web.users.len();
            s.web.users.retain(|u| u.name != name);
            ensure!(s.web.users.len() < before, "There is no user {name}.");
            Ok(())
        }),
        [] | ["help" | "--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("Teal doesn't know that. Try: teal-server help"),
    }
}

fn main() {
    if let Err(e) = start() {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}
