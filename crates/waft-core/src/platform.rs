//! The two seams where the core meets the device: [`Platform`] and [`Storage`].
//!
//! Adapters: desktop and Android live in `src-tauri`, the browser in `waft-web`,
//! iOS later. [`MemoryStorage`] and [`FileStorage`] are provided here.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{CoreError, Result};

/// What the core needs from the operating system, apart from persistence.
pub trait Platform: Send + Sync {
    /// The name this device shows before the user picks one ("Ayoub's laptop").
    fn default_device_name(&self) -> String;

    /// Reads a secret (the device key) from the OS secret store.
    fn load_secret(&self, name: &str) -> Result<Option<Vec<u8>>>;

    /// Writes a secret to the OS secret store.
    fn store_secret(&self, name: &str, secret: &[u8]) -> Result<()>;

    /// Shows a system notification. Best effort: failures are the adapter's to log.
    fn notify(&self, notification: Notification);

    /// Asks the OS to keep the app running (Android foreground service, wake lock)
    /// while `active` is true. The core calls it when transfers start and end.
    fn keep_alive(&self, active: bool);

    // TODO(waft): file sources and sinks (`open_item`, `create_sink`) arrive with
    // Transfer: desktop reads paths, Android content URIs, the browser `File` handles.
}

/// A notification the core asks the platform to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Notification {
    pub title: String,
    pub body: String,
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
