//! PeerDrop stores only the numbered ciphertext files. Each attempt has its
//! own directory so late cleanup cannot delete the files of a retry.
use super::*;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Files {
    key: [u8; 16],
    // Empty while the holder has reserved space but hasn't got every file.
    sizes: Vec<u64>,
    /// The strangers' folder it was kept in, when that is a folder of its
    /// own: choosing another later leaves this one where it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<PathBuf>,
}

impl Files {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn new() -> Self {
        Self::new_in(None)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn new_in(root: Option<PathBuf>) -> Self {
        Self {
            key: crate::platform::random_bytes(),
            sizes: Vec::new(),
            root,
        }
    }

    /// Kept in a folder of its own that isn't there now.
    pub(super) fn away(&self) -> bool {
        super::volunteer::missing(self.root.as_deref())
    }

    fn at(&self, root: &Path) -> PathBuf {
        root.join("held")
            .join(data_encoding::HEXLOWER.encode(&self.key))
    }
}

impl Record {
    pub(super) fn ready(&self) -> bool {
        self.files.as_ref().is_none_or(|f| !f.sizes.is_empty())
    }
}

impl HeldStore {
    /// The drive can disappear after the store opens, even while connecting.
    pub(crate) fn away(&self, id: &str, for_device: &str) -> bool {
        if self.blobs.held_missing() {
            return true;
        }
        let dir = lock(&self.items)
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
            .and_then(|r| self.directory(r.files.as_ref()?));
        dir.is_some_and(|dir| !dir.is_dir())
    }

    /// The bytes a move of the held folder copies: strangers' sends too,
    /// unless they are in a folder of their own.
    pub(super) fn to_move(&self) -> u64 {
        (lock(&self.items).iter())
            .filter(|r| r.files.as_ref().is_none_or(|f| f.root.is_none()))
            .map(|r| r.send.size)
            .sum()
    }

    pub(crate) fn directory(&self, files: &Files) -> Option<PathBuf> {
        let root = files.root.as_deref().or_else(|| self.blobs.held_dir())?;
        Some(files.at(root))
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn files(&self, id: &str, device: &str) -> Option<(PathBuf, Vec<u64>)> {
        let records = lock(&self.items);
        let r = records
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == device && r.ready())?;
        let files = r.files.as_ref()?;
        Some((self.directory(files)?, files.sizes.clone()))
    }

    /// Publish the copy only once its files and the record are durable.
    pub(crate) fn publish(&self, files: &Files, sizes: Vec<u64>) -> Result<()> {
        let mut items = lock(&self.items);
        let mut next = items.clone();
        let r = next
            .iter_mut()
            .find(|r| r.files.as_ref() == Some(files))
            .ok_or_else(|| CoreError::invalid("the hold was cancelled"))?;
        r.files = Some(Files {
            sizes,
            ..files.clone()
        });
        self.commit(&mut items, next)?;
        self.wake.notify_one();
        Ok(())
    }

    pub(crate) fn abandon(&self, files: &Files) {
        let mut items = lock(&self.items);
        let mut next = items.clone();
        next.retain(|r| r.files.as_ref() != Some(files));
        if next.len() != items.len() && self.commit(&mut items, next).is_ok() {
            self.delete_files(files);
        }
    }

    pub(super) fn delete_files(&self, files: &Files) {
        if let Some(dir) = self.directory(files) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    pub(super) fn whole(&self, files: &Files) -> bool {
        let Some(dir) = self.directory(files) else {
            return false;
        };
        !files.sizes.is_empty()
            && files.sizes.iter().enumerate().all(|(i, size)| {
                dir.join(i.to_string())
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == *size)
            })
    }

    /// Deletes data folders no record names, and says how many.
    pub(super) fn sweep_files(&self) -> usize {
        let strangers = self.volunteers.limits().dir;
        let roots = [self.blobs.held_dir(), strangers.as_deref()];
        let entries = (roots.into_iter().flatten())
            .filter_map(|root| root.join("held").read_dir().ok())
            .flatten();
        // Listed before the records are read: a send that arrives meanwhile
        // gets its record before its folder, so its folder is never taken.
        let entries: Vec<_> = entries.flatten().collect();
        let live: std::collections::HashSet<_> = lock(&self.items)
            .iter()
            .filter_map(|r| self.directory(r.files.as_ref()?))
            .collect();
        let mut swept = 0;
        for entry in entries {
            let path = entry.path();
            let ours = entry.file_name().to_str().is_some_and(|name| {
                name.len() == 32 && data_encoding::HEXLOWER.decode(name.as_bytes()).is_ok()
            });
            if ours && !live.contains(&path) && entry.file_type().is_ok_and(|t| t.is_dir()) {
                swept += usize::from(std::fs::remove_dir_all(path).is_ok());
            }
        }
        swept
    }

    /// Migrates pre-PeerDrop-v2 held sends (`files: None`) from `blobs` into
    /// numbered ciphertext files, so existing installs keep everything held
    /// across the move (ADR 0022). Leaves records untouched while the chosen
    /// held-sends folder is unplugged so they migrate once it returns.
    pub(crate) async fn migrate_legacy(&self, blobs: &Blobs) {
        if blobs.held_missing() {
            return;
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let legacy: Vec<(String, String)> = lock(&self.items)
                .iter()
                .filter(|r| r.files.is_none())
                .map(|r| (r.send.id.clone(), r.send.for_device.clone()))
                .collect();
            if !legacy.is_empty()
                && let Some(root_dir) = blobs.held_dir()
            {
                for (id, for_device) in legacy {
                    match export_legacy_blobs(blobs.serving(), &id, root_dir).await {
                        Ok(files) => {
                            let saved = self.edit(&id, &for_device, |r| {
                                r.files = Some(files.clone());
                            });
                            if saved {
                                blobs.unhold_legacy(&id, &for_device).await;
                            } else {
                                self.delete_files(&files);
                            }
                        }
                        Err(e) => {
                            log::warn!("couldn't migrate legacy held send {id}: {e}");
                        }
                    }
                }
            }
        }
        blobs.clear_legacy_held_tags().await;
    }

    pub(super) async fn copy_files(
        &self,
        records: Vec<Record>,
        target: PathBuf,
        lost: &mut Vec<(String, String)>,
    ) -> Result<()> {
        #[cfg(not(target_family = "wasm"))]
        tokio::fs::create_dir_all(&target)
            .await
            .map_err(CoreError::storage)?;
        for r in records {
            // A send in the strangers' own folder stays there.
            let Some(files) = r.files.filter(|f| f.root.is_none()) else {
                continue;
            };
            if !self.whole(&files) {
                lost.push((r.send.id, r.send.for_device));
                continue;
            }
            #[cfg(not(target_family = "wasm"))]
            {
                let from = self
                    .directory(&files)
                    .ok_or_else(|| CoreError::storage("missing folder"))?;
                let to = files.at(&target);
                tokio::fs::create_dir_all(&to)
                    .await
                    .map_err(CoreError::storage)?;
                for (i, size) in files.sizes.iter().enumerate() {
                    let name = i.to_string();
                    let path = to.join(&name);
                    let mut source = tokio::fs::File::open(from.join(name))
                        .await
                        .map_err(CoreError::storage)?;
                    let mut dest = tokio::fs::File::create_new(path)
                        .await
                        .map_err(CoreError::storage)?;
                    let n = tokio::io::copy(&mut source, &mut dest)
                        .await
                        .map_err(CoreError::storage)?;
                    if n != *size {
                        return Err(CoreError::storage("incomplete held file"));
                    }
                    dest.sync_all().await.map_err(CoreError::storage)?;
                }
            }
            #[cfg(target_family = "wasm")]
            let _ = &target;
        }
        Ok(())
    }
}

/// Whether two folders are on one disk; yes when that isn't known.
pub(super) fn same_disk(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    let disk = |p: &Path| {
        let there = p.ancestors().find(|p| p.exists())?;
        Some(std::os::unix::fs::MetadataExt::dev(&there.metadata().ok()?))
    };
    #[cfg(not(unix))]
    let disk = |p: &Path| p.components().next().map(|c| c.as_os_str().to_owned());
    match (disk(a), disk(b)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// Exports one pre-PeerDrop-v2 held send's ciphertext collection from `store`
/// into numbered files under `root_dir/held/<hex-key>/0, 1, …`.
#[cfg(not(target_family = "wasm"))]
async fn export_legacy_blobs(
    store: &iroh_blobs::api::Store,
    id: &str,
    root_dir: &Path,
) -> Result<Files> {
    use n0_future::StreamExt;
    use tokio::io::AsyncWriteExt;

    let root: iroh_blobs::Hash = id
        .parse()
        .map_err(|_| CoreError::storage("invalid held send id"))?;
    let collection = iroh_blobs::format::collection::Collection::load(root, store)
        .await
        .map_err(CoreError::storage)?;
    if collection.is_empty() {
        return Err(CoreError::storage("empty legacy held send"));
    }
    let files = Files::new();
    let dir = files.at(root_dir);
    let written = async {
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(CoreError::storage)?;
        let mut sizes = Vec::with_capacity(collection.len());
        for (i, (_, hash)) in collection.iter().enumerate() {
            let mut dest = tokio::fs::File::create_new(dir.join(i.to_string()))
                .await
                .map_err(CoreError::storage)?;
            let mut stream = std::pin::pin!(crate::transfer::blob_bytes(store, *hash));
            let mut size = 0u64;
            while let Some(chunk) = stream.next().await {
                let bytes = chunk.map_err(CoreError::storage)?;
                dest.write_all(&bytes).await.map_err(CoreError::storage)?;
                size += bytes.len() as u64;
            }
            dest.sync_all().await.map_err(CoreError::storage)?;
            sizes.push(size);
        }
        Ok::<_, CoreError>(Files { sizes, ..files })
    }
    .await;
    if written.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    written
}
