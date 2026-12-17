//! PeerDrop stores only the numbered ciphertext files. Each attempt has its
//! own directory so late cleanup cannot delete the files of a retry.
use super::*;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Files {
    key: [u8; 16],
    // Empty while the holder has reserved space but hasn't got every file.
    sizes: Vec<u64>,
}

impl Files {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn new() -> Self {
        Self {
            key: crate::platform::random_bytes(),
            sizes: Vec::new(),
        }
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
    pub(crate) fn directory(&self, files: &Files) -> Option<PathBuf> {
        Some(files.at(self.blobs.held_dir()?))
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

    pub(super) fn sweep_files(&self, records: &[Record]) {
        let Some(root) = self.blobs.held_dir() else {
            return;
        };
        let Ok(entries) = root.join("held").read_dir() else {
            return;
        };
        let live: std::collections::HashSet<_> = records
            .iter()
            .filter_map(|r| Some(r.files.as_ref()?.at(root)))
            .collect();
        for entry in entries.flatten() {
            let path = entry.path();
            let ours = entry.file_name().to_str().is_some_and(|name| {
                name.len() == 32 && data_encoding::HEXLOWER.decode(name.as_bytes()).is_ok()
            });
            if ours && !live.contains(&path) && entry.file_type().is_ok_and(|t| t.is_dir()) {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }

    pub(super) async fn copy_files(
        &self,
        records: Vec<Record>,
        target: PathBuf,
        lost: &mut Vec<(String, String)>,
    ) -> Result<()> {
        for r in records {
            let Some(files) = r.files else { continue };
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
