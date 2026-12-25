//! The two seams where the core meets the device: [`Platform`] and [`Storage`].
//!
//! Adapters: desktop and Android live in `src-tauri`, the browser in `waft-web`,
//! iOS later. [`MemoryStorage`] and [`FileStorage`] are provided here.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use specta::Type;

pub use n0_future::boxed::BoxFuture;

use crate::error::{CoreError, Result};
use crate::notify::{ContentSummary, TransferPeer};
use crate::pairing::PairRequestId;
use crate::transfer::{ItemSource, QuestionId, RecipientResult, SendItem, TransferId};

/// What sort of device this is, so others can show a phone apart from a laptop.
/// Sent in the profile; a kind this version doesn't know reads as `Computer`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
    Phone,
    Tablet,
    Browser,
    // `other` must be the last variant.
    #[default]
    #[serde(other)]
    Computer,
}

/// What the core needs from the operating system, apart from persistence.
pub trait Platform: Send + Sync {
    /// The name this device shows before the user picks one ("Ayoub's laptop").
    fn default_device_name(&self) -> String;

    /// What this device announces itself as.
    fn device_kind(&self) -> DeviceKind {
        DeviceKind::Computer
    }

    /// No screen to ask on (the headless holder): a pairing through this
    /// device's own invite link is accepted, and its device asked to join My
    /// devices; every other pairing is refused.
    fn headless(&self) -> bool {
        false
    }

    /// Reads a secret (the device key) from the OS secret store.
    fn load_secret(&self, name: &str) -> Result<Option<Vec<u8>>>;

    /// Writes a secret to the OS secret store.
    fn store_secret(&self, name: &str, secret: &[u8]) -> Result<()>;

    /// Shows a system notification. Best effort: failures are the adapter's to log.
    fn notify(&self, notification: Notification);

    /// Whether a notification shown can be taken away again. Where it can't
    /// (Windows), each question is shown once, not again each time the
    /// user leaves the app.
    fn can_close_notifications(&self) -> bool {
        true
    }

    /// Asks the OS to keep the app running (Android foreground service, wake lock)
    /// while `active` is true. The core calls it when transfers start and end.
    fn keep_alive(&self, active: bool);

    /// Opens an item to send. The default reads `ItemSource::Path` from the
    /// filesystem; Android maps content URIs and lists picked folders, the
    /// browser its `File` and folder handles.
    fn read_item(&self, source: ItemSource) -> BoxFuture<Result<ItemData>> {
        Box::pin(async move {
            match source {
                ItemSource::Path { path } => Ok(ItemData::Path(path.into())),
                // The core reads pasted text itself; it never comes here.
                ItemSource::Browser { .. } | ItemSource::Text { .. } => {
                    Err(CoreError::unimplemented("browser files"))
                }
            }
        })
    }

    /// The destination of a receive into `folder` when the core can't write it
    /// as a path: the page in the browser (`folder` is `None`: its picked
    /// folder or a download), or a folder only Android's storage APIs reach
    /// (Downloads, a picked tree). `None` lets the core write `folder` itself
    /// (desktop). `files` is how many files the receive saves.
    fn receive_sink(
        &self,
        folder: Option<String>,
        files: usize,
    ) -> BoxFuture<Result<Option<Box<dyn FileSink>>>> {
        let _ = (folder, files);
        Box::pin(async { Ok(None) })
    }

    /// Whether a VPN sends this device's local network traffic through its
    /// tunnel (it routes everything, or the Wi-Fi's own subnet), so nothing on
    /// the LAN hears this device's multicast. Android can tell; others say no.
    fn vpn_takes_lan(&self) -> bool {
        false
    }

    /// A private directory for the blob store, so partial downloads survive a
    /// restart. `None` keeps blobs in memory.
    fn data_dir(&self) -> Option<PathBuf> {
        None
    }

    /// Free disk space where `data_dir` is, in bytes; `None` when unknown.
    /// Caps the holder's storage limit.
    fn free_space(&self) -> Option<u64> {
        None
    }

    /// Where `DownloadDir::Default` points.
    fn download_dir(&self) -> Option<PathBuf> {
        None
    }

    /// The push ID that wakes this device when it's closed (ADR 0016):
    /// Android with Play Services; `None` where push can't wake it.
    fn push_id(&self) -> Option<String> {
        None
    }

    /// Asks api.usewaft.app to wake the device behind a Contact's push ID.
    /// Best effort, without waiting: failures are the adapter's to log.
    fn wake(&self, push_id: String) {
        let _ = push_id;
    }

    /// Whether `wake` sends anything; without it a send doesn't wait for a
    /// wake before a holder takes it (the browser, ADR 0016).
    fn can_wake(&self) -> bool {
        false
    }
}

/// An item opened for sending.
#[derive(Debug)]
pub enum ItemData {
    /// A file, or a folder sent with everything inside it. The core may serve
    /// it in place, so the path must stay valid while the send runs.
    Path(PathBuf),
    /// An open file the core copies in (an Android content URI's descriptor).
    #[cfg(not(target_family = "wasm"))]
    File(std::fs::File),
    /// The whole item in memory.
    Bytes(Vec<u8>),
    /// The item read a chunk at a time (a browser `File`'s stream), so it is
    /// never held twice. The reader stops when the receiver is dropped.
    Chunks {
        size: u64,
        chunks: tokio::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    },
    /// A folder only the platform can list (an Android tree, a browser
    /// folder): its name and its files, named by their path inside it
    /// ("sub/a.jpg"). The core opens each file in turn through `read_item`.
    Folder { name: String, files: Vec<SendItem> },
}

/// Received files on their way into a destination the host writes (the page,
/// an Android folder), one file at a time and in chunks, so a big file never
/// has to fit in memory. Paths use `/` and stay inside the sink. The core
/// decides what a taken name becomes (`transfer::target`).
pub trait FileSink: Send + Sync {
    /// Whether a file is already there, so the core can ask keep both or replace.
    fn exists(&self, path: String) -> BoxFuture<Result<bool>>;
    /// Starts the file at `path`, replacing any file there once it closes.
    fn open(&self, path: String) -> BoxFuture<Result<()>>;
    /// Appends the next piece of the open file.
    fn write_chunk(&self, data: Vec<u8>) -> BoxFuture<Result<()>>;
    /// The open file is complete. Returns where it is, when the host can show
    /// it. On an error it stays open, for `abort` or `keep`.
    fn close(&self) -> BoxFuture<Result<Option<String>>>;
    /// The receive failed: drop the open file, leaving nothing half-written.
    fn abort(&self) -> BoxFuture<Result<()>>;
    /// The open file closes as `path` instead: something took its name since
    /// it was opened. Asked only of a destination with a folder.
    fn rename(&self, _path: String) -> BoxFuture<Result<()>> {
        Box::pin(async { Err(CoreError::unimplemented("renaming a file being received")) })
    }
    /// Called once after the last file (closes a zip, for example).
    fn finish(&self) -> BoxFuture<Result<()>>;
    /// Where finished receive `id` is, when the files' `close` can't say: the
    /// page's folder or the file picked there. `None` when nothing confirms a
    /// save, as for a download the page only asked its browser for.
    fn landed(&self, _id: &TransferId) -> BoxFuture<Option<String>> {
        Box::pin(async { None })
    }

    /// Whether a cut-off file can wait unpublished for a later receive to
    /// carry on ([`resume`](Self::resume), [`keep`](Self::keep)). When it
    /// can, the core opens every file through `resume`, never `open`.
    fn can_resume(&self) -> bool {
        false
    }
    /// Opens the file at `path` like `open`, carrying on the unpublished part
    /// `kept` names (a handle this returned before) when that is still there;
    /// else starts afresh. Returns the bytes the file already holds and the
    /// open part's handle.
    fn resume(&self, _path: String, _kept: Option<String>) -> BoxFuture<Result<(u64, String)>> {
        Box::pin(async { Err(CoreError::unimplemented("carrying on a received file")) })
    }
    /// The receive stopped but the same files may come again: close the open
    /// file unpublished, keeping what it holds for `resume`.
    fn keep(&self) -> BoxFuture<Result<()>> {
        self.abort()
    }
    /// Everything the open file holds, from its start: the core checks one
    /// that carried on whole before it is published. An error starts it afresh.
    fn written(&self) -> BoxFuture<Result<Box<dyn std::io::Read + Send>>> {
        Box::pin(async { Err(CoreError::unimplemented("reading a received file back")) })
    }
    /// Deletes the unpublished part `kept` names, when no file is open on it.
    fn discard(&self, _kept: String) -> BoxFuture<Result<()>> {
        Box::pin(async { Ok(()) })
    }
    /// The file already at `path`, opened for reading, so the core can tell
    /// whether an arriving file is the same one. `None` when the host can't
    /// read it back: the core then asks keep both or replace as usual.
    fn existing(&self, _path: String) -> BoxFuture<Result<Option<Existing>>> {
        Box::pin(async { Ok(None) })
    }
}

/// A file already in a receive's destination, opened to compare its bytes.
pub struct Existing {
    /// Where it is, as `FileSink::close` would say.
    pub at: String,
    pub len: u64,
    pub bytes: Box<dyn std::io::Read + Send>,
}

/// A notification the core asks the platform to show: a message key and its
/// parameters. Each shell words it with the UI's strings (`notify.*`).
/// With `Settings::notify_private` every name in it is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "key", rename_all = "camelCase")]
pub enum Notification {
    /// A stricter privacy setting withdraws queued and visible notices.
    Clear,
    /// `id` and `question` let the notification answer it (`Core::answer_question`).
    IncomingOffer {
        id: TransferId,
        question: QuestionId,
        from: TransferPeer,
        content: ContentSummary,
        /// A held send for another of my devices, by name: "Take it here instead?".
        #[serde(rename = "insteadOf")]
        instead_of: Option<String>,
        /// The sender's Drop folder it comes from: accepting lets its later
        /// sends arrive unasked, so the notification sends the user to the app.
        #[serde(rename = "dropFolder")]
        drop_folder: Option<String>,
    },
    /// `id`'s offer was declined; its notification offers Undo
    /// (`Core::answer_question`) until the sender is told.
    OfferDeclined {
        id: TransferId,
        question: QuestionId,
    },
    /// `id`'s notification has nothing left to do: if still shown, it goes.
    OfferClosed {
        id: TransferId,
    },
    /// `id`'s receive waits on keep both or replace (`Core::answer_question`)
    /// for `names`. `from` is the sender as its offer named it, `None`
    /// when unknown. `OfferClosed` takes it away once answered.
    ReceiveConflict {
        id: TransferId,
        question: QuestionId,
        from: Option<TransferPeer>,
        content: ContentSummary,
        names: Vec<String>,
    },
    /// `PairClosed` takes it away.
    PairRequest {
        id: PairRequestId,
        name: String,
    },
    /// `id`'s pair request was answered, expired or withdrawn: its notification goes.
    PairClosed {
        id: PairRequestId,
    },
    /// An existing contact wants to join My devices. Answer only in People.
    MyDeviceRequest {
        id: crate::ContactId,
        name: String,
    },
    MyDeviceClosed {
        id: crate::ContactId,
    },
    /// `from` is `None` for a link or code, which doesn't say who shared it.
    /// Several from one contact or device share a notification: `alert` is the
    /// first one's id, which its notification keeps; `content` sums them up.
    Received {
        id: TransferId,
        alert: TransferId,
        /// It was saved where the shell can show it (its History row's `saved_to`).
        saved: bool,
        from: Option<TransferPeer>,
        content: ContentSummary,
        /// Every file was already here, byte for byte, so none was saved again.
        #[serde(rename = "alreadyHere")]
        already_here: bool,
    },
    /// A send started away from Waft's screens (`Core::send_announced`), which
    /// its notification can cancel. Its end replaces it, or `OfferClosed`.
    Sending {
        /// The transfer's id, or its Outbox entry's when `queued`.
        id: TransferId,
        to: Option<TransferPeer>,
        content: ContentSummary,
        /// The contact is offline: it goes once they are online.
        queued: bool,
        /// Another program asked for it, not the user in Waft.
        #[serde(rename = "byApp")]
        by_app: bool,
    },
    /// `to` is `None` for a link or code, and for a send to several. Every
    /// recipient's device confirmed it saved it all. `alert` as in `Received`.
    Sent {
        id: TransferId,
        alert: TransferId,
        to: Option<TransferPeer>,
        content: ContentSummary,
    },
    /// A send ended in any other way than all delivered or all failed;
    /// `results` says how it stands with each recipient. `to` as in `Sent`.
    SendEnded {
        id: TransferId,
        to: Option<TransferPeer>,
        content: ContentSummary,
        results: Vec<RecipientResult>,
        /// What the notification can do about it (`Core::act_on_send`).
        action: Option<SendAction>,
    },
    TransferFailed {
        id: TransferId,
        /// `None` under private wording: a reason can name a file.
        error: Option<CoreError>,
        /// The other side, `None` as in `Received` and `Sent`.
        peer: Option<TransferPeer>,
        /// A send can fail even when History offers no further action.
        sending: bool,
        action: Option<SendAction>,
    },
}

/// What one tap does about a send that ended badly for someone, without a
/// word about second copies or a choice between people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SendAction {
    /// `Core::retry_failed`, for everyone it goes to.
    RetryFailed,
    /// `Core::check_delivery`, for everyone it may have reached.
    Check,
    /// `Core::resend`, to the only one it was for.
    SendAgain,
}

/// Small key-value persistence for the core's own state (settings, contacts,
/// history, outbox). Values are JSON documents.
pub trait Storage: Send + Sync {
    fn load(&self, key: &str) -> Result<Option<String>>;
    fn save(&self, key: &str, value: &str) -> Result<()>;
}

/// Keeps everything in memory. For tests and for browsers without storage.
#[derive(Debug, Default)]
pub struct MemoryStorage {
    #[cfg(test)]
    pub(crate) fail_saves: Mutex<Option<(&'static str, usize)>>,
    values: Mutex<HashMap<String, String>>,
}

#[cfg(test)]
impl MemoryStorage {
    /// A crash leaves exactly these writes, even if shutdown records more.
    pub(crate) fn snapshot(&self) -> Self {
        Self {
            values: Mutex::new(lock(&self.values).clone()),
            ..Self::default()
        }
    }
}

impl Storage for MemoryStorage {
    fn load(&self, key: &str) -> Result<Option<String>> {
        Ok(lock(&self.values).get(key).cloned())
    }

    fn save(&self, key: &str, value: &str) -> Result<()> {
        #[cfg(test)]
        if let Some((name, left)) = lock(&self.fail_saves).as_mut()
            && *name == key
            && *left > 0
        {
            *left -= 1;
            return Err(CoreError::storage("simulated write failure"));
        }
        lock(&self.values).insert(key.to_owned(), value.to_owned());
        Ok(())
    }
}

/// One JSON file per key in a directory. The native adapter.
#[cfg(not(target_family = "wasm"))]
#[derive(Debug)]
pub struct FileStorage {
    dir: std::path::PathBuf,
    /// Keys whose file exists but couldn't be read this session. The caller
    /// fell back to a default, so saving it would wipe the real file.
    unreadable: Mutex<std::collections::HashSet<String>>,
}

#[cfg(not(target_family = "wasm"))]
impl FileStorage {
    pub fn new(dir: impl Into<std::path::PathBuf>) -> Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(CoreError::storage)?;
        Ok(Self {
            dir,
            unreadable: Mutex::default(),
        })
    }

    fn path(&self, key: &str) -> Result<std::path::PathBuf> {
        let valid = !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(CoreError::storage(format!("bad storage key {key:?}")));
        }
        Ok(self.dir.join(format!("{key}.json")))
    }

    /// Those of `values` that nothing saved here mentions, so nothing needs
    /// them: a file or folder permission to give back (#726). An error when
    /// any document can't be read, as it may mention one.
    pub fn unmentioned(&self, mut values: Vec<String>) -> Result<Vec<String>> {
        for file in std::fs::read_dir(&self.dir).map_err(CoreError::storage)? {
            let path = file.map_err(CoreError::storage)?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let saved = std::fs::read_to_string(&path).map_err(CoreError::storage)?;
            values.retain(|value| {
                let json = serde_json::Value::from(value.as_str()).to_string();
                !saved.contains(json.trim_matches('"'))
            });
        }
        Ok(values)
    }
}

#[cfg(not(target_family = "wasm"))]
impl Storage for FileStorage {
    fn load(&self, key: &str) -> Result<Option<String>> {
        let path = self.path(key)?;
        // A virus scanner or another process can hold the file for a moment.
        let mut tries = 0;
        loop {
            match std::fs::read_to_string(&path) {
                Ok(value) => {
                    lock(&self.unreadable).remove(key);
                    return Ok(Some(value));
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(_) if tries < 4 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(25 << tries));
                }
                Err(err) => {
                    // Left where it is: a default saved over it would lose it.
                    lock(&self.unreadable).insert(key.to_owned());
                    return Err(CoreError::storage(err));
                }
            }
        }
    }

    fn save(&self, key: &str, value: &str) -> Result<()> {
        let path = self.path(key)?;
        if lock(&self.unreadable).contains(key) {
            return Err(CoreError::storage(format!(
                "{key} couldn't be read at start, so it is not overwritten"
            )));
        }
        // Write then rename so a crash never leaves a half-written file.
        let tmp = path.with_extension("json.tmp");
        let write = || {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(value.as_bytes())?;
            // On disk before the rename, or a power cut can leave an empty file.
            file.sync_all()
        };
        write().map_err(CoreError::storage)?;
        std::fs::rename(&tmp, &path).map_err(CoreError::storage)?;
        // The rename itself is durable only once the directory entry is.
        #[cfg(unix)]
        std::fs::File::open(&self.dir)
            .and_then(|dir| dir.sync_all())
            .map_err(CoreError::storage)?;
        Ok(())
    }
}

/// Where a document that couldn't be parsed is kept for recovery; the time in
/// the name keeps an earlier bad copy from being overwritten.
fn bad_key(key: &str) -> String {
    format!("{key}-bad-{}", crate::history::now_ms())
}

/// Loads a JSON document, falling back to `T::default()` when it is missing or
/// unreadable. An unparsable one is kept under [`bad_key`] first; an
/// unreadable one stays put, and [`FileStorage`] won't save over it.
pub(crate) fn load_json<T: serde::de::DeserializeOwned + Default>(
    storage: &dyn Storage,
    key: &str,
) -> T {
    load_json_or(storage, key, |_| T::default())
}

/// Keep the raw backup even when a caller can salvage individual records.
pub(crate) fn load_json_or<T: serde::de::DeserializeOwned + Default>(
    storage: &dyn Storage,
    key: &str,
    salvage: impl FnOnce(&str) -> T,
) -> T {
    // shortcut: the fallback is silent and one bad copy is kept per key; add a
    // diagnostics event when the core grows logging.
    let Some(raw) = storage.load(key).ok().flatten() else {
        return T::default();
    };
    serde_json::from_str(&raw).unwrap_or_else(|_| {
        let _ = storage.save(&bad_key(key), &raw);
        salvage(&raw)
    })
}

pub(crate) fn save_json<T: Serialize>(storage: &dyn Storage, key: &str, value: &T) -> Result<()> {
    let raw = serde_json::to_string(value).map_err(CoreError::storage)?;
    storage.save(key, &raw)
}

/// `N` random bytes from the OS. Every id and secret in the core comes from here.
pub(crate) fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    bytes
}

/// Locks a mutex, recovering the data if another thread panicked while holding it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_storage_round_trips_and_rejects_path_keys() {
        let dir = tempfile::tempdir().unwrap();
        let storage = FileStorage::new(dir.path()).unwrap();
        assert_eq!(storage.load("settings").unwrap(), None);
        storage.save("settings", "{\"a\":1}").unwrap();
        assert_eq!(
            storage.load("settings").unwrap().as_deref(),
            Some("{\"a\":1}")
        );
        assert!(storage.save("../escape", "x").is_err());
    }

    /// A folder's permission is needed by its own setting, and by each file in it.
    #[test]
    fn unmentioned_leaves_out_what_a_document_still_uses() {
        let dir = tempfile::tempdir().unwrap();
        let storage = FileStorage::new(dir.path()).unwrap();
        let picked = |id: &str| format!("content://docs/tree/primary%3A{id}");
        save_json(&storage, "settings", &picked("Waft")).unwrap();
        let received = format!("{}/document/a.jpg", picked("Photos"));
        save_json(&storage, "history", &vec![received]).unwrap();
        let all = ["Waft", "Old", "Photos"].map(picked).to_vec();
        assert_eq!(storage.unmentioned(all.clone()).unwrap(), [picked("Old")]);
        // Can't be read: anything may be in use.
        std::fs::write(dir.path().join("contacts.json"), [0xff]).unwrap();
        assert!(storage.unmentioned(all).is_err());
    }

    #[test]
    fn an_unparsable_document_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let storage = FileStorage::new(dir.path()).unwrap();
        storage.save("contacts", "{not json").unwrap();
        let loaded: HashMap<String, String> = load_json(&storage, "contacts");
        assert!(loaded.is_empty());
        save_json(&storage, "contacts", &loaded).unwrap();
        // A second bad copy doesn't overwrite the first.
        std::thread::sleep(std::time::Duration::from_millis(2));
        storage.save("contacts", "{also not json").unwrap();
        let _: HashMap<String, String> = load_json(&storage, "contacts");
        let mut kept: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("contacts-bad-"))
            .map(|name| std::fs::read_to_string(dir.path().join(name)).unwrap())
            .collect();
        kept.sort();
        assert_eq!(kept, ["{also not json", "{not json"]);
    }

    #[test]
    fn an_unreadable_document_is_left_alone_and_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let storage = FileStorage::new(dir.path()).unwrap();
        // A directory where the file should be: reading fails, but not with NotFound.
        std::fs::create_dir(dir.path().join("contacts.json")).unwrap();
        let loaded: HashMap<String, String> = load_json(&storage, "contacts");
        assert!(loaded.is_empty());
        assert!(save_json(&storage, "contacts", &loaded).is_err());
        assert!(dir.path().join("contacts.json").is_dir());
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 1, "nothing was moved aside or written");
    }
}
