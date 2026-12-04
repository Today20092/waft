//! Content: what a send offers, imported into the store. Paths (a folder
//! walks its files), Android descriptors and browser chunks go in; a
//! collection root, its top-level items and a check that a file sent in place
//! hasn't changed come out. The Outbox keeps a Content between tries.

use iroh_blobs::Hash;
use iroh_blobs::api::TempTag;
use iroh_blobs::format::collection::Collection;

use super::store::Lease;
use super::{BROWSER_SEND_MAX, ItemSource, ItemSummary, SendItem, numbered, top_level};
use crate::Inner;
use crate::error::{CoreError, Result};
use crate::platform::ItemData;
use crate::text::{display_name, safe_relative_path};

/// Imported items, kept in the store while this lives.
pub(crate) struct Content {
    pub(crate) root: Hash,
    pub(crate) items: Vec<ItemSummary>,
    pub(in crate::transfer) total: u64,
    _lease: Lease,
    /// Files the store reads in place, as they were when imported.
    referenced: Vec<Referenced>,
}

/// A file sent from where it lies, and how it looked when imported.
struct Referenced {
    name: String,
    path: std::path::PathBuf,
    stamp: Option<(u64, std::time::SystemTime)>,
}

/// A file's length and last change, if it can still be read.
fn stamp(path: &std::path::Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

impl Content {
    /// The first sent file that changed or vanished since it was imported.
    /// Its bytes no longer match the hash, so no receiver can finish it.
    pub(crate) fn changed(&self) -> Option<&str> {
        self.referenced
            .iter()
            .find(|f| stamp(&f.path) != f.stamp)
            .map(|f| f.name.as_str())
    }
}

impl Inner {
    /// Names and measures each path as [`Self::import`] will read it.
    pub(crate) async fn describe(&self, paths: Vec<String>) -> Result<Vec<SendItem>> {
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            let name = display_name(&path);
            let source = ItemSource::Path { path };
            let (size, files) = match self.platform.read_item(source.clone()).await? {
                ItemData::Bytes(bytes) => (bytes.len() as u64, None),
                ItemData::Chunks { size, .. } => (size, None),
                #[cfg(not(target_family = "wasm"))]
                ItemData::File(file) => (file.metadata().map_err(CoreError::platform)?.len(), None),
                // shortcut: walks on the async thread, as `import` does; use
                // spawn_blocking if describing a huge folder stalls transfers.
                ItemData::Path(path) => {
                    let found = files_in(&name, &path)?;
                    let size = found.iter().map(|(_, _, len)| len).sum();
                    (size, path.is_dir().then_some(found.len() as u32))
                }
            };
            items.push(SendItem {
                name,
                size,
                files,
                source,
            });
        }
        Ok(items)
    }

    /// Reads every item through the Platform seam into the blob store.
    pub(crate) async fn import(&self, items: &[SendItem]) -> Result<Content> {
        let store = &self.node.store;
        let mut collection = Collection::default();
        let mut lease = self.transfers.leases.lease(store);
        let mut sizes: Vec<(String, u64)> = Vec::new();
        let mut referenced = Vec::new();
        let mut chunked = 0;
        // Two items with one name (two picked "a.jpg"s, a provider folder with
        // twins) would overwrite each other on arrival: later ones are numbered.
        let mut seen = std::collections::HashSet::new();
        for item in items {
            let name = item.name.trim();
            if name.is_empty() || name.contains('\\') {
                return Err(CoreError::invalid("an item needs a plain name"));
            }
            let name = &name
                .split('/')
                .map(crate::text::safe_name)
                .collect::<Vec<_>>()
                .join("/");
            let mut unique = name.to_owned();
            let mut n = 2;
            while !seen.insert(unique.clone()) {
                unique = numbered(name, n);
                n += 1;
            }
            let name = unique.as_str();
            let data = self.platform.read_item(item.source.clone()).await?;
            // A file inside a picked folder (a browser `File`, an Android
            // document) is named by its path ("Trip/a.jpg") and shows as one
            // item, the folder. A path walks its own folder instead.
            let top = if name.contains('/') {
                if matches!(data, ItemData::Path(_)) {
                    return Err(CoreError::invalid("an item needs a plain name"));
                }
                safe_relative_path(name)?;
                name.split('/').next().unwrap_or(name)
            } else {
                name
            };
            let mut size = 0;
            match data {
                ItemData::Bytes(bytes) => {
                    size = bytes.len() as u64;
                    let tag = store
                        .add_bytes(bytes)
                        .temp_tag()
                        .await
                        .map_err(CoreError::storage)?;
                    collection.push(name.to_owned(), lease.add(tag));
                }
                ItemData::Chunks { size: len, chunks } => {
                    // Only the browser streams chunks, into a store in wasm memory
                    // (4 GiB at most, shared with everything else): cap the send.
                    let streamed = chunked + len;
                    if streamed > BROWSER_SEND_MAX {
                        return Err(CoreError::invalid(
                            "sends over 1.5 GB can't go from a browser; use the Waft app",
                        ));
                    }
                    chunked = streamed;
                    size = len;
                    let tag = add_chunks(store, chunks).await?;
                    collection.push(name.to_owned(), lease.add(tag));
                }
                #[cfg(not(target_family = "wasm"))]
                ItemData::File(file) => {
                    size = file.metadata().map_err(CoreError::platform)?.len();
                    // A picked folder's files are copied in and closed: held open
                    // for the whole send, thousands of them run out of descriptors.
                    let in_place = match descriptor_path(&file) {
                        Some(path) if !name.contains('/') => add_file(store, path).await.ok(),
                        _ => None,
                    };
                    let hash = match in_place {
                        Some(tag) => lease.add_read_through(tag, file),
                        None => lease.add(add_open_file(store, file).await?),
                    };
                    collection.push(name.to_owned(), hash);
                }
                ItemData::Path(path) => {
                    for (rel, file, len) in files_in(name, &path)? {
                        let file = std::path::absolute(file).map_err(CoreError::platform)?;
                        let before = stamp(&file);
                        let tag = add_file(store, file.clone()).await?;
                        referenced.push(Referenced {
                            name: rel.clone(),
                            path: file,
                            stamp: before,
                        });
                        size += len;
                        collection.push(rel, lease.add(tag));
                    }
                }
            }
            sizes.push((top.to_owned(), size));
        }
        let (summaries, total) = top_level(sizes.iter().map(|(n, s)| (n.as_str(), *s)))
            .ok_or_else(|| CoreError::invalid("the files are too big to add up"))?;
        let root = lease.add(collection.store(store).await.map_err(CoreError::storage)?);
        Ok(Content {
            root,
            items: summaries,
            total,
            _lease: lease,
            referenced,
        })
    }
}

/// Every file under `path` as (collection name, path, size). A file gives one
/// entry named `name`; a folder gives `name/sub/file` entries.
#[cfg(not(target_family = "wasm"))]
fn files_in(name: &str, path: &std::path::Path) -> Result<Vec<(String, std::path::PathBuf, u64)>> {
    let meta = std::fs::metadata(path).map_err(CoreError::platform)?;
    if meta.is_file() {
        return Ok(vec![(name.to_owned(), path.to_owned(), meta.len())]);
    }
    let mut out = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(path)
        .map_err(CoreError::platform)?
        .collect::<std::io::Result<_>>()
        .map_err(CoreError::platform)?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        // Links inside a sent folder are skipped, not followed: a link back up
        // the tree would loop, and one elsewhere would send files nobody picked.
        // The item the user picked is followed even if it is a link.
        if entry.file_type().map_err(CoreError::platform)?.is_symlink() {
            continue;
        }
        let child = format!(
            "{name}/{}",
            crate::text::safe_name(&entry.file_name().to_string_lossy())
        );
        out.extend(files_in(&child, &entry.path())?);
    }
    Ok(out)
}

#[cfg(target_family = "wasm")]
fn files_in(_: &str, _: &std::path::Path) -> Result<Vec<(String, std::path::PathBuf, u64)>> {
    Err(CoreError::unimplemented("files by path in the browser"))
}

/// Adds a file without copying it where the store allows.
#[cfg(not(target_family = "wasm"))]
async fn add_file(store: &iroh_blobs::api::Store, path: std::path::PathBuf) -> Result<TempTag> {
    use iroh_blobs::api::blobs::{AddPathOptions, ImportMode};
    let path = std::path::absolute(path).map_err(CoreError::platform)?;
    store
        .add_path_with_opts(AddPathOptions {
            path,
            format: iroh_blobs::BlobFormat::Raw,
            mode: ImportMode::TryReference,
        })
        .temp_tag()
        .await
        .map_err(CoreError::storage)
}

/// A path the store can reopen an open file by (Android content URIs hand
/// over a descriptor, not a path), when it is a regular, seekable file: bao
/// serves ranges, so pipes from cloud providers are copied instead.
/// The path lives only as long as this process keeps `file` open.
#[cfg(any(target_os = "android", target_os = "linux"))]
fn descriptor_path(file: &std::fs::File) -> Option<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    let meta = file.metadata().ok()?;
    meta.is_file()
        .then(|| format!("/proc/self/fd/{}", file.as_raw_fd()).into())
}

#[cfg(not(any(target_os = "android", target_os = "linux", target_family = "wasm")))]
fn descriptor_path(_: &std::fs::File) -> Option<std::path::PathBuf> {
    None
}

/// Copies an open file into the store, reading it off the async threads.
#[cfg(not(target_family = "wasm"))]
async fn add_open_file(store: &iroh_blobs::api::Store, mut file: std::fs::File) -> Result<TempTag> {
    use std::io::Read;
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let mut buf = vec![0; 256 * 1024];
        loop {
            let chunk = match file.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => Ok(buf[..n].to_vec()),
                Err(e) => Err(e),
            };
            let failed = chunk.is_err();
            if tx.blocking_send(chunk).is_err() || failed {
                return;
            }
        }
    });
    add_chunks(store, rx).await
}

/// Adds a stream of chunks to the store as one blob.
async fn add_chunks(
    store: &iroh_blobs::api::Store,
    rx: tokio::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
) -> Result<TempTag> {
    let chunks = n0_future::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|chunk| (chunk.map(bytes::Bytes::from), rx))
    });
    store
        .add_stream(chunks)
        .await
        .temp_tag()
        .await
        .map_err(CoreError::storage)
}

#[cfg(target_family = "wasm")]
async fn add_file(_: &iroh_blobs::api::Store, _: std::path::PathBuf) -> Result<TempTag> {
    Err(CoreError::unimplemented("files by path in the browser"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn sent_folders_skip_links_inside() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pics");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.jpg"), b"a").unwrap();
        std::os::unix::fs::symlink(&folder, folder.join("loop")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", folder.join("elsewhere")).unwrap();
        let files = files_in("pics", &folder).unwrap();
        let names: Vec<_> = files.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(names, ["pics/a.jpg"]);
    }
}
