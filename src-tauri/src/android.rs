//! The Android half of the shell: registers `WaftPlugin.kt` (in
//! `gen/android/app/src/main/java/app/usewaft/android/`) and receives its
//! callbacks over JNI.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use jni::JNIEnv;
use jni::objects::{JObject, JString};
use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Wry};
use waft_core::{ContactId, Core, CoreError, SendItem};

static PLUGIN: OnceLock<PluginHandle<Wry>> = OnceLock::new();
static CORE: OnceLock<Arc<Core>> = OnceLock::new();
static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn init() -> TauriPlugin<Wry> {
    Builder::new("waft")
        .setup(|_app, api| {
            let handle = api.register_android_plugin("app.usewaft.android", "WaftPlugin")?;
            let _ = PLUGIN.set(handle);
            Ok(())
        })
        .build()
}

/// Hands the started core and app to the JNI callbacks below.
pub fn attach(app: AppHandle, core: Arc<Core>) {
    let _ = APP.set(app);
    let _ = CORE.set(core);
}

fn plugin() -> waft_core::Result<&'static PluginHandle<Wry>> {
    PLUGIN.get().ok_or_else(|| CoreError::Platform {
        reason: "the Android plugin is not loaded".into(),
    })
}

fn call<T: serde::de::DeserializeOwned>(
    command: &str,
    args: impl Serialize,
) -> waft_core::Result<T> {
    plugin()?
        .run_mobile_plugin(command, args)
        .map_err(|err| CoreError::Platform {
            reason: err.to_string(),
        })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    active: bool,
    transfer: bool,
}

/// Starts, updates or stops the foreground service: `active` keeps the
/// endpoint reachable, `transfer` holds the wake and Wi-Fi locks. False when
/// Android refused it.
pub fn set_background_service(active: bool, transfer: bool) -> bool {
    match call::<serde_json::Value>("setBackgroundService", Active { active, transfer }) {
        Ok(_) => true,
        Err(err) => {
            eprintln!("waft: background service: {err}");
            false
        }
    }
}

#[derive(Serialize)]
struct ThemeArgs {
    theme: &'static str,
}

/// Dark or light status and navigation bar icons, to match the app's theme
/// (Android follows only the system's on its own).
pub fn set_theme(theme: waft_core::Theme) {
    let theme = match theme {
        waft_core::Theme::Light => "light",
        waft_core::Theme::Dark => "dark",
        waft_core::Theme::System => "system",
    };
    if let Err(err) = call::<serde_json::Value>("setTheme", ThemeArgs { theme }) {
        eprintln!("waft: system bar theme: {err}");
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PickArgs {
    media: bool,
}

#[derive(Deserialize)]
struct Picked {
    items: Vec<SendItem>,
}

/// The system document picker, or the photo picker when `media` is set. The
/// items keep a persisted read grant, so an Outbox send can read them later.
pub fn pick_files(media: bool) -> waft_core::Result<Vec<SendItem>> {
    Ok(call::<Picked>("pickFiles", PickArgs { media })?.items)
}

#[derive(Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    pub tablet: bool,
}

/// The user-facing device name and whether the screen is tablet-sized.
pub fn device_info() -> waft_core::Result<DeviceInfo> {
    call("deviceInfo", ())
}

#[derive(Deserialize)]
struct PickedDirectory {
    uri: Option<String>,
}

/// A SAF tree URI the app may write into, with a persisted grant.
pub fn pick_directory() -> waft_core::Result<Option<String>> {
    Ok(call::<PickedDirectory>("pickDirectory", ())?.uri)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateArgs<'a> {
    name: &'a str,
    tree_uri: Option<&'a str>,
}

#[derive(Deserialize)]
struct Created {
    fd: i32,
    uri: String,
}

#[derive(Serialize)]
struct FinishArgs<'a> {
    uri: &'a str,
    name: &'a str,
    keep: bool,
}

#[derive(Deserialize)]
struct Saved {
    uri: String,
}

/// What `download_dir()` returns on Android: received files go through
/// [`save_received`] into MediaStore Downloads, which the core can't write.
pub const DOWNLOADS: &str = "content://media/external/downloads";

#[derive(Serialize)]
struct OpenArgs<'a> {
    uri: &'a str,
}

#[derive(Deserialize)]
struct Opened {
    fd: i32,
}

/// Opens a content URI for reading. The plugin detaches the descriptor, so
/// the returned file owns it.
pub fn open_file(uri: &str) -> waft_core::Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    let Opened { fd } = call("openFile", OpenArgs { uri })?;
    // SAFETY: the plugin hands over a fresh descriptor nobody else closes.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Whether `uri` names a picked folder (a SAF tree) rather than one document.
pub fn is_tree(uri: &str) -> bool {
    uri.starts_with("content://") && uri.contains("/tree/") && !uri.contains("/document/")
}

/// The files inside a picked folder, named by their path under it
/// ("Trip/sub/a.jpg") and read through their own document URIs.
pub fn list_tree(uri: &str) -> waft_core::Result<Vec<SendItem>> {
    let items = call::<Picked>("listTree", OpenArgs { uri })?.items;
    if items.is_empty() {
        return Err(CoreError::InvalidInput {
            reason: "that folder has no files in it".into(),
        });
    }
    Ok(items)
}

/// Shows what a receive saved: a file or picked folder in whatever app views
/// it, and [`DOWNLOADS`] in the Downloads app.
pub fn open_received(uri: &str) -> waft_core::Result<()> {
    call::<serde_json::Value>("openReceived", OpenArgs { uri }).map(|_| ())
}

/// Creates an unfinished received file in Downloads (MediaStore, pending) or
/// in a SAF folder from [`pick_directory`] (as `name.part`) and opens it for
/// writing. `name` may hold `/` for files inside a sent folder. Returns the
/// file and its content URI.
pub fn create_received(
    name: &str,
    tree_uri: Option<&str>,
) -> waft_core::Result<(std::fs::File, String)> {
    use std::os::fd::FromRawFd;
    let Created { fd, uri } = call("createReceived", CreateArgs { name, tree_uri })?;
    // SAFETY: the plugin hands over a fresh descriptor nobody else closes.
    Ok((unsafe { std::fs::File::from_raw_fd(fd) }, uri))
}

/// Publishes a file from [`create_received`] under its real name, or deletes
/// it. Returns its final content URI.
pub fn finish_received(uri: &str, name: &str, keep: bool) -> waft_core::Result<String> {
    Ok(call::<Saved>("finishReceived", FinishArgs { uri, name, keep })?.uri)
}

/// Called by `WaftPlugin` (debounced) when the default network changes.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeNetworkChanged(
    _env: JNIEnv,
    _this: JObject,
) {
    if let Some(core) = CORE.get().cloned() {
        tauri::async_runtime::spawn(async move { core.network_changed().await });
    }
}

/// Called by `WaftPlugin` with the items another app shared to Waft, as a
/// JSON array of [`SendItem`]s, and the contact id when the share picked one
/// of my devices in the share sheet (null otherwise).
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeItemsShared(
    mut env: JNIEnv,
    _this: JObject,
    json: JString,
    to: JString,
) {
    let Ok(json) = env.get_string(&json) else {
        return;
    };
    let to = if to.is_null() {
        None
    } else {
        env.get_string(&to)
            .ok()
            .map(|id| ContactId(String::from(id)))
    };
    match serde_json::from_str::<Vec<SendItem>>(&String::from(json)) {
        Ok(items) => crate::external::offer(APP.get(), items, to),
        Err(err) => eprintln!("waft: bad shared items: {err}"),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareTarget<'a> {
    id: &'a str,
    name: &'a str,
    photo: Option<&'a str>,
}

#[derive(Serialize)]
struct ShareTargets<'a> {
    targets: Vec<ShareTarget<'a>>,
}

/// Publishes my devices and favourites to Android's share sheet (Direct Share), so a share
/// can go straight to one. Called at start and whenever contacts change.
pub fn set_share_targets(contacts: &[waft_core::Contact]) {
    // My devices and favourite people; favourites rank first.
    let mut picked: Vec<_> = contacts
        .iter()
        .filter(|c| (c.kind == waft_core::ContactKind::MyDevice || c.favorite) && !c.blocked)
        .collect();
    picked.sort_by_key(|c| !c.favorite);
    let targets = picked
        .into_iter()
        .map(|c| ShareTarget {
            id: &c.id.0,
            name: &c.name,
            photo: c.photo.as_deref(),
        })
        .collect();
    if let Err(err) = call::<serde_json::Value>("setShareTargets", ShareTargets { targets }) {
        eprintln!("waft: share targets: {err}");
    }
}

/// Called by `WaftPlugin` with a `waft://` link another app opened.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeLinkOpened(
    mut env: JNIEnv,
    _this: JObject,
    url: JString,
) {
    if let Ok(url) = env.get_string(&url) {
        crate::external::offer_link(APP.get(), String::from(url));
    }
}

/// Whether the app is on screen, from `WaftPlugin`'s resume and pause
/// (tao reports neither visibility nor focus on Android).
static FOREGROUND: AtomicBool = AtomicBool::new(false);

pub fn is_foreground() -> bool {
    FOREGROUND.load(Ordering::Relaxed)
}

/// Called by `WaftPlugin` when the app comes on screen or leaves it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeForeground(
    _env: JNIEnv,
    _this: JObject,
    foreground: jni::sys::jboolean,
) {
    FOREGROUND.store(foreground != 0, Ordering::Relaxed);
}

/// Whether a VPN routes the Wi-Fi's subnet (or everything) through itself,
/// from `WaftPlugin` on each network change.
static VPN_TAKES_LAN: AtomicBool = AtomicBool::new(false);

pub fn vpn_takes_lan() -> bool {
    VPN_TAKES_LAN.load(Ordering::Relaxed)
}

/// Called by `WaftPlugin` before it reports a network change.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeVpnTakesLan(
    _env: JNIEnv,
    _this: JObject,
    takes: jni::sys::jboolean,
) {
    VPN_TAKES_LAN.store(takes != 0, Ordering::Relaxed);
}
