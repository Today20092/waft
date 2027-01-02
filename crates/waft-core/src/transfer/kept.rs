//! Streamed receives cut off before the end (ADR 0007). A host that can keep
//! an unpublished file (Android) gets the received bytes straight from the
//! network, never via the blob store, so the record of what already landed
//! lives here: which files are saved and which part holds the one in
//! progress. The next receive of the same content into the same folder
//! carries on from there. A record nobody resumes goes after a week.

use std::sync::{Arc, Mutex};

use iroh_blobs::Hash;
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};
use serde::{Deserialize, Serialize};

use super::SINK_CHUNK;
use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::platform::{FileSink, Storage, load_json, lock, save_json};
use crate::seal::{ContentKey, Decryptor};

const KEY: &str = "kept-receives";
const KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// The most cut-off receives kept; past it the oldest go (#594).
pub(crate) const KEEP_MOST: usize = 32;

/// One cut-off receive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Kept {
    root: String,
    folder: Option<String>,
    /// When a receive last worked on it.
    touched: u64,
    /// The names the first try chose, kept so a retry lands in the same files.
    pub(crate) names: Vec<String>,
    /// Files saved so far, from the first.
    pub(crate) saved: usize,
    /// The blob bytes those files took, where progress carries on from.
    pub(crate) saved_bytes: u64,
    /// The sink's handle on the unpublished part of file `saved`.
    pub(crate) part: Option<String>,
}

impl Kept {
    pub(crate) fn new(root: Hash, folder: Option<String>, names: Vec<String>) -> Self {
        Self {
            root: root.to_string(),
            folder,
            touched: now_ms(),
            names,
            saved: 0,
            saved_bytes: 0,
            part: None,
        }
    }

    fn is(&self, root: &str, folder: Option<&str>) -> bool {
        self.root == root && self.folder.as_deref() == folder
    }

    pub(crate) fn folder(&self) -> Option<String> {
        self.folder.clone()
    }
}

/// Every cut-off receive, persisted.
pub(crate) struct KeptReceives {
    storage: Arc<dyn Storage>,
    all: Mutex<Vec<Kept>>,
    /// Content and folder of the receives working on a record now.
    live: Arc<Mutex<Vec<PartKey>>>,
}

impl KeptReceives {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        let all = load_json(storage.as_ref(), KEY);
        Self {
            storage,
            all: Mutex::new(all),
            live: Arc::default(),
        }
    }

    /// Makes this receive the only one that records or carries on `root` in
    /// `folder`, or `None` while another one does: two appending to one part
    /// would mix their bytes.
    pub(crate) fn claim(&self, root: Hash, folder: Option<String>) -> Option<Claim> {
        let key = (root.to_string(), folder);
        let mut live = lock(&self.live);
        if live.contains(&key) {
            return None;
        }
        live.push(key.clone());
        Some(Claim {
            live: self.live.clone(),
            key,
        })
    }

    pub(crate) fn find(&self, root: Hash, folder: Option<&str>) -> Option<Kept> {
        let root = root.to_string();
        lock(&self.all)
            .iter()
            .find(|k| k.is(&root, folder))
            .cloned()
    }

    /// Records `kept`, replacing what it had for that content and folder.
    pub(crate) fn put(&self, kept: &Kept) {
        let mut all = lock(&self.all);
        all.retain(|k| !k.is(&kept.root, kept.folder.as_deref()));
        all.push(kept.clone());
        self.save(&all);
    }

    pub(crate) fn remove(&self, root: Hash, folder: Option<&str>) {
        let root = root.to_string();
        let mut all = lock(&self.all);
        all.retain(|k| !k.is(&root, folder));
        self.save(&all);
    }

    /// Takes out the receives untouched for a week, and the oldest past
    /// [`KEEP_MOST`], whose parts can go. One still running stays.
    pub(crate) fn take_old(&self) -> Vec<Kept> {
        let cutoff = now_ms().saturating_sub(KEEP_MS);
        let live = lock(&self.live);
        let mut all = lock(&self.all);
        // `put` adds at the end, so the last ones are the newest.
        let extra = all.len().saturating_sub(KEEP_MOST);
        let (old, fresh): (Vec<_>, Vec<_>) = all.drain(..).enumerate().partition(|(i, k)| {
            let running = live
                .iter()
                .any(|(root, folder)| k.is(root, folder.as_deref()));
            !running && (k.touched < cutoff || *i < extra)
        });
        let old: Vec<_> = old.into_iter().map(|(_, k)| k).collect();
        *all = fresh.into_iter().map(|(_, k)| k).collect();
        if !old.is_empty() {
            self.save(&all);
        }
        old
    }

    fn save(&self, all: &[Kept]) {
        // shortcut: a failed write only costs the resume, never a file; log it
        // when the core grows logging.
        let _ = save_json(self.storage.as_ref(), KEY, &all);
    }
}

type PartKey = (String, Option<String>);

/// A PeerDrop writer may outlive the callback which claimed the part.
pub(crate) struct Claim {
    live: Arc<Mutex<Vec<PartKey>>>,
    key: PartKey,
}

impl Drop for Claim {
    fn drop(&mut self) {
        lock(&self.live).retain(|k| k != &self.key);
    }
}

/// How often a streamed receive's progress is written at most: once a file,
/// thousands of small files rewrote the record thousands of times (#413).
const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// A streamed receive that may be cut off: what it has written so far,
/// recorded as it goes. A crash loses at most [`SAVE_EVERY`] of progress
/// (those files arrive again), never a record that names a published file.
pub(crate) struct Keeping<'a> {
    all: &'a KeptReceives,
    pub(crate) now: Kept,
    /// The part the stored record names, and when it was last written.
    written_part: Option<String>,
    written_at: n0_future::time::Instant,
    unsaved: bool,
}

impl<'a> Keeping<'a> {
    pub(crate) fn new(all: &'a KeptReceives, mut now: Kept) -> Self {
        now.touched = now_ms();
        all.put(&now);
        Self {
            all,
            written_part: now.part.clone(),
            now,
            written_at: n0_future::time::Instant::now(),
            unsaved: false,
        }
    }

    pub(crate) fn update(&mut self, change: impl FnOnce(&mut Kept)) {
        change(&mut self.now);
        self.now.touched = now_ms();
        self.unsaved = true;
        // A part the record names is forgotten on disk at once: its file is
        // published next, and a sweep must never delete a published file.
        let forgets = self.written_part.is_some() && self.written_part != self.now.part;
        if forgets || self.written_at.elapsed() >= SAVE_EVERY {
            self.write();
        }
    }

    fn write(&mut self) {
        self.all.put(&self.now);
        self.written_part = self.now.part.clone();
        self.written_at = n0_future::time::Instant::now();
        self.unsaved = false;
    }
}

/// Writes what is left when the receive ends, finished, failed or cancelled.
impl Drop for Keeping<'_> {
    fn drop(&mut self) {
        if self.unsaved {
            self.write();
        }
    }
}

/// Where a cut-off file carries on, given the `held` bytes its part has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Resumed {
    /// The blob byte the fetch takes data from.
    pub(crate) blob_from: u64,
    /// File bytes from there that the part already holds.
    skip: u64,
    /// A sealed file's first chunk to decrypt.
    chunk: u64,
}

impl Resumed {
    fn new(held: u64, sealed: bool) -> Self {
        if !sealed {
            return Self {
                blob_from: held,
                ..Self::default()
            };
        }
        // From the chunk holding the last byte the part has, so even a whole
        // part decrypts its last chunk again, the one that proves the end.
        let chunk = held.saturating_sub(1) / crate::seal::CHUNK as u64;
        Self {
            blob_from: chunk * crate::seal::SEALED_CHUNK as u64,
            skip: held - chunk * crate::seal::CHUNK as u64,
            chunk,
        }
    }

    /// The blob's chunks from `blob_from`, never empty: a part that holds the
    /// whole file still fetches its last chunk, which proves the size.
    pub(crate) fn ranges(self) -> ChunkRanges {
        ChunkRanges::chunks(self.blob_from.saturating_sub(1) / 1024..)
    }
}

/// Appends `plain` to `chunk`, minus the first `skip` bytes, counting them off.
fn skip_into(chunk: &mut Vec<u8>, plain: &[u8], skip: &mut u64) {
    let cut = usize::try_from(*skip)
        .unwrap_or(usize::MAX)
        .min(plain.len());
    *skip -= cut as u64;
    chunk.extend_from_slice(&plain[cut..]);
}

/// A receive streamed into a host's sink (the page, an Android folder) file
/// by file, never through the blob store. It opens, decrypts (ADR 0012),
/// writes and closes each file and, when the sink keeps parts, records what
/// landed so a later receive carries on (ADR 0007). The carrier only feeds
/// it verified bytes; [`Self::finish`] or [`Self::stop`] leaves the sink and
/// the record right whichever way the receive ends.
pub(crate) struct StreamedReceive<'a> {
    out: Arc<dyn FileSink>,
    all: &'a KeptReceives,
    root: Hash,
    folder: Option<String>,
    key: Option<ContentKey>,
    /// Only a sink that keeps parts, and one receive at a time, records.
    claim: Option<Claim>,
    keeping: Option<Keeping<'a>>,
    /// Where the cut-off file carries on, once [`Self::reopen`] opened it.
    resumed: Option<Resumed>,
    /// The open file's decryptor, its bytes not yet written, the plain bytes
    /// its part already holds and the blob bytes it holds.
    dec: Option<Decryptor>,
    chunk: Vec<u8>,
    skip: u64,
    held: u64,
    /// The hash to check the open file against, read back whole, when an
    /// earlier try wrote its start (#590).
    check: Option<Hash>,
    damaged: bool,
}

impl<'a> StreamedReceive<'a> {
    pub(crate) fn new(
        all: &'a KeptReceives,
        out: Arc<dyn FileSink>,
        root: Hash,
        folder: Option<String>,
        key: Option<ContentKey>,
    ) -> Self {
        let claim = (out.can_resume())
            .then(|| all.claim(root, folder.clone()))
            .flatten();
        Self {
            out,
            all,
            root,
            folder,
            key,
            claim,
            keeping: None,
            resumed: None,
            dec: None,
            chunk: Vec::new(),
            skip: 0,
            held: 0,
            check: None,
            damaged: false,
        }
    }

    /// What an earlier try of `count` files left to carry on, when this
    /// receive records.
    pub(crate) fn earlier(&self, count: usize) -> Option<Kept> {
        self.claim.as_ref()?;
        (self.all.find(self.root, self.folder.as_deref())).filter(|k| k.names.len() == count)
    }

    /// Starts recording, carrying on `earlier`, with the files landing under
    /// `names`.
    pub(crate) fn record(&mut self, earlier: Option<Kept>, names: Vec<String>) {
        if self.claim.is_none() {
            return;
        }
        let mut kept =
            earlier.unwrap_or_else(|| Kept::new(self.root, self.folder.clone(), Vec::new()));
        kept.names = names;
        self.keeping = Some(Keeping::new(self.all, kept));
    }

    /// The files an earlier try saved, from the first, and their blob
    /// bytes: none of them comes again.
    pub(crate) fn saved(&self) -> (usize, u64) {
        (self.keeping.as_ref()).map_or((0, 0), |k| (k.now.saved, k.now.saved_bytes))
    }

    /// Whether a file it closed stays, whatever becomes of the rest. A page
    /// may be filling one zip, or a folder: it can't say, so it says no.
    // shortcut: a receive cancelled in a browser's picked folder says
    // "cancelled" though its first files are there; let the sink say which.
    pub(crate) fn keeps_files(&self) -> bool {
        self.out.can_resume()
    }

    /// Reopens the file an earlier try cut off, `name`: what its part holds
    /// decides where the fetch carries on. `None` when nothing records.
    pub(crate) async fn reopen(&mut self, name: String) -> Result<Option<Resumed>> {
        let Some(k) = self.keeping.as_mut() else {
            return Ok(None);
        };
        let (held, part) = self.out.resume(name, k.now.part.clone()).await?;
        k.update(|now| now.part = Some(part));
        let resumed = Resumed::new(held, self.key.is_some());
        self.resumed = Some(resumed);
        Ok(Some(resumed))
    }

    /// Opens file `index`, `name`, of `size` blob bytes that hash to `hash`;
    /// the one [`Self::reopen`] opened is open already.
    pub(crate) async fn open(
        &mut self,
        index: usize,
        name: String,
        size: u64,
        hash: Hash,
    ) -> Result<()> {
        let resumed = self.resumed.take().filter(|_| index == self.saved().0);
        let from = resumed.unwrap_or_default();
        match (resumed, self.keeping.as_mut()) {
            (Some(_), _) => {}
            (None, Some(k)) => {
                let (_, part) = self.out.resume(name, None).await?;
                k.update(|now| now.part = Some(part));
            }
            (None, None) => self.out.open(name).await?,
        }
        // A sealed send decrypts as it streams (ADR 0012).
        self.dec = (self.key).map(|k| Decryptor::at(&k, index as u32, from.chunk));
        self.chunk.clear();
        (self.skip, self.held) = (from.skip, from.blob_from);
        self.check = (self.skip + self.held > 0).then_some(hash);
        if self.key.is_none() && from.blob_from > size {
            return Err(self.mismatch().await);
        }
        Ok(())
    }

    /// The bytes of a verified leaf at blob `offset` the part doesn't hold
    /// yet: a resumed range starts at a whole block.
    pub(crate) fn fresh<'d>(&self, offset: u64, data: &'d [u8]) -> &'d [u8] {
        let held = self.held.saturating_sub(offset);
        &data[usize::try_from(held).unwrap_or(usize::MAX).min(data.len())..]
    }

    /// Writes the open file's next [`fresh`](Self::fresh) blob bytes.
    pub(crate) async fn write(&mut self, data: &[u8]) -> Result<()> {
        let plain = match &mut self.dec {
            Some(dec) => std::borrow::Cow::Owned(dec.update(data)?),
            None => std::borrow::Cow::Borrowed(data),
        };
        skip_into(&mut self.chunk, &plain, &mut self.skip);
        if self.chunk.len() >= SINK_CHUNK {
            let chunk = std::mem::take(&mut self.chunk);
            self.out.write_chunk(chunk).await?;
        }
        Ok(())
    }

    /// Publishes the open file, file `index`, as `name` instead of the name it
    /// was opened under, which something took meanwhile.
    pub(crate) async fn rename(&mut self, index: usize, name: String) -> Result<()> {
        self.out.rename(name.clone()).await?;
        if let Some(k) = self.keeping.as_mut() {
            k.update(|now| now.names[index] = name);
        }
        Ok(())
    }

    /// The open file arrived whole: writes the last of it, for [`Self::close`]
    /// to publish.
    pub(crate) async fn flush(&mut self, index: usize) -> Result<()> {
        if let Some(dec) = self.dec.take() {
            skip_into(&mut self.chunk, &dec.finish()?, &mut self.skip);
        }
        if self.skip > 0 {
            return Err(self.mismatch().await);
        }
        if !self.chunk.is_empty() {
            let chunk = std::mem::take(&mut self.chunk);
            self.out.write_chunk(chunk).await?;
        }
        // The fetch proved only the bytes that came now.
        if let Some(hash) = self.check.take() {
            let whole = match self.out.written().await {
                Ok(bytes) => {
                    let key = self.key.map(|k| (k, index as u32));
                    super::target::same_bytes(bytes, hash, key).await
                }
                Err(_) => false,
            };
            if !whole {
                return Err(self.mismatch().await);
            }
        }
        Ok(())
    }

    /// Publishes the open file, file `index`, which ends at blob byte `done`
    /// of the receive; over a file already there only with `replace`. Returns
    /// what the sink's `close` gave.
    pub(crate) async fn close(
        &mut self,
        index: usize,
        done: u64,
        replace: bool,
    ) -> Result<Option<String>> {
        // Forgotten before it's published: once it is, the handle names a
        // finished file, which a sweep or a cancel must never delete.
        let part = self.keeping.as_mut().and_then(|k| {
            let part = k.now.part.clone();
            k.update(|now| now.part = None);
            part
        });
        let closed = match replace {
            true => self.out.close(),
            false => self.out.close_new(),
        };
        let closed = closed.await.inspect_err(|_| {
            // Not published, so still a part: the next try publishes it.
            if let Some(k) = self.keeping.as_mut() {
                k.update(|now| now.part = part);
            }
        })?;
        if let Some(k) = self.keeping.as_mut() {
            k.update(|now| {
                now.saved = index + 1;
                now.saved_bytes = done;
            });
        }
        Ok(closed)
    }

    /// Every file arrived: the sink finishes and the record goes for good.
    pub(crate) async fn finish(&mut self) -> Result<()> {
        self.out.finish().await?;
        // Its last write lands first, so the removal is the last word.
        drop(self.keeping.take());
        self.all.remove(self.root, self.folder.as_deref());
        Ok(())
    }

    /// The receive ended early. What it recorded keeps its part for the next
    /// try, unless it was `cancelled` on purpose; anything else unfinished is
    /// deleted.
    pub(crate) async fn stop(&mut self, cancelled: bool) {
        drop(self.keeping.take());
        let kept =
            (self.claim.as_ref()).and_then(|_| self.all.find(self.root, self.folder.as_deref()));
        match kept {
            Some(_) if !cancelled => {
                let _ = self.out.keep().await;
            }
            Some(kept) => {
                let _ = self.out.abort().await;
                if let Some(part) = kept.part {
                    let _ = self.out.discard(part).await;
                }
                self.all.remove(self.root, self.folder.as_deref());
            }
            None => {
                let _ = self.out.abort().await;
            }
        }
    }

    /// Whether the file just refused was a damaged part, now deleted: fetched
    /// again, it starts afresh. True once.
    pub(crate) fn take_damaged(&mut self) -> bool {
        std::mem::take(&mut self.damaged)
    }

    /// A kept part that isn't the start of the file it was for, or can't be
    /// read back to tell: deleted, so the next try starts the file afresh.
    async fn mismatch(&mut self) -> CoreError {
        let _ = self.out.abort().await;
        if let Some(k) = self.keeping.as_mut() {
            k.update(|now| now.part = None);
        }
        self.damaged = true;
        CoreError::invalid("a part kept from an earlier receive doesn't match the file")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{BoxFuture, MemoryStorage};

    /// An Android-like folder in memory: parts kept unpublished by handle,
    /// carried on only when it `appends`.
    #[derive(Default)]
    struct Parts {
        appends: bool,
        parts: Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
        files: Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
        open: Mutex<Option<String>>,
        /// The next publish is refused (the folder's grant was revoked).
        denied: std::sync::atomic::AtomicBool,
    }

    impl FileSink for Parts {
        fn exists(&self, path: String) -> BoxFuture<Result<bool>> {
            let there = lock(&self.files).contains_key(&path);
            Box::pin(async move { Ok(there) })
        }
        fn open(&self, _: String) -> BoxFuture<Result<()>> {
            unreachable!("a sink that keeps parts is opened through resume")
        }
        fn write_chunk(&self, data: Vec<u8>) -> BoxFuture<Result<()>> {
            let open = lock(&self.open).clone().expect("a file is open");
            lock(&self.parts).get_mut(&open).unwrap().extend(data);
            Box::pin(async { Ok(()) })
        }
        fn close(&self) -> BoxFuture<Result<Option<String>>> {
            if self.denied.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return Box::pin(async { Err(CoreError::storage("denied")) });
            }
            let open = lock(&self.open).take().expect("a file is open");
            let data = lock(&self.parts).remove(&open).unwrap();
            lock(&self.files).insert(open.clone(), data);
            Box::pin(async move { Ok(Some(open)) })
        }
        fn abort(&self) -> BoxFuture<Result<()>> {
            if let Some(open) = lock(&self.open).take() {
                lock(&self.parts).remove(&open);
            }
            Box::pin(async { Ok(()) })
        }
        fn finish(&self) -> BoxFuture<Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn can_resume(&self) -> bool {
            true
        }
        fn resume(&self, path: String, kept: Option<String>) -> BoxFuture<Result<(u64, String)>> {
            let mut parts = lock(&self.parts);
            let carried = self.appends && kept.as_ref() == Some(&path) && parts.contains_key(&path);
            if !carried {
                parts.insert(path.clone(), Vec::new());
            }
            let held = parts[&path].len() as u64;
            *lock(&self.open) = Some(path.clone());
            Box::pin(async move { Ok((held, path)) })
        }
        fn keep(&self) -> BoxFuture<Result<()>> {
            lock(&self.open).take();
            Box::pin(async { Ok(()) })
        }
        fn written(&self) -> BoxFuture<Result<Box<dyn std::io::Read + Send>>> {
            let open = lock(&self.open).clone().expect("a file is open");
            let bytes = std::io::Cursor::new(lock(&self.parts)[&open].clone());
            Box::pin(async { Ok(Box::new(bytes) as _) })
        }
        fn discard(&self, kept: String) -> BoxFuture<Result<()>> {
            lock(&self.parts).remove(&kept);
            Box::pin(async { Ok(()) })
        }
    }

    const MIB: usize = 1 << 20;

    /// Feeds file `index` of `blob` bytes, as verified 1 KiB leaves from
    /// where the fetch would ask, until blob byte `upto`; closes it when whole.
    async fn feed(
        rx: &mut StreamedReceive<'_>,
        index: usize,
        blob: &[u8],
        upto: usize,
    ) -> Result<()> {
        rx.open(index, "big.bin".into(), blob.len() as u64, Hash::new(blob))
            .await?;
        let from = rx.held.saturating_sub(1) / 1024 * 1024;
        for offset in (from as usize..upto).step_by(1024) {
            let leaf = &blob[offset..(offset + 1024).min(upto)];
            let data = rx.fresh(offset as u64, leaf);
            rx.write(data).await?;
        }
        if upto == blob.len() {
            rx.flush(index).await?;
            rx.close(index, blob.len() as u64, false).await?;
        }
        Ok(())
    }

    /// Starts a receive of one file into `out`, carrying on any record.
    fn receive<'a>(
        kept: &'a KeptReceives,
        out: &Arc<Parts>,
        key: Option<ContentKey>,
    ) -> StreamedReceive<'a> {
        let root = Hash::new(b"root");
        let mut rx = StreamedReceive::new(kept, out.clone(), root, Some("tree".into()), key);
        let earlier = rx.earlier(1);
        rx.record(earlier, vec!["big.bin".into()]);
        rx
    }

    /// Cuts a receive of `blob` off after `cut` bytes, as a failed write does.
    async fn cut_off(
        kept: &KeptReceives,
        out: &Arc<Parts>,
        key: Option<ContentKey>,
        blob: &[u8],
        cut: usize,
    ) {
        let mut rx = receive(kept, out, key);
        feed(&mut rx, 0, blob, cut).await.unwrap();
        rx.stop(false).await;
        assert!(!lock(&out.parts)["big.bin"].is_empty(), "the part is kept");
    }

    /// Carries on the cut-off file to the end, as the next receive does.
    async fn carry_on(
        kept: &KeptReceives,
        out: &Arc<Parts>,
        key: Option<ContentKey>,
        blob: &[u8],
    ) -> Vec<u8> {
        let mut rx = receive(kept, out, key);
        assert_eq!(rx.saved(), (0, 0));
        rx.reopen("big.bin".into()).await.unwrap().unwrap();
        feed(&mut rx, 0, blob, blob.len()).await.unwrap();
        rx.finish().await.unwrap();
        lock(&out.files)["big.bin"].clone()
    }

    fn storage() -> Arc<dyn Storage> {
        Arc::new(MemoryStorage::default())
    }

    #[tokio::test]
    async fn a_cut_off_file_carries_on_or_restarts_where_its_folder_cant_append() {
        let data: Vec<u8> = (0..2 * MIB + 77).map(|i| (i % 251) as u8).collect();
        for appends in [true, false] {
            let kept = KeptReceives::load(storage());
            let out = Arc::new(Parts {
                appends,
                ..Parts::default()
            });
            cut_off(&kept, &out, None, &data, 3 * MIB / 2).await;
            assert_eq!(
                carry_on(&kept, &out, None, &data).await,
                data,
                "appends {appends}"
            );
            assert!(lock(&out.parts).is_empty());
            assert!(
                kept.find(Hash::new(b"root"), Some("tree")).is_none(),
                "the record goes"
            );
        }
    }

    #[tokio::test]
    async fn a_sealed_file_carries_on_from_its_part() {
        let data: Vec<u8> = (0..2 * MIB + 5).map(|i| (i % 249) as u8).collect();
        let key = crate::seal::new_key();
        let mut enc = crate::seal::Encryptor::new(&key, 0);
        let mut sealed = enc.update(&data);
        sealed.extend(enc.finish());
        let kept = KeptReceives::load(storage());
        let out = Arc::new(Parts {
            appends: true,
            ..Parts::default()
        });
        cut_off(&kept, &out, Some(key), &sealed, 3 * MIB / 2).await;
        assert_eq!(carry_on(&kept, &out, Some(key), &sealed).await, data);
    }

    /// One byte changed in the middle of a part, its first and last 64 KiB
    /// intact: the whole file is refused before it is published, and the next
    /// fetch starts it afresh (#590).
    #[tokio::test]
    async fn a_damaged_part_is_refused_and_starts_afresh() {
        let data: Vec<u8> = (0..2 * MIB + 5).map(|i| (i % 249) as u8).collect();
        let key = crate::seal::new_key();
        let mut enc = crate::seal::Encryptor::new(&key, 0);
        let mut sealed = enc.update(&data);
        sealed.extend(enc.finish());
        for (key, blob) in [(None, &data), (Some(key), &sealed)] {
            let kept = KeptReceives::load(storage());
            let out = Arc::new(Parts {
                appends: true,
                ..Parts::default()
            });
            cut_off(&kept, &out, key, blob, 3 * MIB / 2).await;
            lock(&out.parts).get_mut("big.bin").unwrap()[MIB / 2] ^= 1;

            let mut rx = receive(&kept, &out, key);
            rx.reopen("big.bin".into()).await.unwrap();
            feed(&mut rx, 0, blob, blob.len()).await.unwrap_err();
            assert!(lock(&out.files).is_empty(), "never published");
            assert!(rx.take_damaged() && !rx.take_damaged());
            let from = rx.reopen("big.bin".into()).await.unwrap().unwrap();
            assert_eq!(from, Resumed::default(), "nothing of it is trusted");
            feed(&mut rx, 0, blob, blob.len()).await.unwrap();
            rx.finish().await.unwrap();
            assert_eq!(lock(&out.files)["big.bin"], data);
        }
    }

    #[tokio::test]
    async fn a_cancel_discards_the_kept_part_and_its_record() {
        let data = vec![7u8; 2 * MIB];
        let kept = KeptReceives::load(storage());
        let out = Arc::new(Parts {
            appends: true,
            ..Parts::default()
        });
        cut_off(&kept, &out, None, &data, 3 * MIB / 2).await;
        let mut rx = receive(&kept, &out, None);
        rx.reopen("big.bin".into()).await.unwrap();
        rx.stop(true).await;
        assert!(lock(&out.parts).is_empty(), "a cancel keeps nothing");
        assert!(kept.find(Hash::new(b"root"), Some("tree")).is_none());
    }

    /// A whole file that couldn't be published stays a known part: the next
    /// try publishes it, and a cancel deletes it (#594).
    #[tokio::test]
    async fn a_refused_publish_keeps_its_part_on_record() {
        let data = vec![7u8; 2 * MIB];
        for cancel in [false, true] {
            let kept = KeptReceives::load(storage());
            let out = Arc::new(Parts {
                appends: true,
                denied: true.into(),
                ..Parts::default()
            });
            let mut rx = receive(&kept, &out, None);
            feed(&mut rx, 0, &data, data.len()).await.unwrap_err();
            rx.stop(cancel).await;
            drop(rx);
            assert!(lock(&out.files).is_empty(), "nothing looks saved");
            if cancel {
                assert!(lock(&out.parts).is_empty(), "a cancel keeps nothing");
            } else {
                let found = kept.find(Hash::new(b"root"), Some("tree")).unwrap();
                assert_eq!(found.part.as_deref(), Some("big.bin"));
                assert_eq!(carry_on(&kept, &out, None, &data).await, data);
            }
        }
    }

    #[test]
    fn only_the_newest_cut_off_receives_are_kept() {
        let kept = KeptReceives::load(storage());
        let root = |i: usize| Hash::new(i.to_le_bytes());
        for i in 0..KEEP_MOST + 3 {
            kept.put(&Kept::new(root(i), None, vec!["a.bin".into()]));
        }
        // The very oldest is being received again now.
        let running = kept.claim(root(0), None).unwrap();
        let old: Vec<String> = kept.take_old().into_iter().map(|k| k.root).collect();
        assert_eq!(old, [root(1).to_string(), root(2).to_string()]);
        assert!(kept.find(root(0), None).is_some());
        assert!(kept.find(root(3), None).is_some());
        drop(running);
        assert_eq!(kept.take_old().len(), 1, "bounded once it ended");
    }

    #[tokio::test]
    async fn files_already_saved_are_skipped_and_keep_their_names() {
        let kept = KeptReceives::load(storage());
        let out = Arc::new(Parts {
            appends: true,
            ..Parts::default()
        });
        let root = Hash::new(b"two");
        let mut earlier = Kept::new(root, None, vec!["one (1).txt".into(), "two.txt".into()]);
        (earlier.saved, earlier.saved_bytes) = (1, 3);
        kept.put(&earlier);
        let mut rx = StreamedReceive::new(&kept, out.clone(), root, None, None);
        let found = rx.earlier(2).expect("the earlier try is carried on");
        assert_eq!(found.names[0], "one (1).txt");
        assert!(rx.earlier(3).is_none(), "another listing starts afresh");
        rx.record(Some(found), vec!["one (1).txt".into(), "two.txt".into()]);
        assert_eq!(rx.saved(), (1, 3), "the saved file doesn't come again");
        let other = StreamedReceive::new(&kept, out.clone(), root, None, None);
        assert!(
            other.earlier(2).is_none(),
            "one receive at a time carries it on"
        );
    }

    /// A resumed file, sealed or not, ends as the sent bytes whatever the part
    /// held: the bytes from `blob_from`, decrypted, minus `skip`, follow it.
    #[test]
    fn a_resume_continues_exactly_after_the_part() {
        use crate::seal::{CHUNK, Encryptor, new_key};
        let data: Vec<u8> = (0..3 * CHUNK + 7).map(|i| (i % 251) as u8).collect();
        let key = new_key();
        let mut enc = Encryptor::new(&key, 1);
        let mut sealed = enc.update(&data);
        sealed.extend(enc.finish());
        let len = data.len() as u64;
        for held in [
            0,
            1,
            1023,
            CHUNK as u64,
            CHUNK as u64 + 5,
            3 * CHUNK as u64,
            len,
        ] {
            let from = Resumed::new(held, false);
            assert!(
                from.ranges()
                    .contains(&bao_tree::ChunkNum(from.blob_from.saturating_sub(1) / 1024))
            );
            let mut out = data[..held as usize].to_vec();
            out.extend_from_slice(&data[from.blob_from as usize..]);
            assert_eq!(out, data, "plain, held {held}");

            let Resumed {
                blob_from,
                mut skip,
                chunk,
            } = Resumed::new(held, true);
            let mut dec = Decryptor::at(&key, 1, chunk);
            let mut out = data[..held as usize].to_vec();
            let plain = dec.update(&sealed[blob_from as usize..]).unwrap();
            skip_into(&mut out, &plain, &mut skip);
            skip_into(&mut out, &dec.finish().unwrap(), &mut skip);
            assert_eq!(skip, 0);
            assert_eq!(out, data, "sealed, held {held}");
        }
    }

    #[test]
    fn a_record_survives_a_restart_and_old_ones_are_taken_out() {
        let storage: Arc<dyn Storage> = Arc::new(MemoryStorage::default());
        let (root, folder) = (Hash::new(b"root"), Some("content://tree/x".to_owned()));
        let kept = KeptReceives::load(storage.clone());
        let stored = || {
            let found = KeptReceives::load(storage.clone()).find(root, folder.as_deref());
            found.map(|k| (k.part, k.saved)).unwrap()
        };
        let mut first = Kept::new(root, folder.clone(), vec!["a".into()]);
        first.part = Some("old".into());
        let mut keeping = Keeping::new(&kept, first);
        keeping.update(|k| k.saved = 1);
        assert_eq!(stored(), (Some("old".into()), 0), "progress waits a moment");
        keeping.update(|k| k.part = None);
        assert_eq!(stored(), (None, 1), "a forgotten part is written at once");
        keeping.update(|k| k.part = Some("part".into()));
        drop(keeping);

        let again = KeptReceives::load(storage.clone());
        let found = again.find(root, folder.as_deref()).unwrap();
        assert_eq!(found.part.as_deref(), Some("part"));
        assert!(
            again.find(root, None).is_none(),
            "another folder is another receive"
        );
        assert!(again.take_old().is_empty());

        let mut stale = found.clone();
        stale.touched = 1;
        again.put(&stale);
        assert_eq!(again.take_old(), vec![stale]);
        assert!(
            KeptReceives::load(storage)
                .find(root, folder.as_deref())
                .is_none()
        );
    }
}
