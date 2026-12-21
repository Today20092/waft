//! The iOS half of the shell: registers `WaftPlugin.swift` (in `ios/`, linked
//! by `build.rs`) and receives its callbacks as exported C functions.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use tauri::Wry;
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use waft_core::{Core, CoreError};

tauri::ios_plugin_binding!(init_plugin_waft);

static PLUGIN: OnceLock<PluginHandle<Wry>> = OnceLock::new();
static CORE: OnceLock<Arc<Core>> = OnceLock::new();

pub fn init() -> TauriPlugin<Wry> {
    Builder::new("waft")
        .setup(|_app, api| {
            let handle = api.register_ios_plugin(init_plugin_waft)?;
            let _ = PLUGIN.set(handle);
            Ok(())
        })
        .build()
}

/// Hands the started core to the callbacks below, and clears the folder copies
/// (`pick_folder`) the Outbox no longer needs.
pub fn attach(core: Arc<Core>) {
    let keep = waiting_paths(&core.outbox());
    let _ = CORE.set(core.clone());
    core.set_in_view(FOREGROUND.load(Ordering::Relaxed));
    // Off the setup thread: the plugin's commands wait while setup runs.
    std::thread::spawn(move || {
        if let Err(err) = call::<serde_json::Value>("clearPicked", Keep { keep }) {
            eprintln!("waft: clearing picked folders: {err}");
        }
    });
}

#[derive(Serialize)]
struct Keep {
    keep: Vec<String>,
}

/// The paths Outbox entries still read from; a picked folder they lie in stays.
fn waiting_paths(outbox: &[waft_core::OutboxEntry]) -> Vec<String> {
    outbox
        .iter()
        .flat_map(|entry| &entry.items)
        .filter_map(|item| match &item.source {
            waft_core::ItemSource::Path { path } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

fn call<T: serde::de::DeserializeOwned>(
    command: &str,
    args: impl Serialize,
) -> waft_core::Result<T> {
    PLUGIN
        .get()
        .ok_or_else(|| CoreError::Platform {
            reason: "the iOS plugin is not loaded".into(),
        })?
        .run_mobile_plugin(command, args)
        .map_err(|err| CoreError::Platform {
            reason: err.to_string(),
        })
}

#[derive(Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    pub tablet: bool,
}

/// The device's name ("iPhone" on iOS 16 and later) and whether it is an iPad.
pub fn device_info() -> waft_core::Result<DeviceInfo> {
    call("deviceInfo", ())
}

/// Whether Waft may notify. iOS can't report the local network.
pub fn permissions() -> waft_core::Result<crate::permissions::Permissions> {
    call("permissions", ())
}

#[derive(Serialize)]
struct PermissionArgs {
    permission: crate::permissions::Permission,
}

/// iOS's prompt, or Waft's page in Settings once the prompt can't show.
pub fn ask_permission(
    permission: crate::permissions::Permission,
) -> waft_core::Result<crate::permissions::Permissions> {
    call("askPermission", PermissionArgs { permission })
}

pub fn notification(notice: crate::notifications::mobile::Notice) -> waft_core::Result<()> {
    call::<serde_json::Value>("updateNotification", notice).map(|_| ())
}

#[derive(Serialize)]
struct ThemeArgs {
    theme: &'static str,
}

/// Light or dark status bar and system controls, to match the app's theme.
pub fn set_theme(theme: waft_core::Theme) {
    let theme = match theme {
        waft_core::Theme::Light => "light",
        waft_core::Theme::Dark => "dark",
        waft_core::Theme::System => "system",
    };
    if let Err(err) = call::<serde_json::Value>("setTheme", ThemeArgs { theme }) {
        eprintln!("waft: theme: {err}");
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    active: bool,
    transfer: bool,
}

/// iOS has no foreground service: while `transfer` is set, a background task
/// gives a transfer about 30 seconds to finish after the person leaves Waft.
pub fn set_background_service(active: bool, transfer: bool, _steady: bool) -> bool {
    match call::<serde_json::Value>("setBackgroundService", Active { active, transfer }) {
        Ok(_) => true,
        Err(err) => {
            eprintln!("waft: background task: {err}");
            false
        }
    }
}

#[derive(Deserialize)]
struct PickedFolder {
    path: Option<String>,
}

/// A folder to send, copied into the app's Caches (iOS grants access to a
/// picked folder only while the picker's URL is held).
pub fn pick_folder() -> waft_core::Result<Option<String>> {
    Ok(call::<PickedFolder>("pickFolder", ())?.path)
}

/// Whether the app is on screen, from `WaftPlugin`'s active and background
/// notifications.
static FOREGROUND: AtomicBool = AtomicBool::new(true);

/// Called by `WaftPlugin` when the app comes on screen or leaves it.
#[unsafe(no_mangle)]
pub extern "C" fn waft_ios_foreground(active: bool) {
    FOREGROUND.store(active, Ordering::Relaxed);
    if let Some(core) = CORE.get() {
        core.set_in_view(active);
    }
    // Back on screen: redial contacts now, as Android does.
    if active && let Some(core) = CORE.get().cloned() {
        tauri::async_runtime::spawn(async move { core.network_changed().await });
    }
}

/// Called by `WaftPlugin` (debounced) when the network path changes, as
/// Android's connectivity callback does: contacts reconnect at once and
/// Nearby checks again whether it can be heard.
#[unsafe(no_mangle)]
pub extern "C" fn waft_ios_network_changed() {
    if let Some(core) = CORE.get().cloned() {
        tauri::async_runtime::spawn(async move { core.network_changed().await });
    }
}

/// The Swift delegate passes a UTF-8 string for the duration of this call.
#[unsafe(no_mangle)]
unsafe extern "C" fn waft_ios_notification(action: *const std::ffi::c_char) {
    // SAFETY: Swift's withCString keeps the nul-terminated string alive here.
    if let Ok(action) = unsafe { std::ffi::CStr::from_ptr(action) }.to_str() {
        crate::notifications::tapped(action.to_owned());
    }
}
