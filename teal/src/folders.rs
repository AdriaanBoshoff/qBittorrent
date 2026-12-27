//! Lists the folders of this computer for the folder browser in the web panel.

use crate::{
    model::full_path,
    safety,
    web::{Folder, Folders},
};
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};

/// More than anyone scrolls through.
const MOST: usize = 5000;

/// The folders in this one. An empty path means the drives, or the top folder on Linux.
/// With `nearest`, a folder that can't be opened leads to the closest one above it.
pub fn list(path: &str, nearest: bool) -> Result<Folders> {
    let path = path.trim();
    if path.is_empty() {
        return top();
    }
    let wanted = PathBuf::from(path);
    if !full_path(&wanted) {
        if nearest {
            return top();
        }
        bail!("That is not a full folder path.");
    }
    if !nearest {
        return read(&wanted);
    }
    match wanted.ancestors().find_map(|p| read(p).ok()) {
        Some(found) => Ok(found),
        None => top(),
    }
}

/// Makes a new folder and shows what is in it.
pub fn create(path: &str, name: &str) -> Result<Folders> {
    let (parent, name) = (Path::new(path.trim()), name.trim());
    ensure!(full_path(parent), "Open a folder first.");
    safety::check_name(name)?;
    let new = parent.join(name);
    match std::fs::create_dir(&new) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!("{name} already exists here.")
        }
        done => done.with_context(|| format!("Could not make {name}"))?,
    }
    read(&new)
}

fn top() -> Result<Folders> {
    if !cfg!(windows) {
        return read(Path::new("/"));
    }
    let folders = ('A'..='Z')
        .map(|letter| format!("{letter}:\\"))
        .filter(|drive| Path::new(drive).is_dir())
        .map(|drive| Folder {
            name: drive.clone(),
            path: drive,
        })
        .collect();
    Ok(Folders {
        folders,
        ..Default::default()
    })
}

fn read(path: &Path) -> Result<Folders> {
    let shown = path.to_str().context("Teal can't show this folder.")?;
    let entries = std::fs::read_dir(path).with_context(|| format!("Could not open {shown}"))?;
    let mut folders: Vec<Folder> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            // Also follows links, which servers often use for large drives.
            let about = std::fs::metadata(entry.path()).ok()?;
            let path = entry.path().into_os_string().into_string().ok()?;
            (about.is_dir() && !hidden(&name, &entry)).then_some(Folder { name, path })
        })
        .take(MOST)
        .collect();
    folders.sort_by_cached_key(|f| f.name.to_lowercase());
    let up = match path.parent() {
        Some(parent) => Some(parent.to_str().unwrap_or_default().to_owned()),
        // Above a drive is the list of drives.
        None => cfg!(windows).then(String::new),
    };
    Ok(Folders {
        path: shown.to_owned(),
        up,
        folders,
    })
}

fn hidden(name: &str, entry: &std::fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 2;
        if entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & HIDDEN != 0)
        {
            return true;
        }
    }
    let _ = entry;
    name.starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_makes_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        for name in ["b", "A", ".secret"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("file.txt"), "x").unwrap();
        let names = |f: &Folders| f.folders.iter().map(|f| f.name.clone()).collect::<Vec<_>>();

        let here = list(root, false).unwrap();
        assert_eq!(names(&here), ["A", "b"]);
        let up = here.up.clone().unwrap();
        assert!(list(&up, false).is_ok());
        assert_eq!(
            list(&here.folders[1].path, false).unwrap().up.unwrap(),
            root
        );

        // The folder in the settings may not exist yet.
        let missing = dir.path().join("b/not/there");
        let missing = missing.to_str().unwrap();
        assert!(list(missing, false).is_err());
        assert_eq!(names(&list(missing, true).unwrap()), Vec::<String>::new());
        assert!(list("b", false).is_err());

        let new = create(root, " Films ").unwrap();
        assert!(new.path.ends_with("Films") && dir.path().join("Films").is_dir());
        for bad in ["Films", "..", "a/b", "a\\b", ""] {
            assert!(create(root, bad).is_err(), "{bad}");
        }
        assert!(create("", "Films").is_err());

        // From the top, everything can be reached.
        let top = list("", false).unwrap();
        assert!(!top.folders.is_empty() && top.up.is_none());
        assert_eq!(cfg!(windows), top.path.is_empty());
        #[cfg(windows)]
        assert_eq!(list("C:\\", false).unwrap().up.as_deref(), Some(""));
    }
}
