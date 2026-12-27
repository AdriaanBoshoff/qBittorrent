//! Moves the files of a torrent to another folder or drive, and gives them other names.
//! At every moment the saved layout tells where the files are, also after a power cut.

use crate::{
    model::local,
    safety::{check_name, check_paths, mark_from_internet},
    storage::{Layout, Layouts, clean_folders, refuse_links},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    hash::Hasher,
    io::{ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

const COPY: &str = "teal-copy";
const CHUNK: usize = 1 << 20;

/// How far a copy to another drive is, and a way to stop it.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub stop: AtomicBool,
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Files that are on the disk: their old and new place. Some may not exist, such as filler.
fn moves(old: &Layout, new: &Layout) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut out = Vec::new();
    for id in 0..old.paths.len() {
        let (from, to) = (local(&old.on_disk(id)), local(&new.on_disk(id)));
        refuse_links(old.place(), &from)?;
        refuse_links(new.place(), &to)?;
        let (from, to) = (old.place().join(from), new.place().join(to));
        if from != to && exists(&from) {
            // Only capitals change: that is the same file on Windows.
            let same = cfg!(windows) && from.as_os_str().eq_ignore_ascii_case(&to);
            ensure!(
                same || !exists(&to),
                "{} already exists. Move or rename it first.",
                to.display()
            );
            out.push((from, to));
        }
    }
    Ok(out)
}

/// Renames the files, which also works while they are open. Either all of them, or none.
/// Gives false when the new place is on another drive.
pub fn rename(layouts: &Layouts, id: &str, new: Layout) -> Result<bool> {
    let old = layouts.get(id).context("This torrent has no file list.")?;
    let moves = moves(&old, &new)?;
    layouts.change(id, |l| l.going = Some(Box::new(new.clone())))?;
    for (done, (from, to)) in moves.iter().enumerate() {
        let result = to
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::rename(from, to));
        let Err(e) = result else { continue };
        for (from, to) in moves[..done].iter().rev() {
            let _ = std::fs::rename(to, from);
        }
        clean_folders(&new);
        layouts.change(id, |l| l.going = None)?;
        if e.kind() == ErrorKind::CrossesDevices {
            return Ok(false);
        }
        return Err(e).with_context(|| {
            format!(
                "Could not move {}. Another program may be using it",
                from.display()
            )
        });
    }
    layouts.change(id, |l| l.take_place(new))?;
    clean_folders(&old);
    Ok(true)
}

/// Copies the files to another drive and checks the copies. Nothing may write to the files
/// meanwhile. The old ones stay until `forget_old`.
pub fn copy(layouts: &Layouts, id: &str, new: Layout, progress: &Progress) -> Result<()> {
    let old = layouts.get(id).context("This torrent has no file list.")?;
    let moves = moves(&old, &new)?;
    let sizes: Vec<u64> = moves
        .iter()
        .map(|(from, _)| Ok(std::fs::metadata(from)?.len()))
        .collect::<Result<_>>()?;
    progress.total.store(sizes.iter().sum(), Ordering::Relaxed);
    layouts.change(id, |l| l.going = Some(Box::new(new.clone())))?;
    let result = moves
        .iter()
        .try_for_each(|(from, to)| copy_file(from, to, progress));
    match result {
        Ok(()) => layouts.change(id, |l| {
            l.take_place(new);
            l.leftover = Some(Box::new(old));
        }),
        Err(e) => {
            undo(&old, &new);
            layouts.change(id, |l| l.going = None)?;
            Err(e)
        }
    }
}

fn copy_name(to: &Path) -> PathBuf {
    let mut name = to.file_name().unwrap_or_default().to_owned();
    name.push(".");
    name.push(COPY);
    to.with_file_name(name)
}

fn copy_file(from: &Path, to: &Path, progress: &Progress) -> Result<()> {
    let folder = to.parent().context("no folder")?;
    std::fs::create_dir_all(folder)
        .with_context(|| format!("Could not make the folder {}", folder.display()))?;
    let temp = copy_name(to);
    let mut source =
        std::fs::File::open(from).with_context(|| format!("Could not read {}", from.display()))?;
    let mut target = std::fs::File::options()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&temp)
        .with_context(|| format!("Could not write to {}", folder.display()))?;
    let len = source.metadata()?.len();
    target.set_len(len).with_context(|| {
        format!(
            "There is not enough free space in {} for {}",
            folder.display(),
            to.file_name().unwrap_or_default().to_string_lossy()
        )
    })?;
    let mut chunk = vec![0; CHUNK];
    let mut hash = |file: &mut std::fs::File, target: Option<&mut std::fs::File>| -> Result<u64> {
        let mut hasher = std::hash::DefaultHasher::new();
        let mut target = target;
        loop {
            ensure!(!progress.stop.load(Ordering::Relaxed), "stopped");
            let n = file.read(&mut chunk)?;
            if n == 0 {
                return Ok(hasher.finish());
            }
            hasher.write(&chunk[..n]);
            if let Some(target) = &mut target {
                // Parts that were not downloaded yet are empty, and stay that way.
                if chunk[..n].iter().all(|b| *b == 0) {
                    target.seek(SeekFrom::Current(n as i64))?;
                } else {
                    target.write_all(&chunk[..n])?;
                }
                progress.done.fetch_add(n as u64, Ordering::Relaxed);
            }
        }
    };
    let before = hash(&mut source, Some(&mut target))?;
    target.sync_all()?;
    target.seek(SeekFrom::Start(0))?;
    ensure!(
        hash(&mut target, None)? == before,
        "The copy of {} is not the same as the original.",
        from.display()
    );
    drop(target);
    std::fs::rename(&temp, to)?;
    // Some drives, such as FAT32 USB sticks, can't store the mark.
    let _ = mark_from_internet(to);
    Ok(())
}

/// Deletes copies, but only where the original is still there, and brings back files that
/// were renamed already.
fn undo(old: &Layout, new: &Layout) {
    for id in 0..old.paths.len() {
        let from = old.place().join(local(&old.on_disk(id)));
        let to = new.place().join(local(&new.on_disk(id)));
        if from == to {
            continue;
        }
        let _ = std::fs::remove_file(copy_name(&to));
        if !exists(&to) {
            continue;
        }
        if exists(&from) {
            if old.place() != new.place() {
                let _ = std::fs::remove_file(&to);
            }
        } else {
            let _ = from.parent().map(std::fs::create_dir_all);
            let _ = std::fs::rename(&to, &from);
        }
    }
    clean_folders(new);
}

/// After a copy: deletes the originals.
pub fn forget_old(layouts: &Layouts, id: &str) -> Result<()> {
    let Some(mut layout) = layouts.get(id) else {
        return Ok(());
    };
    let Some(old) = layout.leftover.take() else {
        return Ok(());
    };
    for file in 0..old.paths.len() {
        let from = old.place().join(local(&old.on_disk(file)));
        let to = layout.place().join(local(&layout.on_disk(file)));
        let size = |p: &Path| std::fs::metadata(p).ok().map(|m| m.len());
        if from != to && size(&from).is_some() && size(&from) == size(&to) {
            std::fs::remove_file(&from)
                .with_context(|| format!("Could not delete {}", from.display()))?;
        }
    }
    clean_folders(&old);
    layouts.change(id, |l| l.leftover = None)
}

/// After a copy: deletes the copies instead.
pub fn go_back(layouts: &Layouts, id: &str) -> Result<()> {
    let Some(new) = layouts.get(id) else {
        return Ok(());
    };
    if let Some(old) = new.leftover.clone() {
        undo(&old, &new);
        layouts.change(id, |l| l.take_place(*old))?;
    }
    Ok(())
}

/// Ends moves that were interrupted, for example by a power cut. Must run before the
/// files are opened.
pub fn recover(layouts: &Layouts) {
    for (id, mut layout) in layouts.all() {
        if let Some(new) = layout.going.take() {
            undo(&layout, &new);
            let _ = layouts.set(&id, Some(layout));
        } else if layout.leftover.is_some() {
            let _ = forget_old(layouts, &id);
        }
    }
}

/// Gives a file or folder of a torrent another name. `part` says which part of the paths of
/// `files` changes. Without it, the folder of the torrent itself does.
pub fn with_name(
    layout: &Layout,
    files: &[usize],
    part: Option<usize>,
    name: &str,
) -> Result<Layout> {
    let name = name.trim();
    check_name(name)?;
    let mut new = layout.clone();
    let Some(part) = part else {
        let (dir, folder) = layout.dir();
        ensure!(folder.is_some(), "This torrent has no folder of its own.");
        new.root = dir.join(name);
        new.title = name.to_owned();
        return Ok(new);
    };
    for id in files {
        let path = new.paths.get_mut(*id).context("This file is gone.")?;
        let mut parts: Vec<&str> = path.split('\\').collect();
        let Some(place) = parts.get_mut(part) else {
            bail!("This file is gone.");
        };
        *place = name;
        *path = parts.join("\\");
    }
    check_paths(new.paths.iter().map(String::as_str))?;
    if layout.dir().1.is_none() && layout.paths.len() == 1 {
        new.title = new.paths[0].clone();
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn setup() -> (tempfile::TempDir, Arc<Layouts>, Layout) {
        let temp = tempfile::tempdir().unwrap();
        let layouts = Layouts::open(temp.path().join("layouts.json")).unwrap();
        let layout = Layout {
            title: "Pack".into(),
            root: temp.path().join("Done/Pack"),
            paths: ["a.txt", "sub\\b.txt", "sub\\c.txt"]
                .map(String::from)
                .into(),
            wanted: vec![0, 1],
            ..Default::default()
        };
        for id in 0..3 {
            let path = layout.place().join(local(&layout.on_disk(id)));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut text = vec![0; 3 << 20];
            text[id * 1000] = 7;
            std::fs::write(path, text).unwrap();
        }
        layouts.set("x", Some(layout.clone())).unwrap();
        (temp, layouts, layout)
    }

    fn in_place(layout: &Layout) -> bool {
        (0..3).all(|id| {
            std::fs::read(layout.place().join(local(&layout.on_disk(id))))
                .is_ok_and(|t| t.len() == 3 << 20 && t[id * 1000] == 7)
        })
    }

    #[test]
    fn moves_between_folders_and_drives() {
        let (temp, layouts, old) = setup();
        let mut new = old.clone();
        new.temp = Some(temp.path().join("Unfinished/Pack"));
        assert!(rename(&layouts, "x", new.clone()).unwrap());
        assert!(in_place(&new) && !old.root.exists());

        // The way back, as if it was another drive.
        let progress = Progress::default();
        copy(&layouts, "x", old.clone(), &progress).unwrap();
        assert_eq!(progress.done.into_inner(), 9 << 20);
        assert!(in_place(&old) && in_place(&new));
        go_back(&layouts, "x").unwrap();
        assert!(in_place(&new) && !old.root.exists());
        copy(&layouts, "x", old.clone(), &Progress::default()).unwrap();
        forget_old(&layouts, "x").unwrap();
        assert!(in_place(&old) && !new.place().exists());
        let now = layouts.get("x").unwrap();
        assert!(now.leftover.is_none() && now.going.is_none() && now.temp.is_none());
    }

    #[test]
    fn never_replaces_a_file_and_never_moves_halfway() {
        let (temp, layouts, old) = setup();
        let mut new = old.clone();
        new.temp = Some(temp.path().join("Other"));
        std::fs::create_dir_all(new.place().join("sub")).unwrap();
        let mine = new.place().join("sub/b.txt");
        std::fs::write(&mine, "mine").unwrap();
        for result in [
            rename(&layouts, "x", new.clone()).map(|_| ()),
            copy(&layouts, "x", new.clone(), &Progress::default()),
        ] {
            assert!(result.unwrap_err().to_string().contains("already exists"));
            assert!(in_place(&old) && std::fs::read(&mine).unwrap() == b"mine");
            assert!(!new.place().join("a.txt").exists());
        }
        std::fs::remove_file(&mine).unwrap();
        let progress = Progress::default();
        progress.stop.store(true, Ordering::Relaxed);
        copy(&layouts, "x", new.clone(), &progress).unwrap_err();
        assert!(in_place(&old) && !new.place().exists());
    }

    #[test]
    fn recovers_from_a_power_cut() {
        let (temp, layouts, old) = setup();
        let mut new = old.clone();
        new.temp = Some(temp.path().join("Other"));
        // Halfway a rename: one file is already there.
        std::fs::create_dir_all(new.place()).unwrap();
        std::fs::rename(old.place().join("a.txt"), new.place().join("a.txt")).unwrap();
        let halfway = Layout {
            going: Some(Box::new(new.clone())),
            ..old.clone()
        };
        layouts.set("x", Some(halfway)).unwrap();
        recover(&layouts);
        assert!(in_place(&old) && !new.place().exists());
        // After a copy, before the originals went.
        copy(&layouts, "x", new.clone(), &Progress::default()).unwrap();
        recover(&layouts);
        assert!(in_place(&new) && !old.root.exists());
    }

    #[test]
    fn gives_other_names() {
        let (_temp, layouts, old) = setup();
        let change = |files: &[usize], part, name: &str| -> Result<Layout> {
            let new = with_name(&layouts.get("x").unwrap(), files, part, name)?;
            rename(&layouts, "x", new.clone())?;
            assert!(in_place(&new));
            Ok(new)
        };
        assert_eq!(
            change(&[1, 2], Some(0), "Extra").unwrap().paths[1],
            "Extra\\b.txt"
        );
        assert_eq!(change(&[0], Some(0), "A.txt").unwrap().paths[0], "A.txt");
        change(&[1], Some(1), "c.txt").unwrap_err();
        change(&[1], Some(1), "..\\x").unwrap_err();
        change(&[1], Some(1), "con").unwrap_err();
        let new = change(&[0, 1, 2], None, "Better").unwrap();
        assert_eq!(
            (new.title.as_str(), new.dir().1),
            ("Better", Some("Better"))
        );
        assert!(!old.root.exists());
    }
}
