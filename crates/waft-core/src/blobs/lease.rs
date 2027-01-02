//! When an entry in one of the stores may go.
//!
//! Importing or receiving yields a [`Lease`] on the entries' hashes; sends and
//! saves hold it. Sends of one file share one entry, so an entry stays until
//! its last lease drops. Entries read through a held descriptor, and received
//! files moved out of the store, are then deleted at once; the rest wait for
//! GC. Partial downloads are kept by a named tag instead ([`Partial`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use iroh_blobs::api::{Store as Blobs, TempTag};
use iroh_blobs::{Hash, HashAndFormat};
use n0_future::StreamExt;

use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::platform::lock;
use crate::transfer::kept::KEEP_MOST;

/// A file this small arrives whole as its last chunk, which a listing reads.
pub(crate) const SMALL_FILE: u64 = 1024;
/// How much of an offer's small files its listing keeps before anyone said
/// yes (64 KiB in tests, so a test needn't send 16,384 files).
pub(crate) const KEEP_BEFORE_CONSENT: u64 = if cfg!(test) { 64 << 10 } else { 16 << 20 };

/// Whether a file comes whole with its listing, which `kept` bytes of earlier
/// ones already did.
pub(crate) fn fits_listing(size: u64, kept: u64) -> bool {
    size <= SMALL_FILE && kept + size <= KEEP_BEFORE_CONSENT
}

/// Every live lease, per hash.
#[derive(Clone, Default)]
pub(super) struct Leases(Arc<Mutex<HashMap<Hash, Held>>>);

#[derive(Default)]
struct Held {
    leases: usize,
    /// Delete the entry when its last lease drops.
    doomed: bool,
    /// Descriptors the entry reads through `/proc/self/fd/N`, the first one
    /// in use. The numbers get reused and would then point at some other
    /// file, so all stay open until the entry is gone.
    #[cfg(not(target_family = "wasm"))]
    files: Vec<std::fs::File>,
}

/// Keeps entries in the store until dropped; its temp tags keep GC off them.
pub(crate) struct Lease {
    leases: Leases,
    blobs: Blobs,
    tags: Vec<TempTag>,
    /// Hashes held under a collection's tag in `tags` ([`Lease::add_seq`]).
    children: Vec<Hash>,
}

impl Leases {
    /// An empty lease; entries join it as they are added.
    pub(super) fn lease(&self, blobs: &Blobs) -> Lease {
        Lease {
            leases: self.clone(),
            blobs: blobs.clone(),
            tags: Vec::new(),
            children: Vec::new(),
        }
    }

    /// Entries to delete together once the returned guard drops.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn retiring(&self, blobs: &Blobs) -> Retiring {
        Retiring {
            leases: self.clone(),
            blobs: blobs.clone(),
            hashes: Mutex::default(),
        }
    }
}

/// Entries nothing needs any more, deleted when this drops: at once, in one
/// call (one per file made a big folder's save wait on thousands, #413), or
/// each when its last lease drops. A save cut off still retires what it moved.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct Retiring {
    leases: Leases,
    blobs: Blobs,
    hashes: Mutex<Vec<Hash>>,
}

#[cfg(not(target_family = "wasm"))]
impl Retiring {
    pub(crate) fn add(&self, hash: Hash) {
        lock(&self.hashes).push(hash);
    }

    /// Saves a finished blob to `target`, moving the store's data file there
    /// where it can (no second copy on disk), else copying it. Either way the
    /// entry goes afterwards, with the rest this holds.
    pub(crate) async fn move_out(&self, hash: Hash, target: &std::path::Path) -> Result<()> {
        use iroh_blobs::api::blobs::{ExportMode, ExportOptions};
        let blobs = &self.blobs;
        let export = |mode| {
            blobs
                .export_with_opts(ExportOptions {
                    hash,
                    mode,
                    target: target.to_owned(),
                })
                .finish()
        };
        let before = looked(target);
        // iroh-blobs falls back to a copy only on Unix's cross-device error (18);
        // Windows says 17, so any failed move is retried as a copy.
        if export(ExportMode::TryReference).await.is_err() {
            let size = match blobs.blobs().status(hash).await {
                Ok(iroh_blobs::api::proto::BlobStatus::Complete { size }) => Some(size),
                _ => None,
            };
            if !moved(before, looked(target), size) {
                let _ = std::fs::remove_file(target);
                export(ExportMode::Copy).await.map_err(CoreError::storage)?;
            }
        }
        // The entry would point at the user's file, which they may move or edit
        // before the same content arrives again (the store never deletes External files).
        self.add(hash);
        Ok(())
    }

    /// Retires them now, waiting for the delete.
    pub(crate) async fn finish(self) {
        let loose = self.take_loose();
        if !loose.is_empty() {
            let _ = delete(&self.blobs, loose).await;
        }
    }

    /// Dooms the leased ones; takes out those no lease holds, which go now.
    fn take_loose(&self) -> Vec<Hash> {
        let hashes = std::mem::take(&mut *lock(&self.hashes));
        let mut map = lock(&self.leases.0);
        hashes
            .into_iter()
            .filter(|hash| match map.get_mut(hash) {
                Some(held) => {
                    held.doomed = true;
                    false
                }
                None => true,
            })
            .collect()
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for Retiring {
    fn drop(&mut self) {
        let loose = self.take_loose();
        if loose.is_empty() {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let blobs = self.blobs.clone();
        n0_future::task::spawn(async move {
            let _ = delete(&blobs, loose).await;
        });
    }
}

impl Lease {
    pub(crate) fn children(&self) -> &[Hash] {
        &self.children
    }

    /// Adds the entry `tag` protects; returns its hash.
    pub(crate) fn add(&mut self, tag: TempTag) -> Hash {
        self.join(tag, |_| ())
    }

    /// Adds an entry the store reads through `file`'s descriptor: it stays
    /// open, and the entry is deleted, when the hash's last lease drops.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn add_read_through(&mut self, tag: TempTag, file: std::fs::File) -> Hash {
        self.join(tag, |held| {
            held.doomed = true;
            held.files.push(file);
        })
    }

    /// Adds a collection `tag` protects with its `children`, each leased so
    /// another receive's save can't delete one while this one still needs it.
    pub(crate) fn add_seq(&mut self, tag: TempTag, children: impl IntoIterator<Item = Hash>) {
        let mut map = lock(&self.leases.0);
        for hash in children {
            map.entry(hash).or_default().leases += 1;
            self.children.push(hash);
        }
        drop(map);
        self.join(tag, |_| ());
    }

    fn join(&mut self, tag: TempTag, f: impl FnOnce(&mut Held)) -> Hash {
        let hash = tag.hash();
        let mut map = lock(&self.leases.0);
        let held = map.entry(hash).or_default();
        held.leases += 1;
        f(held);
        self.tags.push(tag);
        hash
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut gone = Vec::new();
        {
            let mut map = lock(&self.leases.0);
            let hashes = self.tags.iter().map(TempTag::hash);
            for hash in hashes.chain(self.children.iter().copied()) {
                let Some(held) = map.get_mut(&hash) else {
                    continue;
                };
                held.leases -= 1;
                if held.leases == 0
                    && let Some(held) = map.remove(&hash)
                    && held.doomed
                {
                    gone.push((hash, held));
                }
            }
        }
        if gone.is_empty() {
            return;
        }
        #[cfg(not(target_family = "wasm"))]
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let blobs = self.blobs.clone();
        n0_future::task::spawn(async move {
            let _ = delete(&blobs, gone.iter().map(|(hash, _)| *hash).collect()).await;
            // Descriptors close only once no entry reads them.
            drop(gone);
        });
    }
}

/// Removes entries now, whatever tags protect them.
pub(super) async fn delete(blobs: &Blobs, hashes: Vec<Hash>) -> Result<()> {
    let options = iroh_blobs::api::proto::BlobDeleteRequest {
        hashes,
        force: true,
    };
    blobs
        .blobs()
        .delete_with_opts(options)
        .await
        .map_err(CoreError::storage)
}

/// A file's length and last change, if it is there.
#[cfg(not(target_family = "wasm"))]
type Look = (u64, Option<std::time::SystemTime>);

#[cfg(not(target_family = "wasm"))]
fn looked(path: &std::path::Path) -> Option<Look> {
    std::fs::metadata(path)
        .ok()
        .map(|m| (m.len(), m.modified().ok()))
}

/// Whether a move that reported failure renamed the data file to the target
/// anyway (and failed to record it): the target changed and holds the blob's
/// full size. It is then the only copy, so the copy fallback must keep it.
#[cfg(not(target_family = "wasm"))]
fn moved(before: Option<Look>, after: Option<Look>, size: Option<u64>) -> bool {
    after != before && after.zip(size).is_some_and(|((len, _), size)| len == size)
}

/// Partial downloads are tagged `waft-recv-<link>-<started ms>[:<listed>]` and
/// kept a week. Older versions wrote the root in place of the link, in either order.
pub(super) const PARTIAL_TAG: &str = "waft-recv-";
const PARTIAL_KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// A download's data, kept through restarts so a retry resumes.
pub(crate) struct Partial {
    name: String,
    /// The link it comes from: only the same one carries it on.
    link: Hash,
    root: Hash,
    blobs: Blobs,
    /// Whether it may be kept at all.
    keeps: bool,
}

impl Partial {
    pub(super) fn new(blobs: &Blobs, link: Hash, root: Hash, keeps: bool) -> Self {
        let started = now_ms();
        Self {
            // Padded so a link's older downloads sort before this one.
            name: format!("{PARTIAL_TAG}{link}-{started:020}"),
            link,
            root,
            blobs: blobs.clone(),
            keeps,
        }
    }

    /// Remember which files arrived with the listing, even after another
    /// save removes one from the inbox. One flag per file, bounded by MAX_LISTING.
    pub(crate) fn with_listing(mut self, listed: &[bool]) -> Self {
        if listed.contains(&true) {
            self.name.push(':');
            self.name
                .extend(listed.iter().map(|&whole| if whole { '1' } else { '0' }));
        }
        self
    }

    pub(crate) fn listed(&self) -> impl Iterator<Item = bool> + '_ {
        listing(self.name.as_bytes())
    }

    /// Whether what is here of `files` is the link's own to carry on. They are
    /// the lease's files but for those that came whole with the listing.
    /// A tag covers even files the link hasn't reached yet. Retire overlapping
    /// tags before writing, or those links could later resume with our bytes.
    pub(crate) async fn prepare(
        &self,
        kept: &mut bool,
        lease: &Lease,
        files: &[Hash],
        (has_data, keep): (bool, bool),
    ) -> Result<bool> {
        let mut mine = HashMap::<Hash, usize>::new();
        for hash in &lease.children {
            *mine.entry(*hash).or_default() += 1;
        }
        let shared = {
            let held = lock(&lease.leases.0);
            files.iter().any(|hash| held[hash].leases > mine[hash])
        };
        let own = format!("{PARTIAL_TAG}{}-", self.link);
        let own = (!shared).then_some((own.as_str(), self.root));
        let (own, left) = disown(&self.blobs, &lease.children, own).await?;
        *kept = left;
        if self.keeps && keep && !shared && (own || !has_data) {
            *kept = true;
            self.keep().await?;
        }
        Ok(own)
    }

    /// Keeps what arrives from now on, replacing older downloads of the link.
    pub(crate) async fn keep(&self) -> Result<()> {
        let (blobs, root) = (&self.blobs, self.root);
        // Tag first: dropping the older tags first would leave the root
        // unprotected for a moment, and a GC then would delete it.
        blobs
            .tags()
            .set(&self.name, HashAndFormat::hash_seq(root))
            .await
            .map_err(CoreError::storage)?;
        // A range delete avoids another listing and its forced commit.
        let older = format!("{PARTIAL_TAG}{}-", self.link);
        let _ = blobs
            .tags()
            .delete_range(older.as_str()..self.name.as_str())
            .await;
        Ok(())
    }

    /// Lets the data go: saved, or nothing to resume.
    pub(crate) async fn release(&self) {
        let _ = self.blobs.tags().delete(&self.name).await;
    }
}

/// Lets go of the partial downloads that cover one of `files`, but for the
/// link's `own`: its tags' prefix and root. Whether there is an own one, and
/// whether any is left.
pub(super) async fn disown(
    blobs: &Blobs,
    files: &[Hash],
    own: Option<(&str, Hash)>,
) -> Result<(bool, bool)> {
    let files: HashSet<Hash> = files.iter().copied().collect();
    let tags = blobs.tags();
    let list = tags.list_prefix(PARTIAL_TAG).await;
    let list: Vec<_> = list.map_err(CoreError::storage)?.collect().await;
    let (mut has_own, mut left) = (false, false);
    for tag in list {
        let tag = tag.map_err(CoreError::storage)?;
        if own.is_some_and(|(prefix, root)| {
            tag.hash == root && tag.name.as_ref().starts_with(prefix.as_bytes())
        }) {
            (has_own, left) = (true, true);
        } else if covers(blobs, tag.hash, tag.name.as_ref(), &files).await {
            tags.delete(tag.name).await.map_err(CoreError::storage)?;
        } else {
            left = true;
        }
    }
    Ok((has_own, left))
}

fn listing(name: &[u8]) -> impl Iterator<Item = bool> + '_ {
    let flags = name.splitn(2, |&b| b == b':').nth(1).unwrap_or_default();
    flags
        .iter()
        .map(|&b| b == b'1')
        .chain(std::iter::repeat(false))
}

/// A partial waits only for files that didn't come whole with its listing.
async fn covers(blobs: &Blobs, root: Hash, name: &[u8], files: &HashSet<Hash>) -> bool {
    let seq = blobs.get_bytes(root).await.ok();
    // An unreadable listing can't establish ownership.
    let Some(Ok(seq)) = seq.map(iroh_blobs::hashseq::HashSeq::try_from) else {
        return true;
    };
    seq.iter()
        .skip(1)
        .zip(listing(name))
        .any(|(hash, listed)| !listed && files.contains(&hash))
}

/// Drops partial downloads nobody resumed within a week, and the oldest past
/// [`KEEP_MOST`]. A receive under way holds its data itself. `false`: the
/// store is closed.
pub(super) async fn sweep_partials(blobs: &Blobs) -> bool {
    let tags = &blobs.tags();
    let Ok(list) = tags.list_prefix(PARTIAL_TAG).await else {
        return false;
    };
    let names: Vec<_> = list
        .filter_map(|info| info.ok())
        .map(|info| String::from_utf8_lossy(info.name.as_ref()).into_owned())
        .collect()
        .await;
    // Unreadable names are ours too (the prefix says so): they go as the oldest.
    let mut names: Vec<_> = names
        .into_iter()
        .map(|name| (started(&name).unwrap_or(0), name))
        .collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    let cutoff = now_ms().saturating_sub(PARTIAL_KEEP_MS);
    for (i, (started, name)) in names.iter().enumerate() {
        if i >= KEEP_MOST || *started < cutoff {
            let _ = tags.delete(name).await;
        }
    }
    true
}

/// When the download a partial's tag names began.
fn started(name: &str) -> Option<u64> {
    let name = name.split_once(':').map_or(name, |(name, _)| name);
    let (a, b) = name.strip_prefix(PARTIAL_TAG)?.split_once('-')?;
    match (a.parse::<Hash>(), b.parse()) {
        (Ok(_), Ok(ms)) => Some(ms),
        _ => b.parse::<Hash>().ok().and(a.parse().ok()),
    }
}

/// The partial downloads kept, by content.
#[cfg(test)]
pub(super) async fn partials(blobs: &Blobs) -> Vec<HashAndFormat> {
    let Ok(list) = blobs.tags().list_prefix(PARTIAL_TAG).await else {
        return Vec::new();
    };
    list.filter_map(|info| info.ok())
        .map(|info| info.hash_and_format())
        .collect()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn gone(blobs: &Blobs, hash: Hash) -> bool {
        for _ in 0..100 {
            if !blobs.blobs().has(hash).await.unwrap() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[tokio::test]
    async fn an_entry_read_through_a_descriptor_goes_with_its_last_lease() {
        let store = iroh_blobs::store::mem::MemStore::new();
        let (leases, body) = (Leases::default(), vec![7u8; 100_000]);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let send = |tag: TempTag, file: &str| {
            let mut lease = leases.lease(&store);
            lease.add_read_through(tag, std::fs::File::open(dir.join(file)).unwrap());
            lease
        };
        let first = send(
            store.add_bytes(body.clone()).temp_tag().await.unwrap(),
            "Cargo.toml",
        );
        let second = send(
            store.add_bytes(body).temp_tag().await.unwrap(),
            "src/lib.rs",
        );
        let hash = first.tags[0].hash();
        drop(first);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            store.blobs().has(hash).await.unwrap(),
            "the second send lost its entry"
        );
        // The entry reads the first send's descriptor: it must still be open.
        let held = lock(&leases.0)[&hash].files[0].metadata().unwrap().len();
        let first_len = std::fs::metadata(dir.join("Cargo.toml")).unwrap().len();
        assert_eq!(held, first_len, "the first send's descriptor was closed");
        drop(second);
        assert!(gone(&store, hash).await, "the entry outlived both sends");
        assert!(lock(&leases.0).is_empty(), "the descriptors stay open");
    }

    #[tokio::test]
    async fn a_plain_entry_is_left_for_gc() {
        let store = iroh_blobs::store::mem::MemStore::new();
        let leases = Leases::default();
        let mut lease = leases.lease(&store);
        let hash = lease.add(store.add_bytes(vec![1u8; 100]).temp_tag().await.unwrap());
        drop(lease);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(store.blobs().has(hash).await.unwrap());
        assert!(lock(&leases.0).is_empty());
    }

    #[tokio::test]
    async fn a_moved_out_receive_drops_its_entry_once_let_go() {
        let store = iroh_blobs::store::mem::MemStore::new();
        let leases = Leases::default();
        let out = tempfile::tempdir().unwrap();
        let target = out.path().join("got.bin");
        let body = vec![3u8; 100_000];
        let mut received = leases.lease(&store);
        let hash = received.add(store.add_bytes(body.clone()).temp_tag().await.unwrap());
        // Another holder (a send of the same content) keeps it past the save.
        let mut sending = leases.lease(&store);
        sending.add(store.add_bytes(body.clone()).temp_tag().await.unwrap());
        let retiring = leases.retiring(&store);
        retiring.move_out(hash, &target).await.unwrap();
        retiring.finish().await;
        assert_eq!(std::fs::read(&target).unwrap(), body);
        drop(received);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(store.blobs().has(hash).await.unwrap(), "the send lost it");
        drop(sending);
        assert!(gone(&store, hash).await, "the moved entry stayed");

        // Nobody holds it: it goes as soon as it is saved.
        let again = out.path().join("again.bin");
        let tag = store.add_bytes(body.clone()).temp_tag().await.unwrap();
        let retiring = leases.retiring(&store);
        retiring.move_out(tag.hash(), &again).await.unwrap();
        // Still there until the save ends, then all go in one delete.
        assert!(store.blobs().has(hash).await.unwrap());
        retiring.finish().await;
        assert!(!store.blobs().has(hash).await.unwrap());
        assert_eq!(std::fs::read(&again).unwrap(), body);
    }

    #[tokio::test]
    async fn a_receive_still_fetching_keeps_files_another_receive_saved() {
        use iroh_blobs::format::collection::Collection;
        let store = iroh_blobs::store::mem::MemStore::new();
        let leases = Leases::default();
        let body = vec![5u8; 100_000];
        let file = store.add_bytes(body.clone()).temp_tag().await.unwrap();
        let hash = file.hash();
        let root = std::iter::once(("a.bin".to_owned(), hash))
            .collect::<Collection>()
            .store(&store)
            .await
            .unwrap();
        // The second receive leases the collection as it starts fetching.
        let mut second = leases.lease(&store);
        let seq = store
            .tags()
            .temp_tag(HashAndFormat::hash_seq(root.hash()))
            .await
            .unwrap();
        second.add_seq(seq, [hash]);
        // The first finishes and retires its copy.
        let out = tempfile::tempdir().unwrap();
        let retiring = leases.retiring(&store);
        let first = out.path().join("first.bin");
        retiring.move_out(hash, &first).await.unwrap();
        drop(file);
        retiring.finish().await;
        assert!(
            store.blobs().has(hash).await.unwrap(),
            "deleted mid-receive"
        );
        drop(second);
        assert!(gone(&store, hash).await, "the saved entry stayed");
        assert!(lock(&leases.0).is_empty());
    }

    #[test]
    fn the_copy_fallback_keeps_a_target_the_move_filled() {
        let then = Some(std::time::SystemTime::UNIX_EPOCH);
        let now = Some(std::time::SystemTime::now());
        // Renamed into place before failing: the only copy, keep it.
        assert!(moved(None, Some((10, now)), Some(10)));
        assert!(moved(Some((3, then)), Some((10, now)), Some(10)));
        // Untouched, partial, or of unknown size: copy over it.
        assert!(!moved(Some((10, then)), Some((10, then)), Some(10)));
        assert!(!moved(None, Some((4, now)), Some(10)));
        assert!(!moved(None, None, Some(10)));
        assert!(!moved(None, Some((10, now)), None));
    }

    #[tokio::test]
    async fn old_partial_downloads_are_swept() {
        let store = iroh_blobs::store::mem::MemStore::new();
        let tags = store.tags();
        let root = Hash::new(b"partial");
        let content = HashAndFormat::hash_seq(root);
        let old = format!("{PARTIAL_TAG}1-{root}");
        let fresh = Partial::new(&store, root, root, true).with_listing(&[true, false]);
        tags.set(&old, content).await.unwrap();
        tags.set(&fresh.name, content).await.unwrap();
        tags.set("waft-recv-garbage", content).await.unwrap();
        sweep_partials(&store).await;
        let left: Vec<String> = tags
            .list()
            .await
            .unwrap()
            .map(|t| String::from_utf8_lossy(t.unwrap().name.as_ref()).into_owned())
            .collect()
            .await;
        assert_eq!(left, vec![fresh.name.clone()]);
        assert_eq!(partials(&store).await, vec![content]);
        // Keeping a download replaces the root's older one, and only that.
        let other = Hash::new(b"other");
        let earlier = format!("{PARTIAL_TAG}{root}-{:020}", 5);
        tags.set(&earlier, content).await.unwrap();
        tags.set(
            &Partial::new(&store, other, other, true).name,
            HashAndFormat::hash_seq(other),
        )
        .await
        .unwrap();
        fresh.keep().await.unwrap();
        let roots: Vec<Hash> = partials(&store).await.iter().map(|c| c.hash).collect();
        assert_eq!(roots.len(), 2);
        assert!(roots.contains(&root) && roots.contains(&other));
        fresh.release().await;
        assert_eq!(partials(&store).await.len(), 1);
        // Cut-off downloads are bounded in number too: the newest stay.
        for i in 0..KEEP_MOST as u64 + 5 {
            let root = Hash::new(i.to_le_bytes());
            let name = format!("{PARTIAL_TAG}{root}-{:020}", now_ms() + 1 + i);
            tags.set(name, HashAndFormat::hash_seq(root)).await.unwrap();
        }
        sweep_partials(&store).await;
        let left: Vec<Hash> = partials(&store).await.iter().map(|c| c.hash).collect();
        assert_eq!(left.len(), KEEP_MOST);
        assert!(!left.contains(&Hash::new(4u64.to_le_bytes())));
        assert!(left.contains(&Hash::new(5u64.to_le_bytes())));
    }
}
