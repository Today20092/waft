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
use crate::transfer::ItemSource;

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

    /// Reads a secret (the device key) from the OS secret store.
    fn load_secret(&self, name: &str) -> Result<Option<Vec<u8>>>;

    /// Writes a secret to the OS secret store.
    fn store_secret(&self, name: &str, secret: &[u8]) -> Result<()>;

    /// Shows a system notification. Best effort: failures are the adapter's to log.
    fn notify(&self, notification: Notification);

    /// Asks the OS to keep the app running (Android foreground service, wake lock)
    /// while `active` is true. The core calls it when transfers start and end.
    fn keep_alive(&self, active: bool);

    /// Opens an item to send. The default reads `ItemSource::Path` from the
    /// filesystem; Android maps content URIs, the browser its `File` handles.
    fn read_item(&self, source: ItemSource) -> BoxFuture<Result<ItemData>> {
        Box::pin(async move {
            match source {
                ItemSource::Path { path } => Ok(ItemData::Path(path.into())),
                ItemSource::Browser { .. } => Err(CoreError::unimplemented("browser files")),
            }
        })
    }

    /// Where a `ReceiveSink::Browser` receive writes: a picked folder or a download.
    fn create_sink(&self) -> BoxFuture<Result<Box<dyn FileSink>>> {
        Box::pin(async { Err(CoreError::unimplemented("saving in the browser")) })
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

    /// Where `DownloadDir::Default` points.
    fn download_dir(&self) -> Option<PathBuf> {
        None
    }

    /// Creates an unfinished file for `name` in `folder`, a place the core
    /// can't write itself (Android Downloads or a picked tree URI), and opens
    /// it for writing. `name` may hold `/` for files inside a sent folder.
    /// Returns the file and a handle for [`Platform::finish_received`].
    #[cfg(not(target_family = "wasm"))]
    fn create_received(&self, name: &str, folder: &str) -> Result<(std::fs::File, String)> {
        let _ = (name, folder);
        Err(CoreError::unimplemented("saving to this folder"))
    }

    /// Gives a file from [`Platform::create_received`] its real name once
    /// written (`keep`), or deletes it. Returns where the file now is.
    #[cfg(not(target_family = "wasm"))]
    fn finish_received(&self, handle: &str, name: &str, keep: bool) -> Result<String> {
        let _ = (handle, name, keep);
        Err(CoreError::unimplemented("saving to this folder"))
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
}

/// Received files on their way into the browser, one file at a time and in
/// chunks, so a big file never has to fit in memory. Paths use `/` and stay
/// inside the sink.
pub trait FileSink: Send + Sync {
    /// Whether a file is already there, so the core can ask keep both or replace.
    fn exists(&self, path: String) -> BoxFuture<Result<bool>>;
    /// Starts the file at `path`, replacing any file there once it closes.
    fn open(&self, path: String) -> BoxFuture<Result<()>>;
    /// Appends the next piece of the open file.
    fn write_chunk(&self, data: Vec<u8>) -> BoxFuture<Result<()>>;
    /// The open file is complete.
    fn close(&self) -> BoxFuture<Result<()>>;
    /// The receive failed: drop the open file, leaving nothing half-written.
    fn abort(&self) -> BoxFuture<Result<()>>;
    /// Called once after the last file (closes a zip, for example).
    fn finish(&self) -> BoxFuture<Result<()>>;
}

/// A notification the core asks the platform to show: a message key and its
/// parameters. Each shell words it with the UI's strings (`notify.*`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "key", rename_all = "camelCase")]
pub enum Notification {
    /// `name` is `None` when the sender isn't a contact.
    IncomingOffer {
        name: Option<String>,
        count: u32,
    },
    PairRequest {
        name: String,
    },
    Received {
        count: u32,
    },
    Sent {
        count: u32,
    },
    TransferFailed {
        error: CoreError,
    },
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
    values: Mutex<HashMap<String, String>>,
}

impl Storage for MemoryStorage {
    fn load(&self, key: &str) -> Result<Option<String>> {
        Ok(lock(&self.values).get(key).cloned())
    }

    fn save(&self, key: &str, value: &str) -> Result<()> {
        lock(&self.values).insert(key.to_owned(), value.to_owned());
        Ok(())
    }
}

/// One JSON file per key in a directory. The native adapter.
#[cfg(not(target_family = "wasm"))]
#[derive(Debug)]
pub struct FileStorage {
    dir: std::path::PathBuf,
}

#[cfg(not(target_family = "wasm"))]
impl FileStorage {
    pub fn new(dir: impl Into<std::path::PathBuf>) -> Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(CoreError::storage)?;
        Ok(Self { dir })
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
}

#[cfg(not(target_family = "wasm"))]
impl Storage for FileStorage {
    fn load(&self, key: &str) -> Result<Option<String>> {
        match std::fs::read_to_string(self.path(key)?) {
            Ok(value) => Ok(Some(value)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(CoreError::storage(err)),
        }
    }

    fn save(&self, key: &str, value: &str) -> Result<()> {
        let path = self.path(key)?;
        // Write then rename so a crash never leaves a half-written file.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, value).map_err(CoreError::storage)?;
        std::fs::rename(&tmp, &path).map_err(CoreError::storage)
    }
}

/// Loads a JSON document, falling back to `T::default()` when it is missing or unreadable.
pub(crate) fn load_json<T: serde::de::DeserializeOwned + Default>(
    storage: &dyn Storage,
    key: &str,
) -> T {
    // shortcut: a corrupt document is replaced by the default silently; add a
    // diagnostics event when the core grows logging.
    storage
        .load(key)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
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
}
