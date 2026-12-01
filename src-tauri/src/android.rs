//! The Android half of the shell: registers `WaftPlugin.kt` (in
//! `gen/android/app/src/main/java/app/usewaft/android/`) and receives its
//! callbacks over JNI.

use std::sync::{Arc, OnceLock};

use jni::JNIEnv;
use jni::objects::{JObject, JString};
use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Wry};
use waft_core::{Core, CoreError, SendItem};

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
}

/// Starts or stops the foreground service that keeps the endpoint reachable.
pub fn set_background_service(active: bool) {
    if let Err(err) = call::<serde_json::Value>("setBackgroundService", Active { active }) {
        eprintln!("waft: background service: {err}");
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
struct PickedDirectory {
    uri: Option<String>,
}

/// A SAF tree URI the app may write into, with a persisted grant.
pub fn pick_directory() -> waft_core::Result<Option<String>> {
    Ok(call::<PickedDirectory>("pickDirectory", ())?.uri)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveArgs<'a> {
    path: &'a str,
    name: &'a str,
    tree_uri: Option<&'a str>,
}

#[derive(Deserialize)]
struct Saved {
    uri: String,
}

/// Copies a received file out of app storage into Downloads (MediaStore), or
/// into a SAF folder from [`pick_directory`]. Returns the new content URI.
// TODO(waft): call from the core's receive sink once Platform grows one.
#[allow(dead_code)]
pub fn save_received(path: &str, name: &str, tree_uri: Option<&str>) -> waft_core::Result<String> {
    let args = SaveArgs {
        path,
        name,
        tree_uri,
    };
    Ok(call::<Saved>("saveReceived", args)?.uri)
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
/// JSON array of [`SendItem`]s.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeItemsShared(
    mut env: JNIEnv,
    _this: JObject,
    json: JString,
) {
    let Ok(json) = env.get_string(&json) else {
        return;
    };
    match serde_json::from_str::<Vec<SendItem>>(&String::from(json)) {
        Ok(items) => crate::external::offer(APP.get(), items),
        Err(err) => eprintln!("waft: bad shared items: {err}"),
    }
}
