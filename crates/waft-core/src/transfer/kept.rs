//! Streamed receives cut off before the end (ADR 0007). A host that can keep
//! an unpublished file (Android) gets the received bytes straight from the
//! network, never via the blob store, so the record of what already landed
//! lives here: which files are saved and which part holds the one in
//! progress. The next receive of the same content into the same folder
//! carries on from there. A record nobody resumes goes after a week.

use std::sync::{Arc, Mutex};

use iroh_blobs::Hash;
use serde::{Deserialize, Serialize};

use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};

const KEY: &str = "kept-receives";
const KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;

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
    live: Mutex<Vec<(String, Option<String>)>>,
}

impl KeptReceives {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        let all = load_json(storage.as_ref(), KEY);
        Self {
            storage,
            all: Mutex::new(all),
            live: Mutex::default(),
        }
    }

    /// Makes this receive the only one that records or carries on `root` in
    /// `folder`, or `None` while another one does: two appending to one part
    /// would mix their bytes.
    pub(crate) fn claim(&self, root: Hash, folder: Option<String>) -> Option<Claim<'_>> {
        let key = (root.to_string(), folder);
        let mut live = lock(&self.live);
        if live.contains(&key) {
            return None;
        }
        live.push(key.clone());
        Some(Claim { all: self, key })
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

    /// Takes out the receives untouched for a week, whose parts can go.
    pub(crate) fn take_old(&self) -> Vec<Kept> {
        let cutoff = now_ms().saturating_sub(KEEP_MS);
        let mut all = lock(&self.all);
        let (old, fresh) = all.drain(..).partition(|k| k.touched < cutoff);
        *all = fresh;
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

/// One receive's hold on a record, given up when dropped.
pub(crate) struct Claim<'a> {
    all: &'a KeptReceives,
    key: (String, Option<String>),
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        lock(&self.all.live).retain(|k| k != &self.key);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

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
