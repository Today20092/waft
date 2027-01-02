//! Both blob stores (ADR 0015) and every rule that keeps or lets go of what
//! is in them.
//!
//! The serving store holds what peers fetch: sends and held sends. The inbox
//! holds what this device downloads for itself, then moves out; it is never
//! served. With one store (memory, the browser, a missing held-sends folder)
//! both are that store, with one lease map, so a send and a receive of the
//! same file share its entry.
//!
//! Callers keep entries by purpose: a send's lease, a receive's lease, a
//! partial download, a held send. None picks a store and its lease map apart.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use iroh_blobs::Hash;
#[cfg(test)]
use iroh_blobs::HashAndFormat;
use iroh_blobs::api::Store;
use iroh_blobs::provider::events::EventSender;
use iroh_blobs::store::GcConfig;

use crate::error::{CoreError, Result};

mod lease;

#[cfg(not(target_family = "wasm"))]
pub(crate) use lease::Retiring;
#[cfg(test)]
pub(crate) use lease::{KEEP_BEFORE_CONSENT, SMALL_FILE};
pub(crate) use lease::{Lease, Partial, fits_listing};
use lease::{Leases, sweep_partials};

/// The serving store's folder inside a chosen held-sends folder.
pub(crate) const HELD_STORE: &str = "waft-blobs";
/// Legacy held sends (before PeerDrop v2) were tagged `waft-held-<id>-<device>`.
const HELD_TAG: &str = "waft-held-";
/// Tests sweep often, so an offer that waits for its answer meets a sweep.
const GC_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(5 * 60)
};
/// How often partial downloads past their week are dropped, after the one
/// sweep at start.
const PARTIAL_SWEEP: Duration = Duration::from_secs(60 * 60);

/// Both stores; clones share them.
#[derive(Clone)]
pub(crate) struct Blobs(Arc<Stores>);

struct Stores {
    serving: Store,
    serving_leases: Leases,
    inbox: Store,
    inbox_leases: Leases,
    /// Held to plan a link's download or to take a file in. False once no
    /// partial download is known to be kept.
    partials: tokio::sync::Mutex<bool>,
    /// `inbox` is `serving`.
    one_store: bool,
    /// The chosen held-sends folder isn't there: holding pauses (issue #178).
    held_missing: bool,
    /// Where `serving` lives on disk; `None` in memory.
    held_dir: Option<PathBuf>,
    /// Keeps the stores' actors (and their runtimes, for file stores) alive.
    _actors: Vec<Box<dyn std::any::Any + Send + Sync>>,
}

impl Blobs {
    /// Opens both stores under `data` (`None`: in memory). `held_dir` is the
    /// chosen held-sends folder; `None` keeps the serving store in `data`.
    pub(crate) async fn open(data: Option<PathBuf>, held_dir: Option<&str>) -> Result<Self> {
        let gc = Some(GcConfig {
            interval: GC_INTERVAL,
            add_protected: None,
        });
        let (inbox, keep_inbox) =
            open_store(data.as_ref().map(|d| d.join("inbox")), gc.clone()).await?;
        // A chosen folder that isn't there (an unplugged drive) is never
        // recreated: its held sends come back with it.
        let (dir, held_missing) = match (held_dir, &data) {
            (Some(dir), Some(_)) if Path::new(dir).is_dir() => {
                (Some(Path::new(dir).join(HELD_STORE)), false)
            }
            (Some(_), Some(_)) => (None, true),
            (_, data) => (data.as_ref().map(|d| d.join("blobs")), false),
        };
        let mut actors = vec![keep_inbox];
        let inbox_leases = Leases::default();
        let (serving, serving_leases, one_store) = match &dir {
            Some(dir) => {
                let (store, keep) = open_store(Some(dir.clone()), gc).await?;
                actors.push(keep);
                (store, Leases::default(), false)
            }
            None => (inbox.clone(), inbox_leases.clone(), true),
        };
        if one_store {
            // See [`Self::partial`].
            let old = inbox.tags().delete_prefix(lease::PARTIAL_TAG).await;
            old.map_err(CoreError::storage)?;
        }
        let swept = inbox.clone();
        // Ends once the store is shut down.
        n0_future::task::spawn(async move {
            while sweep_partials(&swept).await {
                n0_future::time::sleep(PARTIAL_SWEEP).await;
            }
        });
        Ok(Self(Arc::new(Stores {
            serving,
            serving_leases,
            inbox,
            inbox_leases,
            partials: true.into(),
            one_store,
            held_missing,
            held_dir: dir,
            _actors: actors,
        })))
    }

    /// One store in memory without GC, for tests that build no Core.
    #[cfg(test)]
    pub(crate) fn memory() -> Self {
        Self::in_memory(true, None)
    }

    /// Stores in memory: one, or two as on a desktop with a data folder.
    #[cfg(test)]
    pub(crate) fn in_memory(one_store: bool, gc: Option<GcConfig>) -> Self {
        use iroh_blobs::store::mem::{MemStore, Options};
        let open = || {
            MemStore::new_with_opts(Options {
                gc_config: gc.clone(),
            })
        };
        let inbox = open();
        let inbox_leases = Leases::default();
        let (serving, serving_leases, actor) = match one_store {
            true => ((*inbox).clone(), inbox_leases.clone(), None),
            false => {
                let serving = open();
                ((*serving).clone(), Leases::default(), Some(serving))
            }
        };
        let store = (*inbox).clone();
        let mut actors: Vec<Box<dyn std::any::Any + Send + Sync>> = vec![Box::new(inbox)];
        actors.extend(actor.map(|a| Box::new(a) as _));
        Self(Arc::new(Stores {
            serving,
            serving_leases,
            inbox: store,
            inbox_leases,
            partials: true.into(),
            one_store,
            held_missing: false,
            held_dir: None,
            _actors: actors,
        }))
    }

    /// Closes both stores now, not when the last task lets go of them: a
    /// restart opens the same databases again at once.
    pub(crate) async fn shutdown(&self) {
        let _ = self.0.serving.shutdown().await;
        if !self.0.one_store {
            let _ = self.0.inbox.shutdown().await;
        }
    }

    /// The store peers fetch from, to read or import into. What is imported
    /// joins a [`Self::send_lease`].
    pub(crate) fn serving(&self) -> &Store {
        &self.0.serving
    }

    /// Keeps a send's entries in the serving store until dropped.
    pub(crate) fn send_lease(&self) -> Lease {
        self.0.serving_leases.lease(&self.0.serving)
    }

    /// Serves the serving store on another router without owning it.
    pub(crate) fn lend(&self, events: Option<EventSender>) -> Lent {
        Lent(iroh_blobs::BlobsProtocol::new(&self.0.serving, events))
    }

    /// The store this device downloads into, to fetch into or read. A file
    /// that no link brings enters by [`Self::take_in`].
    pub(crate) fn inbox(&self) -> &Store {
        &self.0.inbox
    }

    /// Keeps a receive's entries in the inbox until dropped, so another
    /// receive of the same files that saves first can't delete them.
    pub(crate) fn receive_lease(&self) -> Lease {
        self.0.inbox_leases.lease(&self.0.inbox)
    }

    /// Moves received entries out of the inbox; they go once it drops.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn retiring(&self) -> Retiring {
        self.0.inbox_leases.retiring(&self.0.inbox)
    }

    /// Reads `hashes` in the inbox back whole and lets go of those whose bytes
    /// are not what was sent: the disk may have changed what an earlier try
    /// stored, which the store takes on trust (#590). Whether all were sound.
    pub(crate) async fn drop_damaged(&self, hashes: Vec<Hash>) -> Result<bool> {
        use iroh_blobs::protocol::ChunkRanges;
        use n0_future::StreamExt;
        let mut damaged = Vec::new();
        for hash in hashes {
            let mut read = (self.inbox().blobs())
                .export_bao(hash, ChunkRanges::all())
                .stream();
            let mut whole = true;
            while let Some(item) = read.next().await {
                whole &= !matches!(item, bao_tree::io::mixed::EncodedItem::Error(_));
            }
            if !whole {
                damaged.push(hash);
            }
        }
        let sound = damaged.is_empty();
        if !sound {
            log::warn!("{} kept files were damaged; fetching again", damaged.len());
            lease::delete(self.inbox(), damaged).await?;
            // The store answers the delete inside a write transaction. It
            // removes the files at commit. Finish that transaction before
            // the next fetch opens the same data and outboard paths.
            self.inbox().sync_db().await.map_err(CoreError::storage)?;
        }
        Ok(sound)
    }

    /// A download of `root` from `link` into the inbox, to keep through
    /// restarts. Not with one store: it holds what is sent from here too, so
    /// nothing tells a download's files apart.
    pub(crate) fn partial(&self, link: Hash, root: Hash) -> Partial {
        Partial::new(&self.0.inbox, link, root, !self.0.one_store)
    }

    /// Read the local ranges and claim them together, before any download starts.
    pub(crate) async fn planning_partial(&self) -> tokio::sync::MutexGuard<'_, bool> {
        self.0.partials.lock().await
    }

    /// Lets go of the partial downloads that wait for one of `files`, which
    /// come another way. While the guard lives, no download is planned.
    pub(crate) async fn disown(&self, files: &[Hash]) -> Result<tokio::sync::MutexGuard<'_, bool>> {
        let mut kept = self.0.partials.lock().await;
        // shortcut: lists the tags for each file while one is kept; index
        // them if receives of many files get slow.
        if *kept {
            *kept = lease::disown(&self.0.inbox, files, None).await?.1;
        }
        Ok(kept)
    }

    /// Takes a file that no link brings into the inbox. In a task, so it
    /// finishes also when the receive ends here.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn take_in(
        &self,
        mut chunks: tokio::sync::mpsc::Receiver<std::io::Result<bytes::Bytes>>,
    ) -> Result<iroh_blobs::api::TempTag> {
        let blobs = self.clone();
        let adding = tokio::spawn(async move {
            let (send, rx) = tokio::sync::mpsc::channel(1);
            let feed = async {
                let mut digest = blake3::Hasher::new();
                while let Some(chunk) = chunks.recv().await {
                    let bytes = chunk.map_err(CoreError::storage)?;
                    digest.update(&bytes);
                    send.send(Ok(bytes)).await.map_err(CoreError::storage)?;
                }
                // The store publishes on EOF. Retire old claims first and hold
                // a lease through publication so no retry can make a new one.
                let hash = Hash::from(digest.finalize());
                let _planning = blobs.disown(&[hash]).await?;
                let mut writer = blobs.receive_lease();
                let tag = blobs.inbox().tags().temp_tag(hash);
                writer.add(tag.await.map_err(CoreError::storage)?);
                drop(send);
                Ok(writer)
            };
            let (_writer, tag) =
                tokio::try_join!(feed, crate::transfer::add_chunks(blobs.inbox(), rx))?;
            Ok(tag)
        });
        adding.await.map_err(CoreError::storage)?
    }

    /// Keeps a link's cut-off download that waits for a file of `bytes`.
    #[cfg(test)]
    pub(crate) async fn keep_partial_of(&self, bytes: &[u8]) {
        let files = [("a.bin".to_owned(), Hash::new(bytes))].into_iter();
        let files: iroh_blobs::format::collection::Collection = files.collect();
        let root = files.store(self.inbox()).await.unwrap();
        let link = self.partial(Hash::EMPTY, root.hash());
        link.keep().await.unwrap();
    }

    /// The partial downloads kept, by content.
    #[cfg(test)]
    pub(crate) async fn partials(&self) -> Vec<HashAndFormat> {
        lease::partials(&self.0.inbox).await
    }

    /// The chosen held-sends folder isn't there (an unplugged drive).
    pub(crate) fn held_missing(&self) -> bool {
        self.0.held_missing
    }

    /// Where held sends live on disk; `None` in memory.
    pub(crate) fn held_dir(&self) -> Option<&Path> {
        self.0.held_dir.as_deref()
    }

    /// Lets GC reclaim a pre-PeerDrop-v2 held send's blobs once migrated.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn unhold_legacy(&self, id: &str, for_device: &str) {
        let _ = self.0.serving.tags().delete(held_tag(id, for_device)).await;
    }

    /// Removes any remaining pre-PeerDrop-v2 `waft-held-*` tags so GC reclaims
    /// old ciphertext blobs once migration has run.
    pub(crate) async fn clear_legacy_held_tags(&self) {
        use n0_future::StreamExt;
        let tags = self.0.serving.tags();
        let Ok(list) = tags.list_prefix(HELD_TAG).await else {
            return;
        };
        let list: Vec<_> = list.filter_map(|t| t.ok()).collect().await;
        for t in list {
            let _ = tags.delete(t.name).await;
        }
    }
}

/// Serves a store on another router without owning it. iroh-blobs' handler
/// shuts its store down with the router, which stopped every later send once
/// a link ended (#187); the node's own router still does that.
#[derive(Debug, Clone)]
pub(crate) struct Lent(iroh_blobs::BlobsProtocol);

impl iroh::protocol::ProtocolHandler for Lent {
    async fn accept(
        &self,
        conn: iroh::endpoint::Connection,
    ) -> std::result::Result<(), iroh::protocol::AcceptError> {
        self.0.accept(conn).await
    }
}

/// The legacy tag that kept a pre-PeerDrop-v2 held send's data.
#[cfg(not(target_family = "wasm"))]
fn held_tag(id: &str, for_device: &str) -> String {
    format!("{HELD_TAG}{id}-{for_device}")
}

/// A file store in `dir`, or one in memory without a `dir`.
#[cfg(not(target_family = "wasm"))]
async fn open_store(
    dir: Option<PathBuf>,
    gc: Option<GcConfig>,
) -> Result<(Store, Box<dyn std::any::Any + Send + Sync>)> {
    use iroh_blobs::store::{fs, mem};
    if let Some(dir) = dir {
        let dir = std::path::absolute(dir).map_err(CoreError::storage)?;
        std::fs::create_dir_all(&dir).map_err(CoreError::storage)?;
        let mut options = fs::options::Options::new(&dir);
        options.gc = gc;
        let store = fs::FsStore::load_with_opts(dir.join("blobs.db"), options)
            .await
            .map_err(CoreError::storage)?;
        return Ok(((*store).clone(), Box::new(store)));
    }
    let store = mem::MemStore::new_with_opts(mem::Options { gc_config: gc });
    Ok(((*store).clone(), Box::new(store)))
}

#[cfg(target_family = "wasm")]
async fn open_store(
    _: Option<PathBuf>,
    gc: Option<GcConfig>,
) -> Result<(Store, Box<dyn std::any::Any + Send + Sync>)> {
    use iroh_blobs::store::mem;
    let store = mem::MemStore::new_with_opts(mem::Options { gc_config: gc });
    Ok(((*store).clone(), Box::new(store)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh_blobs::api::TempTag;
    use iroh_blobs::format::collection::Collection;
    use n0_future::StreamExt;

    /// Two stores, as on a desktop with a data folder, then one, as in
    /// memory; each collects garbage every few milliseconds.
    fn modes() -> [Blobs; 2] {
        let gc = || {
            Some(GcConfig {
                interval: Duration::from_millis(20),
                add_protected: None,
            })
        };
        [Blobs::in_memory(false, gc()), Blobs::in_memory(true, gc())]
    }

    async fn add(store: &Store, body: Vec<u8>) -> TempTag {
        store.add_bytes(body).temp_tag().await.unwrap()
    }

    /// The receiver can start writing the same hash again as soon as
    /// drop_damaged returns. Its old file must be gone by then.
    #[tokio::test]
    async fn a_damaged_file_is_removed_before_its_replacement_starts() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(Some(dir.path().to_owned()), None)
            .await
            .unwrap();
        let bytes = vec![7; 1024 * 1024];
        let tag = add(blobs.inbox(), bytes.clone()).await;
        let hash = tag.hash();
        let file = dir
            .path()
            .join("inbox/data")
            .join(format!("{}.data", hash.to_hex()));
        std::fs::write(&file, vec![0; bytes.len()]).unwrap();
        assert!(!blobs.drop_damaged(vec![hash]).await.unwrap());
        assert!(!file.try_exists().unwrap(), "damaged file still on disk");
        let replacement = add(blobs.inbox(), bytes.clone()).await;
        assert_eq!(replacement.hash(), hash);
        assert_eq!(std::fs::read(file).unwrap(), bytes);
        blobs.shutdown().await;
    }

    /// A collection of one file in `store`; the file's tag is dropped.
    async fn one_file(store: &Store, seed: u8) -> (TempTag, Hash) {
        let file = add(store, vec![seed; 100_000]).await;
        let collection: Collection = [("a.bin".to_owned(), file.hash())].into_iter().collect();
        (collection.store(store).await.unwrap(), file.hash())
    }

    /// Waits until GC has run in `store` since the call: an entry nothing
    /// keeps is gone.
    async fn collected(store: &Store) {
        let loose = add(store, b"loose".to_vec()).await.hash();
        for _ in 0..500 {
            if !store.blobs().has(loose).await.unwrap() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("GC never ran");
    }

    async fn has(store: &Store, hash: Hash) -> bool {
        store.blobs().has(hash).await.unwrap()
    }

    async fn tag_names(store: &Store) -> Vec<String> {
        let list = store.tags().list().await.unwrap();
        list.map(|t| String::from_utf8_lossy(t.unwrap().name.as_ref()).into_owned())
            .collect()
            .await
    }

    #[tokio::test]
    async fn a_receive_keeps_files_another_receive_moved_out() {
        for blobs in modes() {
            let inbox = blobs.inbox();
            let (root, file) = one_file(inbox, 1).await;
            // Both receives lease the collection as they start.
            let lease = || async {
                let mut lease = blobs.receive_lease();
                let seq = inbox.tags().temp_tag(HashAndFormat::hash_seq(root.hash()));
                lease.add_seq(seq.await.unwrap(), [file]);
                lease
            };
            let (first, second) = (lease().await, lease().await);
            drop(root);
            // The first saves and lets go; the second still fetches.
            let out = tempfile::tempdir().unwrap();
            let retiring = blobs.retiring();
            retiring
                .move_out(file, &out.path().join("a.bin"))
                .await
                .unwrap();
            retiring.finish().await;
            drop(first);
            collected(inbox).await;
            assert!(has(inbox, file).await, "deleted mid-receive");
            drop(second);
            for _ in 0..100 {
                if !has(inbox, file).await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(!has(inbox, file).await, "the saved entry stayed");
        }
    }

    #[tokio::test]
    async fn a_send_keeps_its_entry_past_a_receive_of_the_same_file() {
        for blobs in modes() {
            let body = vec![9u8; 100_000];
            let mut send = blobs.send_lease();
            let sent = send.add(add(blobs.serving(), body.clone()).await);
            let mut receive = blobs.receive_lease();
            let got = receive.add(add(blobs.inbox(), body).await);
            let out = tempfile::tempdir().unwrap();
            let retiring = blobs.retiring();
            retiring
                .move_out(got, &out.path().join("got"))
                .await
                .unwrap();
            retiring.finish().await;
            drop(receive);
            collected(blobs.serving()).await;
            // One store: one entry, which the send's lease keeps.
            assert!(has(blobs.serving(), sent).await, "the send lost its file");
            drop(send);
        }
    }

    #[tokio::test]
    async fn gc_spares_listings_partial_downloads_and_leases() {
        for blobs in modes() {
            let (inbox, serving) = (blobs.inbox(), blobs.serving());
            // An offer waiting for its answer holds its listing's temp tag.
            let (listing, listed) = one_file(inbox, 1).await;
            // A partial download, kept by name.
            let (cut, part) = one_file(inbox, 2).await;
            let partial = blobs.partial(Hash::new(b"link"), cut.hash());
            partial.keep().await.unwrap();
            drop(cut);
            // A send and a receive, by their leases.
            let mut send = blobs.send_lease();
            let sent = send.add(add(serving, vec![4; 100_000]).await);
            let mut receive = blobs.receive_lease();
            let got = receive.add(add(inbox, vec![5; 100_000]).await);

            collected(inbox).await;
            collected(serving).await;
            for (store, hash) in [
                (inbox, listed),
                (inbox, part),
                (serving, sent),
                (inbox, got),
            ] {
                assert!(has(store, hash).await, "GC took {hash}");
            }

            // Let go, each goes.
            drop((listing, send, receive));
            partial.release().await;
            collected(inbox).await;
            collected(serving).await;
            for (store, hash) in [(inbox, listed), (inbox, part)] {
                assert!(!has(store, hash).await, "{hash} stayed");
            }
        }
    }

    #[tokio::test]
    async fn sweeps_drop_legacy_holds_and_stale_partial_downloads() {
        for blobs in modes() {
            let serving = blobs.serving();
            let (a, _) = one_file(serving, 1).await;
            let (b, _) = one_file(serving, 2).await;
            serving
                .tags()
                .set(held_tag("a", "laptop"), HashAndFormat::hash_seq(a.hash()))
                .await
                .unwrap();
            serving
                .tags()
                .set(held_tag("b", "laptop"), HashAndFormat::hash_seq(b.hash()))
                .await
                .unwrap();
            serving
                .tags()
                .set("not-held", HashAndFormat::raw(a.hash()))
                .await
                .unwrap();
            blobs.clear_legacy_held_tags().await;
            let left = tag_names(serving).await;
            assert_eq!(left, ["not-held"]);

            // A download nobody resumed for a week goes; a fresh one stays.
            let inbox = blobs.inbox();
            let stale = format!("waft-recv-{}-{:020}", a.hash(), 1);
            let content = HashAndFormat::hash_seq(a.hash());
            inbox.tags().set(&stale, content).await.unwrap();
            let fresh = blobs.partial(Hash::new(b"link"), b.hash());
            fresh.keep().await.unwrap();
            assert!(sweep_partials(inbox).await);
            let roots: Vec<_> = blobs.partials().await.iter().map(|c| c.hash).collect();
            assert_eq!(roots, [b.hash()]);
        }
    }
}
