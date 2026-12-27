//! Puts the user's own names and choices between the library and the disk.

use crate::{
    safety::{check_paths, mark_from_internet},
    settings,
};
use anyhow::{Context, Result, ensure};
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{
        BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage,
        filesystem::FilesystemStorageFactory,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    any::TypeId,
    collections::{BTreeSet, HashMap},
    io::IoSlice,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// When sharing a finished torrent ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Ratio {
    #[default]
    AsInSettings,
    NoLimit,
    At(f32),
}

/// How one torrent is laid out on disk, and what the user chose for it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Layout {
    pub title: String,
    pub root: PathBuf,
    /// Path of each file under `root`, in torrent order.
    pub paths: Vec<String>,
    pub wanted: Vec<usize>,
    /// Set while files move after a changed choice. `wanted` then holds the old and new files.
    #[serde(default)]
    pub moving: bool,
    #[serde(default)]
    pub ratio: Ratio,
    /// Where the files are while the torrent is unfinished, if that is not `root`.
    #[serde(default)]
    pub temp: Option<PathBuf>,
    #[serde(default)]
    pub temp_choice: Temp,
    /// The torrent was complete before, so it never goes back to the temporary folder.
    #[serde(default)]
    pub settled: bool,
    /// Set during a move: how the layout will be afterwards.
    #[serde(default)]
    pub going: Option<Box<Layout>>,
    /// Set after a copy to another drive: the originals that must still be deleted.
    #[serde(default)]
    pub leftover: Option<Box<Layout>>,
    /// Which torrents download first when there are more than the settings allow.
    #[serde(default)]
    pub priority: Priority,
    /// Teal paused the torrent until it is its turn.
    #[serde(default)]
    pub queued: bool,
    /// For each file. Empty while all are normal.
    #[serde(default)]
    pub file_priority: Vec<Priority>,
    /// Teal paused the torrent for a move, not the user.
    #[serde(default)]
    pub resume: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Priority {
    High,
    #[default]
    Normal,
    Low,
}

impl Priority {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::High, "High"),
        (Self::Normal, "Normal"),
        (Self::Low, "Low"),
    ];
}

/// Where the files of a torrent are while it is unfinished.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Temp {
    #[default]
    AsInSettings,
    /// In their final folder.
    Off,
    At(PathBuf),
}

impl Layout {
    pub fn file_ranks(&self) -> Vec<i8> {
        self.file_priority.iter().map(|p| *p as i8 - 1).collect()
    }

    /// The folder that has the files now.
    pub fn place(&self) -> &Path {
        self.temp.as_deref().unwrap_or(&self.root)
    }

    /// Takes over where the files are, and their names.
    pub fn take_place(&mut self, from: Layout) {
        (self.title, self.root, self.temp) = (from.title, from.root, from.temp);
        self.paths = from.paths;
        (self.going, self.leftover) = (None, None);
    }

    /// The chosen download folder, and the name of the torrent's own folder in it.
    pub fn dir(&self) -> (&Path, Option<&str>) {
        let own = self.root.file_name().and_then(|n| n.to_str());
        let single = self.paths.len() == 1 && self.paths[0] == self.title;
        match (own, self.root.parent()) {
            (Some(own), Some(parent)) if own == self.title && !single => (parent, Some(own)),
            _ => (&self.root, None),
        }
    }

    /// Pieces can span two files, so parts of an unwanted file may still arrive.
    /// They go into a neutral file that can't be opened by accident.
    pub fn on_disk(&self, id: usize) -> String {
        if self.wanted.contains(&id) {
            self.paths[id].clone()
        } else {
            skipped(id)
        }
    }
}

fn skipped(id: usize) -> String {
    format!(".teal-skipped\\{id}.part")
}

pub struct Layouts {
    file: PathBuf,
    map: Mutex<HashMap<String, Layout>>,
}

impl Layouts {
    pub fn open(file: PathBuf) -> Result<Arc<Self>> {
        let map = Mutex::new(settings::load(&file)?);
        Ok(Arc::new(Self { file, map }))
    }

    pub fn get(&self, info_hash: &str) -> Option<Layout> {
        self.map.lock().unwrap().get(info_hash).cloned()
    }

    pub fn all(&self) -> Vec<(String, Layout)> {
        let map = self.map.lock().unwrap();
        map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    fn name(&self, info_hash: &str, id: usize) -> Option<PathBuf> {
        let map = self.map.lock().unwrap();
        map.get(info_hash).map(|l| l.on_disk(id).into())
    }

    /// Changes which files are wanted and moves them to match. The library keeps the
    /// files open, which Windows allows, so this also works during a download.
    pub fn select(&self, info_hash: &str, wanted: Vec<usize>) -> Result<()> {
        let old = self
            .get(info_hash)
            .context("This torrent has no file list.")?;
        let new = Layout {
            wanted,
            ..old.clone()
        };
        // Saved first, so that a crash halfway can be repaired at the next start.
        let mut both = new.clone();
        both.moving = true;
        both.wanted.extend(&old.wanted);
        both.wanted.sort_unstable();
        both.wanted.dedup();
        self.set(info_hash, Some(both))?;
        match move_files(&old, &new) {
            Ok(()) => self.set(info_hash, Some(new)),
            Err(e) => {
                self.set(info_hash, Some(old))?;
                Err(e)
            }
        }
    }

    /// Changes a choice that has nothing to do with the files.
    pub fn change(&self, info_hash: &str, f: impl FnOnce(&mut Layout)) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        f(map
            .get_mut(info_hash)
            .context("This torrent is no longer in the list.")?);
        settings::save(&self.file, &*map)
    }

    pub fn set(&self, info_hash: &str, layout: Option<Layout>) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        match layout {
            Some(layout) => map.insert(info_hash.to_owned(), layout),
            None => map.remove(info_hash),
        };
        settings::save(&self.file, &*map)
    }
}

fn move_file(root: &Path, from: &str, to: &str) -> Result<()> {
    refuse_links(root, Path::new(from))?;
    refuse_links(root, Path::new(to))?;
    let (from, to) = (root.join(from), root.join(to));
    ensure!(
        std::fs::symlink_metadata(&to).is_err(),
        "{} already exists. Move or rename it first.",
        to.display()
    );
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::rename(&from, &to).with_context(|| {
        format!(
            "Could not move {}. Another program may be using it",
            from.display()
        )
    })
}

/// Moves files between their real name and their place among the skipped files.
/// Either all of them move, or none.
fn move_files(old: &Layout, new: &Layout) -> Result<()> {
    let moves: Vec<(String, String)> = (0..old.paths.len())
        .map(|id| (old.on_disk(id), new.on_disk(id)))
        .filter(|(from, to)| from != to)
        .collect();
    for (done, (from, to)) in moves.iter().enumerate() {
        if let Err(e) = move_file(old.place(), from, to) {
            for (from, to) in moves[..done].iter().rev() {
                let _ = move_file(old.place(), to, from);
            }
            return Err(e);
        }
    }
    for (from, _) in &moves {
        for folder in Path::new(from).ancestors().skip(1) {
            // Only removes empty folders.
            if folder == Path::new("") || std::fs::remove_dir(old.place().join(folder)).is_err() {
                break;
            }
        }
    }
    Ok(())
}

/// Removes the folders of a layout that are empty now. The chosen download folder stays.
pub fn clean_folders(layout: &Layout) {
    let names: Vec<PathBuf> = (0..layout.paths.len())
        .map(|id| layout.on_disk(id).into())
        .collect();
    let folders: BTreeSet<&Path> = names
        .iter()
        .flat_map(|n| n.ancestors().skip(1))
        .filter(|p| *p != Path::new(""))
        .collect();
    for folder in folders.into_iter().rev() {
        let _ = std::fs::remove_dir(layout.place().join(folder));
    }
    if layout.temp.is_some() || layout.dir().1.is_some() {
        let _ = std::fs::remove_dir(layout.place());
    }
}

/// Finishes a move that was interrupted, for example by a power cut.
fn repair(layout: &Layout) -> Result<()> {
    for id in &layout.wanted {
        let (part, real) = (skipped(*id), &layout.paths[*id]);
        let missing = std::fs::symlink_metadata(layout.place().join(real)).is_err();
        if missing && layout.place().join(&part).is_file() {
            move_file(layout.place(), &part, real)?;
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct SafeStorageFactory(pub Arc<Layouts>);

pub struct SafeStorage {
    inner: Box<dyn TorrentStorage>,
    layouts: Arc<Layouts>,
    info_hash: String,
    /// The torrent's own names, for torrents without a layout.
    originals: Vec<PathBuf>,
}

impl SafeStorage {
    /// Asked for each time, because it changes when the user picks other files.
    fn name(&self, id: usize) -> PathBuf {
        self.layouts
            .name(&self.info_hash, id)
            .unwrap_or_else(|| self.originals[id].clone())
    }
}

impl StorageFactory for SafeStorageFactory {
    type Storage = SafeStorage;

    fn create(&self, shared: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<SafeStorage> {
        let layout = self.0.get(&shared.info_hash.as_string());
        if let Some(layout) = &layout {
            *shared.file_ranks.write() = layout.file_ranks();
        }
        let names = match &layout {
            Some(l) => {
                ensure!(
                    l.paths.len() == meta.file_infos.len(),
                    "The saved file names don't match this torrent."
                );
                (0..l.paths.len())
                    .map(|id| l.on_disk(id))
                    .collect::<Vec<_>>()
            }
            None => meta
                .file_infos
                .iter()
                .map(|f| f.relative_filename.to_string_lossy().into_owned())
                .collect(),
        };
        // Checked again here, right before use, in case the saved list was changed.
        check_paths(
            names
                .iter()
                .zip(&meta.file_infos)
                .filter(|(_, f)| !f.attrs.padding)
                .map(|(n, _)| n.as_str()),
        )?;
        Ok(SafeStorage {
            inner: Box::new(
                FilesystemStorageFactory {
                    root: layout.as_ref().map(|l| l.place().to_owned()),
                }
                .create(shared, meta)?,
            ),
            layouts: self.0.clone(),
            info_hash: shared.info_hash.as_string(),
            originals: meta
                .file_infos
                .iter()
                .map(|f| f.relative_filename.clone())
                .collect(),
        })
    }

    // The library only saves torrents that use its own file storage, which this wraps.
    fn is_type_id(&self, id: TypeId) -> bool {
        FilesystemStorageFactory::default().is_type_id(id)
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

/// A link inside the download folder could lead writes somewhere else.
pub fn refuse_links(root: &Path, name: &Path) -> Result<()> {
    let mut path = root.to_owned();
    for part in name.components() {
        path.push(part);
        let link = std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink());
        ensure!(
            !link,
            "Blocked: {} is a link to another place.",
            path.display()
        );
    }
    Ok(())
}

impl TorrentStorage for SafeStorage {
    fn init(&mut self, shared: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<()> {
        let mut file_infos = meta.file_infos.clone();
        for (id, info) in file_infos.iter_mut().enumerate() {
            info.relative_filename = self.name(id);
        }
        let root = match self.layouts.get(&self.info_hash) {
            Some(mut layout) => {
                if layout.moving {
                    repair(&layout)?;
                    layout.moving = false;
                    self.layouts.set(&self.info_hash, Some(layout.clone()))?;
                }
                Some(layout.place().to_owned())
            }
            None => None,
        };
        let mut new = Vec::new();
        if let Some(root) = &root {
            for info in file_infos.iter().filter(|f| !f.attrs.padding) {
                refuse_links(root, &info.relative_filename)?;
                let path = root.join(&info.relative_filename);
                if !path.exists() {
                    new.push(path);
                }
            }
        }
        let renamed = TorrentMetadata {
            info: meta.info.clone(),
            torrent_bytes: meta.torrent_bytes.clone(),
            info_bytes: meta.info_bytes.clone(),
            file_infos,
        };
        self.inner.init(shared, &renamed)?;
        for path in new {
            // Some drives, such as FAT32 USB sticks, can't store the mark.
            let _ = mark_from_internet(&path);
        }
        Ok(())
    }

    fn remove_file(&self, id: usize, _original: &Path) -> Result<()> {
        match self.layouts.get(&self.info_hash) {
            Some(layout) => Ok(std::fs::remove_file(
                layout.place().join(layout.on_disk(id)),
            )?),
            None => self.inner.remove_file(id, &self.name(id)),
        }
    }

    fn remove_directory_if_empty(&self, path: &Path) -> Result<()> {
        // The library asks about the original folders first and the root last.
        if path == Path::new("")
            && let Some(layout) = self.layouts.get(&self.info_hash)
        {
            clean_folders(&layout);
        }
        Ok(())
    }

    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Self {
            inner: self.inner.take()?,
            layouts: self.layouts.clone(),
            info_hash: self.info_hash.clone(),
            originals: self.originals.clone(),
        }))
    }

    fn pread_exact(&self, id: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.inner.pread_exact(id, offset, buf)
    }

    fn pwrite_all(&self, id: usize, offset: u64, buf: &[u8]) -> Result<()> {
        self.inner.pwrite_all(id, offset, buf)
    }

    fn pwrite_all_vectored(&self, id: usize, offset: u64, bufs: [IoSlice<'_>; 2]) -> Result<usize> {
        self.inner.pwrite_all_vectored(id, offset, bufs)
    }

    fn on_file_completed(&self, id: usize) -> Result<()> {
        self.inner.on_file_completed(id)
    }

    fn ensure_file_length(&self, id: usize, len: u64) -> Result<()> {
        self.inner.ensure_file_length(id, len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(root: &Path, wanted: &[usize]) -> Layout {
        Layout {
            title: "Pack".into(),
            root: root.to_owned(),
            paths: ["a.txt", "sub\\b.txt", "sub\\c.txt"]
                .map(String::from)
                .into(),
            wanted: wanted.into(),
            moving: false,
            ..Default::default()
        }
    }

    fn put(layout: &Layout) {
        for id in 0..layout.paths.len() {
            let path = layout.root.join(layout.on_disk(id));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, id.to_string()).unwrap();
        }
    }

    fn in_place(layout: &Layout) -> bool {
        (0..layout.paths.len()).all(|id| {
            std::fs::read_to_string(layout.root.join(layout.on_disk(id)))
                .is_ok_and(|t| t == id.to_string())
        })
    }

    #[test]
    fn moves_files_when_the_choice_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Pack");
        let layouts = Layouts::open(temp.path().join("layouts.json")).unwrap();
        put(&layout(&root, &[0]));
        layouts.set("x", Some(layout(&root, &[0]))).unwrap();

        layouts.select("x", vec![0, 1, 2]).unwrap();
        assert!(in_place(&layout(&root, &[0, 1, 2])));
        assert!(!root.join(".teal-skipped").exists());
        layouts.select("x", vec![0]).unwrap();
        assert!(in_place(&layout(&root, &[0])) && !root.join("sub").exists());

        // Someone else's file is never replaced, and nothing moves halfway.
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub\\c.txt"), "mine").unwrap();
        let error = layouts.select("x", vec![0, 1, 2]).unwrap_err();
        assert!(error.to_string().contains("already exists"));
        assert!(in_place(&layout(&root, &[0])));
        assert_eq!(std::fs::read(root.join("sub\\c.txt")).unwrap(), b"mine");
        let now = layouts.get("x").unwrap();
        assert!(now.wanted == [0] && !now.moving);
    }

    #[test]
    fn repairs_an_interrupted_move() {
        let temp = tempfile::tempdir().unwrap();
        // Stopped after file 1 moved, but before file 2 did.
        put(&layout(temp.path(), &[0, 1]));
        repair(&layout(temp.path(), &[0, 1, 2])).unwrap();
        assert!(in_place(&layout(temp.path(), &[0, 1, 2])));
    }
}
