//! Content: what a send offers, imported into the store. Paths (a folder
//! walks its files), folders the platform lists, Android descriptors and
//! browser chunks go in; a collection root, its top-level items and a check
//! that a file sent in place hasn't changed come out. The Outbox keeps a
//! Content between tries.

use iroh_blobs::Hash;
use iroh_blobs::api::TempTag;
use iroh_blobs::format::collection::Collection;
use std::collections::HashSet;

use super::{
    BROWSER_SEND_MAX, ItemSource, ItemSummary, MAX_TEXT, SendItem, folder_names, item_of_each,
    numbered, top_level,
};
use crate::Inner;
use crate::blobs::Lease;
use crate::error::{CoreError, Result};
use crate::platform::ItemData;
use crate::text::{display_name, safe_relative_path};

/// Imported items, kept in the store while this lives.
pub(crate) struct Content {
    pub(crate) root: Hash,
    /// The root of one sent unread, once [`Inner::late_root`] worked it out.
    late_root: tokio::sync::OnceCell<Hash>,
    pub(crate) items: Vec<ItemSummary>,
    /// The names among `items` that are folders.
    pub(crate) folders: HashSet<String>,
    pub(crate) total: u64,
    /// What it was read from: a PeerDrop send reads each file from there.
    pub(super) sources: Vec<SendItem>,
    /// Pre-walked files from [`Inner::unread`] or [`Inner::import`], so a
    /// PeerDrop send does not re-walk or re-stat every source file.
    pub(super) files: Option<Vec<SourceFile>>,
    _lease: Lease,
    /// Files the store reads in place, as they were when imported.
    referenced: Vec<Referenced>,
    /// The header of a sealed send (ADR 0012): `root` is then its ciphertext.
    pub(crate) sealed: Option<crate::seal::Sealed>,
    /// The Drop folder it comes from, named in the offer (#159).
    pub(crate) drop_folder: Option<crate::drop_folder::DropTag>,
    /// The delivery its sends are attempts at; `None` starts a new one (#589).
    pub(crate) delivery: Option<String>,
}

/// A file sent from where it lies, and how it looked when imported.
struct Referenced {
    name: String,
    path: std::path::PathBuf,
    stamp: Option<(u64, std::time::SystemTime)>,
}

impl Referenced {
    /// `file` as the walk found it; `None` for one that isn't sent by its path.
    fn of(file: &SourceFile) -> Option<Self> {
        #[cfg(target_family = "wasm")]
        let stamp: Option<(u64, Option<std::time::SystemTime>)> = None;
        #[cfg(not(target_family = "wasm"))]
        let stamp = file.stamp;
        let (ItemSource::Path { path }, Some((len, modified))) = (&file.source, stamp) else {
            return None;
        };
        Some(Self {
            name: file.name.clone(),
            path: path.into(),
            stamp: modified.map(|at| (len, at)),
        })
    }
}

/// A file's length and last change, if it can still be read.
fn stamp(path: &std::path::Path) -> Option<(u64, std::time::SystemTime)> {
    stamp_of(&std::fs::metadata(path).ok()?)
}

fn stamp_of(meta: &std::fs::Metadata) -> Option<(u64, std::time::SystemTime)> {
    Some((meta.len(), meta.modified().ok()?))
}

/// One file of what was picked, under the name it is sent as.
#[derive(Clone)]
pub(super) struct SourceFile {
    pub(super) name: String,
    /// `None` when only reading it to its end tells.
    pub(super) size: Option<u64>,
    pub(super) modified_ms: Option<u64>,
    /// File length and last-modified time captured when walked, avoiding an
    /// extra `stat` per file before sending.
    #[cfg(not(target_family = "wasm"))]
    pub(super) stamp: Option<(u64, Option<std::time::SystemTime>)>,
    pub(super) source: ItemSource,
}

/// Files of a sent folder hashed into the store at once: one at a time, each
/// small file waited on the store's round trip (#413).
const IMPORTS: usize = 16;

impl Content {
    /// Whether the store has it, and `root` says which bytes it is.
    pub(crate) fn read(&self) -> bool {
        self.root != Hash::EMPTY
    }

    /// The first sent file that changed or vanished since it was imported.
    /// Its bytes no longer match the hash, so no receiver can finish it.
    pub(crate) fn changed(&self) -> Option<&str> {
        self.referenced
            .iter()
            .find(|f| stamp(&f.path) != f.stamp)
            .map(|f| f.name.as_str())
    }
}

/// Whether a send to `to` needs its files read into the store first.
fn sends_from_store(to: &super::Recipient) -> bool {
    use super::Recipient;
    match to {
        Recipient::Contact { .. } => false,
        Recipient::Nearby { device_id } => super::is_localsend(device_id),
        Recipient::Link | Recipient::Wormhole => true,
        Recipient::Request { .. } => !super::is_peerdrop(to),
    }
}

impl Inner {
    /// Opens an item to send through the Platform; pasted text the core holds.
    pub(super) async fn open_item(&self, source: ItemSource) -> Result<ItemData> {
        match source {
            ItemSource::Text { text } => Ok(ItemData::Bytes(text.into_bytes())),
            source => self.platform.read_item(source).await,
        }
    }

    /// Names and measures each path as [`Self::import`] will read it.
    pub(crate) async fn describe(&self, paths: Vec<String>) -> Result<Vec<SendItem>> {
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            let mut name = display_name(&path);
            let source = ItemSource::Path { path };
            let (size, files) = match self.platform.read_item(source.clone()).await? {
                ItemData::Folder {
                    name: folder,
                    files,
                } => {
                    name = folder;
                    let size = files.iter().map(|f| f.size).sum();
                    (size, Some(files.len() as u32))
                }
                ItemData::Bytes(bytes) => (bytes.len() as u64, None),
                ItemData::Chunks { size, .. } => (size, None),
                #[cfg(not(target_family = "wasm"))]
                ItemData::File(file) => (file.metadata().map_err(CoreError::platform)?.len(), None),
                ItemData::Path(path) => {
                    let found = files_in(&name, &path).await?;
                    let size = found.iter().map(|(_, _, meta)| meta.len()).sum();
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

    /// Splits `items` into those that can still be read and the names of
    /// those moved or deleted since they were picked.
    pub(crate) async fn still_there(&self, items: Vec<SendItem>) -> (Vec<SendItem>, Vec<String>) {
        let (mut there, mut gone) = (Vec::new(), Vec::new());
        for item in items {
            // Dropping what was opened closes it; `import` opens it again.
            let readable = match self.open_item(item.source.clone()).await {
                Ok(ItemData::Path(path)) => path.exists(),
                Ok(_) => true,
                Err(_) => false,
            };
            if readable {
                there.push(item);
            } else {
                gone.push(item.name);
            }
        }
        (there, gone)
    }

    /// The files `items` hold, under the names [`Self::import`] gives them,
    /// without reading them.
    pub(super) async fn list_files(&self, items: &[SendItem]) -> Result<Vec<SourceFile>> {
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        let mut pending_paths: Vec<(String, std::path::PathBuf)> = Vec::new();
        for item in items {
            let name = unique(&mut seen, clean(&item.name)?);
            let source = item.source.clone();
            match self.open_item(source.clone()).await? {
                ItemData::Path(path) => {
                    pending_paths.push((name, path));
                }
                ItemData::Folder { files, .. } => {
                    flush_pending_paths(&mut pending_paths, &mut seen, &mut found).await?;
                    for file in files {
                        let child = unique(&mut seen, format!("{name}/{}", clean(&file.name)?));
                        safe_relative_path(&child)?;
                        found.push(SourceFile {
                            name: child,
                            size: Some(file.size),
                            modified_ms: None,
                            #[cfg(not(target_family = "wasm"))]
                            stamp: None,
                            source: file.source,
                        });
                    }
                }
                ItemData::Bytes(bytes) => {
                    flush_pending_paths(&mut pending_paths, &mut seen, &mut found).await?;
                    found.push(SourceFile {
                        name,
                        size: Some(bytes.len() as u64),
                        modified_ms: None,
                        #[cfg(not(target_family = "wasm"))]
                        stamp: None,
                        source,
                    });
                }
                ItemData::Chunks { size, .. } => {
                    flush_pending_paths(&mut pending_paths, &mut seen, &mut found).await?;
                    found.push(SourceFile {
                        name,
                        size: Some(size),
                        modified_ms: None,
                        #[cfg(not(target_family = "wasm"))]
                        stamp: None,
                        source,
                    });
                }
                #[cfg(not(target_family = "wasm"))]
                ItemData::File(file) => {
                    flush_pending_paths(&mut pending_paths, &mut seen, &mut found).await?;
                    // A cloud provider hands over a pipe, which has no length.
                    let meta = file.metadata().ok().filter(std::fs::Metadata::is_file);
                    let size = meta.as_ref().map(std::fs::Metadata::len);
                    found.push(SourceFile {
                        name,
                        size,
                        modified_ms: meta.as_ref().and_then(modified_ms),
                        stamp: None,
                        source,
                    });
                }
            }
        }
        flush_pending_paths(&mut pending_paths, &mut seen, &mut found).await?;
        Ok(found)
    }

    /// What to send `items` to `to` from.
    pub(super) async fn content_for(
        &self,
        items: &[SendItem],
        to: &[super::Recipient],
    ) -> Result<Content> {
        if to.iter().all(super::is_peerdrop) {
            self.unread(items).await
        } else {
            self.import(items).await
        }
    }

    /// [`Self::content_for`] a delivery's first try. Its offer goes out at once:
    /// reading a big file to its end first held it up for as long as that took.
    /// A receiver knows a holder's copy of it by its delivery alone.
    pub(crate) async fn first_content(
        &self,
        items: &[SendItem],
        to: &[super::Recipient],
    ) -> Result<Content> {
        if !to.iter().any(sends_from_store) {
            let content = self.unread(items).await?;
            // A cloud provider's pipe says its size only once it is read.
            let sized = |files: &Vec<SourceFile>| files.iter().all(|f| f.size.is_some());
            if content.files.as_ref().is_some_and(sized) {
                return Ok(content);
            }
        }
        self.content_for(items, to).await
    }

    /// Which bytes `content` is, reading it now if it went out unread.
    pub(crate) async fn late_root(&self, content: &Content) -> Result<Hash> {
        if content.read() {
            return Ok(content.root);
        }
        let read = async {
            let root = self.import(&content.sources).await?.root;
            match content.changed() {
                None => Ok(root),
                Some(_) => Err(CoreError::FilesChanged),
            }
        };
        content.late_root.get_or_try_init(|| read).await.copied()
    }

    /// `items` as a [`Content`] nothing was read into, for a send that only
    /// streams them from where they are: a browser's store is its memory.
    async fn unread(&self, items: &[SendItem]) -> Result<Content> {
        let files = self.list_files(items).await?;
        let sizes = files.iter().map(|f| (f.name.as_str(), f.size.unwrap_or(0)));
        let (mut summaries, total) = top_level(sizes)
            .ok_or_else(|| CoreError::invalid("the files are too big to add up"))?;
        for file in &files {
            if let ItemSource::Text { text } = &file.source
                && text.len() <= MAX_TEXT
                && let Some(s) = summaries.iter_mut().find(|s| s.name == file.name)
            {
                s.text = Some(text.clone());
            }
        }
        Ok(Content {
            root: Hash::EMPTY,
            late_root: Default::default(),
            items: summaries,
            folders: folder_names(files.iter().map(|f| f.name.as_str())),
            total,
            sources: items.to_vec(),
            referenced: files.iter().filter_map(Referenced::of).collect(),
            files: Some(files),
            _lease: self.node.blobs.send_lease(),
            sealed: None,
            drop_folder: None,
            delivery: None,
        })
    }

    /// Reads every item through the Platform seam into the blob store.
    pub(crate) async fn import(&self, items: &[SendItem]) -> Result<Content> {
        let store = self.node.blobs.serving();
        let mut add = Import {
            store,
            collection: Collection::default(),
            lease: self.node.blobs.send_lease(),
            referenced: Vec::new(),
            files: Vec::new(),
            chunked: 0,
            seen: HashSet::new(),
        };
        let mut sizes: Vec<(String, u64)> = Vec::new();
        let mut texts: Vec<(String, String)> = Vec::new();
        for item in items {
            let name = add.unique(clean(&item.name)?);
            if let ItemSource::Text { text } = &item.source
                && text.len() <= MAX_TEXT
            {
                texts.push((name.clone(), text.clone()));
            }
            let size = match self.open_item(item.source.clone()).await? {
                // Each file is opened only when its turn comes: thousands held
                // open at once would run out of descriptors.
                ItemData::Folder { files, .. } => {
                    let mut size = 0;
                    for file in files {
                        let child = add.unique(format!("{name}/{}", clean(&file.name)?));
                        let child_source = file.source.clone();
                        let data = self.open_item(file.source).await?;
                        size += add.leaf(&child, data, &child_source).await?;
                    }
                    size
                }
                data => add.leaf(&name, data, &item.source).await?,
            };
            let top = name.split('/').next().unwrap_or(&name);
            sizes.push((top.to_owned(), size));
        }
        let (mut summaries, total) = top_level(sizes.iter().map(|(n, s)| (n.as_str(), *s)))
            .ok_or_else(|| CoreError::invalid("the files are too big to add up"))?;
        for (name, text) in texts {
            if let Some(s) = summaries.iter_mut().find(|s| s.name == name) {
                s.text = Some(text);
            }
        }
        let Import {
            collection,
            mut lease,
            referenced,
            files,
            ..
        } = add;
        let folders = folder_names(collection.iter().map(|(name, _)| name.as_str()));
        let root = lease.add(collection.store(store).await.map_err(CoreError::storage)?);
        Ok(Content {
            root,
            late_root: Default::default(),
            items: summaries,
            folders,
            total,
            sources: items.to_vec(),
            files: Some(files),
            _lease: lease,
            referenced,
            sealed: None,
            drop_folder: None,
            delivery: None,
        })
    }

    /// Seals imported `content` for `recipients` (ADR 0012): each file is
    /// encrypted into the store under an opaque name, and the header carries
    /// the real names and the key. Any of `recipients` can open it; a device
    /// that only keeps or serves it can't. The plaintext entries go.
    /// Holding (ADR 0013) seals, then hands the send to a holder.
    pub(crate) async fn seal_content(
        &self,
        content: &Content,
        recipients: &[iroh::EndpointId],
    ) -> Result<Content> {
        self.seal_copy(content, recipients, None).await
    }

    pub(crate) async fn seal_copy(
        &self,
        content: &Content,
        recipients: &[iroh::EndpointId],
        standby: Option<&super::TransferId>,
    ) -> Result<Content> {
        let store = self.node.blobs.serving();
        let plain = Collection::load(content.root, store)
            .await
            .map_err(CoreError::storage)?;
        let key = crate::seal::new_key();
        let mut lease = self.node.blobs.send_lease();
        let mut collection = Collection::default();
        let (mut files, mut total) = (Vec::new(), 0u64);
        for (index, (name, hash)) in plain.iter().enumerate() {
            let index = u32::try_from(index).map_err(|_| CoreError::invalid("too many files"))?;
            let (tag, size) = seal_blob(store, *hash, &key, index).await?;
            total += crate::seal::sealed_len(size);
            collection.push(index.to_string(), lease.add(tag));
            files.push((name.clone(), size));
        }
        let root = lease.add(collection.store(store).await.map_err(CoreError::storage)?);
        let sealed = crate::seal::seal_with_delivery(
            self.node.endpoint.secret_key(),
            recipients,
            root,
            &key,
            files,
            Some(content.root),
            (content.delivery.clone(), standby.map(|t| t.0.clone())),
        )?;
        Ok(Content {
            root,
            late_root: Default::default(),
            items: content.items.clone(),
            folders: content.folders.clone(),
            total,
            sources: Vec::new(),
            files: None,
            _lease: lease,
            // The store holds its own ciphertext; the sources no longer matter.
            referenced: Vec::new(),
            sealed: Some(sealed),
            drop_folder: content.drop_folder.clone(),
            delivery: None,
        })
    }
}

/// Encrypts a stored blob into a new one; returns it and the plaintext size.
async fn seal_blob(
    store: &iroh_blobs::api::Store,
    hash: Hash,
    key: &crate::seal::ContentKey,
    index: u32,
) -> Result<(TempTag, u64)> {
    use iroh_blobs::api::blobs::EncodedItem;
    use n0_future::StreamExt;
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let read = async move {
        let mut enc = crate::seal::Encryptor::new(key, index);
        let (mut size, mut expected) = (0u64, None);
        // Not export_ranges: it yields 1 KiB leaves, about 30 MB/s; whole
        // chunk groups read about 8x faster.
        let ranges = iroh_blobs::protocol::ChunkRanges::all();
        let mut items = store.export_bao(hash, ranges).stream();
        while let Some(item) = items.next().await {
            let out = match item {
                EncodedItem::Size(n) => {
                    expected = Some(n);
                    continue;
                }
                EncodedItem::Leaf(leaf) => {
                    size += leaf.data.len() as u64;
                    enc.update(&leaf.data)
                }
                EncodedItem::Parent(_) => continue,
                EncodedItem::Done => break,
                EncodedItem::Error(e) => return Err(CoreError::storage(e)),
            };
            if !out.is_empty() && tx.send(Ok(out)).await.is_err() {
                return Err(CoreError::storage("the store stopped taking the file"));
            }
        }
        if expected != Some(size) {
            return Err(CoreError::storage("a sent file is incomplete in the store"));
        }
        let _ = tx.send(Ok(enc.finish())).await;
        Ok(size)
    };
    let (size, tag) = tokio::join!(read, add_chunks(store, rx));
    Ok((tag?, size?))
}

/// A stored blob's bytes in whole chunk groups (as [`seal_blob`] reads them,
/// not the 1 KiB reads of `store.reader`), ending in an error if the store
/// holds less than the blob's size.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn blob_bytes(
    store: &iroh_blobs::api::Store,
    hash: Hash,
) -> impl n0_future::Stream<Item = std::io::Result<bytes::Bytes>> + Send + 'static {
    use iroh_blobs::api::blobs::EncodedItem;
    use n0_future::StreamExt;
    let items = Box::pin(
        store
            .export_bao(hash, iroh_blobs::protocol::ChunkRanges::all())
            .stream(),
    );
    n0_future::stream::unfold(Some((items, None, 0u64)), |state| async move {
        let (mut items, mut expected, mut got) = state?;
        loop {
            match items.next().await {
                Some(EncodedItem::Size(n)) => expected = Some(n),
                Some(EncodedItem::Leaf(leaf)) => {
                    got += leaf.data.len() as u64;
                    return Some((Ok(leaf.data), Some((items, expected, got))));
                }
                Some(EncodedItem::Parent(_)) => {}
                Some(EncodedItem::Error(e)) => return Some((Err(std::io::Error::other(e)), None)),
                Some(EncodedItem::Done) | None => {
                    let short = std::io::Error::other("a sent file is incomplete in the store");
                    return (expected != Some(got)).then_some((Err(short), None));
                }
            }
        }
    })
}

/// The `sources` that make up `items` of what they were sent as, each under
/// the name it had there.
pub(super) fn picked(sources: &[SendItem], items: &[u32]) -> Result<Vec<SendItem>> {
    let mut seen = HashSet::new();
    let names = (sources.iter())
        .map(|s| Ok(unique(&mut seen, clean(&s.name)?)))
        .collect::<Result<Vec<_>>>()?;
    let of_each = item_of_each(names.iter().map(String::as_str));
    Ok((sources.iter().zip(&names).zip(of_each))
        .filter(|(_, item)| items.contains(item))
        .map(|((source, name), _)| SendItem {
            name: name.clone(),
            ..source.clone()
        })
        .collect())
}

/// `name`, or that name numbered if it was `seen` before.
fn unique(seen: &mut HashSet<String>, name: String) -> String {
    let mut unique = name.clone();
    let mut n = 2;
    while !seen.insert(unique.clone()) {
        unique = numbered(&name, n);
        n += 1;
    }
    unique
}

/// An item's name made safe to write: `/`-separated plain parts.
fn clean(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.contains('\\') {
        return Err(CoreError::invalid("an item needs a plain name"));
    }
    Ok(name
        .split('/')
        .map(crate::text::safe_name)
        .collect::<Vec<_>>()
        .join("/"))
}

/// A collection being filled, one file at a time.
struct Import<'a> {
    store: &'a iroh_blobs::api::Store,
    collection: Collection,
    lease: Lease,
    referenced: Vec<Referenced>,
    files: Vec<SourceFile>,
    /// Bytes streamed in from the browser so far.
    chunked: u64,
    seen: HashSet<String>,
}

impl Import<'_> {
    /// Two items with one name (two picked "a.jpg"s, a provider folder with
    /// twins) would overwrite each other on arrival: later ones are numbered.
    fn unique(&mut self, name: String) -> String {
        unique(&mut self.seen, name)
    }

    /// Adds one opened item under `name`; returns its size.
    async fn leaf(&mut self, name: &str, data: ItemData, source: &ItemSource) -> Result<u64> {
        let store = self.store;
        // A file inside a folder the platform listed (an Android document, a
        // browser `File`) is named by its path ("Trip/a.jpg"). A path walks
        // its own folder instead.
        if name.contains('/') {
            if matches!(data, ItemData::Path(_)) {
                return Err(CoreError::invalid("an item needs a plain name"));
            }
            safe_relative_path(name)?;
        }
        let mut size = 0;
        match data {
            ItemData::Folder { .. } => {
                return Err(CoreError::invalid("a folder's files must be files"));
            }
            ItemData::Bytes(bytes) => {
                size = bytes.len() as u64;
                let tag = store
                    .add_bytes(bytes)
                    .temp_tag()
                    .await
                    .map_err(CoreError::storage)?;
                self.collection.push(name.to_owned(), self.lease.add(tag));
                self.files.push(SourceFile {
                    name: name.to_owned(),
                    size: Some(size),
                    modified_ms: None,
                    #[cfg(not(target_family = "wasm"))]
                    stamp: None,
                    source: source.clone(),
                });
            }
            ItemData::Chunks { size: len, chunks } => {
                // Only the browser streams chunks, into a store in wasm memory
                // (4 GiB at most, shared with everything else): cap the send.
                let streamed = self.chunked + len;
                if streamed > BROWSER_SEND_MAX {
                    return Err(CoreError::invalid(
                        "sends over 1.5 GB can't go from a browser; use the Waft app",
                    ));
                }
                self.chunked = streamed;
                size = len;
                let tag = add_chunks(store, chunks).await?;
                self.collection.push(name.to_owned(), self.lease.add(tag));
                self.files.push(SourceFile {
                    name: name.to_owned(),
                    size: Some(len),
                    modified_ms: None,
                    #[cfg(not(target_family = "wasm"))]
                    stamp: None,
                    source: source.clone(),
                });
            }
            #[cfg(not(target_family = "wasm"))]
            ItemData::File(file) => {
                let meta = file.metadata().map_err(CoreError::platform)?;
                size = meta.len();
                let file_size = meta.is_file().then_some(size);
                let file_mtime = meta.is_file().then(|| modified_ms(&meta)).flatten();
                // A picked folder's files are copied in and closed: held open
                // for the whole send, thousands of them run out of descriptors.
                let in_place = match descriptor_path(&file) {
                    Some(path) if !name.contains('/') => add_file(store, path).await.ok(),
                    _ => None,
                };
                let hash = match in_place {
                    Some(tag) => self.lease.add_read_through(tag, file),
                    None => self.lease.add(add_open_file(store, file).await?),
                };
                self.collection.push(name.to_owned(), hash);
                self.files.push(SourceFile {
                    name: name.to_owned(),
                    size: file_size,
                    modified_ms: file_mtime,
                    stamp: None,
                    source: source.clone(),
                });
            }
            ItemData::Path(path) => {
                use n0_future::{BufferedStreamExt, StreamExt};
                // In order, so the collection lists them as the walk found them.
                let mut added = n0_future::stream::iter(files_in(name, &path).await?)
                    .map(|(rel, file, meta)| async move {
                        let file = std::path::absolute(file).map_err(CoreError::platform)?;
                        let tag = add_file(store, file.clone()).await?;
                        Ok::<_, CoreError>((rel, file, meta, tag))
                    })
                    .buffered_ordered(IMPORTS);
                while let Some(added) = added.next().await {
                    let (rel, file, meta, tag) = added?;
                    // Siblings can clean to one name ("a?.txt" and "a_.txt"). A
                    // single file is named `name`, which `unique` has already seen.
                    let rel = if rel == name { rel } else { self.unique(rel) };
                    let file_path = file.to_string_lossy().into_owned();
                    let file_mtime = modified_ms(&meta);
                    let file_len = meta.len();
                    #[cfg(not(target_family = "wasm"))]
                    let file_stamp = Some((file_len, meta.modified().ok()));
                    // The walk's look at the file, taken before it was read.
                    self.referenced.push(Referenced {
                        name: rel.clone(),
                        path: file,
                        stamp: stamp_of(&meta),
                    });
                    self.files.push(SourceFile {
                        name: rel.clone(),
                        size: Some(file_len),
                        modified_ms: file_mtime,
                        #[cfg(not(target_family = "wasm"))]
                        stamp: file_stamp,
                        source: ItemSource::Path { path: file_path },
                    });
                    size += file_len;
                    self.collection.push(rel, self.lease.add(tag));
                }
            }
        }
        Ok(size)
    }
}

fn modified_ms(meta: &std::fs::Metadata) -> Option<u64> {
    let at = meta.modified().ok()?;
    wire_ms(at.duration_since(std::time::UNIX_EPOCH).ok()?)
}

/// PeerDrop's integers end at 2^53 - 1; a later date is left out.
fn wire_ms(since: std::time::Duration) -> Option<u64> {
    u64::try_from(since.as_millis())
        .ok()
        .filter(|ms| *ms < 1 << 53)
}

async fn flush_pending_paths(
    pending: &mut Vec<(String, std::path::PathBuf)>,
    seen: &mut HashSet<String>,
    found: &mut Vec<SourceFile>,
) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let batch = std::mem::take(pending);
    for (item_name, entries) in files_in_many(batch).await? {
        for (rel, file, meta) in entries {
            let rel = if rel == item_name {
                rel
            } else {
                unique(seen, rel)
            };
            let path = file.to_string_lossy().into_owned();
            let source = ItemSource::Path { path };
            found.push(SourceFile {
                name: rel,
                size: Some(meta.len()),
                modified_ms: modified_ms(&meta),
                #[cfg(not(target_family = "wasm"))]
                stamp: Some((meta.len(), meta.modified().ok())),
                source,
            });
        }
    }
    Ok(())
}

/// Every file under `path` as (collection name, path, metadata), walked off
/// the async threads. A file gives one entry named `name`; a folder gives
/// `name/sub/file` entries.
#[cfg(not(target_family = "wasm"))]
async fn files_in(name: &str, path: &std::path::Path) -> Result<Vec<Found>> {
    let (name, path) = (name.to_owned(), path.to_owned());
    tokio::task::spawn_blocking(move || walk(&name, &path))
        .await
        .map_err(CoreError::platform)?
}

/// Walks a batch of paths in a single blocking task and resolves each file's
/// absolute path, avoiding one `spawn_blocking` hop per item.
#[cfg(not(target_family = "wasm"))]
async fn files_in_many(
    items: Vec<(String, std::path::PathBuf)>,
) -> Result<Vec<(String, Vec<Found>)>> {
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::with_capacity(items.len());
        for (name, path) in items {
            let mut walked = walk(&name, &path)?;
            for (_, file, _) in &mut walked {
                *file = std::path::absolute(&*file).map_err(CoreError::platform)?;
            }
            out.push((name, walked));
        }
        Ok(out)
    })
    .await
    .map_err(CoreError::platform)?
}

#[cfg(not(target_family = "wasm"))]
fn walk(name: &str, path: &std::path::Path) -> Result<Vec<Found>> {
    let meta = std::fs::metadata(path).map_err(CoreError::platform)?;
    if meta.is_file() {
        return Ok(vec![(name.to_owned(), path.to_owned(), meta)]);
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
        out.extend(walk(&child, &entry.path())?);
    }
    Ok(out)
}

/// A file a sent path holds: its collection name, path and metadata.
type Found = (String, std::path::PathBuf, std::fs::Metadata);

#[cfg(target_family = "wasm")]
async fn files_in(_: &str, _: &std::path::Path) -> Result<Vec<Found>> {
    Err(CoreError::unimplemented("files by path in the browser"))
}

#[cfg(target_family = "wasm")]
async fn files_in_many(_: Vec<(String, std::path::PathBuf)>) -> Result<Vec<(String, Vec<Found>)>> {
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
pub(crate) async fn add_chunks(
    store: &iroh_blobs::api::Store,
    rx: tokio::sync::mpsc::Receiver<std::io::Result<impl Into<bytes::Bytes> + Send + 'static>>,
) -> Result<TempTag> {
    let chunks = n0_future::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|chunk| (chunk.map(Into::into), rx))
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
        let files = walk("pics", &folder).unwrap();
        let names: Vec<_> = files.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(names, ["pics/a.jpg"]);
    }
}

#[cfg(test)]
mod wire_tests {
    use std::time::Duration;

    #[test]
    fn a_date_past_the_wire_integer_is_left_out() {
        let last = (1u64 << 53) - 1;
        assert_eq!(super::wire_ms(Duration::from_millis(last)), Some(last));
        assert_eq!(super::wire_ms(Duration::from_millis(last + 1)), None);
    }
}
