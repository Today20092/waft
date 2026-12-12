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

use iroh_blobs::api::Store;
use iroh_blobs::provider::events::EventSender;
use iroh_blobs::store::GcConfig;
use iroh_blobs::{Hash, HashAndFormat};

use crate::error::{CoreError, Result};

mod lease;

#[cfg(not(target_family = "wasm"))]
pub(crate) use lease::Retiring;
pub(crate) use lease::{Lease, Partial};
use lease::{Leases, sweep_partials};

/// The serving store's folder inside a chosen held-sends folder.
pub(crate) const HELD_STORE: &str = "waft-blobs";
/// Held sends are kept under `waft-held-<id>-<device>`.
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
    fn in_memory(one_store: bool, gc: Option<GcConfig>) -> Self {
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

    /// The store this device downloads into, to fetch into or read.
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
    pub(crate) async fn drop_damaged(&self, hashes: Vec<Hash>) -> bool {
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
            lease::delete(self.inbox(), damaged).await;
        }
        sound
    }

    /// A download of `root` into the inbox, to keep through restarts.
    pub(crate) fn partial(&self, root: Hash) -> Partial {
        Partial::new(&self.0.inbox, root)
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

    /// Keeps the held send `id` for `for_device`: `root` and every blob in it.
    pub(crate) async fn hold(&self, id: &str, for_device: &str, root: Hash) -> Result<()> {
        let tags = self.0.serving.tags();
        let content = HashAndFormat::hash_seq(root);
        tags.set(held_tag(id, for_device), content)
            .await
            .map_err(CoreError::storage)
    }

    /// Lets GC take a held send's data. Best effort: [`Self::sweep_held`]
    /// clears a tag left here.
    pub(crate) async fn unhold(&self, id: &str, for_device: &str) {
        let _ = self.0.serving.tags().delete(held_tag(id, for_device)).await;
    }

    /// Whether the held send at `root` (its hash sequence and every blob in
    /// it) is all in the serving store.
    pub(crate) async fn is_whole(&self, root: Hash) -> bool {
        let store = &self.0.serving;
        if !complete(store, root).await {
            return false;
        }
        let Ok(seq) = store.get_bytes(root).await else {
            return false;
        };
        let Ok(seq) = iroh_blobs::hashseq::HashSeq::try_from(seq) else {
            return false;
        };
        for hash in seq.iter() {
            if !complete(store, hash).await {
                return false;
            }
        }
        true
    }

    /// Deletes held-send data whose record is gone. `kept` gives the held
    /// sends' (id, device): it is read after the tags are listed, as a record
    /// is saved before its tag.
    pub(crate) async fn sweep_held(&self, kept: impl FnOnce() -> Vec<(String, String)>) {
        use n0_future::StreamExt;
        let tags = self.0.serving.tags();
        let Ok(list) = tags.list_prefix(HELD_TAG).await else {
            return;
        };
        let list: Vec<_> = list.filter_map(|t| t.ok()).collect().await;
        let kept: std::collections::HashSet<_> =
            kept().iter().map(|(id, d)| held_tag(id, d)).collect();
        for t in list {
            if !kept.contains(&*String::from_utf8_lossy(t.name.as_ref())) {
                let _ = tags.delete(t.name).await;
            }
        }
    }

    /// Copies held sends, by (id, device), into a new serving store at
    /// `target`, for a move of the held-sends folder. Returns those it
    /// couldn't copy; fails when the copies may not last a restart.
    pub(crate) async fn copy_held_to(
        &self,
        target: PathBuf,
        held: Vec<(String, String)>,
    ) -> Result<Vec<(String, String)>> {
        let (to, keep) = open_store(Some(target), None).await?;
        let mut lost = Vec::new();
        for (id, for_device) in held {
            let copied = match id.parse() {
                // A missing folder has nothing to copy: its sends are lost.
                Ok(root) if !self.0.held_missing => {
                    copy_held(&self.0.serving, &to, root, held_tag(&id, &for_device)).await
                }
                _ => Err(CoreError::storage("not there")),
            };
            if copied.is_err() {
                lost.push((id, for_device));
            }
        }
        let synced = to.sync_db().await;
        let _ = to.shutdown().await;
        drop(keep);
        synced.map_err(CoreError::storage)?;
        Ok(lost)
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

/// The tag that keeps a held send's data.
fn held_tag(id: &str, for_device: &str) -> String {
    format!("{HELD_TAG}{id}-{for_device}")
}

async fn complete(store: &Store, hash: Hash) -> bool {
    use iroh_blobs::api::proto::BlobStatus;
    let status = store.blobs().status(hash).await;
    matches!(status, Ok(BlobStatus::Complete { .. }))
}

/// Copies a held send (its hash sequence and every blob in it) into `to`,
/// under `tag`.
async fn copy_held(from: &Store, to: &Store, root: Hash, tag: String) -> Result<()> {
    let seq = from.get_bytes(root).await.map_err(CoreError::storage)?;
    let seq = iroh_blobs::hashseq::HashSeq::try_from(seq).map_err(CoreError::storage)?;
    for hash in std::iter::once(root).chain(seq.iter()) {
        copy_blob(from, to, hash).await?;
    }
    to.tags()
        .set(tag, HashAndFormat::hash_seq(root))
        .await
        .map_err(CoreError::storage)
}

/// Streams one complete blob, verified data and tree, from `from` into `to`.
async fn copy_blob(from: &Store, to: &Store, hash: Hash) -> Result<()> {
    use iroh_blobs::api::blobs::EncodedItem;
    use iroh_blobs::api::proto::BlobStatus;
    use n0_future::StreamExt;
    let size = match from
        .blobs()
        .status(hash)
        .await
        .map_err(CoreError::storage)?
    {
        BlobStatus::Complete { size } => size,
        _ => return Err(CoreError::storage("a held send is incomplete")),
    };
    // The empty blob is always there.
    let Some(size) = std::num::NonZeroU64::new(size) else {
        return Ok(());
    };
    let handle = to
        .import_bao(hash, size, 32)
        .await
        .map_err(CoreError::storage)?;
    let mut items = from.export_bao(hash, bao_tree::ChunkRanges::all()).stream();
    while let Some(item) = items.next().await {
        let item = match item {
            EncodedItem::Parent(parent) => parent.into(),
            EncodedItem::Leaf(leaf) => leaf.into(),
            EncodedItem::Size(_) => continue,
            EncodedItem::Done => break,
            EncodedItem::Error(e) => return Err(CoreError::storage(e)),
        };
        handle.tx.send(item).await.map_err(CoreError::storage)?;
    }
    drop(handle.tx);
    handle
        .rx
        .await
        .map_err(CoreError::storage)?
        .map_err(CoreError::storage)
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
    async fn gc_spares_listings_partial_downloads_held_sends_and_leases() {
        for blobs in modes() {
            let (inbox, serving) = (blobs.inbox(), blobs.serving());
            // An offer waiting for its answer holds its listing's temp tag.
            let (listing, listed) = one_file(inbox, 1).await;
            // A partial download, kept by name.
            let (cut, part) = one_file(inbox, 2).await;
            let partial = blobs.partial(cut.hash());
            partial.keep().await.unwrap();
            drop(cut);
            // A held send.
            let (held, kept) = one_file(serving, 3).await;
            blobs.hold("h", "laptop", held.hash()).await.unwrap();
            drop(held);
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
                (serving, kept),
                (serving, sent),
                (inbox, got),
            ] {
                assert!(has(store, hash).await, "GC took {hash}");
            }
            // The inbox is never served: apart, the serving store hasn't it.
            assert_eq!(blobs.is_whole(listing.hash()).await, blobs.0.one_store);

            // Let go, each goes.
            drop((listing, send, receive));
            partial.release().await;
            blobs.unhold("h", "laptop").await;
            collected(inbox).await;
            collected(serving).await;
            for (store, hash) in [(inbox, listed), (inbox, part), (serving, kept)] {
                assert!(!has(store, hash).await, "{hash} stayed");
            }
        }
    }

    #[tokio::test]
    async fn sweeps_drop_orphaned_holds_and_stale_partial_downloads() {
        for blobs in modes() {
            let serving = blobs.serving();
            let (a, _) = one_file(serving, 1).await;
            let (b, _) = one_file(serving, 2).await;
            blobs.hold("a", "laptop", a.hash()).await.unwrap();
            blobs.hold("b", "laptop", b.hash()).await.unwrap();
            serving
                .tags()
                .set("not-held", HashAndFormat::raw(a.hash()))
                .await
                .unwrap();
            blobs
                .sweep_held(|| vec![("a".into(), "laptop".into())])
                .await;
            let mut left = tag_names(serving).await;
            left.retain(|t| t != "not-held");
            assert_eq!(left, [held_tag("a", "laptop")]);

            // A download nobody resumed for a week goes; a fresh one stays.
            let inbox = blobs.inbox();
            let stale = format!("waft-recv-{}-{:020}", a.hash(), 1);
            let content = HashAndFormat::hash_seq(a.hash());
            inbox.tags().set(&stale, content).await.unwrap();
            let fresh = blobs.partial(b.hash());
            fresh.keep().await.unwrap();
            assert!(sweep_partials(inbox).await);
            let roots: Vec<_> = blobs.partials().await.iter().map(|c| c.hash).collect();
            assert_eq!(roots, [b.hash()]);
        }
    }

    #[tokio::test]
    async fn a_held_send_is_whole_only_with_every_blob() {
        let blobs = Blobs::memory();
        let store = blobs.serving();
        let file = add(store, b"sealed".to_vec()).await;
        let missing = Hash::new(b"never pulled");
        let seq = |hashes: [Hash; 1]| {
            let seq: iroh_blobs::hashseq::HashSeq = hashes.into_iter().collect();
            store.add_bytes(seq.into_inner()).temp_tag()
        };
        let whole = seq([file.hash()]).await.unwrap();
        let cut = seq([missing]).await.unwrap();
        assert!(blobs.is_whole(whole.hash()).await);
        assert!(!blobs.is_whole(cut.hash()).await);
        assert!(!blobs.is_whole(missing).await);
    }

    #[tokio::test]
    async fn a_held_send_copies_whole_into_another_store() {
        use iroh_blobs::store::mem::MemStore;
        let (from, to) = (MemStore::new(), MemStore::new());
        let big = vec![7u8; 300_000];
        let a = add(&from, big.clone()).await;
        let b = add(&from, b"small".to_vec()).await;
        let mut collection = Collection::default();
        collection.push("0".into(), a.hash());
        collection.push("1".into(), b.hash());
        let root = collection.store(&from).await.unwrap().hash();

        copy_held(&from, &to, root, "waft-held-x".into())
            .await
            .unwrap();

        let tag = to.tags().get("waft-held-x").await.unwrap().unwrap();
        assert_eq!(tag.hash, root);
        assert_eq!(to.get_bytes(a.hash()).await.unwrap(), big);
        let copied = Collection::load(root, &*to).await.unwrap();
        assert_eq!(copied.len(), 2);
    }
}
