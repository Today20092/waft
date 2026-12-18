//! Drop folders (#158): a folder on this desktop whose new files go to one
//! Contact or My device by themselves, through the Outbox while it is offline.
//! One way: what happens to a file after it is sent doesn't reach the receiver.
//!
//! Its offers name the folder (#159). The receiver asks once ("Sara wants to
//! keep sending you files from Scans"); a yes is kept on the Contact, and
//! later sends from that folder arrive unasked until it is stopped. A no
//! pauses the folder here until its owner tries again.
//!
//! What each folder has sent is kept (#160), so files saved while Waft was
//! closed go on the next start, and nothing goes twice.
//!
//! New files wait a moment before they go, so a mistake can be unsent, and the
//! owner can pause a folder (#161).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::contacts::{Contact, ContactId};
use crate::event::{CoreEvent, EventBus};
use crate::outbox::OutboxEntry;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::text;
use crate::transfer::{ReceiveSink, TransferId};
use crate::{CoreError, DeviceKind, Inner, Result};

/// Which Drop folder a send comes from: its stable id and its name, shown in
/// "Sara wants to keep sending you files from Scans". Cleaned when received.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "UncheckedDropTag")]
pub(crate) struct DropTag {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct UncheckedDropTag {
    id: String,
    name: String,
}

impl From<UncheckedDropTag> for DropTag {
    fn from(raw: UncheckedDropTag) -> Self {
        let name = text::clean_name(&raw.name);
        Self {
            id: raw
                .id
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(64)
                .collect(),
            name: if name.is_empty() {
                "Drop folder".into()
            } else {
                name
            },
        }
    }
}

const KEY: &str = "drop_folders";
const SENT_KEY: &str = "drop_folders_sent";

// Browsers have no Drop folders; the record is only read by the watcher.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
/// A file as a Drop folder last sent it, or found it when watching began.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sent {
    pub size: u64,
    pub modified: SystemTime,
    /// Its blake3 hash; `None` for files that were there before watching began.
    pub hash: Option<String>,
}

/// What one Drop folder has sent, by file path.
pub(crate) type SentRecord = HashMap<PathBuf, Sent>;

/// A folder whose new files are sent to `contact` once they stop changing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DropFolder {
    /// Stable across restarts, so a receiver can tell Drop folders apart (#159).
    pub id: String,
    pub path: String,
    pub contact: ContactId,
    /// The receiver said no: nothing goes until [`crate::Core::resume_drop_folder`].
    #[serde(default)]
    pub declined: bool,
    /// Its owner paused it: nothing goes, and files saved meanwhile go on resume.
    #[serde(default)]
    pub paused: bool,
    /// Worked out each time the list is read, never loaded.
    #[serde(skip_deserializing)]
    pub status: DropFolderStatus,
}

/// How a Drop folder is doing, the most pressing first; the UI only words it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DropFolderStatus {
    /// Its receiver said no.
    Declined,
    Paused,
    /// New files waiting out their unsend delay.
    Sending {
        count: u32,
    },
    /// Files the Outbox keeps until the receiver is back.
    Holding {
        count: u32,
    },
    #[default]
    UpToDate,
}

impl DropFolder {
    /// How its offers name it: the id and the folder's own name.
    fn tag(&self) -> DropTag {
        let path = std::path::Path::new(&self.path);
        DropTag {
            id: self.id.clone(),
            name: path
                .file_name()
                .map_or_else(|| self.path.clone(), |n| n.to_string_lossy().into_owned()),
        }
    }
}

/// A new file a Drop folder sends once its unsend delay ends, unless unsent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PendingDropFile {
    /// The Drop folder's id.
    pub folder: String,
    pub path: String,
    /// Its file name, for "Sending report.pdf to Sara".
    pub name: String,
}

/// A contact's Drop folder this device said yes to; its sends save into `save_to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedDropFolder {
    /// The sender's id for it, from its offers.
    pub id: String,
    pub name: String,
    pub save_to: ReceiveSink,
}

pub(crate) struct DropFolders {
    storage: Arc<dyn Storage>,
    events: EventBus,
    list: Mutex<Vec<DropFolder>>,
    /// Each folder's [`SentRecord`], by folder id.
    sent: Mutex<HashMap<String, SentRecord>>,
    /// Files waiting out their unsend delay; not kept, as the watcher finds
    /// them again after a restart.
    pending: Mutex<Vec<PendingDropFile>>,
    /// Files the Outbox keeps for each folder, by folder id.
    holding: Mutex<HashMap<String, u32>>,
}

impl DropFolders {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        Self {
            list: Mutex::new(load_json(storage.as_ref(), KEY)),
            sent: Mutex::new(load_json(storage.as_ref(), SENT_KEY)),
            pending: Mutex::default(),
            holding: Mutex::default(),
            storage,
            events,
        }
    }

    pub(crate) fn list(&self) -> Vec<DropFolder> {
        self.view(&lock(&self.list))
    }

    /// `list` with each folder's status. Locks `pending` then `holding`.
    fn view(&self, list: &[DropFolder]) -> Vec<DropFolder> {
        let pending = lock(&self.pending);
        let holding = lock(&self.holding);
        let status = |f: &DropFolder| {
            let waiting = pending.iter().filter(|p| p.folder == f.id).count() as u32;
            let held = holding.get(&f.id).copied().unwrap_or(0);
            match () {
                () if f.declined => DropFolderStatus::Declined,
                () if f.paused => DropFolderStatus::Paused,
                () if waiting > 0 => DropFolderStatus::Sending { count: waiting },
                () if held > 0 => DropFolderStatus::Holding { count: held },
                () => DropFolderStatus::UpToDate,
            }
        };
        let with_status = |f: &DropFolder| DropFolder {
            status: status(f),
            ..f.clone()
        };
        list.iter().map(with_status).collect()
    }

    /// Runs `f` and tells the UI if that changed a folder's status.
    fn refresh<T>(&self, f: impl FnOnce() -> T) -> T {
        let before = self.list();
        let out = f();
        let after = self.list();
        if after != before {
            self.events.emit(CoreEvent::DropFolders(after));
        }
        out
    }

    /// Counts the files the Outbox keeps for each folder.
    pub(crate) fn outbox_changed(&self, entries: &[OutboxEntry]) {
        let mut held = HashMap::new();
        for e in entries {
            if let Some(id) = &e.drop_folder {
                *held.entry(id.clone()).or_default() += e.items.len() as u32;
            }
        }
        self.refresh(|| *lock(&self.holding) = held);
    }

    /// Changes the list, saves it and tells the UI; nothing changes if saving fails.
    fn change(&self, f: impl FnOnce(&mut Vec<DropFolder>) -> Result<()>) -> Result<()> {
        let mut list = lock(&self.list);
        let mut next = list.clone();
        f(&mut next)?;
        save_json(self.storage.as_ref(), KEY, &next)?;
        *list = next;
        self.events.emit(CoreEvent::DropFolders(self.view(&list)));
        Ok(())
    }

    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    /// What the Drop folder `id` has sent; `None` before its first record.
    pub(crate) fn sent(&self, id: &str) -> Option<SentRecord> {
        lock(&self.sent).get(id).cloned()
    }

    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    /// Keeps `record` for the folder `id`, dropping records of removed folders.
    pub(crate) fn save_sent(&self, id: &str, record: SentRecord) -> Result<()> {
        let ids: Vec<String> = lock(&self.list).iter().map(|f| f.id.clone()).collect();
        let mut sent = lock(&self.sent);
        sent.insert(id.to_owned(), record);
        sent.retain(|id, _| ids.contains(id));
        save_json(self.storage.as_ref(), SENT_KEY, &*sent)
    }

    /// How a send from the Drop folder `id` names it; `None` once removed.
    pub(crate) fn tag(&self, id: &str) -> Option<DropTag> {
        lock(&self.list)
            .iter()
            .find(|f| f.id == id)
            .map(DropFolder::tag)
    }

    /// Whether its receiver said no or its owner paused it, so nothing goes.
    pub(crate) fn is_stopped(&self, id: &str) -> bool {
        lock(&self.list)
            .iter()
            .any(|f| f.id == id && (f.declined || f.paused))
    }

    fn edit(&self, id: &str, f: impl FnOnce(&mut DropFolder)) -> Result<()> {
        self.change(|list| {
            let folder = list
                .iter_mut()
                .find(|f| f.id == id)
                .ok_or_else(|| CoreError::not_found("drop folder"))?;
            f(folder);
            Ok(())
        })
    }

    pub(crate) fn set_declined(&self, id: &str, declined: bool) -> Result<()> {
        self.edit(id, |f| f.declined = declined)
    }

    pub(crate) fn set_paused(&self, id: &str, paused: bool) -> Result<()> {
        self.edit(id, |f| f.paused = paused)
    }

    pub(crate) fn pending(&self) -> Vec<PendingDropFile> {
        lock(&self.pending).clone()
    }

    /// Changes the waiting files and, if that changed them, tells the UI.
    fn pending_change<T>(&self, f: impl FnOnce(&mut Vec<PendingDropFile>) -> T) -> T {
        // `refresh` locks `list` before `pending`, so `pending` is unlocked by then.
        self.refresh(|| {
            let mut pending = lock(&self.pending);
            let before = pending.clone();
            let out = f(&mut pending);
            if *pending != before {
                self.events
                    .emit(CoreEvent::DropFolderPending(pending.clone()));
            }
            out
        })
    }

    /// Skips a waiting file: it stays in the folder, and goes again only once edited.
    pub(crate) fn unsend(&self, folder: &str, path: &str) -> Result<()> {
        self.pending_change(|pending| {
            let before = pending.len();
            pending.retain(|p| !(p.folder == folder && p.path == path));
            if pending.len() == before {
                return Err(CoreError::not_found("waiting file"));
            }
            Ok(())
        })
    }

    pub(crate) fn remove(&self, id: &str) -> Result<()> {
        self.change(|list| {
            let before = list.len();
            list.retain(|f| f.id != id);
            if list.len() == before {
                return Err(CoreError::not_found("drop folder"));
            }
            Ok(())
        })
    }

    /// A forgotten Contact's Drop folders go with it.
    pub(crate) fn forget_contact(&self, contact: &ContactId) -> Result<()> {
        if lock(&self.list).iter().all(|f| &f.contact != contact) {
            return Ok(());
        }
        self.change(|list| {
            list.retain(|f| &f.contact != contact);
            Ok(())
        })
    }
}

impl Inner {
    /// Watches `path` from now on; files already in it stay unsent.
    pub(crate) fn add_drop_folder(&self, contact: &ContactId, path: String) -> Result<DropFolder> {
        if cfg!(target_family = "wasm") || self.platform.device_kind() != DeviceKind::Computer {
            return Err(CoreError::invalid("only desktops have Drop folders"));
        }
        self.usable_contact(contact)?;
        if !std::path::Path::new(&path).is_dir() {
            return Err(CoreError::invalid("that folder isn't there"));
        }
        let folder = DropFolder {
            id: TransferId::random().0,
            path,
            contact: contact.clone(),
            declined: false,
            paused: false,
            status: DropFolderStatus::UpToDate,
        };
        self.drop_folders.change(|list| {
            list.push(folder.clone());
            Ok(())
        })?;
        // What is there now counts as sent, so only later files go.
        #[cfg(not(target_family = "wasm"))]
        if let Some(files) = watch::scan(std::path::Path::new(&folder.path))
            && let Err(e) = self
                .drop_folders
                .save_sent(&folder.id, watch::baseline(files))
        {
            // The watcher starts from what it finds then instead.
            tracing::warn!("couldn't keep a Drop folder's record: {e}");
        }
        Ok(folder)
    }

    /// Where a send tagged `tag` from `contact` saves unasked, if this device
    /// said yes to that Drop folder.
    pub(crate) fn accepted_drop_folder(
        &self,
        contact: &Contact,
        tag: &DropTag,
    ) -> Option<ReceiveSink> {
        if contact.blocked || tag.id.is_empty() {
            return None;
        }
        let accepted = contact
            .accepted_drop_folders
            .iter()
            .find(|a| a.id == tag.id)?;
        Some(accepted.save_to.clone())
    }

    /// Remembers a yes to `contact`'s Drop folder `tag`, saving into `save_to`.
    pub(crate) fn accept_drop_folder(
        &self,
        contact: &ContactId,
        tag: DropTag,
        save_to: ReceiveSink,
    ) {
        if tag.id.is_empty() {
            return;
        }
        let saved = self.contacts.update(contact, |c| {
            c.accepted_drop_folders.retain(|a| a.id != tag.id);
            c.accepted_drop_folders.push(AcceptedDropFolder {
                id: tag.id,
                name: tag.name,
                save_to,
            });
        });
        if let Err(e) = saved {
            tracing::warn!("couldn't keep a Drop folder's yes: {e}");
        }
    }

    /// Stops accepting `contact`'s Drop folder `id`: its next send asks again.
    pub(crate) fn stop_drop_folder(&self, contact: &ContactId, id: &str) -> Result<()> {
        let mut removed = false;
        self.contacts.update(contact, |c| {
            let before = c.accepted_drop_folders.len();
            c.accepted_drop_folders.retain(|a| a.id != id);
            removed = c.accepted_drop_folders.len() != before;
        })?;
        if !removed {
            return Err(CoreError::not_found("drop folder"));
        }
        Ok(())
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) use watch::run;

#[cfg(not(target_family = "wasm"))]
mod watch {
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::Weak;
    use std::time::{Duration, Instant, SystemTime};

    use super::{PendingDropFile, Sent, SentRecord};
    use crate::Inner;

    /// How long a file's size and modified time must hold before it goes.
    const SETTLE: Duration = Duration::from_millis(if cfg!(test) { 800 } else { 3000 });
    const TICK: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 1000 });
    /// How long a new file waits, so it can be unsent.
    const UNSEND: Duration = Duration::from_millis(if cfg!(test) { 1500 } else { 10_000 });

    type Stamp = (u64, SystemTime);

    struct Watched {
        /// Each file as it was last sent, or when watching began.
        sent: SentRecord,
        /// `sent` as last kept in storage, without the files still waiting;
        /// `None` until kept once, so a new starting record is always saved.
        saved: Option<SentRecord>,
        /// Files changed since, with when their current stamp was first seen.
        changing: HashMap<PathBuf, (Stamp, Instant)>,
        /// New files waiting out [`UNSEND`].
        waiting: HashMap<PathBuf, Waiting>,
    }

    struct Waiting {
        /// When it goes.
        at: Instant,
        /// Its record entry before, put back if it doesn't go.
        before: Option<Sent>,
        /// Shown in the UI's list, from which Unsend takes it.
        listed: bool,
    }

    impl Watched {
        /// `sent` without the files still waiting, so they go after a restart.
        fn to_keep(&self) -> SentRecord {
            let mut keep = self.sent.clone();
            for (path, w) in &self.waiting {
                put_back(&mut keep, path, w.before.clone());
            }
            keep
        }
    }

    fn put_back(record: &mut SentRecord, path: &Path, before: Option<Sent>) {
        match before {
            Some(entry) => record.insert(path.to_owned(), entry),
            None => record.remove(path),
        };
    }

    fn lossy(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// Polls every Drop folder, and sends what settled in one tick as one send.
    // shortcut: polling, not OS file events; fine for a handful of folders,
    // move to a watcher crate if folders hold thousands of files.
    pub(crate) async fn run(inner: Weak<Inner>) {
        let mut watched: HashMap<String, Watched> = HashMap::new();
        loop {
            tokio::time::sleep(TICK).await;
            let Some(inner) = inner.upgrade() else { return };
            let folders = inner.drop_folders.list();
            watched.retain(|id, _| folders.iter().any(|f| &f.id == id));
            (inner.drop_folders).pending_change(|pending| {
                pending.retain(|p| folders.iter().any(|f| f.id == p.folder));
            });
            // Paused ones keep their state, so files saved meanwhile go on resume.
            for folder in folders {
                if folder.declined || folder.paused {
                    // Waiting files restart their delay on resume, so they can
                    // still be unsent once their notice shows again.
                    if let Some(state) = watched.get_mut(&folder.id) {
                        let at = Instant::now() + UNSEND;
                        state.waiting.values_mut().for_each(|w| w.at = at);
                    }
                    continue;
                }
                // An unreadable folder (a drive unplugged) waits until it is back.
                let path = PathBuf::from(&folder.path);
                let scanned = tokio::task::spawn_blocking(move || scan(&path)).await;
                let Some(files) = scanned.ok().flatten() else {
                    continue;
                };
                // From the kept record, so files saved while Waft was closed go now.
                let state = watched.entry(folder.id.clone()).or_insert_with(|| {
                    let saved = inner.drop_folders.sent(&folder.id);
                    // A folder added before records were kept: start from now.
                    let sent = saved.clone().unwrap_or_else(|| baseline(files.clone()));
                    Watched {
                        saved,
                        sent,
                        changing: HashMap::new(),
                        waiting: HashMap::new(),
                    }
                });
                let present: HashSet<PathBuf> = files.keys().cloned().collect();
                let ready = settled(state, files, Instant::now());
                let before = state.sent.clone();
                if !ready.is_empty() {
                    // Hashing reads whole files, so it runs off the async threads.
                    // Only changed files get here: an unchanged stamp skips hashing.
                    let hashed = tokio::task::spawn_blocking(move || {
                        ready
                            .into_iter()
                            .filter_map(|(path, stamp)| Some((hash(&path)?, path, stamp)))
                            .collect()
                    })
                    .await
                    .unwrap_or_default();
                    let now = Instant::now();
                    for path in record(&mut state.sent, hashed, &present) {
                        let path = PathBuf::from(path);
                        // Edited while waiting: it waits again from now.
                        let at = now + UNSEND;
                        match state.waiting.get_mut(&path) {
                            Some(w) => w.at = at,
                            None => {
                                let before = before.get(&path).cloned();
                                let listed = false;
                                state.waiting.insert(path, Waiting { at, before, listed });
                            }
                        }
                    }
                }
                forget_deleted(state, &present);
                if let Some(due) = due(&inner, &folder.id, state, &present) {
                    // Awaited here, not spawned: the record is kept only once the
                    // send is started or queued. Import time delays the next scan.
                    let to = vec![crate::Recipient::Contact {
                        id: folder.contact.clone(),
                    }];
                    let paths = due.iter().map(|(path, _)| lossy(path)).collect();
                    let sent = match inner.describe(paths).await {
                        Ok(items) => inner
                            .send_or_queue(items, to, Some(folder.tag()), None)
                            .await
                            .map(drop),
                        Err(e) => Err(e),
                    };
                    if let Err(e) = sent {
                        // Unrecorded, so the files settle and go again later.
                        tracing::warn!("drop folder send: {e}");
                        for (path, entry) in due {
                            put_back(&mut state.sent, &path, entry);
                        }
                    }
                }
                let keep = state.to_keep();
                if state.saved.as_ref() != Some(&keep) {
                    match inner.drop_folders.save_sent(&folder.id, keep.clone()) {
                        Ok(()) => state.saved = Some(keep),
                        Err(e) => tracing::warn!("couldn't keep a Drop folder's record: {e}"),
                    }
                }
            }
        }
    }

    /// Lists the folder's new waiting files for the UI, and takes those whose
    /// delay is over; unsent and deleted ones stop waiting. `None` when none
    /// is due.
    fn due(
        inner: &Inner,
        folder: &str,
        state: &mut Watched,
        present: &HashSet<PathBuf>,
    ) -> Option<Vec<(PathBuf, Option<Sent>)>> {
        let now = Instant::now();
        let waiting = &mut state.waiting;
        let changing = &state.changing;
        let mut due = Vec::new();
        inner.drop_folders.pending_change(|pending| {
            let listed: HashSet<String> = (pending.iter())
                .filter(|p| p.folder == folder)
                .map(|p| p.path.clone())
                .collect();
            // Unsent once off the list: its record stays, so it goes again
            // only once edited.
            waiting.retain(|path, w| {
                present.contains(path) && (!w.listed || listed.contains(&lossy(path)))
            });
            for (path, w) in waiting.iter_mut().filter(|(_, w)| !w.listed) {
                w.listed = true;
                pending.push(PendingDropFile {
                    folder: folder.to_owned(),
                    path: lossy(path),
                    name: path
                        .file_name()
                        .map_or_else(|| lossy(path), |n| n.to_string_lossy().into_owned()),
                });
            }
            waiting.retain(|path, w| {
                // Changing again since it settled (a write that paused): it
                // goes once it settles again, not half-written.
                let go = w.at <= now && !changing.contains_key(path);
                if go {
                    due.push((path.clone(), w.before.take()));
                }
                !go
            });
            pending.retain(|p| p.folder != folder || waiting.contains_key(Path::new(&p.path)));
        });
        (!due.is_empty()).then_some(due)
    }

    /// The files whose stamp differs from the record and has held for [`SETTLE`].
    fn settled(
        state: &mut Watched,
        files: HashMap<PathBuf, Stamp>,
        now: Instant,
    ) -> Vec<(PathBuf, Stamp)> {
        state.changing.retain(|path, _| files.contains_key(path));
        let mut ready = Vec::new();
        for (path, stamp) in files {
            if state.sent.get(&path).map(|s| (s.size, s.modified)) == Some(stamp) {
                state.changing.remove(&path);
                continue;
            }
            match state.changing.get(&path) {
                Some((last, since)) if *last == stamp => {
                    if now.duration_since(*since) >= SETTLE {
                        state.changing.remove(&path);
                        ready.push((path, stamp));
                    }
                }
                _ => {
                    state.changing.insert(path, (stamp, now));
                }
            }
        }
        ready
    }

    /// Records the `hashed` files as sent, and returns those whose content the
    /// receiver doesn't have: not the same bytes saved again, nor a sent file
    /// renamed or moved (one no longer `present` under its old name).
    fn record(
        sent: &mut SentRecord,
        hashed: Vec<(String, PathBuf, Stamp)>,
        present: &HashSet<PathBuf>,
    ) -> Vec<String> {
        let mut new = Vec::new();
        for (hash, path, (size, modified)) in hashed {
            let same = sent
                .get(&path)
                .is_some_and(|s| s.hash.as_ref() == Some(&hash));
            let moved = sent
                .iter()
                .find(|(p, s)| {
                    **p != path && !present.contains(*p) && s.hash.as_ref() == Some(&hash)
                })
                .map(|(p, _)| p.clone());
            if let Some(old) = &moved {
                sent.remove(old);
            }
            if !same && moved.is_none() {
                new.push(path.to_string_lossy().into_owned());
            }
            let hash = Some(hash);
            sent.insert(
                path,
                Sent {
                    size,
                    modified,
                    hash,
                },
            );
        }
        new
    }

    /// Drops records of files no longer in the folder once nothing is settling:
    /// a rename still matches its old entry within its settle window, but the
    /// same bytes saved long after a delete go again, and the record stays small.
    fn forget_deleted(state: &mut Watched, present: &HashSet<PathBuf>) {
        if state.changing.is_empty() {
            state.sent.retain(|path, _| present.contains(path));
        }
    }

    /// The file's blake3 hash; `None` if it can't be read.
    fn hash(path: &Path) -> Option<String> {
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(std::fs::File::open(path).ok()?).ok()?;
        Some(hasher.finalize().to_hex().to_string())
    }

    /// `files` as found when watching began: they count as sent, unhashed.
    pub(super) fn baseline(files: HashMap<PathBuf, Stamp>) -> SentRecord {
        files
            .into_iter()
            .map(|(path, (size, modified))| {
                let hash = None;
                (
                    path,
                    Sent {
                        size,
                        modified,
                        hash,
                    },
                )
            })
            .collect()
    }

    /// The folder's own files (not subfolders), skipping hidden, lock and
    /// part-downloaded ones. `None` when it can't be read.
    pub(super) fn scan(dir: &Path) -> Option<HashMap<PathBuf, Stamp>> {
        let mut files = HashMap::new();
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let partial = [".crdownload", ".part", ".partial", ".download", ".tmp"]
                .iter()
                .any(|ext| name.to_lowercase().ends_with(ext));
            if name.starts_with('.') || name.starts_with("~$") || partial {
                continue;
            }
            // A link (or junction) could point anywhere: skipped, as a send's
            // own folders skip them (#483).
            if std::fs::symlink_metadata(entry.path()).is_ok_and(|m| m.file_type().is_symlink()) {
                continue;
            }
            // Not entry.metadata(): on Windows the directory entry's size and
            // time lag behind a file still open for writing.
            let Ok(meta) = std::fs::metadata(entry.path()) else {
                continue;
            };
            if meta.is_file() {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                files.insert(entry.path(), (meta.len(), modified));
            }
        }
        Some(files)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A link in a Drop folder isn't sent: it could point anywhere (#483).
        #[cfg(unix)]
        #[test]
        fn a_scan_skips_links() {
            let outside = tempfile::tempdir().unwrap();
            let folder = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("secret.txt"), b"x").unwrap();
            std::fs::write(folder.path().join("mine.txt"), b"y").unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("secret.txt"),
                folder.path().join("link.txt"),
            )
            .unwrap();
            let files = scan(folder.path()).unwrap();
            assert_eq!(files.len(), 1);
            assert!(files.contains_key(&folder.path().join("mine.txt")));
        }

        #[test]
        fn a_file_goes_once_its_stamp_holds() {
            let path = PathBuf::from("a.txt");
            let t0 = Instant::now();
            let mut state = Watched {
                sent: SentRecord::new(),
                saved: None,
                changing: HashMap::new(),
                waiting: HashMap::new(),
            };
            let stamp = |size| HashMap::from([(path.clone(), (size, SystemTime::UNIX_EPOCH))]);
            assert!(settled(&mut state, stamp(1), t0).is_empty(), "new: wait");
            assert!(
                settled(&mut state, stamp(2), t0 + SETTLE).is_empty(),
                "grew: wait again"
            );
            let ready = settled(&mut state, stamp(2), t0 + SETTLE * 2);
            assert_eq!(ready, vec![(path.clone(), (2, SystemTime::UNIX_EPOCH))]);
            let present = HashSet::from([path.clone()]);
            let hashed = vec![("h".to_owned(), path.clone(), ready[0].1)];
            assert_eq!(record(&mut state.sent, hashed, &present), ["a.txt"]);
            assert!(
                settled(&mut state, stamp(2), t0 + SETTLE * 4).is_empty(),
                "sent once, and an unchanged stamp isn't hashed again"
            );
        }

        #[test]
        fn the_same_bytes_under_a_new_name_or_stamp_dont_go_again() {
            let (a, b, t) = (
                PathBuf::from("a"),
                PathBuf::from("b"),
                SystemTime::UNIX_EPOCH,
            );
            let mut sent = SentRecord::new();
            let one = |h: &str, p: &PathBuf| vec![(h.to_owned(), p.clone(), (1, t))];
            assert_eq!(
                record(&mut sent, one("x", &a), &HashSet::from([a.clone()])),
                ["a"]
            );
            // Saved again unchanged: nothing goes.
            assert!(record(&mut sent, one("x", &a), &HashSet::from([a.clone()])).is_empty());
            // Renamed a -> b: nothing goes, and the record follows the name.
            assert!(record(&mut sent, one("x", &b), &HashSet::from([b.clone()])).is_empty());
            assert!(sent.contains_key(&b) && !sent.contains_key(&a));
            // A copy beside the original is a new file.
            let both = HashSet::from([a.clone(), b.clone()]);
            assert_eq!(record(&mut sent, one("x", &a), &both), ["a"]);
            // Edited: the new version goes.
            assert_eq!(record(&mut sent, one("y", &a), &both), ["a"]);
            // Both deleted, then the same bytes saved much later: they go again.
            let mut state = Watched {
                sent,
                saved: None,
                changing: HashMap::new(),
                waiting: HashMap::new(),
            };
            forget_deleted(&mut state, &HashSet::new());
            assert!(state.sent.is_empty(), "deleted files drop out");
            let c = PathBuf::from("c");
            assert_eq!(
                record(&mut state.sent, one("x", &c), &HashSet::from([c.clone()])),
                ["c"]
            );
        }

        #[test]
        fn a_deleted_file_is_kept_while_a_rename_may_still_be_settling() {
            let (a, b) = (PathBuf::from("a"), PathBuf::from("b"));
            let stamp = (1, SystemTime::UNIX_EPOCH);
            let mut state = Watched {
                sent: SentRecord::new(),
                changing: HashMap::from([(b.clone(), (stamp, Instant::now()))]),
                saved: None,
                waiting: HashMap::new(),
            };
            record(
                &mut state.sent,
                vec![("x".to_owned(), a.clone(), stamp)],
                &HashSet::from([a.clone()]),
            );
            forget_deleted(&mut state, &HashSet::from([b.clone()]));
            assert!(state.sent.contains_key(&a), "b may be a renamed a");
        }
    }
}
