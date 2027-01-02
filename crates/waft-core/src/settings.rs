//! Settings: typed get, patch and watch. The core owns persistence.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::{now_ms, peer_ms};
use crate::net::own_relays::{self, OwnRelays};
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

/// The app's colour palette. The UI holds its light and dark shades.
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
    /// Follow the system accent where available, keeping the chosen palette as a fallback.
    pub device_colors: bool,
    pub notifications: bool,
    /// With `notifications`: only questions and failures, not transfers that
    /// went well ("Needs attention").
    pub notify_attention_only: bool,
    /// Notifications name no person, device, file or text, also on the lock
    /// screen and in Android's progress.
    pub notify_private: bool,
    /// Short sounds for a send starting, finishing or failing and an offer arriving.
    pub sounds: bool,
    /// Phone haptics for a transfer finishing and an offer arriving (Android and iOS only).
    pub haptics: bool,
    /// Accept files from my own devices without asking.
    pub auto_accept_from_my_devices: bool,
    /// The profile photo contacts see: an image data URL (~256px), or `None`.
    pub photo: Option<String>,
    /// The Waftling character behind `photo`, as the UI's JSON recipe, so it
    /// can be edited again and drawn live on this device. Contacts only get
    /// the photo. `None` when the photo is anything else.
    pub face: Option<String>,
    /// All My devices wear one face (ADR 0017): the same on every one of them.
    pub same_face: bool,
    /// The anonymous daily count: `None` until asked, then Allow (`true`) or
    /// No thanks / off (`false`).
    pub usage_counts: Option<bool>,
    /// Desktops only: hold sends for the user's own devices while they're off.
    pub hold_for_my_devices: bool,
    /// The other device of the user's that turned `hold_for_my_devices` on, by
    /// name; `None` once it's changed here. Never set through a patch.
    pub hold_turned_on_by: Option<String>,
    /// Desktops only: let contacts leave sends here for anyone.
    pub hold_for_contacts: bool,
    /// Desktops only, with `hold_for_my_devices`: the user's own devices hand
    /// a send for an offline device here at once, instead of first waiting
    /// for a wake (ADR 0013, "take sends right away").
    pub hold_right_away: bool,
    /// The storage limit shared by everyone this device holds for.
    pub hold_limit_bytes: u64,
    pub hold_keep_days: u32,
    /// Desktops only: the folder held sends live in; `None` is the app's own
    /// folder. Changed through `move_held_dir`, never a patch (issue #178).
    pub held_dir: Option<String>,
    /// Desktops only: install a downloaded update when Waft is idle and
    /// restart in the background. Phones and the browser ignore it.
    pub install_updates_automatically: bool,
    /// Android with Play Services only: Contacts may wake this device through
    /// Google's push service when Waft is closed (ADR 0016).
    pub wake_by_push: bool,
    /// Macs only: other programs of this user may list the contacts and send
    /// to them through the command-line tool (ADR 0023).
    pub apps_may_send: bool,
    /// Show this device over Bluetooth, and look for others, while Waft is on
    /// screen (ADR 0025). Off until the user asks: the system asks them too.
    pub bluetooth_nearby: bool,
    /// The person's own relays, the same on all My devices (#323): used while
    /// n0's can't be reached.
    pub relays: Vec<String>,
    /// When `relays` last changed, on any of them. Never set through a patch.
    pub relays_at_ms: u64,
    /// Questions Waft asks once on this device, whatever the answer. Kept here
    /// because a power cut can make a web view lose its own storage (#933).
    pub asked_setup: bool,
    pub asked_open_at_login: bool,
    pub asked_to_hold: bool,
}

pub(crate) const GB: u64 = 1 << 30;
/// A Waftling recipe is a few hundred bytes of JSON; this leaves room to grow.
pub(crate) const MAX_FACE_BYTES: usize = 2048;
pub(crate) const MIN_HOLD_LIMIT: u64 = GB;
pub(crate) const KEEP_DAYS: std::ops::RangeInclusive<u32> = 1..=30;

impl Default for Settings {
    fn default() -> Self {
        Self {
            device_name: String::new(),
            discoverability: Discoverability::default(),
            download_dir: DownloadDir::default(),
            theme: Theme::default(),
            accent: Accent::default(),
            device_colors: false,
            notifications: true,
            notify_attention_only: false,
            notify_private: false,
            sounds: true,
            haptics: true,
            auto_accept_from_my_devices: true,
            photo: None,
            face: None,
            same_face: false,
            usage_counts: None,
            hold_for_my_devices: false,
            hold_turned_on_by: None,
            hold_for_contacts: false,
            hold_right_away: false,
            hold_limit_bytes: 10 * GB,
            hold_keep_days: 7,
            held_dir: None,
            install_updates_automatically: true,
            wake_by_push: true,
            apps_may_send: false,
            bluetooth_nearby: false,
            relays: Vec::new(),
            relays_at_ms: 0,
            asked_setup: false,
            asked_open_at_login: false,
            asked_to_hold: false,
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
    pub device_colors: Option<bool>,
    pub notifications: Option<bool>,
    pub notify_attention_only: Option<bool>,
    pub notify_private: Option<bool>,
    pub sounds: Option<bool>,
    pub haptics: Option<bool>,
    pub auto_accept_from_my_devices: Option<bool>,
    /// A new photo as an image data URL; an empty string removes it.
    pub photo: Option<String>,
    /// A new Waftling recipe (at most 2 KB); an empty string removes it.
    pub face: Option<String>,
    /// On gives every one of My devices this device's face; off changes none.
    pub same_face: Option<bool>,
    pub usage_counts: Option<bool>,
    pub hold_for_my_devices: Option<bool>,
    pub hold_for_contacts: Option<bool>,
    pub hold_right_away: Option<bool>,
    /// 1 GB up to free disk space.
    pub hold_limit_bytes: Option<u64>,
    /// 1 to 30.
    pub hold_keep_days: Option<u32>,
    pub install_updates_automatically: Option<bool>,
    pub wake_by_push: Option<bool>,
    pub bluetooth_nearby: Option<bool>,
    pub apps_may_send: Option<bool>,
    /// The whole new list: `https://` addresses, at most 8.
    pub relays: Option<Vec<String>>,
    pub asked_setup: Option<bool>,
    pub asked_open_at_login: Option<bool>,
    pub asked_to_hold: Option<bool>,
}

impl SettingsPatch {
    /// A person removing the photo, with no recipe, chooses the device icon.
    pub(crate) fn choosing_icon(mut self) -> Self {
        if self.photo.as_deref() == Some("") && self.face.as_deref().is_none_or(str::is_empty) {
            self.face = Some(crate::faces::ICON.into());
        }
        self
    }
}

/// Whether a photo and the recipe behind it may be kept and sent.
pub(crate) fn check_look(photo: Option<&str>, face: Option<&str>) -> Result<()> {
    if photo.is_some_and(|p| !text::valid_photo(p)) {
        return Err(CoreError::invalid(
            "a photo must be a PNG, JPEG or WebP of at most 256 KB",
        ));
    }
    if face.is_some_and(|f| f.len() > MAX_FACE_BYTES) {
        return Err(CoreError::invalid("a face recipe is at most 2 KB"));
    }
    Ok(())
}

pub(crate) struct SettingsStore {
    storage: Arc<dyn Storage>,
    events: EventBus,
    current: Mutex<Settings>,
    /// Fires when `relays` changes, for `net::own_relays`, its one listener.
    pub(crate) relays_changed: Arc<tokio::sync::Notify>,
}

impl SettingsStore {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        let current = load_json(storage.as_ref(), KEY);
        Self {
            storage,
            events,
            current: Mutex::new(current),
            relays_changed: Arc::default(),
        }
    }

    pub(crate) fn get(&self) -> Settings {
        lock(&self.current).clone()
    }

    /// Validates and applies `patch`, persists, then announces the new settings.
    /// Nothing changes if validation or persistence fails. `holder` is `None`
    /// where holding is unavailable (not a desktop), else the highest storage
    /// limit allowed (free disk space).
    pub(crate) fn patch(&self, patch: SettingsPatch, holder: Option<u64>) -> Result<Settings> {
        let mut current = lock(&self.current);
        let mut next = current.clone();
        let holds = patch.hold_for_my_devices.is_some()
            || patch.hold_for_contacts.is_some()
            || patch.hold_right_away.is_some()
            || patch.hold_limit_bytes.is_some()
            || patch.hold_keep_days.is_some();
        if holds {
            let Some(max) = holder else {
                return Err(CoreError::invalid("only desktops can hold sends"));
            };
            if let Some(v) = patch.hold_limit_bytes {
                // The limit already set stays valid as held sends fill the disk.
                if v != current.hold_limit_bytes && (v < MIN_HOLD_LIMIT || v > max) {
                    return Err(CoreError::invalid(
                        "the storage limit must be from 1 GB up to the free disk space",
                    ));
                }
                next.hold_limit_bytes = v;
            }
            if let Some(v) = patch.hold_keep_days {
                if !KEEP_DAYS.contains(&v) {
                    return Err(CoreError::invalid("keep for 1 to 30 days"));
                }
                next.hold_keep_days = v;
            }
            if let Some(v) = patch.hold_for_my_devices {
                next.hold_for_my_devices = v;
                next.hold_turned_on_by = None;
            }
            if let Some(v) = patch.hold_for_contacts {
                next.hold_for_contacts = v;
            }
            if let Some(v) = patch.hold_right_away {
                next.hold_right_away = v;
            }
        }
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
            // A new picture drops the old recipe unless the same patch sends the recipe behind it.
            next.face = None;
            next.photo = (!photo.is_empty()).then_some(photo);
            check_look(next.photo.as_deref(), None)?;
        }
        if let Some(face) = patch.face {
            next.face = (!face.is_empty()).then_some(face);
            check_look(None, next.face.as_deref())?;
        }
        if let Some(v) = patch.same_face {
            next.same_face = v;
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
        if let Some(v) = patch.device_colors {
            next.device_colors = v;
        }
        if let Some(v) = patch.notifications {
            next.notifications = v;
        }
        if let Some(v) = patch.notify_attention_only {
            next.notify_attention_only = v;
        }
        if let Some(v) = patch.notify_private {
            next.notify_private = v;
        }
        if let Some(v) = patch.apps_may_send {
            next.apps_may_send = v;
        }
        if let Some(v) = patch.sounds {
            next.sounds = v;
        }
        if let Some(v) = patch.haptics {
            next.haptics = v;
        }
        if let Some(v) = patch.auto_accept_from_my_devices {
            next.auto_accept_from_my_devices = v;
        }
        if let Some(v) = patch.usage_counts {
            next.usage_counts = Some(v);
        }
        if let Some(v) = patch.wake_by_push {
            next.wake_by_push = v;
        }
        if let Some(v) = patch.bluetooth_nearby {
            next.bluetooth_nearby = v;
        }
        if let Some(v) = patch.asked_setup {
            next.asked_setup = v;
        }
        if let Some(v) = patch.asked_open_at_login {
            next.asked_open_at_login = v;
        }
        if let Some(v) = patch.asked_to_hold {
            next.asked_to_hold = v;
        }
        if let Some(v) = patch.install_updates_automatically {
            next.install_updates_automatically = v;
        }
        if let Some(urls) = patch.relays {
            let urls = own_relays::check(&urls)?;
            if urls != current.relays {
                next.relays = urls;
                next.relays_at_ms = now_ms().max(current.relays_at_ms.saturating_add(1));
            }
        }
        if next == *current {
            return Ok(next);
        }
        save_json(self.storage.as_ref(), KEY, &next)?;
        if next.relays != current.relays {
            self.relays_changed.notify_one();
        }
        *current = next.clone();
        drop(current);
        self.events.emit(CoreEvent::Settings(next.clone()));
        Ok(next)
    }

    /// Holds for the user's own devices from now on, as their device named `by`
    /// asked. Returns whether that is new.
    pub(crate) fn turn_on_holding(&self, by: &str) -> Result<bool> {
        let mut current = lock(&self.current);
        if current.hold_for_my_devices {
            return Ok(false);
        }
        let mut next = current.clone();
        next.hold_for_my_devices = true;
        next.hold_turned_on_by = Some(by.to_owned());
        save_json(self.storage.as_ref(), KEY, &next)?;
        *current = next.clone();
        drop(current);
        self.events.emit(CoreEvent::Settings(next));
        Ok(true)
    }

    pub(crate) fn own_relays(&self) -> OwnRelays {
        let current = lock(&self.current);
        OwnRelays {
            at_ms: current.relays_at_ms,
            urls: current.relays.clone(),
        }
    }

    /// Takes the list another of My devices has, if it changed later than ours.
    pub(crate) fn take_relays(&self, theirs: &OwnRelays) -> Result<()> {
        let mut current = lock(&self.current);
        let at_ms = peer_ms(theirs.at_ms);
        if at_ms <= current.relays_at_ms {
            return Ok(());
        }
        let mut next = current.clone();
        next.relays = own_relays::from_peer(&theirs.urls);
        next.relays_at_ms = at_ms;
        save_json(self.storage.as_ref(), KEY, &next)?;
        *current = next.clone();
        drop(current);
        self.relays_changed.notify_one();
        self.events.emit(CoreEvent::Settings(next));
        Ok(())
    }

    /// Records the held-sends folder once its sends are copied there; it takes
    /// effect on the next start.
    pub(crate) fn set_held_dir(&self, dir: Option<String>) -> Result<()> {
        let mut current = lock(&self.current);
        let mut next = current.clone();
        next.held_dir = dir;
        save_json(self.storage.as_ref(), KEY, &next)?;
        *current = next;
        Ok(())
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
    fn a_question_asked_once_stays_asked_after_a_restart() {
        let (settings, storage, events) = store();
        settings
            .patch(
                SettingsPatch {
                    asked_setup: Some(true),
                    asked_open_at_login: Some(true),
                    asked_to_hold: Some(true),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        let again = SettingsStore::load(storage, events).get();
        assert!(again.asked_setup && again.asked_open_at_login && again.asked_to_hold);
    }

    #[test]
    fn starts_with_defaults() {
        let (settings, _, _) = store();
        assert_eq!(settings.get(), Settings::default());
    }

    #[test]
    fn device_colours_keep_the_saved_palette_and_brightness() {
        let (settings, storage, _) = store();
        let previous: Settings =
            serde_json::from_str(r#"{"accent":"teal","theme":"dark"}"#).unwrap();
        assert!(!previous.device_colors);
        settings
            .patch(
                SettingsPatch {
                    accent: Some(previous.accent),
                    theme: Some(previous.theme),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        settings
            .patch(
                SettingsPatch {
                    device_colors: Some(true),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        let saved = SettingsStore::load(storage, EventBus::new()).get();
        assert!(saved.device_colors);
        assert_eq!(saved.accent, Accent::Teal);
        assert_eq!(saved.theme, Theme::Dark);
    }

    #[test]
    fn patch_applies_persists_and_announces() {
        let (settings, storage, events) = store();
        let mut rx = events.subscribe();
        let next = settings
            .patch(
                SettingsPatch {
                    device_name: Some("  Desk  ".into()),
                    discoverability: Some(Discoverability::ContactsOnly),
                    accent: Some(Accent::Rose),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(next.device_name, "Desk");
        assert_eq!(next.accent, Accent::Rose);
        assert_eq!(next.discoverability, Discoverability::ContactsOnly);
        assert_eq!(rx.try_recv().unwrap(), CoreEvent::Settings(next.clone()));

        let reloaded = SettingsStore::load(storage, EventBus::new());
        assert_eq!(reloaded.get(), next);
    }

    #[test]
    fn the_hold_limit_in_use_stays_valid_when_the_disk_fills() {
        let (settings, _, _) = store();
        let limit = |gb: u64| SettingsPatch {
            hold_limit_bytes: Some(gb * GB),
            ..Default::default()
        };
        settings.patch(limit(100), Some(120 * GB)).unwrap();
        settings.patch(limit(100), Some(60 * GB)).unwrap();
        assert!(settings.patch(limit(90), Some(60 * GB)).is_err());
    }

    #[test]
    fn invalid_patch_changes_nothing() {
        let (settings, _, events) = store();
        let mut rx = events.subscribe();
        let err = settings
            .patch(
                SettingsPatch {
                    theme: Some(Theme::Dark),
                    device_name: Some("x".repeat(65)),
                    ..Default::default()
                },
                None,
            )
            .unwrap_err();
        assert!(matches!(err, CoreError::InvalidInput { .. }));
        assert_eq!(settings.get(), Settings::default());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn face_is_stored_cleared_and_capped() {
        let (settings, _, _) = store();
        let set = |face: &str| SettingsPatch {
            face: Some(face.into()),
            ..Default::default()
        };
        let next = settings.patch(set(r#"{"v":1}"#), None).unwrap();
        assert_eq!(next.face.as_deref(), Some(r#"{"v":1}"#));
        assert!(settings.patch(set(&"x".repeat(2049)), None).is_err());
        assert_eq!(settings.patch(set(""), None).unwrap().face, None);
        // Another picture, sent without a recipe, drops the one it replaces.
        settings.patch(set(r#"{"v":1}"#), None).unwrap();
        let photo_only = SettingsPatch {
            photo: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(settings.patch(photo_only, None).unwrap().face, None);
    }

    #[test]
    fn the_newer_relay_list_wins_and_a_bad_one_changes_nothing() {
        let (settings, _, _) = store();
        let set = |urls: &[&str]| {
            let relays = Some(urls.iter().map(|u| (*u).into()).collect());
            settings.patch(
                SettingsPatch {
                    relays,
                    ..Default::default()
                },
                None,
            )
        };
        let first = set(&["https://a.example"]).unwrap();
        assert_eq!(first.relays, ["https://a.example/"]);
        assert!(set(&["a.example"]).is_err());
        assert_eq!(settings.get(), first);
        assert_eq!(set(&["https://a.example/"]).unwrap(), first, "no change");

        let theirs = |at_ms, url: &str| OwnRelays {
            at_ms,
            urls: vec![url.into()],
        };
        let at = first.relays_at_ms;
        settings
            .take_relays(&theirs(at, "https://b.example/"))
            .unwrap();
        assert_eq!(settings.get(), first, "older or as old");
        settings
            .take_relays(&theirs(at + 1, "https://b.example/"))
            .unwrap();
        assert_eq!(settings.get().relays, ["https://b.example/"]);
        // A clock behind another device's still makes the later change win.
        assert!(set(&[]).unwrap().relays_at_ms > at + 1);
        settings
            .take_relays(&theirs(u64::MAX, "https://c.example/"))
            .unwrap();
        assert!(settings.get().relays_at_ms < u64::MAX, "capped");
    }

    #[test]
    fn rejects_empty_download_path() {
        let (settings, _, _) = store();
        let patch = SettingsPatch {
            download_dir: Some(DownloadDir::Path { path: " ".into() }),
            ..Default::default()
        };
        assert!(settings.patch(patch, None).is_err());
    }

    #[test]
    fn unchanged_patch_is_silent() {
        let (settings, _, events) = store();
        let mut rx = events.subscribe();
        settings.patch(SettingsPatch::default(), None).unwrap();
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
        assert!(settings.get().sounds);
        assert!(settings.get().haptics);
        // Existing installs get automatic updates on (issue #163).
        assert!(settings.get().install_updates_automatically);
    }

    #[test]
    fn holder_defaults_and_bounds() {
        let (settings, _, _) = store();
        let s = settings.get();
        assert!(!s.hold_for_my_devices && !s.hold_for_contacts);
        assert_eq!((s.hold_limit_bytes, s.hold_keep_days), (10 * GB, 7));
        let patch = |p: SettingsPatch, max| settings.patch(p, max);
        let on = SettingsPatch {
            hold_for_my_devices: Some(true),
            ..Default::default()
        };
        assert!(patch(on.clone(), None).is_err(), "not a desktop");
        assert!(patch(on, Some(100 * GB)).unwrap().hold_for_my_devices);
        assert!(!s.hold_right_away);
        let now = SettingsPatch {
            hold_right_away: Some(true),
            ..Default::default()
        };
        assert!(patch(now.clone(), None).is_err(), "not a desktop");
        assert!(patch(now, Some(100 * GB)).unwrap().hold_right_away);
        for (limit, ok) in [
            (GB - 1, false),
            (GB, true),
            (50 * GB, true),
            (50 * GB + 1, false),
        ] {
            let p = SettingsPatch {
                hold_limit_bytes: Some(limit),
                ..Default::default()
            };
            assert_eq!(patch(p, Some(50 * GB)).is_ok(), ok, "{limit}");
        }
        for (days, ok) in [(0, false), (1, true), (30, true), (31, false)] {
            let p = SettingsPatch {
                hold_keep_days: Some(days),
                ..Default::default()
            };
            assert_eq!(patch(p, Some(50 * GB)).is_ok(), ok, "{days}");
        }
    }
}
