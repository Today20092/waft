//! Settings: typed get, patch and watch. The core owns persistence.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::platform::{Storage, load_json, lock, save_json};
use crate::text;

const KEY: &str = "settings";

/// Who can see this device in Nearby.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Discoverability {
    /// Everyone on the local network.
    #[default]
    Everyone,
    /// Only paired contacts. The device still listens, so contacts resolve it offline.
    ContactsOnly,
    /// Nobody. Nearby is off.
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// The app's accent colour: buttons, highlights, progress. The UI holds the colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Accent {
    #[default]
    Periwinkle,
    Teal,
    Green,
    Orange,
    Rose,
    Violet,
}

/// Where received files go.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DownloadDir {
    /// The platform's Downloads folder.
    #[default]
    Default,
    Path {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The name other devices see. Empty means "use the platform's default name".
    pub device_name: String,
    pub discoverability: Discoverability,
    pub download_dir: DownloadDir,
    pub theme: Theme,
    pub accent: Accent,
    pub notifications: bool,
    /// Accept files from my own devices without asking.
    pub auto_accept_from_my_devices: bool,
    /// The profile photo contacts see: an image data URL (~256px), or `None`.
    pub photo: Option<String>,
    /// The anonymous daily count: `None` until asked, then Allow (`true`) or
    /// No thanks / off (`false`).
    pub usage_counts: Option<bool>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device_name: String::new(),
            discoverability: Discoverability::default(),
            download_dir: DownloadDir::default(),
            theme: Theme::default(),
            accent: Accent::default(),
            notifications: true,
            auto_accept_from_my_devices: true,
            photo: None,
            usage_counts: None,
        }
    }
}

/// A partial update. Fields left `None` keep their value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsPatch {
    pub device_name: Option<String>,
    pub discoverability: Option<Discoverability>,
    pub download_dir: Option<DownloadDir>,
    pub theme: Option<Theme>,
    pub accent: Option<Accent>,
    pub notifications: Option<bool>,
    pub auto_accept_from_my_devices: Option<bool>,
    /// A new photo as an image data URL; an empty string removes it.
    pub photo: Option<String>,
    pub usage_counts: Option<bool>,
}

pub(crate) struct SettingsStore {
    storage: Arc<dyn Storage>,
    events: EventBus,
    current: Mutex<Settings>,
}

impl SettingsStore {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        let current = load_json(storage.as_ref(), KEY);
        Self {
            storage,
            events,
            current: Mutex::new(current),
        }
    }

    pub(crate) fn get(&self) -> Settings {
        lock(&self.current).clone()
    }

    /// Validates and applies `patch`, persists, then announces the new settings.
    /// Nothing changes if validation or persistence fails.
    pub(crate) fn patch(&self, patch: SettingsPatch) -> Result<Settings> {
        let mut current = lock(&self.current);
        let mut next = current.clone();
        if let Some(name) = patch.device_name {
            if name.trim().chars().count() > text::MAX_NAME_CHARS {
                return Err(CoreError::invalid(format!(
                    "device name is longer than {} characters",
                    text::MAX_NAME_CHARS
                )));
            }
            next.device_name = text::clean_name(&name);
        }
        if let Some(DownloadDir::Path { path }) = &patch.download_dir
            && path.trim().is_empty()
        {
            return Err(CoreError::invalid("download folder is empty"));
        }
        if let Some(photo) = patch.photo {
            if photo.is_empty() {
                next.photo = None;
            } else if !text::valid_photo(&photo) {
                return Err(CoreError::invalid(
                    "a photo must be a PNG, JPEG or WebP of at most 256 KB",
                ));
            } else {
                next.photo = Some(photo);
            }
        }
        if let Some(v) = patch.discoverability {
            next.discoverability = v;
        }
        if let Some(v) = patch.download_dir {
            next.download_dir = v;
        }
        if let Some(v) = patch.theme {
            next.theme = v;
        }
        if let Some(v) = patch.accent {
            next.accent = v;
        }
        if let Some(v) = patch.notifications {
            next.notifications = v;
        }
        if let Some(v) = patch.auto_accept_from_my_devices {
            next.auto_accept_from_my_devices = v;
        }
        if let Some(v) = patch.usage_counts {
            next.usage_counts = Some(v);
        }
        if next == *current {
            return Ok(next);
        }
        save_json(self.storage.as_ref(), KEY, &next)?;
        *current = next.clone();
        drop(current);
        self.events.emit(CoreEvent::Settings(next.clone()));
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    fn store() -> (SettingsStore, Arc<MemoryStorage>, EventBus) {
        let storage = Arc::new(MemoryStorage::default());
        let events = EventBus::new();
        (
            SettingsStore::load(storage.clone(), events.clone()),
            storage,
            events,
        )
    }

    #[test]
    fn starts_with_defaults() {
        let (settings, _, _) = store();
        assert_eq!(settings.get(), Settings::default());
    }

    #[test]
    fn patch_applies_persists_and_announces() {
        let (settings, storage, events) = store();
        let mut rx = events.subscribe();
        let next = settings
            .patch(SettingsPatch {
                device_name: Some("  Desk  ".into()),
                discoverability: Some(Discoverability::ContactsOnly),
                accent: Some(Accent::Rose),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(next.device_name, "Desk");
        assert_eq!(next.accent, Accent::Rose);
        assert_eq!(next.discoverability, Discoverability::ContactsOnly);
        assert_eq!(rx.try_recv().unwrap(), CoreEvent::Settings(next.clone()));

        let reloaded = SettingsStore::load(storage, EventBus::new());
        assert_eq!(reloaded.get(), next);
    }

    #[test]
    fn invalid_patch_changes_nothing() {
        let (settings, _, events) = store();
        let mut rx = events.subscribe();
        let err = settings
            .patch(SettingsPatch {
                theme: Some(Theme::Dark),
                device_name: Some("x".repeat(65)),
                ..Default::default()
            })
            .unwrap_err();
        assert!(matches!(err, CoreError::InvalidInput { .. }));
        assert_eq!(settings.get(), Settings::default());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn rejects_empty_download_path() {
        let (settings, _, _) = store();
        let patch = SettingsPatch {
            download_dir: Some(DownloadDir::Path { path: " ".into() }),
            ..Default::default()
        };
        assert!(settings.patch(patch).is_err());
    }

    #[test]
    fn unchanged_patch_is_silent() {
        let (settings, _, events) = store();
        let mut rx = events.subscribe();
        settings.patch(SettingsPatch::default()).unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn unknown_and_missing_fields_load_with_defaults() {
        let storage = Arc::new(MemoryStorage::default());
        storage
            .save(KEY, r#"{"theme":"dark","removedField":1}"#)
            .unwrap();
        let settings = SettingsStore::load(storage, EventBus::new());
        assert_eq!(settings.get().theme, Theme::Dark);
        assert!(settings.get().notifications);
    }
}
