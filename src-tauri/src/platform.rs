//! Desktop, Android and iOS adapters for the core's [`Platform`] seam.

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
#[cfg(any(target_os = "android", test))]
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Weak};

use tauri::AppHandle;
#[cfg(not(target_os = "android"))]
use tauri::Manager;
#[cfg(target_os = "android")]
use waft_core::CoreError;
use waft_core::{DeviceKind, Notification, Platform};

use crate::background::BackgroundState;
use crate::notifications::Notifier;
use crate::secrets::SecretStore;
#[cfg(target_os = "android")]
use crate::secrets::platform_error;

pub struct AppPlatform {
    /// For the download folder (Android has its own).
    #[cfg_attr(target_os = "android", allow(dead_code))]
    app: AppHandle,
    data_dir: PathBuf,
    secrets: SecretStore,
    /// What the phone's background service should do, and was told.
    background: BackgroundState,
    notifier: Notifier,
    /// This platform, for `keep_alive` to hand its work to another thread.
    me: Weak<AppPlatform>,
    /// Counts push wakes; the newest one's window keeps the service up.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    woken: AtomicU64,
}

/// Where a Contact's push ID is woken (ADR 0016).
const WAKE_URL: &str = "https://api.usewaft.app/push/wake";

/// Android reports 0 while offline. Keep the last known network across that gap.
#[cfg(any(target_os = "android", test))]
pub(crate) fn network_switched(last: &AtomicI64, network: i64) -> bool {
    if network == 0 {
        return false;
    }
    let previous = last.swap(network, Ordering::Relaxed);
    previous != 0 && previous != network
}

#[test]
fn only_a_switch_between_known_networks_ends_connections() {
    let last = AtomicI64::new(0);
    for report in [0, 1, 1, 0, 1, 0] {
        assert!(!network_switched(&last, report));
    }
    assert!(network_switched(&last, 2));
    assert!(!network_switched(&last, 2));
}

impl AppPlatform {
    /// `separate_secrets` keeps secrets in `data_dir` instead of the keychain,
    /// so a second dev instance (`WAFT_DATA_DIR`) gets its own device key.
    pub fn new(app: AppHandle, data_dir: PathBuf, separate_secrets: bool) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            notifier: Notifier::start(app.clone()),
            app,
            secrets: SecretStore::new(&data_dir, separate_secrets),
            data_dir,
            background: BackgroundState::default(),
            me: me.clone(),
            woken: AtomicU64::new(0),
        })
    }

    /// See [`SecretStore::key_is_gone`].
    #[cfg(target_os = "android")]
    pub fn key_is_gone(&self) -> bool {
        self.secrets.key_is_gone()
    }

    /// See [`SecretStore::start_over`].
    #[cfg(target_os = "android")]
    pub fn start_over(&self) -> waft_core::Result<()> {
        self.secrets.start_over()
    }

    /// A push wake arrived: stay reachable for the wake lock’s lifetime. False when
    /// Android refused the background service. `WakeService` holds a wake lock
    /// for the same window, so this sleep isn't frozen by Doze.
    #[cfg(target_os = "android")]
    pub fn hold_awake(self: &Arc<Self>, window: std::time::Duration) -> bool {
        let this_wake = self.woken.fetch_add(1, Ordering::SeqCst) + 1;
        self.background.set_woken(true);
        let up = self.update_background();
        let platform = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(window).await;
            if platform.woken.load(Ordering::SeqCst) == this_wake {
                platform.background.set_woken(false);
                platform.update_background();
            }
        });
        up
    }

    /// Keeps the device reachable in the background (Android foreground
    /// service) while it has Contacts or is discoverable.
    pub fn set_presence(&self, active: bool) {
        self.background.set_presence(active);
        self.update_background();
    }

    /// Tells the service what is wanted now; false when Android refused it.
    pub(crate) fn update_background(&self) -> bool {
        #[cfg(mobile)]
        let apply = |w: crate::background::BackgroundWant| {
            mobile::set_background_service(w.active, w.transfer, w.steady)
        };
        // Desktop keeps running in the tray, so it needs nothing here.
        #[cfg(desktop)]
        let apply = |_| true;
        let up = self.background.update(apply);
        #[cfg(target_os = "android")]
        mobile::pause_if_uncovered(self);
        up
    }

    #[cfg(target_os = "android")]
    pub(crate) fn transfer_uncovered(&self) -> bool {
        self.background.transfer_uncovered()
    }

    #[cfg(target_os = "android")]
    pub(crate) fn promotion_refused(&self) {
        self.background.promotion_refused();
        mobile::pause_if_uncovered(self);
    }

    /// Android dropped the service's `dataSync` type (its daily budget ran out,
    /// #489): the next [`Self::update_background`] (at the latest when Waft is
    /// back on screen, which resets the budget) asks for it again.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn transfer_dropped(&self) {
        self.background.transfer_dropped();
        #[cfg(target_os = "android")]
        mobile::pause_if_uncovered(self);
    }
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
        self.secrets.load(name)
    }

    fn store_secret(&self, name: &str, secret: &[u8]) -> waft_core::Result<()> {
        self.secrets.store(name, secret)
    }

    fn notify(&self, notification: Notification) {
        self.notifier.show(notification);
    }

    /// The notification plugin, which Windows and an unbundled Mac build use,
    /// can't take a shown one away.
    fn can_close_notifications(&self) -> bool {
        #[cfg(target_os = "macos")]
        return crate::permissions::macos::bundled();
        #[cfg(not(target_os = "macos"))]
        !cfg!(windows)
    }

    fn keep_alive(&self, active: bool) {
        self.background.set_transfer(active);
        // Not on the core's task, which holds its transfers' lock: the plugin
        // call can be slow. Each run reads the want under the lock, so the last run applies the newest.
        let me = self.me.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(platform) = me.upgrade() {
                platform.update_background();
            }
        });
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
    fn peer_link(&self) -> Option<Arc<dyn waft_core::PeerLink>> {
        Some(Arc::new(crate::bluetooth::PhoneRadios::new()))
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
