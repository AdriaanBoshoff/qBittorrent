//! Puts the files in place and removes them. Only ever touches files it installed.

use crate::{
    payload::{Payload, safe},
    shell::{self, Entry},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use teal::{links::Links, settings};

/// Names of the installed files, one on each line.
const LIST: &str = "installed.txt";
const NEW: &str = ".teal-new";
const OLD: &str = ".teal-old";

/// Where everything goes.
#[derive(Clone)]
pub struct Places {
    pub folder: PathBuf,
    pub start_menu: PathBuf,
    pub desktop: Option<PathBuf>,
    /// The registry key for the list of installed apps.
    pub key: String,
    /// Teal's settings and torrent list.
    pub data: PathBuf,
    pub test: bool,
}

impl Places {
    /// TEAL_SETUP_ROOT keeps everything inside one folder, for tests.
    pub fn find() -> Result<Self> {
        let data = settings::data_path()?;
        if let Some(root) = std::env::var_os("TEAL_SETUP_ROOT") {
            return Ok(Self::inside(Path::new(&root), data));
        }
        let base = directories::BaseDirs::new().context("Windows did not report your folders.")?;
        let user = directories::UserDirs::new();
        Ok(Self {
            folder: base.data_local_dir().join("Programs\\Teal"),
            start_menu: base
                .data_dir()
                .join("Microsoft\\Windows\\Start Menu\\Programs"),
            desktop: user.and_then(|u| u.desktop_dir().map(Path::to_owned)),
            key: "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Teal".into(),
            data,
            test: false,
        })
    }

    pub fn inside(root: &Path, data: PathBuf) -> Self {
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        Self {
            folder: root.join("Programs\\Teal"),
            start_menu: root.join("Start Menu"),
            desktop: Some(root.join("Desktop")),
            key: format!("Software\\Teal setup test\\{name}"),
            data,
            test: true,
        }
    }

    /// The copy that is installed now, if its files are still there.
    pub fn installed(&self) -> Option<Entry> {
        shell::read_entry(&self.key).filter(|e| is_teal(&e.folder))
    }

    /// Where Windows keeps the programs for links and torrent files.
    fn opens(&self) -> Links {
        if self.test {
            Links::at(&format!("{}\\Software", self.key))
        } else {
            Links::default()
        }
    }

    /// What to suggest. An update keeps the choice, which Teal's settings can change too.
    pub fn opens_links(&self) -> bool {
        self.installed()
            .is_none_or(|e| e.links.is_none() || self.opens().is_on())
    }

    fn links(&self) -> (PathBuf, Option<PathBuf>) {
        let desktop = self.desktop.as_ref().map(|d| d.join("Teal.lnk"));
        (self.start_menu.join("Teal.lnk"), desktop)
    }
}

pub fn is_teal(folder: &Path) -> bool {
    folder.join(LIST).is_file()
}

/// Teal goes into a folder of its own, so that removing it is simple.
pub fn own_folder(chosen: &Path) -> PathBuf {
    let named = chosen
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("teal"));
    if named || is_teal(chosen) {
        chosen.to_owned()
    } else {
        chosen.join("Teal")
    }
}

pub fn check_folder(folder: &Path) -> Result<()> {
    ensure!(
        folder.is_absolute(),
        "Choose a full folder path, such as D:\\Apps\\Teal."
    );
    if is_teal(folder) {
        return Ok(());
    }
    match fs::read_dir(folder) {
        Ok(mut entries) => ensure!(
            entries.next().is_none(),
            "This folder already has other files in it. Choose an empty or new folder."
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("Could not open {}", folder.display())),
    }
    Ok(())
}

pub fn is_running(data: &Path) -> bool {
    data.join("lock").exists() && matches!(settings::lock(data), Ok(None))
}

/// Closes a running Teal and keeps it from starting until the result is dropped.
pub fn close_teal(data: &Path, patience: Duration) -> Result<Option<fs::File>> {
    if !data.is_dir() {
        return Ok(None);
    }
    let begin = Instant::now();
    let mut asked = false;
    loop {
        if let Some(lock) = settings::lock(data)? {
            // Not left behind for the next start.
            settings::take_quit(&data.join("settings.json"));
            return Ok(Some(lock));
        }
        if !asked {
            settings::send_quit(data)?;
            asked = true;
        }
        if begin.elapsed() > patience {
            settings::take_quit(&data.join("settings.json"));
            bail!(
                "Teal is still running. Right-click its icon next to the clock, choose Quit Teal, \
                 and try again."
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn read_list(folder: &Path) -> Result<Vec<String>> {
    let text = match fs::read_to_string(folder.join(LIST)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).context("Could not read the list of installed files"),
    };
    let names: Vec<String> = text.lines().map(String::from).collect();
    ensure!(
        names.iter().all(|n| safe(n)),
        "The list of installed files is damaged. Delete the folder {} yourself.",
        folder.display()
    );
    Ok(names)
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::rename(from, to).with_context(|| {
        format!(
            "Could not replace {}. Another program may be using it",
            to.display()
        )
    })
}

/// Swaps the old files for the new ones. Either all of them change, or none.
fn swap(folder: &Path, old: &[String], new: &[String]) -> Result<()> {
    let (from, to) = (folder.join(NEW), folder.join(OLD));
    let moves = old
        .iter()
        .map(|n| (folder.join(n), to.join(n)))
        .filter(|(real, _)| real.exists())
        .chain(new.iter().map(|n| (from.join(n), folder.join(n))));
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (a, b) in moves {
        if let Err(e) = move_file(&a, &b) {
            for (a, b) in done.iter().rev() {
                let _ = fs::rename(b, a);
            }
            return Err(e);
        }
        done.push((a, b));
    }
    Ok(())
}

fn remove_empty_folders(folder: &Path, names: &[String]) {
    for name in names {
        for parent in Path::new(name).ancestors().skip(1) {
            // Only removes empty folders.
            if parent == Path::new("") || fs::remove_dir(folder.join(parent)).is_err() {
                break;
            }
        }
    }
}

/// A file stays in use for a moment after its program ends.
fn delete(path: &Path) -> std::io::Result<()> {
    let begin = Instant::now();
    loop {
        match fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if begin.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

/// A folder of ours from an earlier try.
fn clear(folder: &Path) -> Result<()> {
    if folder.exists() {
        fs::remove_dir_all(folder)
            .with_context(|| format!("Could not empty {}", folder.display()))?;
    }
    Ok(())
}

/// What the user can choose.
#[derive(Clone, Copy)]
pub struct Choices {
    pub desktop: bool,
    /// Windows opens magnet links and torrent files with Teal.
    pub links: bool,
}

pub fn install(
    places: &Places,
    folder: &Path,
    Choices { desktop, links }: Choices,
    payload: Payload,
    progress: &dyn Fn(f32),
) -> Result<()> {
    check_folder(folder)?;
    let (version, size) = (payload.version.clone(), payload.size);
    fs::create_dir_all(folder).with_context(|| format!("Could not make {}", folder.display()))?;
    let (new_files, old_files) = (folder.join(NEW), folder.join(OLD));
    let old = read_list(folder)?;
    let result = (|| -> Result<()> {
        clear(&new_files)?;
        clear(&old_files)?;
        let mut names = payload.unpack(&new_files, progress)?;
        names.push(LIST.into());
        fs::write(new_files.join(LIST), names.join("\n"))?;
        swap(folder, &old, &names)?;
        remove_empty_folders(folder, &old);
        Ok(())
    })();
    let _ = fs::remove_dir_all(&new_files);
    let _ = fs::remove_dir_all(&old_files);
    if result.is_err() {
        // Only goes when it is empty, so after a failed first installation.
        let _ = fs::remove_dir(folder);
    }
    result?;

    let program = folder.join("Teal.exe");
    let (start, link) = places.links();
    let before = shell::read_entry(&places.key).is_some_and(|e| e.desktop);
    shell::shortcut(&start, &program)?;
    if let Some(link) = link {
        if desktop {
            shell::shortcut(&link, &program)?;
        } else if before {
            let _ = fs::remove_file(link);
        }
    }
    let entry = Entry {
        folder: folder.to_owned(),
        version,
        desktop,
        links: Some(links),
    };
    shell::write_entry(&places.key, &entry, size)?;
    if links {
        places.opens().turn(true, &program)?;
    } else {
        places.opens().forget(folder);
    }
    shell::refresh_icons();
    Ok(())
}

/// Removes Teal from `folder`. The program that runs this may be in there too; it goes
/// when it ends. Downloads always stay.
pub fn remove(
    places: &Places,
    folder: &Path,
    with_settings: bool,
    progress: &dyn Fn(f32),
) -> Result<()> {
    let names = read_list(folder)?;
    ensure!(!names.is_empty(), "Teal is not installed in this folder.");
    let own = std::env::current_exe().ok();
    let mut kept = Vec::new();
    // The list goes last, so that a stopped removal can be tried again.
    for (i, name) in names.iter().filter(|n| *n != LIST).enumerate() {
        let path = folder.join(name);
        if own.as_deref() != Some(&path) && delete(&path).is_err() {
            kept.push(name.as_str());
        }
        progress((i + 1) as f32 / names.len() as f32);
    }
    ensure!(
        kept.is_empty(),
        "Could not delete {}. Another program may be using it. Close it and try again.",
        kept.join(", ")
    );
    places.opens().forget(folder);
    let entry = shell::read_entry(&places.key).filter(|e| e.folder == folder);
    if let Some(entry) = entry {
        let (start, link) = places.links();
        let _ = fs::remove_file(start);
        if let Some(link) = link.filter(|_| entry.desktop) {
            let _ = fs::remove_file(link);
        }
        shell::remove_entry(&places.key);
    }
    if !places.test {
        teal::autostart::Autostart::default().forget(folder);
        shell::forget_sandbox();
        shell::refresh_icons();
    }
    if with_settings {
        for name in settings::DATA_FILES {
            let path = places.data.join(name);
            let _ = if path.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            };
        }
    }
    for name in [NEW, OLD] {
        let _ = fs::remove_dir_all(folder.join(name));
    }
    let _ = fs::remove_file(folder.join(LIST));
    remove_empty_folders(folder, &names);
    let _ = fs::remove_dir(folder);
    progress(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payload::pack;

    struct Test {
        temp: tempfile::TempDir,
        places: Places,
    }

    impl Test {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let places = Places::inside(temp.path(), temp.path().join("data"));
            Self { temp, places }
        }

        fn payload(&self, version: &str, files: &[(&str, &str)]) -> PathBuf {
            let folder = self.temp.path().join(format!("files {version}"));
            for (name, text) in files {
                let path = folder.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            let program = self.temp.path().join("program.exe");
            fs::write(&program, "the installer itself").unwrap();
            let out = self.temp.path().join(format!("Setup {version}.exe"));
            pack(&program, &folder, version, &out).unwrap();
            out
        }

        /// Uses both choices together.
        fn install(&self, setup: &Path, extras: bool) -> Result<()> {
            let payload = Payload::open(setup)?.context("no files")?;
            let choices = Choices {
                desktop: extras,
                links: extras,
            };
            install(&self.places, &self.places.folder, choices, payload, &|_| ())
        }

        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.places.folder.join(name)).ok()
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            shell::remove_entry(&self.places.key);
        }
    }

    const ONE: [(&str, &str); 3] = [
        ("Teal.exe", "one"),
        ("player\\a.dll", "a"),
        ("player\\old\\b.dll", "b"),
    ];
    const TWO: [(&str, &str); 2] = [("Teal.exe", "two"), ("player\\a.dll", "a2")];

    #[test]
    fn installs_updates_and_removes() {
        let t = Test::new();
        let folder = &t.places.folder;
        let (start, link) = t.places.links();
        let link = link.unwrap();
        assert!(t.places.opens_links());
        t.install(&t.payload("1", &ONE), true).unwrap();
        assert!(t.places.opens().is_on() && t.places.opens_links());
        assert_eq!(t.read("player\\old\\b.dll").as_deref(), Some("b"));
        assert!(start.is_file() && link.is_file());
        let entry = t.places.installed().unwrap();
        assert!(entry.version == "1" && entry.desktop && entry.folder == *folder);

        // An update keeps files it does not know, and drops its own old ones.
        fs::write(folder.join("mine.txt"), "mine").unwrap();
        t.install(&t.payload("2", &TWO), false).unwrap();
        assert!(!t.places.opens().is_on() && !t.places.opens_links());
        assert_eq!(t.read("Teal.exe").as_deref(), Some("two"));
        assert_eq!(t.read("player\\a.dll").as_deref(), Some("a2"));
        let program = folder.join("Teal.exe");
        t.places.opens().turn(true, &program).unwrap();
        assert!(t.places.opens_links());
        assert!(!folder.join("player\\old").exists() && !folder.join(OLD).exists());
        assert!(!folder.join(NEW).exists() && !link.exists());
        assert_eq!(t.places.installed().unwrap().version, "2");

        for name in ["settings.json", "session\\x.torrent", "other.txt"] {
            let path = t.places.data.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
        remove(&t.places, folder, true, &|_| ()).unwrap();
        assert_eq!(t.read("mine.txt").as_deref(), Some("mine"));
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
        assert!(!start.exists() && t.places.installed().is_none());
        assert!(!t.places.opens().is_on());
        let left: Vec<_> = fs::read_dir(&t.places.data).unwrap().collect();
        assert!(left.len() == 1 && t.places.data.join("other.txt").exists());
    }

    #[test]
    fn a_failed_update_changes_nothing() {
        let t = Test::new();
        t.install(&t.payload("1", &ONE), false).unwrap();
        let two = t.payload("2", &TWO);
        let intact = || {
            ONE.iter()
                .all(|(n, text)| t.read(n).as_deref() == Some(*text))
                && t.places.installed().unwrap().version == "1"
                && !t.places.folder.join(NEW).exists()
        };

        // One changed byte in the middle.
        let good = fs::read(&two).unwrap();
        let mut bad = good.clone();
        let middle = "the installer itself".len() + 30;
        bad[middle] ^= 0x55;
        fs::write(&two, &bad).unwrap();
        assert!(t.install(&two, false).is_err() && intact());
        // Cut off, as after a broken download.
        fs::write(&two, &good[..good.len() - 5]).unwrap();
        assert!(Payload::open(&two).unwrap().is_none());

        // A file in use can't be moved. Teal.exe is already swapped by then.
        fs::write(&two, &good).unwrap();
        use std::os::windows::fs::OpenOptionsExt;
        let busy = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(t.places.folder.join("player\\old\\b.dll"))
            .unwrap();
        let error = t.install(&two, false).unwrap_err();
        assert!(format!("{error:#}").contains("Another program may be using it"));
        assert!(intact());
        drop(busy);
        t.install(&two, false).unwrap();
        assert_eq!(t.read("Teal.exe").as_deref(), Some("two"));
    }

    #[test]
    fn stays_out_of_other_folders() {
        let t = Test::new();
        let folder = &t.places.folder;
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("photo.jpg"), "photo").unwrap();
        assert!(t.install(&t.payload("1", &ONE), false).is_err());
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
        assert!(remove(&t.places, folder, true, &|_| ()).is_err());
        assert!(check_folder(Path::new("Teal")).is_err());

        assert_eq!(
            own_folder(Path::new("D:\\Apps")),
            Path::new("D:\\Apps\\Teal")
        );
        assert_eq!(own_folder(Path::new("D:\\teal")), Path::new("D:\\teal"));

        // A changed list can't make it delete something else.
        let outside = t.temp.path().join("outside.txt");
        fs::write(&outside, "x").unwrap();
        fs::write(folder.join(LIST), "..\\..\\outside.txt").unwrap();
        assert!(remove(&t.places, folder, false, &|_| ()).is_err() && outside.exists());
        for name in ["..\\x", "C:\\x", "\\x", "a:b", "", "a\\..\\..\\b"] {
            assert!(!safe(name), "{name}");
        }
    }

    #[test]
    fn waits_for_teal_to_close() {
        let t = Test::new();
        let data = &t.places.data;
        assert!(close_teal(data, Duration::ZERO).unwrap().is_none());
        fs::create_dir_all(data).unwrap();
        assert!(!is_running(data));
        let teal = settings::lock(data).unwrap().unwrap();
        assert!(is_running(data));
        assert!(close_teal(data, Duration::from_millis(200)).is_err());
        let file = data.join("settings.json");
        assert!(!settings::take_quit(&file), "left a request behind");
        let running = std::thread::spawn(move || {
            while !settings::take_quit(&file) {
                std::thread::sleep(Duration::from_millis(10));
            }
            drop(teal);
        });
        let lock = close_teal(data, Duration::from_secs(10)).unwrap();
        assert!(lock.is_some() && is_running(data));
        running.join().unwrap();
    }
}
