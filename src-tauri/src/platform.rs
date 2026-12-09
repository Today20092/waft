//! Desktop, Android and iOS adapters for the core's [`Platform`] seam.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use std::sync::Arc;

use keyring_core::{Entry, Error as KeyringError};
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::{Action, ActionType, NotificationExt};
use waft_core::{Core, CoreError, DeviceKind, Notification, Platform, TransferId};

use crate::notification_text;

/// The keychain service every Waft secret is filed under.
const KEYCHAIN_SERVICE: &str = "app.usewaft";
/// The action type of an offer's notification: Accept and Decline buttons.
const OFFER_ACTIONS: &str = "offer";
/// The action type of a failed send's notification: a Send again button.
const RESEND_ACTIONS: &str = "resend";
/// The action type of a declined offer's notification: one Undo button.
const DECLINED_ACTIONS: &str = "declined";
/// The action type of a receive's keep-both-or-replace question.
const CONFLICT_ACTIONS: &str = "conflict";

/// Lets an offer's notification answer it: its buttons accept or decline (and
/// then undo), and a tap opens the window, where the offer's sheet waits. A
/// receive's name question is answered the same way. A failed send's button
/// sends it again to whoever missed it.
pub fn answer_from_notifications(app: &AppHandle, core: Arc<Core>) {
    let handle = app.clone();
    let result = app.notification().on_action(move |done| {
        if done.action_id() == "tap" {
            return crate::show_main(&handle);
        }
        if let Some(id) = done.action_id().strip_prefix("resend:") {
            let (core, handle, id) = (core.clone(), handle.clone(), TransferId(id.to_owned()));
            tauri::async_runtime::spawn(async move {
                if let Err(err) = core.resend(&id, None).await {
                    // Files gone, say: the app's History row says so and offers a fix.
                    log::info!("send again from a notification: {err}");
                    crate::show_main(&handle);
                }
            });
            return;
        }
        let Some((id, button)) = offer_answer(done.action_id()) else {
            return;
        };
        let result = match button {
            Button::Accept => core.respond_to_offer(&id, true),
            Button::Decline => core.respond_to_offer(&id, false),
            Button::Undo => core.undo_decline(&id),
            Button::KeepBoth => core.resolve_conflict(&id, false),
            Button::Replace => core.resolve_conflict(&id, true),
        };
        // Not found: answered in the app first, or the sender gave up.
        if let Err(err) = result {
            log::info!("offer from a notification: {err}");
        }
    });
    if let Err(err) = result {
        log::warn!("notification actions unavailable: {err}");
    }
}

/// The buttons of `id`'s notification. Each names the offer in its own action
/// id: Android's plugin reports a tapped button without its notification.
fn offer_actions(id: &TransferId) -> ActionType {
    let (accept, decline) = notification_text::offer_actions();
    ActionType::builder(OFFER_ACTIONS)
        .actions(vec![
            Action::builder(format!("accept:{}", id.0), accept).build(),
            Action::builder(format!("decline:{}", id.0), decline)
                .destructive(true)
                .build(),
        ])
        .build()
}

/// The button of failed send `id`'s notification, naming the send as
/// [`offer_actions`] does.
fn resend_actions(id: &TransferId) -> ActionType {
    ActionType::builder(RESEND_ACTIONS)
        .actions(vec![
            Action::builder(format!("resend:{}", id.0), notification_text::send_again()).build(),
        ])
        .build()
}

/// The Undo button of `id`'s notification once declined.
fn declined_actions(id: &TransferId) -> ActionType {
    ActionType::builder(DECLINED_ACTIONS)
        .actions(vec![
            Action::builder(format!("undo:{}", id.0), notification_text::undo()).build(),
        ])
        .build()
}

/// Keep both, then Replace, for `id`'s receive, named as [`offer_actions`] does.
fn conflict_actions(id: &TransferId) -> ActionType {
    let (keep_both, replace) = notification_text::conflict_actions();
    ActionType::builder(CONFLICT_ACTIONS)
        .actions(vec![
            Action::builder(format!("keepBoth:{}", id.0), keep_both).build(),
            // Writes over files, so not from a locked screen (iOS; on Android
            // every button opens the app, which asks to unlock first).
            Action::builder(format!("replace:{}", id.0), replace)
                .destructive(true)
                .requires_authentication(true)
                .build(),
        ])
        .build()
}

/// One notification per offer, and so per receive: declining or undoing, or
/// its name question, replaces it in place.
fn offer_notification_id(id: &TransferId) -> i32 {
    id.0.bytes()
        .fold(17i32, |h, b| h.wrapping_mul(31).wrapping_add(b.into()))
}

#[derive(Debug, PartialEq)]
enum Button {
    Accept,
    Decline,
    Undo,
    KeepBoth,
    Replace,
}

/// The offer a button answers, and how.
fn offer_answer(action_id: &str) -> Option<(TransferId, Button)> {
    let (action, id) = action_id.split_once(':')?;
    let button = match action {
        "accept" => Button::Accept,
        "decline" => Button::Decline,
        "undo" => Button::Undo,
        "keepBoth" => Button::KeepBoth,
        "replace" => Button::Replace,
        _ => return None,
    };
    Some((TransferId(id.to_owned()), button))
}

pub struct AppPlatform {
    app: AppHandle,
    data_dir: PathBuf,
    /// Where secrets lived before the keychain. Read once to migrate, the
    /// fallback store on a Linux desktop with no Secret Service running, and
    /// the store on macOS (see `load_secret`).
    legacy_dir: PathBuf,
    keychain: bool,
    /// Asked for by the core while a transfer runs.
    transfer_active: AtomicBool,
    /// Asked for by the shell while this device should stay reachable.
    presence: AtomicBool,
    /// What the Android service was last told: (presence, transfer, steady
    /// presence without a push wake's window).
    service_running: Mutex<(bool, bool, bool)>,
    /// Counts push wakes; the newest one's window keeps the service up.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    woken: AtomicU64,
    woken_now: AtomicBool,
}

/// Where a Contact's push ID is woken (ADR 0016).
const WAKE_URL: &str = "https://api.usewaft.app/push/wake";
/// How long a push wake keeps the background service up, so the offer that
/// follows it can arrive and be answered.
#[cfg(target_os = "android")]
const WAKE_WINDOW: std::time::Duration = std::time::Duration::from_secs(120);

impl AppPlatform {
    /// `separate_secrets` keeps secrets in `data_dir` instead of the keychain,
    /// so a second dev instance (`WAFT_DATA_DIR`) gets its own device key.
    pub fn new(app: AppHandle, data_dir: PathBuf, separate_secrets: bool) -> Self {
        Self {
            app,
            legacy_dir: data_dir.join("secrets"),
            keychain: !separate_secrets && init_keychain(),
            data_dir,
            transfer_active: AtomicBool::new(false),
            presence: AtomicBool::new(false),
            service_running: Mutex::new((false, false, false)),
            woken: AtomicU64::new(0),
            woken_now: AtomicBool::new(false),
        }
    }

    /// A push wake arrived: stay reachable for [`WAKE_WINDOW`]. False when
    /// Android refused the background service. `WakeService` holds a wake lock
    /// for the same window, so this sleep isn't frozen by Doze.
    #[cfg(target_os = "android")]
    pub fn hold_awake(self: &Arc<Self>) -> bool {
        let this_wake = self.woken.fetch_add(1, Ordering::SeqCst) + 1;
        self.woken_now.store(true, Ordering::SeqCst);
        let up = self.update_background();
        let platform = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(WAKE_WINDOW).await;
            if platform.woken.load(Ordering::SeqCst) == this_wake {
                platform.woken_now.store(false, Ordering::SeqCst);
                platform.update_background();
            }
        });
        up
    }

    /// Keeps the device reachable in the background (Android foreground
    /// service) while it has Contacts or is discoverable.
    pub fn set_presence(&self, active: bool) {
        self.presence.store(active, Ordering::SeqCst);
        self.update_background();
    }

    /// Tells the service what is wanted now; false when Android refused it.
    pub(crate) fn update_background(&self) -> bool {
        let steady = self.presence.load(Ordering::SeqCst);
        let want = (
            steady || self.woken_now.load(Ordering::SeqCst),
            self.transfer_active.load(Ordering::SeqCst),
            steady,
        );
        let mut running = self
            .service_running
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *running == want {
            return true;
        }
        // Recorded only once Android accepts, so a refused start is retried
        // on the next change and when the app comes back on screen. A want
        // that returns to what was recorded drops the refused one with it.
        #[cfg(mobile)]
        if !mobile::set_background_service(want.0, want.1, want.2) {
            return false;
        }
        // Desktop keeps running in the tray, so it needs nothing here.
        *running = want;
        true
    }

    fn legacy_path(&self, name: &str) -> PathBuf {
        self.legacy_dir.join(format!("{name}.key"))
    }

    fn read_legacy(&self, name: &str) -> waft_core::Result<Option<Vec<u8>>> {
        match std::fs::read(self.legacy_path(name)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(platform_error(err)),
        }
    }

    fn write_legacy(&self, name: &str, secret: &[u8]) -> waft_core::Result<()> {
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(&self.legacy_dir).map_err(platform_error)?;
            std::fs::write(self.legacy_path(name), secret).map_err(platform_error)
        }
        // Only this user may read the key: other accounts could impersonate the device.
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.legacy_dir)
                .map_err(platform_error)?;
            let path = self.legacy_path(name);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)
                .map_err(platform_error)?;
            // `mode` only applies to a new file; an older key may be world-readable.
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(platform_error)?;
            file.write_all(secret).map_err(platform_error)
        }
    }
}

/// Registers the OS keychain as the default credential store. False when the
/// OS has none (a Linux desktop without a Secret Service).
fn init_keychain() -> bool {
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    // Tauri initialises ndk-context, which this store needs.
    #[cfg(target_os = "android")]
    let store = android_native_keyring_store::Store::new();
    // iOS has only the data protection keychain, kept per app.
    #[cfg(target_os = "ios")]
    let store = apple_native_keyring_store::protected::Store::new();

    match store {
        Ok(store) => {
            keyring_core::set_default_store(store);
            log::info!("secrets are in the OS keychain");
            true
        }
        Err(err) => {
            eprintln!("waft: no OS keychain ({err}); keeping secrets in the app data folder");
            false
        }
    }
}

fn platform_error(err: impl ToString) -> CoreError {
    CoreError::Platform {
        reason: err.to_string(),
    }
}

fn entry(name: &str) -> waft_core::Result<Entry> {
    Entry::new(KEYCHAIN_SERVICE, name).map_err(platform_error)
}

#[cfg(target_os = "android")]
use crate::android as mobile;
#[cfg(target_os = "ios")]
use crate::ios as mobile;

/// Asked once: the plugin's answer doesn't change while the app runs. A failed
/// ask (plugin not loaded yet) sticks for the run; the name then falls back.
#[cfg(mobile)]
fn mobile_device() -> Option<&'static mobile::DeviceInfo> {
    static INFO: std::sync::OnceLock<Option<mobile::DeviceInfo>> = std::sync::OnceLock::new();
    INFO.get_or_init(|| mobile::device_info().ok()).as_ref()
}

/// The computer's own name, as its owner set it (Windows: the PC name Settings
/// shows, not the upper-cased NetBIOS `COMPUTERNAME`).
#[cfg(windows)]
fn host_name() -> Option<String> {
    use windows::Win32::System::SystemInformation::{
        ComputerNamePhysicalDnsHostname, GetComputerNameExW,
    };
    use windows::core::PWSTR;
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` UTF-16 units, which the call updates to the
    // length it wrote.
    unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize])).filter(|n| !n.trim().is_empty())
}

/// macOS and Linux: the hostname is fine for now (`HOSTNAME` is rarely set for
/// a GUI app, so ask `hostname`).
#[cfg(all(not(windows), not(mobile)))]
fn host_name() -> Option<String> {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| {
            let out = std::process::Command::new("hostname").output().ok()?;
            String::from_utf8(out.stdout).ok()
        })
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
}

impl Platform for AppPlatform {
    fn default_device_name(&self) -> String {
        #[cfg(mobile)]
        return mobile_device().map_or_else(
            || {
                if cfg!(target_os = "ios") {
                    "iPhone".into()
                } else {
                    "Android phone".into()
                }
            },
            |info| info.name.clone(),
        );
        #[cfg(desktop)]
        host_name().unwrap_or_else(|| "My computer".into())
    }

    fn device_kind(&self) -> DeviceKind {
        #[cfg(mobile)]
        return match mobile_device() {
            Some(info) if info.tablet => DeviceKind::Tablet,
            _ => DeviceKind::Phone,
        };
        #[cfg(desktop)]
        DeviceKind::Computer
    }

    fn load_secret(&self, name: &str) -> waft_core::Result<Option<Vec<u8>>> {
        if !self.keychain {
            return self.read_legacy(name);
        }
        // macOS ties keychain access to the code signature, and an ad-hoc-signed
        // build has a new one each release, so every update asked for the login
        // password. Keep the key in the data folder; move a keychain key there once.
        if cfg!(target_os = "macos") {
            if let Some(secret) = self.read_legacy(name)? {
                return Ok(Some(secret));
            }
            return match entry(name)?.get_secret() {
                Ok(secret) => {
                    self.write_legacy(name, &secret)?;
                    let _ = entry(name)?.delete_credential();
                    Ok(Some(secret))
                }
                Err(KeyringError::NoEntry) => Ok(None),
                // Usually Deny on the one-time prompt. The key stays in the
                // keychain, so the next launch asks again and keeps this identity.
                Err(err) => Err(platform_error(format!(
                    "macOS didn't let Waft read its device key ({err}).                      Open Waft again and choose Allow when macOS asks for your password."
                ))),
            };
        }
        match entry(name)?.get_secret() {
            Ok(secret) => Ok(Some(secret)),
            Err(KeyringError::NoEntry) => {
                // Migrate a key saved as a plain file by earlier builds, and delete
                // the file only once the keychain hands the same bytes back.
                let Some(secret) = self.read_legacy(name)? else {
                    return Ok(None);
                };
                self.store_secret(name, &secret)?;
                if entry(name)?.get_secret().ok().as_deref() == Some(secret.as_slice()) {
                    let _ = std::fs::remove_file(self.legacy_path(name));
                }
                Ok(Some(secret))
            }
            // A Secret Service that is locked: use the key the file holds, and
            // never make a second identity when there is none.
            Err(err) => match self.read_legacy(name)? {
                Some(secret) if cfg!(target_os = "linux") => {
                    eprintln!(
                        "waft: the OS keychain is unavailable ({err}); using the app data folder"
                    );
                    Ok(Some(secret))
                }
                _ => Err(platform_error(err)),
            },
        }
    }

    fn store_secret(&self, name: &str, secret: &[u8]) -> waft_core::Result<()> {
        if !self.keychain || cfg!(target_os = "macos") {
            return self.write_legacy(name, secret);
        }
        match entry(name)?.set_secret(secret) {
            Ok(()) => Ok(()),
            // A Secret Service can run and still refuse writes (no default
            // keyring). Only a key just made or migrated is stored, so the file loses nothing.
            Err(err) if cfg!(target_os = "linux") => {
                eprintln!(
                    "waft: the OS keychain refused the key ({err}); keeping it in the app data folder"
                );
                self.write_legacy(name, secret)
            }
            Err(err) => Err(platform_error(err)),
        }
    }

    fn notify(&self, notification: Notification) {
        let notifications = self.app.notification();
        if let Notification::OfferClosed { id } = &notification {
            let _ = notifications.remove_active(vec![offer_notification_id(id)]);
            return;
        }
        // The user is looking at the app; the UI already shows it.
        #[cfg(mobile)]
        let focused = mobile::is_foreground();
        #[cfg(desktop)]
        let focused = self
            .app
            .get_webview_window("main")
            .and_then(|w| Some(w.is_visible().ok()? && w.is_focused().ok()?))
            .unwrap_or(false);
        if focused {
            return;
        }
        let (title, body) = notification_text::text(&notification);
        let mut builder = notifications.builder().title(title).body(body);
        // Registered again for each offer: a notification takes its buttons, and
        // so the offer's id, when it is shown.
        let actions = match &notification {
            Notification::IncomingOffer { id, .. } => {
                Some((Some(id), offer_actions(id), OFFER_ACTIONS))
            }
            Notification::OfferDeclined { id } => {
                Some((Some(id), declined_actions(id), DECLINED_ACTIONS))
            }
            Notification::ReceiveConflict { id, .. } => {
                // A swipe can't lose it: the receive waits on it.
                builder = builder.ongoing();
                Some((Some(id), conflict_actions(id), CONFLICT_ACTIONS))
            }
            Notification::TransferFailed {
                resend: Some(id), ..
            } => Some((None, resend_actions(id), RESEND_ACTIONS)),
            _ => None,
        };
        if let Some((offer, actions, kind)) = actions {
            // An offer keeps one notification, which declining or undoing replaces.
            if let Some(id) = offer {
                builder = builder.id(offer_notification_id(id));
            }
            match notifications.register_action_types(vec![actions]) {
                Ok(()) => builder = builder.action_type_id(kind),
                Err(err) => log::warn!("notification actions unavailable: {err}"),
            }
        }
        let result = builder.show();
        if let Err(err) = result {
            eprintln!("waft: notification failed: {err}");
        }
    }

    fn keep_alive(&self, active: bool) {
        self.transfer_active.store(active, Ordering::SeqCst);
        self.update_background();
    }

    #[cfg(target_os = "android")]
    fn push_id(&self) -> Option<String> {
        mobile::push_id()
    }

    fn can_wake(&self) -> bool {
        true
    }

    fn wake(&self, push_id: String) {
        tauri::async_runtime::spawn(async move {
            static CLIENT: std::sync::OnceLock<Option<reqwest::Client>> =
                std::sync::OnceLock::new();
            let client = CLIENT.get_or_init(|| crate::usage::client().ok());
            let Some(client) = client else { return };
            let body = serde_json::json!({ "id": push_id });
            match client.post(WAKE_URL).json(&body).send().await {
                Ok(response) if response.status().is_success() => {}
                // 429 (woken in the last minute) and 404 (push turned off) are expected.
                Ok(response) => log::info!("push wake: {}", response.status()),
                Err(err) => log::warn!("push wake not sent: {err}"),
            }
        });
    }

    #[cfg(desktop)]
    fn free_space(&self) -> Option<u64> {
        fs4::available_space(&self.data_dir).ok()
    }

    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.data_dir.clone())
    }

    #[cfg(target_os = "android")]
    fn vpn_takes_lan(&self) -> bool {
        crate::android::vpn_takes_lan()
    }

    fn download_dir(&self) -> Option<PathBuf> {
        #[cfg(target_os = "android")]
        return Some(crate::android::DOWNLOADS.into());
        // Documents shows in the Files app as On My iPhone › Waft (Info.ios.plist).
        #[cfg(target_os = "ios")]
        return self.app.path().document_dir().ok();
        #[cfg(desktop)]
        self.app.path().download_dir().ok()
    }

    #[cfg(target_os = "android")]
    fn read_item(
        &self,
        source: waft_core::ItemSource,
    ) -> waft_core::BoxFuture<waft_core::Result<waft_core::ItemData>> {
        use waft_core::{ItemData, ItemSource};
        Box::pin(async move {
            match source {
                // A picked folder is a tree: the core opens its files in turn.
                ItemSource::Path { path } if crate::android::is_tree(&path) => {
                    tauri::async_runtime::spawn_blocking(move || crate::android::list_tree(&path))
                        .await
                        .map_err(platform_error)?
                }
                ItemSource::Path { path } if path.starts_with("content://") => {
                    tauri::async_runtime::spawn_blocking(move || crate::android::open_file(&path))
                        .await
                        .map_err(platform_error)?
                        .map(ItemData::File)
                }
                ItemSource::Path { path } => Ok(ItemData::Path(path.into())),
                // The core reads pasted text itself; it never comes here.
                ItemSource::Browser { .. } | ItemSource::Text { .. } => {
                    Err(CoreError::Unimplemented {
                        feature: "browser files".into(),
                    })
                }
            }
        })
    }

    /// Downloads and picked folders are written through the plugin.
    #[cfg(target_os = "android")]
    fn receive_sink(
        &self,
        folder: Option<String>,
        _files: usize,
    ) -> waft_core::BoxFuture<waft_core::Result<Option<Box<dyn waft_core::FileSink>>>> {
        let sink = folder.map(|folder| {
            Box::new(crate::android::ReceivedFolder::new(&folder)) as Box<dyn waft_core::FileSink>
        });
        Box::pin(async move { Ok(sink) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_button_names_its_offer() {
        // Android reports a button with `notification: null`.
        let done: tauri_plugin_notification::ActionPerformed =
            serde_json::from_value(serde_json::json!({
                "actionId": "accept:t1",
                "inputValue": null,
                "notification": null,
            }))
            .unwrap();
        let t1 = TransferId("t1".into());
        assert_eq!(
            offer_answer(done.action_id()),
            Some((t1.clone(), Button::Accept))
        );
        assert_eq!(
            offer_answer("decline:t1"),
            Some((t1.clone(), Button::Decline))
        );
        assert_eq!(offer_answer("undo:t1"), Some((t1.clone(), Button::Undo)));
        assert_eq!(
            offer_answer("keepBoth:t1"),
            Some((t1.clone(), Button::KeepBoth))
        );
        assert_eq!(offer_answer("replace:t1"), Some((t1, Button::Replace)));
        assert_eq!(offer_answer("tap"), None);
        assert_eq!(offer_answer("dismiss:t1"), None);
    }
}
