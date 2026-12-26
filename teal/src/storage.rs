//! Puts the user's own names and choices between the library and the disk.

use crate::{
    safety::{check_paths, mark_from_internet},
    settings,
};
use anyhow::{Result, ensure};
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

/// How one torrent is laid out on disk.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Layout {
    pub title: String,
    pub root: PathBuf,
    /// Path of each file under `root`, in torrent order.
    pub paths: Vec<String>,
    pub wanted: Vec<usize>,
}

impl Layout {
    /// Pieces can span two files, so parts of an unwanted file may still arrive.
    /// They go into a neutral file that can't be opened by accident.
    fn on_disk(&self, id: usize) -> String {
        if self.wanted.contains(&id) {
            self.paths[id].clone()
        } else {
            format!(".teal-skipped\\{id}.part")
        }
    }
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

    pub fn set(&self, info_hash: &str, layout: Option<Layout>) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        match layout {
            Some(layout) => map.insert(info_hash.to_owned(), layout),
            None => map.remove(info_hash),
        };
        settings::save(&self.file, &*map)
    }
}

#[derive(Clone)]
pub struct SafeStorageFactory(pub Arc<Layouts>);

pub struct SafeStorage {
    inner: Box<dyn TorrentStorage>,
    layouts: Arc<Layouts>,
    names: Vec<PathBuf>,
}

impl StorageFactory for SafeStorageFactory {
    type Storage = SafeStorage;

    fn create(&self, shared: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<SafeStorage> {
        let names = match self.0.get(&shared.info_hash.as_string()) {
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
            inner: Box::new(FilesystemStorageFactory::default().create(shared, meta)?),
            layouts: self.0.clone(),
            names: names.into_iter().map(PathBuf::from).collect(),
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
fn refuse_links(root: &Path, name: &Path) -> Result<()> {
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
        for (info, name) in file_infos.iter_mut().zip(&self.names) {
            info.relative_filename = name.clone();
        }
        let root = self
            .layouts
            .get(&shared.info_hash.as_string())
            .map(|l| l.root);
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
        self.inner.remove_file(id, &self.names[id])
    }

    fn remove_directory_if_empty(&self, path: &Path) -> Result<()> {
        // The library asks about the original folders first and the root last.
        if path != Path::new("") || self.names.len() < 2 {
            return Ok(());
        }
        let folders: BTreeSet<&Path> = self
            .names
            .iter()
            .flat_map(|n| n.ancestors().skip(1))
            .filter(|p| *p != Path::new(""))
            .collect();
        for folder in folders.into_iter().rev() {
            let _ = self.inner.remove_directory_if_empty(folder);
        }
        self.inner.remove_directory_if_empty(path)
    }

    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Self {
            inner: self.inner.take()?,
            layouts: self.layouts.clone(),
            names: self.names.clone(),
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

    fn ensure_file_length(&self, id: usize, len: u64) -> Result<()> {
        self.inner.ensure_file_length(id, len)
    }
}
