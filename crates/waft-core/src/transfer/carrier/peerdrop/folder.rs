//! Fast, durable folder destination for PeerDrop receives.
//!
//! Keeps `peerdrop::FolderDelivery` for disk-space budgeting, partial pruning,
//! non-file items (`dir`, `link`, `text`), and verified range-resume (`parts`
//! when an offer carries a BLAKE3 digest). Direct file streams go through two
//! dedicated paths:
//! - Small files (`<= 256 KiB` at `offset == 0`): buffered in memory and
//!   committed in coalesced batches so temp writes, data syncs, `will-*` intent
//!   appends, and directory syncs are amortized without sacrificing durability.
//! - Large or resumed files: piped in 1 MiB chunks to one dedicated blocking
//!   writer that overlaps periodic writeback with QUIC so `commit()` only
//!   flushes the tail before atomic non-overwriting rename.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime};

use bytes::{Bytes, BytesMut};
use n0_future::boxed::BoxFuture;
use peerdrop::wire::{DeclineReason, FailReason, Item, ItemKind, ItemResult, Status};
use peerdrop::{Destination, Intent, ItemWriter, SourceReader};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

use super::Reuse;
use crate::app_tokens::IntentBatcher;
use crate::platform::lock;
use crate::transfer::sent_before::{Notes, Stamp};

/// Matches `peerdrop::folder::PARTIALS` so partial files remain interoperable
/// with `peerdrop::Folder`'s pruning, resume, and tests.
const PARTIALS: &str = ".peerdrop-partial";

/// How long a receive tries to make the shared partials folder again when it
/// went between its two steps. Windows refuses for as long as a removal takes:
/// up to 0.45 s on a busy PC, where 50 tries in a row were over sooner (#730).
const PARTIALS_FOR: Duration = Duration::from_secs(2);
const REUSE: &str = ".peerdrop-reuse";
const PIPE: &str = ".pipe";

/// Files at or below this size starting at offset 0 buffer in memory and commit
/// through the coalesced batcher.
const SMALL_FILE_LIMIT: u64 = 256 * 1024;
/// Maximum small files committed in a single durable batch.
const BATCH_SIZE: usize = 128;
/// Maximum small files in flight across QUIC receive, write/sync, and publish
/// (3 full batches: keeps the 2-stage pipeline saturated while bounding RAM).
const SMALL_INFLIGHT_LIMIT: usize = BATCH_SIZE * 3;
/// Maximum time to coalesce additional small files when more are still in flight.
const BATCH_WINDOW: Duration = Duration::from_millis(2);
/// Chunk size for pipelining large-file writes to the dedicated blocking writer.
const LARGE_CHUNK_BYTES: usize = 1024 * 1024;
/// Bounded pipeline depth (8 MiB) between QUIC receive and disk writer.
const LARGE_CHANNEL_CAP: usize = 8;
/// Periodic writeback stride on Linux (non-blocking `sync_file_range`).
#[cfg(target_os = "linux")]
const LARGE_SYNC_STEP: u64 = 4 * 1024 * 1024;
/// Periodic writeback stride on Windows/macOS/other (async background `sync_data`).
#[cfg(not(target_os = "linux"))]
const LARGE_SYNC_STEP: u64 = 32 * 1024 * 1024;
/// Maximum numbered folder fallbacks if a path segment collides with a file/link.
const MOST_FOLDERS: usize = 100;

/// PeerDrop folder destination for desktop receives, preserving Contact
/// already-here skipping (#400), atomic non-overwriting renames, and crash-safe
/// durability while avoiding per-file lock convoys and final-commit fsync stalls.
#[derive(Clone)]
pub(in crate::transfer::carrier) struct WaftFolder(Arc<FolderState>);

struct FolderState {
    delivery: peerdrop::FolderDelivery,
    /// Uncanonicalized folder path shown to History when multiple files land.
    folder: PathBuf,
    /// Canonicalized root directory from `peerdrop::Folder::root`.
    root: PathBuf,
    /// Delivery key under `.peerdrop-partial/<key>`, matching `peerdrop::Folder`.
    key: String,
    /// Storage key (`will-got-<hash>`) used by `peerdrop`'s `Intents` journal.
    intents_key: String,
    intent_batcher: Arc<IntentBatcher>,
    /// What this Contact sent here before; `None` for anyone else (#400).
    notes: Option<Arc<Notes>>,
    /// Files of this Contact whose bytes still need to match the saved digest.
    same: Mutex<HashMap<String, Reuse<PathBuf>>>,
    /// Items confirmed byte-for-byte identical to a file already in place.
    already_here: Mutex<HashMap<String, PathBuf>>,
    /// Whether `<root>/.peerdrop-partial/<key>` exists (set in `prepare` or on `keep`).
    has_partials: AtomicBool,
    /// Estimated number of files in this delivery not yet committed/ended.
    remaining_files: AtomicUsize,
    /// Cached partials directory (created lazily on first write).
    partials: Mutex<Option<PartialsDir>>,
    /// Cached verified subdirectories under `root`, keyed by normalized parts.
    dirs: Mutex<HashMap<Vec<String>, CachedDir>>,
    /// Folded relative target paths already claimed by this delivery.
    taken: Mutex<HashSet<String>>,
    /// Final saved path by item id.
    saved: Mutex<HashMap<String, PathBuf>>,
    /// Serializes directory-entry / volume metadata checks on Windows.
    #[cfg(windows)]
    volume: OnceLock<VolumeCaps>,
    #[cfg(unix)]
    root_dir: OnceLock<Arc<File>>,
    small_inflight: Arc<Semaphore>,
    batch_tx: mpsc::Sender<PendingCommit>,
    batch_wake: Arc<Notify>,
}

#[derive(Clone)]
struct PartialsDir {
    path: PathBuf,
    #[cfg(unix)]
    dir: Arc<File>,
}

#[derive(Clone)]
struct CachedDir {
    below: PathBuf,
    #[cfg(unix)]
    dir: Arc<File>,
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct VolumeCaps {
    logged: bool,
    named_streams: bool,
}

struct PendingCommit {
    item: Item,
    data: Vec<u8>,
    intent: Intent,
    reply: oneshot::Sender<ItemResult>,
    _permit: Option<OwnedSemaphorePermit>,
}

impl WaftFolder {
    pub(super) fn new(
        opened: &peerdrop::Folder,
        folder: PathBuf,
        peer: &str,
        delivery_id: &str,
        notes: Option<Arc<Notes>>,
        intent_batcher: Arc<IntentBatcher>,
    ) -> Self {
        let key = delivery_key(peer, delivery_id);
        let intents_key = format!("will-got-{key}");
        let delivery = opened.delivery(peer, delivery_id);
        let root = opened.root().to_path_buf();
        let (batch_tx, batch_rx) = mpsc::channel(SMALL_INFLIGHT_LIMIT);
        let (publish_tx, publish_rx) = mpsc::channel(2);
        let batch_wake = Arc::new(Notify::new());
        let state = Arc::new(FolderState {
            delivery,
            folder,
            root,
            key,
            intents_key,
            intent_batcher,
            notes,
            same: Mutex::default(),
            already_here: Mutex::default(),
            has_partials: AtomicBool::new(false),
            remaining_files: AtomicUsize::new(0),
            partials: Mutex::default(),
            dirs: Mutex::default(),
            taken: Mutex::default(),
            saved: Mutex::default(),
            #[cfg(windows)]
            volume: OnceLock::new(),
            #[cfg(unix)]
            root_dir: OnceLock::new(),
            small_inflight: Arc::new(Semaphore::new(SMALL_INFLIGHT_LIMIT)),
            batch_tx,
            batch_wake: batch_wake.clone(),
        });
        tokio::spawn(run_batcher(
            Arc::downgrade(&state),
            batch_rx,
            publish_tx,
            batch_wake,
        ));
        tokio::spawn(run_publisher(Arc::downgrade(&state), publish_rx));
        Self(state)
    }

    fn noting(
        &self,
        item: &Item,
        offset: u64,
    ) -> impl FnOnce(Box<dyn ItemWriter>) -> Box<dyn ItemWriter> + Send + use<> {
        let (state, id) = (self.0.clone(), item.id.clone());
        let notes = state.notes.clone().zip(item.path.clone());
        move |inner| match notes.filter(|_| offset == 0) {
            Some((notes, rel)) => Box::new(Noting {
                inner,
                hasher: blake3::Hasher::new(),
                state,
                notes,
                id,
                rel,
            }),
            None => inner,
        }
    }

    pub(super) fn all_already_here(&self, ids: impl Iterator<Item = impl AsRef<str>>) -> bool {
        let here = lock(&self.0.already_here);
        ids.into_iter().all(|id| here.contains_key(id.as_ref()))
    }

    pub(super) fn saved_single(&self, id: &str) -> Option<PathBuf> {
        lock(&self.0.already_here)
            .get(id)
            .cloned()
            .or_else(|| lock(&self.0.saved).get(id).cloned())
            .or_else(|| self.0.delivery.saved().remove(id))
    }

    pub(super) fn folder(&self) -> &Path {
        &self.0.folder
    }
}

impl FolderState {
    fn file_ended(&self) {
        let mut cur = self.remaining_files.load(Ordering::Acquire);
        loop {
            if cur == 0 {
                self.batch_wake.notify_one();
                return;
            }
            match self.remaining_files.compare_exchange_weak(
                cur,
                cur - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    if cur <= 1 {
                        self.batch_wake.notify_one();
                    }
                    return;
                }
                Err(next) => cur = next,
            }
        }
    }

    #[cfg(unix)]
    fn root_dir(&self) -> io::Result<Arc<File>> {
        if let Some(dir) = self.root_dir.get() {
            return Ok(dir.clone());
        }
        let dir = Arc::new(sys::open_root_dir(&self.root)?);
        let _ = self.root_dir.set(dir.clone());
        Ok(dir)
    }

    /// Lazily ensures `<root>/.peerdrop-partial/<key>` exists, refusing symlinks.
    fn ensure_partials(&self) -> io::Result<PartialsDir> {
        let mut guard = lock(&self.partials);
        if let Some(cached) = guard.as_ref() {
            return Ok(cached.clone());
        }
        let partials_root = self.root.join(PARTIALS);
        let dir_path = partials_root.join(&self.key);
        let make = || -> io::Result<PartialsDir> {
            #[cfg(unix)]
            {
                let root = self.root_dir()?;
                let outer = sys::enter_dir(&root, PARTIALS, true)?;
                let inner = sys::enter_dir(&outer, &self.key, true)?;
                Ok(PartialsDir {
                    path: dir_path.clone(),
                    dir: Arc::new(inner),
                })
            }
            #[cfg(windows)]
            {
                ensure_plain_dir(&partials_root, PARTIALS)?;
                ensure_plain_dir(&dir_path, &self.key)?;
                Ok(PartialsDir {
                    path: dir_path.clone(),
                })
            }
        };
        // A receive that ended removes the shared folder once it is empty
        // (`tidy_partials`, PeerDrop's own tidy, another app), which can fall
        // between the two steps above. That failed this receive, and its
        // sender heard "couldn't save" (#325): make the folder again. Windows
        // says "access denied" while the folder is still being removed.
        let gone = |e: &io::Error| {
            // On APFS, mkdirat for the delivery key can return EINVAL while
            // another receive removes the open parent (#692). Reopen it too.
            #[cfg(target_vendor = "apple")]
            if e.raw_os_error() == Some(libc::EINVAL) {
                return true;
            }
            let kind = e.kind();
            kind == io::ErrorKind::NotFound
                || cfg!(windows) && kind == io::ErrorKind::PermissionDenied
        };
        let since = std::time::Instant::now();
        let partials = loop {
            match make() {
                Err(e) if gone(&e) && since.elapsed() < PARTIALS_FOR => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                made => break made?,
            }
        };
        *guard = Some(partials.clone());
        Ok(partials)
    }

    /// Resolves and creates safe subdirectories below `root`, caching each path.
    fn ensure_dirs(&self, parts: &[String]) -> io::Result<CachedDir> {
        if parts.is_empty() {
            return Ok(CachedDir {
                below: PathBuf::new(),
                #[cfg(unix)]
                dir: self.root_dir()?,
            });
        }
        if let Some(cached) = lock(&self.dirs).get(parts).cloned() {
            return Ok(cached);
        }
        #[cfg(unix)]
        let resolved = {
            let mut at = self.root_dir()?;
            let mut below = PathBuf::new();
            for part in parts {
                let mut entered = None;
                for n in 1..=MOST_FOLDERS {
                    let name = numbered(part, n);
                    if let Ok(dir) = sys::enter_dir(&at, &name, true) {
                        entered = Some((Arc::new(dir), name));
                        break;
                    }
                }
                let (dir, name) = match entered {
                    Some(found) => found,
                    None => (Arc::new(sys::enter_dir(&at, part, true)?), part.clone()),
                };
                below.push(name);
                at = dir;
            }
            CachedDir { below, dir: at }
        };
        #[cfg(windows)]
        let resolved = {
            let mut current = self.root.clone();
            let mut below = PathBuf::new();
            for part in parts {
                let mut chosen = None;
                for n in 1..=MOST_FOLDERS {
                    let name = numbered(part, n);
                    let candidate = current.join(&name);
                    if ensure_plain_dir(&candidate, &name).is_ok() {
                        chosen = Some((candidate, name));
                        break;
                    }
                }
                let (next, name) = match chosen {
                    Some(found) => found,
                    None => {
                        let candidate = current.join(part);
                        ensure_plain_dir(&candidate, part)?;
                        (candidate, part.clone())
                    }
                };
                current = next;
                below.push(name);
            }
            CachedDir { below }
        };
        let mut cache = lock(&self.dirs);
        Ok(cache.entry(parts.to_vec()).or_insert(resolved).clone())
    }

    #[cfg(windows)]
    fn volume_caps(&self, file: &File) -> VolumeCaps {
        *self.volume.get_or_init(|| sys::volume_caps(file))
    }

    #[cfg(windows)]
    fn is_logged_volume(&self) -> bool {
        self.volume.get().is_some_and(|v| v.logged)
    }

    /// Stage 1 of batch commit: write temp files, mark, set mtime, and `sync_all()`
    /// data (in parallel when the batch has 8+ files), returning synced temps ready
    /// for Stage 2 publishing.
    async fn prepare_batch(
        self: &Arc<Self>,
        batch: Vec<PendingCommit>,
    ) -> Option<(PartialsDir, Vec<(PendingCommit, WrittenTemp)>)> {
        if batch.is_empty() {
            return None;
        }
        let state = self.clone();
        let partials = match tokio::task::spawn_blocking(move || state.ensure_partials())
            .await
            .ok()?
        {
            Ok(p) => p,
            Err(e) => {
                let why = fail_reason(&e);
                for pending in batch {
                    let _ = pending
                        .reply
                        .send(ItemResult::failed(&pending.item.id, why));
                }
                return None;
            }
        };

        let existing_partials = self.has_partials.load(Ordering::Acquire);
        let prepared = self
            .write_and_sync_batch(&partials, batch, existing_partials)
            .await;

        let mut ready = Vec::with_capacity(prepared.len());
        for (pending, outcome) in prepared {
            match outcome {
                Ok(temp) => ready.push((pending, temp)),
                Err(e) => {
                    let _ = pending
                        .reply
                        .send(ItemResult::failed(&pending.item.id, fail_reason(&e)));
                }
            }
        }
        if ready.is_empty() {
            None
        } else {
            Some((partials, ready))
        }
    }

    /// Stage 2 of batch commit (runs sequentially per delivery, overlapped with
    /// Stage 1 of the next batch):
    /// 1. Resolve unique safe target paths and record all `will-*` intents in
    ///    ONE batched `write_all` + `sync_data` BEFORE any rename.
    /// 2. Atomically rename each temp file without overwriting.
    /// 3. Sync directory entries once for the batch before returning `Saved`.
    fn publish_batch(&self, partials: PartialsDir, ready: Vec<(PendingCommit, WrittenTemp)>) {
        // Batch all intent writes for this group into one durable flush before any rename.
        let guard = self.intent_batcher.begin(self.intents_key.clone());
        let mut planned = Vec::with_capacity(ready.len());
        for (pending, temp) in ready {
            match self.plan_publish(&pending.item, &pending.intent) {
                Ok(plan) => planned.push((pending, temp, plan)),
                Err(e) => {
                    let _ = fs::remove_file(&temp.path);
                    let _ = pending
                        .reply
                        .send(ItemResult::failed(&pending.item.id, fail_reason(&e)));
                }
            }
        }

        if let Err(e) = guard.flush() {
            let why = FailReason::NotSaved;
            log::warn!("PeerDrop intent flush failed: {e}");
            for (pending, temp, _) in planned {
                let _ = fs::remove_file(&temp.path);
                let _ = pending
                    .reply
                    .send(ItemResult::failed(&pending.item.id, why));
            }
            return;
        }

        // Intents are now durable on disk; perform atomic non-overwriting renames.
        let mut renamed = Vec::with_capacity(planned.len());
        for (pending, temp, plan) in planned {
            match self.rename_planned(&partials, &temp, &pending.intent, plan) {
                Ok((target, dir)) => renamed.push((pending, target, dir)),
                Err(e) => {
                    let _ = fs::remove_file(&temp.path);
                    let _ = pending
                        .reply
                        .send(ItemResult::failed(&pending.item.id, fail_reason(&e)));
                }
            }
        }
        if renamed.is_empty() {
            return;
        }

        // Sync directory entries once for the whole batch.
        self.sync_renamed_dirs(&renamed);

        {
            let mut saved = lock(&self.saved);
            for (pending, target, _) in &renamed {
                saved.insert(pending.item.id.clone(), target.clone());
            }
        }
        for (pending, _, _) in renamed {
            let _ = pending
                .reply
                .send(ItemResult::new(&pending.item.id, Status::Saved));
        }
    }

    async fn write_and_sync_batch(
        self: &Arc<Self>,
        partials: &PartialsDir,
        batch: Vec<PendingCommit>,
        existing_partials: bool,
    ) -> Vec<(PendingCommit, io::Result<WrittenTemp>)> {
        let count = batch.len();
        let workers = if count < 8 {
            1
        } else if cfg!(windows) {
            8
        } else {
            16
        };
        let chunk_size = count.div_ceil(workers);
        let mut jobs = Vec::with_capacity(workers);
        let mut pending = batch.into_iter();
        while pending.len() > 0 {
            let chunk: Vec<_> = pending.by_ref().take(chunk_size).collect();
            let state = self.clone();
            let partials = partials.clone();
            // Reuse the runtime's blocking workers across batches. Await only
            // from the async batcher so a full pool can still drain its queue.
            jobs.push(tokio::task::spawn_blocking(move || {
                chunk
                    .into_iter()
                    .map(|pending| {
                        let result = state.write_temp_and_sync(
                            &partials,
                            &pending.item,
                            &pending.data,
                            existing_partials,
                        );
                        (pending, result)
                    })
                    .collect::<Vec<_>>()
            }));
        }
        // Preserve input order when assigning names to colliding files.
        let mut out = Vec::with_capacity(count);
        for job in jobs {
            if let Ok(part) = job.await {
                out.extend(part);
            }
        }
        out
    }

    fn write_temp_and_sync(
        &self,
        partials: &PartialsDir,
        item: &Item,
        data: &[u8],
        existing_partials: bool,
    ) -> io::Result<WrittenTemp> {
        let temp_name = partial_name(item);
        let temp_path = partials.path.join(&temp_name);
        let mut file = create_fresh_partial(partials, &temp_name, &temp_path, existing_partials)?;
        let res = (|| {
            if !data.is_empty() {
                file.write_all(data)?;
            }
            self.finish_file_metadata(&file, &temp_path, item)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(e) = res {
            drop(file);
            let _ = fs::remove_file(&temp_path);
            return Err(e);
        }
        drop(file);
        Ok(WrittenTemp {
            name: temp_name,
            path: temp_path,
        })
    }

    fn finish_file_metadata(&self, file: &File, temp_path: &Path, item: &Item) -> io::Result<()> {
        // Mark before setting mtime: writing ADS/xattr can update mtime.
        #[cfg(windows)]
        {
            if self.volume_caps(file).named_streams {
                sys::mark_file(temp_path);
            }
        }
        #[cfg(target_os = "macos")]
        {
            let _ = temp_path;
            sys::mark_file(file);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        let _ = temp_path;

        #[cfg(unix)]
        if item.exec {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.metadata()?.permissions().mode();
            let exec_mode = mode | (mode & 0o444) >> 2;
            file.set_permissions(fs::Permissions::from_mode(exec_mode))?;
        }

        if let Some(at) = item
            .modified_ms
            .map(Duration::from_millis)
            .and_then(|ms| SystemTime::UNIX_EPOCH.checked_add(ms))
        {
            let _ = file.set_modified(at);
        }
        Ok(())
    }

    /// The file at the very path `rel`, and its stamp. `None` for a link.
    fn own_place(&self, rel: &str) -> Option<(PathBuf, Stamp)> {
        let parts = names(&self.root, rel, true).ok()?;
        let at = self.root.join(parts.iter().collect::<PathBuf>());
        let there = fs::symlink_metadata(&at).ok().filter(|m| m.is_file())?;
        let stamp = Stamp::of(there.len(), there.modified().ok())?;
        Some((at, stamp))
    }

    fn plan_publish(&self, item: &Item, intent: &Intent) -> io::Result<PublishPlan> {
        let path = item.path.as_deref().unwrap_or_default();
        let mut parts = names(&self.root, path, true)?;
        let base_name = parts.pop().ok_or_else(|| io::Error::other("no name"))?;
        let dir = self.ensure_dirs(&parts)?;
        let (candidate, target, next_n) = self.pick_free_name(&dir.below, &base_name, 1, intent)?;
        intent.publish_as(&target).map_err(io::Error::other)?;
        Ok(PublishPlan {
            dir,
            base_name,
            candidate,
            target,
            next_n,
        })
    }

    fn pick_free_name(
        &self,
        below: &Path,
        base_name: &str,
        start_n: usize,
        intent: &Intent,
    ) -> io::Result<(String, PathBuf, usize)> {
        let mut taken = lock(&self.taken);
        for n in start_n..10_000 {
            let candidate = numbered(base_name, n);
            let rel = below.join(&candidate);
            if !taken.insert(peerdrop::path::fold(&rel.to_string_lossy())) {
                continue;
            }
            let target = self.root.join(&rel);
            if intent.saved_before(&target) || fs::symlink_metadata(&target).is_ok() {
                continue;
            }
            return Ok((candidate, target, n + 1));
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn rename_planned(
        &self,
        partials: &PartialsDir,
        temp: &WrittenTemp,
        intent: &Intent,
        mut plan: PublishPlan,
    ) -> io::Result<(PathBuf, CachedDir)> {
        loop {
            match sys::rename_noreplace(partials, temp, &plan.dir, &plan.candidate, &plan.target) {
                Ok(()) => return Ok((plan.target, plan.dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let (candidate, target, next_n) =
                        self.pick_free_name(&plan.dir.below, &plan.base_name, plan.next_n, intent)?;
                    // Outside the batch guard: written and synced immediately before retry.
                    intent.publish_as(&target).map_err(io::Error::other)?;
                    plan.candidate = candidate;
                    plan.target = target;
                    plan.next_n = next_n;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn sync_renamed_dirs(&self, renamed: &[(PendingCommit, PathBuf, CachedDir)]) {
        #[cfg(unix)]
        {
            let mut dirs: HashMap<&Path, &File> = HashMap::new();
            for (_, _, cached) in renamed {
                dirs.entry(cached.below.as_path())
                    .or_insert(cached.dir.as_ref());
            }
            for dir in dirs.into_values() {
                let _ = sys::sync_dir(dir);
            }
        }
        #[cfg(windows)]
        {
            if self.is_logged_volume() {
                if let Some((_, last_target, _)) = renamed.last()
                    && let Ok(file) = OpenOptions::new().write(true).open(last_target)
                {
                    let _ = file.sync_all();
                }
            } else {
                for (_, target, _) in renamed {
                    if let Ok(file) = OpenOptions::new().write(true).open(target) {
                        let _ = file.sync_all();
                    }
                }
            }
        }
    }

    /// Publishes a single already-synced temp file (used by `LargeFileWriter`).
    fn publish_single(
        &self,
        partials: &PartialsDir,
        temp: &WrittenTemp,
        item: &Item,
        intent: &Intent,
    ) -> io::Result<()> {
        let plan = self.plan_publish(item, intent)?;
        let (target, dir) = self.rename_planned(partials, temp, intent, plan)?;
        #[cfg(unix)]
        let _ = sys::sync_dir(&dir.dir);
        #[cfg(windows)]
        {
            let _ = &dir;
            if let Ok(file) = OpenOptions::new().write(true).open(&target) {
                let _ = file.sync_all();
            }
        }
        lock(&self.saved).insert(item.id.clone(), target);
        Ok(())
    }

    fn tidy_partials(&self) {
        lock(&self.partials).take();
        let inner = self.root.join(PARTIALS).join(&self.key);
        let _ = fs::remove_dir(&inner);
        let _ = fs::remove_dir(self.root.join(PARTIALS));
    }

    fn remove_all_partials(&self) {
        lock(&self.partials).take();
        let inner = self.root.join(PARTIALS).join(&self.key);
        if let Ok(entries) = fs::read_dir(&inner) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
        let _ = fs::remove_dir(&inner);
        let _ = fs::remove_dir(self.root.join(PARTIALS));
        self.has_partials.store(false, Ordering::Release);
    }
}

struct WrittenTemp {
    #[cfg_attr(windows, allow(dead_code))]
    name: String,
    path: PathBuf,
}

struct PublishPlan {
    dir: CachedDir,
    base_name: String,
    candidate: String,
    target: PathBuf,
    next_n: usize,
}

async fn run_batcher(
    state: Weak<FolderState>,
    mut rx: mpsc::Receiver<PendingCommit>,
    publish_tx: mpsc::Sender<(PartialsDir, Vec<(PendingCommit, WrittenTemp)>)>,
    wake: Arc<Notify>,
) {
    while let Some(first) = rx.recv().await {
        let Some(state) = state.upgrade() else {
            return;
        };
        let mut batch = Vec::with_capacity(BATCH_SIZE);
        batch.push(first);
        while batch.len() < BATCH_SIZE {
            match rx.try_recv() {
                Ok(item) => batch.push(item),
                Err(_) => break,
            }
        }
        if batch.len() < BATCH_SIZE && state.remaining_files.load(Ordering::Acquire) > 0 {
            let deadline = tokio::time::Instant::now() + BATCH_WINDOW;
            while batch.len() < BATCH_SIZE && state.remaining_files.load(Ordering::Acquire) > 0 {
                let notified = wake.notified();
                tokio::select! {
                    biased;
                    item = rx.recv() => match item {
                        Some(item) => batch.push(item),
                        None => break,
                    },
                    () = notified => {}
                    () = tokio::time::sleep_until(deadline) => break,
                }
            }
        }
        let ready = state.prepare_batch(batch).await;
        if let Some(ready) = ready
            && publish_tx.send(ready).await.is_err()
        {
            return;
        }
    }
}

async fn run_publisher(
    state: Weak<FolderState>,
    mut publish_rx: mpsc::Receiver<(PartialsDir, Vec<(PendingCommit, WrittenTemp)>)>,
) {
    while let Some((partials, ready)) = publish_rx.recv().await {
        let Some(state) = state.upgrade() else {
            return;
        };
        let pub_state = state.clone();
        let _ = tokio::task::spawn_blocking(move || pub_state.publish_batch(partials, ready)).await;
    }
}

impl Destination for WaftFolder {
    fn prepare(&self, items: &[Item]) -> BoxFuture<std::result::Result<(), DeclineReason>> {
        let state = self.0.clone();
        let prepared = state.delivery.prepare(items);
        let file_count = items.iter().filter(|i| i.kind == ItemKind::File).count();
        Box::pin(async move {
            prepared.await?;
            state
                .remaining_files
                .fetch_add(file_count, Ordering::AcqRel);
            let root = state.root.clone();
            let key = state.key.clone();
            let has_partials =
                tokio::task::spawn_blocking(move || root.join(PARTIALS).join(&key).is_dir());
            if has_partials.await.unwrap_or(false) {
                state.has_partials.store(true, Ordering::Release);
            }
            Ok(())
        })
    }

    fn reuse(&self, item: &Item) -> BoxFuture<bool> {
        let state = self.0.clone();
        let (Some(notes), Some(size), Some(rel)) =
            (state.notes.clone(), item.size, item.path.clone())
        else {
            return Box::pin(async { false });
        };
        if item.kind != ItemKind::File || size == 0 || !notes.has(&rel, size) {
            return Box::pin(async { false });
        }
        let item = item.clone();
        Box::pin(async move {
            let there = tokio::task::spawn_blocking(move || {
                let partial = state.root.join(PARTIALS).join(&state.key);
                if state.has_partials.load(Ordering::Acquire)
                    && partial.join(partial_name(&item)).exists()
                {
                    return false;
                }
                let Some((at, stamp)) = state.own_place(&rel) else {
                    return false;
                };
                let Ok(file) = File::open(&at) else {
                    return false;
                };
                let Some(bytes) = notes.checked(&rel, Some(stamp), file) else {
                    return false;
                };
                lock(&state.same).insert(
                    item.id,
                    Reuse {
                        at,
                        bytes: Some(Box::new(bytes)),
                    },
                );
                true
            });
            there.await.unwrap_or(false)
        })
    }

    fn parts(&self, item: &Item, keep: bool) -> BoxFuture<Option<peerdrop::Opened>> {
        // Without an offered BLAKE3 digest (all Waft-to-Waft sends), range-based
        // Bao recording adds double hashing, an unused `.tree` file, sparse
        // ioctls, and thousands of unbuffered writes. Use `open()` instead.
        if item.blake3.is_none() || lock(&self.0.same).contains_key(&item.id) {
            return Box::pin(async { None });
        }
        self.0.delivery.parts(item, keep)
    }

    fn partial(&self, item: &Item) -> BoxFuture<Option<(u64, SourceReader)>> {
        if let Some(existing) = lock(&self.0.same).get_mut(&item.id) {
            let partial = existing.partial(item);
            return Box::pin(async move { partial });
        }
        if !self.0.has_partials.load(Ordering::Acquire) {
            return Box::pin(async { None });
        }
        let root = self.0.root.clone();
        let key = self.0.key.clone();
        let name = partial_name(item);
        Box::pin(async move {
            let opened = tokio::task::spawn_blocking(move || {
                let path = root.join(PARTIALS).join(&key).join(&name);
                let meta = fs::symlink_metadata(&path).ok()?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return None;
                }
                let file = File::open(&path).ok()?;
                let len = file.metadata().ok()?.len();
                Some((len, file))
            })
            .await
            .ok()
            .flatten()?;
            Some((
                opened.0,
                Box::pin(tokio::fs::File::from_std(opened.1)) as SourceReader,
            ))
        })
    }

    fn open(
        &self,
        item: &Item,
        offset: u64,
    ) -> BoxFuture<std::result::Result<Box<dyn ItemWriter>, FailReason>> {
        if offset > 0
            && item.size == Some(offset)
            && let Some(existing) = lock(&self.0.same).remove(&item.id)
        {
            self.0.file_ended();
            let writer: Box<dyn ItemWriter> = Box::new(FolderExistingWriter {
                id: item.id.clone(),
                path: existing.at,
                state: self.0.clone(),
            });
            return Box::pin(async move { Ok(writer) });
        }
        lock(&self.0.same).remove(&item.id);
        let noting = self.noting(item, offset);
        let state = self.0.clone();
        let item = item.clone();
        if offset == 0
            && let Some(size) = item.size
            && size <= SMALL_FILE_LIMIT
        {
            return Box::pin(async move {
                let permit = state
                    .small_inflight
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| FailReason::NotSaved)?;
                let writer: Box<dyn ItemWriter> = Box::new(SmallFileWriter {
                    state,
                    item,
                    buf: Vec::with_capacity(size as usize),
                    spilled: None,
                    permit: Some(permit),
                    finished: false,
                });
                Ok(noting(writer))
            });
        }
        Box::pin(async move {
            let writer = LargeFileWriter::open(state, item, offset).await?;
            Ok(noting(Box::new(writer)))
        })
    }

    fn dir(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.0.delivery.dir(item)
    }

    fn link(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.0.delivery.link(item)
    }

    fn text(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.0.delivery.text(item)
    }

    fn discard_partials(&self) -> BoxFuture<()> {
        let state = self.0.clone();
        Box::pin(async move {
            let clear = state.clone();
            let _ = tokio::task::spawn_blocking(move || clear.remove_all_partials()).await;
            state.delivery.discard_partials().await;
        })
    }

    fn finish(&self, whole: bool) -> BoxFuture<std::result::Result<(), FailReason>> {
        let state = self.0.clone();
        Box::pin(async move {
            let tidy = state.clone();
            let _ = tokio::task::spawn_blocking(move || tidy.tidy_partials()).await;
            state.delivery.finish(whole).await
        })
    }
}

/// shortcut: drop the second hash and note resumed files when PeerDrop
/// exposes the digest on `Intent`.
struct Noting {
    inner: Box<dyn ItemWriter>,
    hasher: blake3::Hasher,
    state: Arc<FolderState>,
    notes: Arc<Notes>,
    id: String,
    rel: String,
}

impl ItemWriter for Noting {
    fn write(&mut self, bytes: bytes::Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        self.hasher.update(&bytes);
        self.inner.write(bytes)
    }

    fn commit(self: Box<Self>, intent: Intent) -> BoxFuture<ItemResult> {
        let Self {
            inner,
            hasher,
            state,
            notes,
            id,
            rel,
        } = *self;
        Box::pin(async move {
            let ended = inner.commit(intent).await;
            if ended.status == Status::Saved {
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some((at, stamp)) = state.own_place(&rel)
                        && lock(&state.saved).get(&id) == Some(&at)
                    {
                        notes.add(&rel, hasher.finalize(), stamp);
                    }
                })
                .await;
            }
            ended
        })
    }

    fn keep(self: Box<Self>) -> BoxFuture<()> {
        self.inner.keep()
    }

    fn discard(self: Box<Self>) -> BoxFuture<()> {
        self.inner.discard()
    }
}

/// Already-here Contact file writer: verifies zero extra bytes and records path.
struct FolderExistingWriter {
    id: String,
    path: PathBuf,
    state: Arc<FolderState>,
}

impl ItemWriter for FolderExistingWriter {
    fn write(&mut self, bytes: Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        let ok = bytes.is_empty();
        Box::pin(async move { ok.then_some(()).ok_or(FailReason::NotSaved) })
    }

    fn commit(self: Box<Self>, _intent: Intent) -> BoxFuture<ItemResult> {
        lock(&self.state.already_here).insert(self.id.clone(), self.path);
        let id = self.id;
        Box::pin(async move { ItemResult::new(&id, Status::Saved) })
    }

    fn keep(self: Box<Self>) -> BoxFuture<()> {
        Box::pin(async {})
    }

    fn discard(self: Box<Self>) -> BoxFuture<()> {
        Box::pin(async {})
    }
}

/// Buffers a small file in memory and hands it to the delivery's `CommitBatcher`.
struct SmallFileWriter {
    state: Arc<FolderState>,
    item: Item,
    buf: Vec<u8>,
    spilled: Option<LargeFileWriter>,
    permit: Option<OwnedSemaphorePermit>,
    finished: bool,
}

impl Drop for SmallFileWriter {
    fn drop(&mut self) {
        if !self.finished && self.spilled.is_none() {
            self.state.file_ended();
        }
    }
}

impl ItemWriter for SmallFileWriter {
    fn write(&mut self, bytes: Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        if let Some(spilled) = &mut self.spilled {
            return spilled.write_bytes(bytes);
        }
        if self.buf.len().saturating_add(bytes.len()) <= SMALL_FILE_LIMIT as usize {
            self.buf.extend_from_slice(&bytes);
            return Box::pin(async { Ok(()) });
        }
        let initial = std::mem::take(&mut self.buf);
        let _ = self.permit.take();
        let large = LargeFileWriter::spawn_spilled(self.state.clone(), self.item.clone());
        let tx = large.tx.clone();
        self.spilled = Some(large);
        Box::pin(async move {
            if !initial.is_empty() {
                tx.send(LargeCmd::Write(Bytes::from(initial)))
                    .await
                    .map_err(|_| FailReason::NotSaved)?;
            }
            if !bytes.is_empty() {
                tx.send(LargeCmd::Write(bytes))
                    .await
                    .map_err(|_| FailReason::NotSaved)?;
            }
            Ok(())
        })
    }

    fn commit(mut self: Box<Self>, intent: Intent) -> BoxFuture<ItemResult> {
        if let Some(spilled) = self.spilled.take() {
            self.finished = true;
            return Box::new(spilled).commit(intent);
        }
        self.finished = true;
        self.state.file_ended();
        let id = self.item.id.clone();
        let (reply_tx, reply_rx) = oneshot::channel();
        let pending = PendingCommit {
            item: std::mem::take(&mut self.item),
            data: std::mem::take(&mut self.buf),
            intent,
            reply: reply_tx,
            _permit: self.permit.take(),
        };
        let batch_tx = self.state.batch_tx.clone();
        Box::pin(async move {
            if batch_tx.send(pending).await.is_err() {
                return ItemResult::failed(&id, FailReason::NotSaved);
            }
            reply_rx
                .await
                .unwrap_or_else(|_| ItemResult::failed(&id, FailReason::NotSaved))
        })
    }

    fn keep(mut self: Box<Self>) -> BoxFuture<()> {
        if let Some(spilled) = self.spilled.take() {
            self.finished = true;
            return Box::new(spilled).keep();
        }
        self.finished = true;
        self.state.file_ended();
        let data = std::mem::take(&mut self.buf);
        if data.is_empty() {
            return Box::pin(async {});
        }
        let state = self.state.clone();
        let item = self.item.clone();
        Box::pin(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(partials) = state.ensure_partials() {
                    let temp_name = partial_name(&item);
                    let temp_path = partials.path.join(&temp_name);
                    if let Ok(mut file) =
                        create_fresh_partial(&partials, &temp_name, &temp_path, true)
                        && file.write_all(&data).is_ok()
                    {
                        state.has_partials.store(true, Ordering::Release);
                    }
                }
            })
            .await;
        })
    }

    fn discard(mut self: Box<Self>) -> BoxFuture<()> {
        if let Some(spilled) = self.spilled.take() {
            self.finished = true;
            return Box::new(spilled).discard();
        }
        self.finished = true;
        self.state.file_ended();
        self.buf.clear();
        Box::pin(async {})
    }
}

enum LargeCmd {
    Write(Bytes),
    Commit {
        intent: Intent,
        reply: oneshot::Sender<ItemResult>,
    },
    Keep {
        reply: oneshot::Sender<()>,
    },
    Discard {
        reply: oneshot::Sender<()>,
    },
}

/// Pipelines a large or resumed file in 1 MiB chunks to one dedicated blocking
/// writer thread that overlaps writeback with QUIC receive.
struct LargeFileWriter {
    state: Arc<FolderState>,
    id: String,
    tx: mpsc::Sender<LargeCmd>,
    buf: BytesMut,
    finished: bool,
}

impl Drop for LargeFileWriter {
    fn drop(&mut self) {
        if !self.finished {
            self.state.file_ended();
        }
    }
}

impl LargeFileWriter {
    /// Spawns a large-file writer synchronously for a small file that spilled
    /// past `SMALL_FILE_LIMIT`; any open error surfaces via the closed channel.
    fn spawn_spilled(state: Arc<FolderState>, item: Item) -> Self {
        let id = item.id.clone();
        let (tx, rx) = mpsc::channel(LARGE_CHANNEL_CAP);
        let (open_tx, _open_rx) = oneshot::channel::<io::Result<()>>();
        let worker_state = state.clone();
        tokio::task::spawn_blocking(move || {
            run_large_writer(worker_state, item, 0, rx, open_tx);
        });
        Self {
            state,
            id,
            tx,
            buf: BytesMut::with_capacity(LARGE_CHUNK_BYTES),
            finished: false,
        }
    }

    async fn open(
        state: Arc<FolderState>,
        item: Item,
        offset: u64,
    ) -> std::result::Result<Self, FailReason> {
        let id = item.id.clone();
        let (tx, rx) = mpsc::channel(LARGE_CHANNEL_CAP);
        let (open_tx, open_rx) = oneshot::channel::<io::Result<()>>();
        let worker_state = state.clone();
        tokio::task::spawn_blocking(move || {
            run_large_writer(worker_state, item, offset, rx, open_tx);
        });
        match open_rx.await {
            Ok(Ok(())) => Ok(Self {
                state,
                id,
                tx,
                buf: BytesMut::with_capacity(LARGE_CHUNK_BYTES),
                finished: false,
            }),
            Ok(Err(e)) => {
                state.file_ended();
                Err(fail_reason(&e))
            }
            Err(_) => {
                state.file_ended();
                Err(FailReason::NotSaved)
            }
        }
    }

    fn write_bytes(&mut self, bytes: Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        if bytes.is_empty() {
            return Box::pin(async { Ok(()) });
        }
        // Fast path: chunk already >= 1 MiB and buffer empty -> send zero-copy.
        if self.buf.is_empty() && bytes.len() >= LARGE_CHUNK_BYTES {
            let tx = self.tx.clone();
            return Box::pin(async move {
                tx.send(LargeCmd::Write(bytes))
                    .await
                    .map_err(|_| FailReason::NotSaved)
            });
        }
        self.buf.extend_from_slice(&bytes);
        if self.buf.len() < LARGE_CHUNK_BYTES {
            return Box::pin(async { Ok(()) });
        }
        let chunk = self.buf.split().freeze();
        let tx = self.tx.clone();
        Box::pin(async move {
            tx.send(LargeCmd::Write(chunk))
                .await
                .map_err(|_| FailReason::NotSaved)
        })
    }
}

impl ItemWriter for LargeFileWriter {
    fn write(&mut self, bytes: Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        self.write_bytes(bytes)
    }

    fn commit(mut self: Box<Self>, intent: Intent) -> BoxFuture<ItemResult> {
        self.finished = true;
        self.state.file_ended();
        let id = self.id.clone();
        let tail = if self.buf.is_empty() {
            None
        } else {
            Some(self.buf.split().freeze())
        };
        let tx = self.tx.clone();
        Box::pin(async move {
            if let Some(chunk) = tail
                && tx.send(LargeCmd::Write(chunk)).await.is_err()
            {
                return ItemResult::failed(&id, FailReason::NotSaved);
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(LargeCmd::Commit {
                    intent,
                    reply: reply_tx,
                })
                .await
                .is_err()
            {
                return ItemResult::failed(&id, FailReason::NotSaved);
            }
            reply_rx
                .await
                .unwrap_or_else(|_| ItemResult::failed(&id, FailReason::NotSaved))
        })
    }

    fn keep(mut self: Box<Self>) -> BoxFuture<()> {
        self.finished = true;
        self.state.file_ended();
        let tail = if self.buf.is_empty() {
            None
        } else {
            Some(self.buf.split().freeze())
        };
        let tx = self.tx.clone();
        Box::pin(async move {
            if let Some(chunk) = tail {
                let _ = tx.send(LargeCmd::Write(chunk)).await;
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx.send(LargeCmd::Keep { reply: reply_tx }).await.is_ok() {
                let _ = reply_rx.await;
            }
        })
    }

    fn discard(mut self: Box<Self>) -> BoxFuture<()> {
        self.finished = true;
        self.state.file_ended();
        self.buf.clear();
        let tx = self.tx.clone();
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx.send(LargeCmd::Discard { reply: reply_tx }).await.is_ok() {
                let _ = reply_rx.await;
            }
        })
    }
}

fn run_large_writer(
    state: Arc<FolderState>,
    item: Item,
    offset: u64,
    mut rx: mpsc::Receiver<LargeCmd>,
    open_tx: oneshot::Sender<io::Result<()>>,
) {
    let partials = match state.ensure_partials() {
        Ok(p) => p,
        Err(e) => {
            let _ = open_tx.send(Err(e));
            return;
        }
    };
    let temp_name = partial_name(&item);
    let temp_path = partials.path.join(&temp_name);
    let opened = open_partial_at(&partials, &temp_name, &temp_path, offset);
    let mut file = match opened {
        Ok(f) => {
            let _ = open_tx.send(Ok(()));
            f
        }
        Err(e) => {
            let _ = open_tx.send(Err(e));
            return;
        }
    };

    let mut write_err: Option<io::Error> = None;
    #[cfg(target_os = "linux")]
    let mut synced_off: u64 = offset;
    let mut dirty_bytes: u64 = 0;

    // On Windows/macOS, offload periodic `sync_data()` to a dedicated thread on
    // a cloned handle so writeback overlaps with QUIC without blocking writes.
    #[cfg(not(target_os = "linux"))]
    let (mut sync_tx, mut syncer) = match file.try_clone() {
        Ok(sync_file) => {
            let (stx, srx) = std::sync::mpsc::sync_channel::<()>(1);
            let handle = std::thread::spawn(move || {
                while srx.recv().is_ok() {
                    let _ = sync_file.sync_data();
                }
            });
            (Some(stx), Some(handle))
        }
        Err(_) => (None, None),
    };
    #[cfg(not(target_os = "linux"))]
    let stop_syncer = |tx: &mut Option<std::sync::mpsc::SyncSender<()>>,
                       handle: &mut Option<std::thread::JoinHandle<()>>| {
        drop(tx.take());
        if let Some(h) = handle.take() {
            let _ = h.join();
        }
    };

    while let Some(cmd) = rx.blocking_recv() {
        match cmd {
            LargeCmd::Write(chunk) => {
                if write_err.is_some() {
                    continue;
                }
                if let Err(e) = file.write_all(&chunk) {
                    write_err = Some(e);
                    continue;
                }
                dirty_bytes = dirty_bytes.saturating_add(chunk.len() as u64);
                if dirty_bytes >= LARGE_SYNC_STEP {
                    #[cfg(target_os = "linux")]
                    {
                        use std::os::fd::AsRawFd;
                        // SAFETY: `file` is open; `SYNC_FILE_RANGE_WRITE` starts
                        // asynchronous writeback without blocking QUIC.
                        unsafe {
                            libc::sync_file_range(
                                file.as_raw_fd(),
                                synced_off as _,
                                dirty_bytes as _,
                                libc::SYNC_FILE_RANGE_WRITE,
                            );
                        }
                        synced_off = synced_off.saturating_add(dirty_bytes);
                    }
                    #[cfg(not(target_os = "linux"))]
                    if let Some(tx) = &sync_tx {
                        let _ = tx.try_send(());
                    }
                    dirty_bytes = 0;
                }
            }
            LargeCmd::Commit { intent, reply } => {
                #[cfg(not(target_os = "linux"))]
                stop_syncer(&mut sync_tx, &mut syncer);
                let done = match write_err.take() {
                    Some(e) => Err(e),
                    None => (|| -> io::Result<()> {
                        state.finish_file_metadata(&file, &temp_path, &item)?;
                        file.sync_all()?;
                        Ok(())
                    })(),
                };
                // Close handle before rename (required on Windows `MoveFileExW`).
                drop(file);
                let result = match done {
                    Ok(()) => {
                        let temp = WrittenTemp {
                            name: temp_name,
                            path: temp_path.clone(),
                        };
                        match state.publish_single(&partials, &temp, &item, &intent) {
                            Ok(()) => ItemResult::new(&item.id, Status::Saved),
                            Err(e) => {
                                let _ = fs::remove_file(&temp_path);
                                ItemResult::failed(&item.id, fail_reason(&e))
                            }
                        }
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&temp_path);
                        ItemResult::failed(&item.id, fail_reason(&e))
                    }
                };
                let _ = reply.send(result);
                return;
            }
            LargeCmd::Keep { reply } => {
                #[cfg(not(target_os = "linux"))]
                stop_syncer(&mut sync_tx, &mut syncer);
                drop(file);
                state.has_partials.store(true, Ordering::Release);
                let _ = reply.send(());
                return;
            }
            LargeCmd::Discard { reply } => {
                #[cfg(not(target_os = "linux"))]
                stop_syncer(&mut sync_tx, &mut syncer);
                let _ = file.set_len(0);
                drop(file);
                let _ = fs::remove_file(&temp_path);
                let _ = reply.send(());
                return;
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    stop_syncer(&mut sync_tx, &mut syncer);
}

fn open_partial_at(
    partials: &PartialsDir,
    temp_name: &str,
    temp_path: &Path,
    offset: u64,
) -> io::Result<File> {
    if offset == 0 {
        // Remove any stale outboard left by an earlier range-resume attempt.
        let _ = fs::remove_file(partials.path.join(format!("{temp_name}.tree")));
        return create_fresh_partial(partials, temp_name, temp_path, true);
    }
    let meta = fs::symlink_metadata(temp_path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(io::Error::other("partial is not a regular file"));
    }
    let mut file = OpenOptions::new().read(true).write(true).open(temp_path)?;
    file.set_len(offset)?;
    file.seek(SeekFrom::Start(offset))?;
    Ok(file)
}

fn create_fresh_partial(
    _partials: &PartialsDir,
    _temp_name: &str,
    temp_path: &Path,
    remove_stale: bool,
) -> io::Result<File> {
    if remove_stale {
        match fs::remove_file(temp_path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    let open_new = || {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(temp_path)
    };
    match open_new() {
        Err(e) if !remove_stale && e.kind() == io::ErrorKind::AlreadyExists => {
            // Never truncate in place: a prior hard-link crash could alias a published file.
            fs::remove_file(temp_path)?;
            open_new()
        }
        other => other,
    }
}

fn delivery_key(peer: &str, delivery_id: &str) -> String {
    blake3::hash(format!("{peer}\0{delivery_id}").as_bytes()).to_hex()[..32].to_owned()
}

fn partial_name(item: &Item) -> String {
    let name = &blake3::hash(item.identity().as_bytes()).to_hex()[..32];
    if item.size.is_some() {
        name.to_owned()
    } else {
        format!("{name}{PIPE}")
    }
}

fn names(root: &Path, path: &str, file: bool) -> io::Result<Vec<String>> {
    let parts = peerdrop::path::local_parts(path).map_err(io::Error::other)?;
    if parts
        .first()
        .is_some_and(|p| [PARTIALS, REUSE].contains(&peerdrop::path::fold(p).as_str()))
    {
        return Err(io::Error::other("the folder of unfinished files"));
    }
    peerdrop::path::fit(&root.to_string_lossy(), parts, file)
        .ok_or_else(|| io::ErrorKind::InvalidFilename.into())
}

fn numbered(name: &str, n: usize) -> String {
    if n == 1 {
        return name.to_owned();
    }
    let dot = name.rfind('.').filter(|dot| *dot > 0);
    let (stem, ext) = name.split_at(dot.unwrap_or(name.len()));
    format!("{stem} ({n}){ext}")
}

fn fail_reason(error: &io::Error) -> FailReason {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => FailReason::StorageFull,
        _ => FailReason::NotSaved,
    }
}

#[cfg(windows)]
fn ensure_plain_dir(path: &Path, expected_name: &str) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::ErrorKind::NotADirectory.into());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::create_dir(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(path)?;
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
            }
            Err(e) => return Err(e),
        },
        Err(e) => return Err(e),
    }
    // Reject 8.3 short-name aliasing of another folder.
    if expected_name.contains('~') {
        let canon = fs::canonicalize(path)?;
        let real = canon
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if peerdrop::path::fold(real) != peerdrop::path::fold(expected_name) {
            return Err(io::ErrorKind::NotADirectory.into());
        }
    }
    Ok(())
}

#[cfg(unix)]
mod sys {
    use std::ffi::{CStr, CString, c_int};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::{CachedDir, PartialsDir, WrittenTemp};

    fn done(result: c_int) -> io::Result<c_int> {
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result)
        }
    }

    fn from_fd(fd: c_int) -> io::Result<File> {
        // SAFETY: `fd` was just returned by `open`/`openat` and is uniquely owned.
        done(fd).map(|fd| unsafe { File::from_raw_fd(fd) })
    }

    pub(super) fn open_root_dir(path: &Path) -> io::Result<File> {
        let c_path = CString::new(path.as_os_str().as_bytes())?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
        // SAFETY: `c_path` is a valid NUL-terminated path.
        match from_fd(unsafe { libc::open(c_path.as_ptr(), flags) }) {
            Ok(dir) => Ok(dir),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                let flags = libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC;
                // SAFETY: `c_path` is a valid NUL-terminated path.
                from_fd(unsafe { libc::open(c_path.as_ptr(), flags) })
            }
            Err(e) => Err(e),
        }
    }

    pub(super) fn enter_dir(parent: &File, name: &str, make: bool) -> io::Result<File> {
        let c_name = CString::new(name)?;
        if make {
            // SAFETY: `c_name` is a valid NUL-terminated name and `parent` is open.
            match done(unsafe { libc::mkdirat(parent.as_raw_fd(), c_name.as_ptr(), 0o777) }) {
                Ok(_) => {
                    let _ = sync_dir(parent);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `c_name` is valid and `parent` is open.
        let opened = from_fd(unsafe { libc::openat(parent.as_raw_fd(), c_name.as_ptr(), flags) });
        match opened {
            Ok(dir) => Ok(dir),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                let flags = libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
                // SAFETY: `c_name` is valid and `parent` is open.
                from_fd(unsafe { libc::openat(parent.as_raw_fd(), c_name.as_ptr(), flags) })
            }
            Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
                Err(io::ErrorKind::NotADirectory.into())
            }
            Err(e) => Err(e),
        }
    }

    pub(super) fn sync_dir(dir: &File) -> io::Result<()> {
        match dir.sync_all() {
            Ok(()) => Ok(()),
            // `O_PATH` descriptors return `EBADF` on `fsync`; try opening `.`.
            Err(e) if e.raw_os_error() == Some(libc::EBADF) => {
                let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
                // SAFETY: `c"."` is a static C string and `dir` is open.
                from_fd(unsafe { libc::openat(dir.as_raw_fd(), c".".as_ptr(), flags) })?.sync_all()
            }
            Err(e) => Err(e),
        }
    }

    pub(super) fn rename_noreplace(
        partials: &PartialsDir,
        temp: &WrittenTemp,
        to: &CachedDir,
        new_name: &str,
        _target: &Path,
    ) -> io::Result<()> {
        let old = CString::new(temp.name.as_str())?;
        let new = CString::new(new_name)?;
        let from_fd = partials.dir.as_raw_fd();
        let to_fd = to.dir.as_raw_fd();
        match rename_new(from_fd, &old, to_fd, &new) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {}
            ended => return ended,
        }
        // Fallback: `linkat` fails with `EEXIST` atomically on a taken name.
        // SAFETY: `old` and `new` are valid C strings and both fds are open.
        let linked = unsafe { libc::linkat(from_fd, old.as_ptr(), to_fd, new.as_ptr(), 0) };
        match done(linked) {
            Ok(_) => {
                // SAFETY: `old` is a valid C string and `from_fd` is open.
                let _ = unsafe { libc::unlinkat(from_fd, old.as_ptr(), 0) };
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
            // Filesystem lacks hard links (FAT/exFAT): hold the slot with O_EXCL.
            Err(_) => {
                let flags = libc::O_WRONLY
                    | libc::O_CREAT
                    | libc::O_EXCL
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC;
                // SAFETY: `new` is a valid C string and `to_fd` is open.
                let _placeholder = self::from_fd(unsafe {
                    libc::openat(to_fd, new.as_ptr(), flags, 0o666 as libc::c_uint)
                })?;
                // SAFETY: `old` and `new` are valid C strings and both fds are open.
                done(unsafe { libc::renameat(from_fd, old.as_ptr(), to_fd, new.as_ptr()) })
                    .map(drop)
                    .inspect_err(|_| {
                        // SAFETY: `new` is a valid C string and `to_fd` is open.
                        let _ = unsafe { libc::unlinkat(to_fd, new.as_ptr(), 0) };
                    })
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn rename_new(from: c_int, old: &CStr, to: c_int, new: &CStr) -> io::Result<()> {
        // SAFETY: `old` and `new` are valid C strings and both fds are open.
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                from,
                old.as_ptr(),
                to,
                new.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        done(result as c_int).map(drop)
    }

    #[cfg(target_vendor = "apple")]
    fn rename_new(from: c_int, old: &CStr, to: c_int, new: &CStr) -> io::Result<()> {
        // SAFETY: `old` and `new` are valid C strings and both fds are open.
        let result =
            unsafe { libc::renameatx_np(from, old.as_ptr(), to, new.as_ptr(), libc::RENAME_EXCL) };
        done(result).map(drop)
    }

    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    fn rename_new(_: c_int, _: &CStr, _: c_int, _: &CStr) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn mark_file(file: &File) {
        use std::time::SystemTime;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let value = format!("0081;{now:x};Waft;");
        // SAFETY: attribute name is a static C string and `value` is valid for its length.
        unsafe {
            libc::fsetxattr(
                file.as_raw_fd(),
                c"com.apple.quarantine".as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                0,
            );
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationByHandleW, MoveFileExW};

    use super::{CachedDir, PartialsDir, VolumeCaps, WrittenTemp};

    // Win32 `FILE_NAMED_STREAMS` (0x0004_0000), from `Win32::System::SystemServices`.
    const FILE_NAMED_STREAMS: u32 = 0x0004_0000;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    pub(super) fn rename_noreplace(
        _partials: &PartialsDir,
        temp: &WrittenTemp,
        _to: &CachedDir,
        _new_name: &str,
        target: &Path,
    ) -> io::Result<()> {
        let src = wide(&temp.path);
        let dst = wide(target);
        // SAFETY: `src` and `dst` are NUL-terminated UTF-16 paths; flags = 0
        // refuses to overwrite an existing destination atomically.
        let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub(super) fn volume_caps(file: &File) -> VolumeCaps {
        let mut flags = 0u32;
        let mut kind = [0u16; 64];
        let none = std::ptr::null_mut();
        // SAFETY: `file` is open and output buffers match their stated lengths.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle(),
                none,
                0,
                none.cast(),
                none.cast(),
                &mut flags,
                kind.as_mut_ptr(),
                kind.len() as u32,
            )
        };
        if ok == 0 {
            return VolumeCaps {
                logged: false,
                named_streams: false,
            };
        }
        let len = kind.iter().position(|&c| c == 0).unwrap_or(kind.len());
        let fs_name = String::from_utf16_lossy(&kind[..len]);
        VolumeCaps {
            logged: matches!(fs_name.as_str(), "NTFS" | "ReFS"),
            named_streams: flags & FILE_NAMED_STREAMS != 0,
        }
    }

    pub(super) fn mark_file(temp_path: &Path) {
        let mut ads = temp_path.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        if let Ok(mut stream) = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&ads)
        {
            let _ = stream.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn file_item(id: &str, path: &str, size: u64) -> Item {
        Item {
            id: id.into(),
            kind: ItemKind::File,
            path: Some(path.into()),
            size: Some(size),
            ..Item::default()
        }
    }

    /// Two receives into one folder at once: each makes its own folder inside
    /// the shared partials folder and removes the shared one when it is done,
    /// twice over, as Waft and then PeerDrop do. Neither receive may fail, or
    /// its sender is told "couldn't save" (#325).
    #[tokio::test(flavor = "multi_thread")]
    async fn two_deliveries_making_and_tidying_partials_never_fail() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        let opened =
            peerdrop::Folder::open(&downloads, peerdrop::FolderOptions::default()).unwrap();
        let folders = ["del-1", "del-2"].map(|delivery| {
            WaftFolder::new(
                &opened,
                downloads.clone(),
                "peer-1",
                delivery,
                None,
                Arc::new(IntentBatcher::noop()),
            )
        });
        std::thread::scope(|scope| {
            for folder in &folders {
                scope.spawn(|| {
                    for _ in 0..2000 {
                        folder.0.ensure_partials().unwrap();
                        folder.0.tidy_partials();
                        // As PeerDrop's own tidy does next, outside Waft's code.
                        let _ = fs::remove_dir(downloads.join(PARTIALS));
                    }
                });
            }
        });
    }

    #[tokio::test]
    async fn reuse_checks_the_bytes_it_hands_to_peerdrop_at_the_local_name() {
        use crate::transfer::sent_before::SentBefore;
        use tokio::io::AsyncReadExt;

        let dir = tempfile::tempdir().unwrap();
        let opened =
            peerdrop::Folder::open(dir.path(), peerdrop::FolderOptions::default()).unwrap();
        let notes = SentBefore::load(Arc::new(crate::MemoryStorage::default()), &[1; 32]);
        let folder = WaftFolder::new(
            &opened,
            dir.path().to_owned(),
            "peer",
            "delivery",
            Some(notes.by("peer", "inbox")),
            Arc::new(IntentBatcher::noop()),
        );
        let item = file_item("1", "a?.txt", 4);
        folder.prepare(std::slice::from_ref(&item)).await.unwrap();
        let mut writer = folder.open(&item, 0).await.unwrap();
        writer.write(Bytes::from_static(b"sent")).await.unwrap();
        assert_eq!(writer.commit(Intent::default()).await.status, Status::Saved);

        assert!(folder.reuse(&item).await);
        let (_, mut reader) = folder.partial(&item).await.unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"sent");

        assert!(folder.reuse(&item).await);
        fs::write(dir.path().join("a_.txt"), b"edit").unwrap();
        let (_, mut reader) = folder.partial(&item).await.unwrap();
        assert!(reader.read_to_end(&mut Vec::new()).await.is_err());
    }

    #[tokio::test]
    async fn batch_commits_preserve_existing_files_and_number_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        fs::write(downloads.join("a.txt"), b"original").unwrap();

        let opened =
            peerdrop::Folder::open(&downloads, peerdrop::FolderOptions::default()).unwrap();
        let folder = WaftFolder::new(
            &opened,
            downloads.clone(),
            "peer-1",
            "del-1",
            None,
            Arc::new(IntentBatcher::noop()),
        );
        let items = vec![
            file_item("1", "a.txt", 3),
            file_item("2", "sub/b.txt", 4),
            file_item("3", "sub/c.txt", 5),
        ];
        folder.prepare(&items).await.unwrap();

        let mut handles = Vec::new();
        for (item, body) in [
            (&items[0], &b"new"[..]),
            (&items[1], &b"bbbb"[..]),
            (&items[2], &b"ccccc"[..]),
        ] {
            let mut w = folder.open(item, 0).await.unwrap();
            w.write(Bytes::copy_from_slice(body)).await.unwrap();
            handles.push(tokio::spawn(
                async move { w.commit(Intent::default()).await },
            ));
        }
        for h in handles {
            let res = h.await.unwrap();
            assert_eq!(res.status, Status::Saved);
        }
        folder.finish(true).await.unwrap();

        assert_eq!(fs::read(downloads.join("a.txt")).unwrap(), b"original");
        assert_eq!(fs::read(downloads.join("a (2).txt")).unwrap(), b"new");
        assert_eq!(fs::read(downloads.join("sub/b.txt")).unwrap(), b"bbbb");
        assert_eq!(fs::read(downloads.join("sub/c.txt")).unwrap(), b"ccccc");
        assert!(!downloads.join(PARTIALS).exists());
    }

    #[tokio::test]
    async fn large_file_pipelined_write_and_resume_work() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        fs::create_dir(&downloads).unwrap();

        let opened =
            peerdrop::Folder::open(&downloads, peerdrop::FolderOptions::default()).unwrap();
        let folder = WaftFolder::new(
            &opened,
            downloads.clone(),
            "peer-2",
            "del-2",
            None,
            Arc::new(IntentBatcher::noop()),
        );
        let total = (SMALL_FILE_LIMIT as usize) + 64 * 1024;
        let payload: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        let item = file_item("big", "big.bin", total as u64);
        folder.prepare(std::slice::from_ref(&item)).await.unwrap();

        // First attempt writes half and keeps partial.
        let half = total / 2;
        let mut w1 = folder.open(&item, 0).await.unwrap();
        w1.write(Bytes::copy_from_slice(&payload[..half]))
            .await
            .unwrap();
        w1.keep().await;

        // Second attempt resumes from partial.
        let (offset, mut reader) = folder.partial(&item).await.unwrap();
        assert_eq!(offset, half as u64);
        let mut got_partial = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut reader, &mut got_partial)
            .await
            .unwrap();
        assert_eq!(got_partial, &payload[..half]);
        drop(reader);

        let mut w2 = folder.open(&item, offset).await.unwrap();
        w2.write(Bytes::copy_from_slice(&payload[half..]))
            .await
            .unwrap();
        let res = w2.commit(Intent::default()).await;
        assert_eq!(res.status, Status::Saved);
        folder.finish(true).await.unwrap();

        assert_eq!(fs::read(downloads.join("big.bin")).unwrap(), payload);
        assert!(!downloads.join(PARTIALS).exists());
    }

    #[tokio::test]
    async fn refuses_partials_folder_name() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        fs::create_dir(&downloads).unwrap();

        let opened =
            peerdrop::Folder::open(&downloads, peerdrop::FolderOptions::default()).unwrap();
        let folder = WaftFolder::new(
            &opened,
            downloads.clone(),
            "peer-3",
            "del-3",
            None,
            Arc::new(IntentBatcher::noop()),
        );
        let item = file_item("bad", ".peerdrop-partial/evil.txt", 3);
        folder.prepare(std::slice::from_ref(&item)).await.unwrap();
        let mut w = folder.open(&item, 0).await.unwrap();
        w.write(Bytes::from_static(b"bad")).await.unwrap();
        let res = w.commit(Intent::default()).await;
        assert_eq!(res.status, Status::Failed);
        folder.finish(false).await.unwrap();
    }

    #[tokio::test]
    async fn large_batch_parallel_commits_preserve_contents_and_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("downloads");
        fs::create_dir(&downloads).unwrap();

        let opened =
            peerdrop::Folder::open(&downloads, peerdrop::FolderOptions::default()).unwrap();
        let folder = WaftFolder::new(
            &opened,
            downloads.clone(),
            "peer-4",
            "del-4",
            None,
            Arc::new(IntentBatcher::noop()),
        );
        let mtime_ms = 1_700_000_000_000u64;
        let items: Vec<Item> = (0..80)
            .map(|i| Item {
                id: format!("id-{i}"),
                kind: ItemKind::File,
                path: Some(format!("many/f{i:03}.txt")),
                size: Some(8),
                modified_ms: Some(mtime_ms),
                ..Item::default()
            })
            .collect();
        folder.prepare(&items).await.unwrap();

        let mut handles = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            let mut w = folder.open(item, 0).await.unwrap();
            let body = format!("body-{i:03}");
            w.write(Bytes::from(body.into_bytes())).await.unwrap();
            handles.push(tokio::spawn(
                async move { w.commit(Intent::default()).await },
            ));
        }
        for h in handles {
            assert_eq!(h.await.unwrap().status, Status::Saved);
        }
        folder.finish(true).await.unwrap();

        for i in 0..80 {
            let path = downloads.join(format!("many/f{i:03}.txt"));
            assert_eq!(fs::read(&path).unwrap(), format!("body-{i:03}").as_bytes());
            let got_ms = fs::metadata(&path)
                .unwrap()
                .modified()
                .unwrap()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            assert_eq!(got_ms / 1000, mtime_ms / 1000);
        }
        assert!(!downloads.join(PARTIALS).exists());
    }
}
