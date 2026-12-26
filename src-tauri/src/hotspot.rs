//! The offline network: an Android phone hosts a Wi-Fi network without
//! internet (`WaftPlugin.kt`'s `startHotspot`), and another device joins it
//! from a QR code. Nearby and direct transfers then run over it unchanged.
//! Desktop and iOS can't host one from an app.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::Result;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Hotspot {
    pub ssid: String,
    /// `None` for an open network.
    pub password: Option<String>,
    /// WPA3 only, so the QR code says `SAE` instead of `WPA`.
    pub wpa3_only: bool,
}

/// Android or the user stopped the offline network outside the app (Wi-Fi
/// settings, another app's hotspot, Waft's window closed), so the UI stops
/// showing its QR code.
#[derive(Debug, Clone, Serialize, Deserialize, Type, tauri_specta::Event)]
pub struct HotspotStopped;

/// Returns the offline network that can be joined by QR, if one is running.
#[tauri::command]
#[specta::specta]
pub async fn current_hotspot() -> Result<Option<Hotspot>> {
    #[cfg(target_os = "android")]
    return tauri::async_runtime::spawn_blocking(crate::android::current_hotspot)
        .await
        .map_err(crate::shell_error)?;
    #[cfg(not(target_os = "android"))]
    Ok(None)
}

/// Starts this phone's offline network, or returns the one already running.
#[tauri::command]
#[specta::specta]
pub async fn start_hotspot() -> Result<Hotspot> {
    #[cfg(target_os = "android")]
    return tauri::async_runtime::spawn_blocking(crate::android::start_hotspot)
        .await
        .map_err(crate::shell_error)?;
    #[cfg(not(target_os = "android"))]
    Err(waft_core::CoreError::Unimplemented {
        feature: "hosting an offline network".into(),
    })
}

/// Stops this phone's offline network, if it runs.
#[tauri::command]
#[specta::specta]
pub async fn stop_hotspot() -> Result<()> {
    #[cfg(target_os = "android")]
    return tauri::async_runtime::spawn_blocking(crate::android::stop_hotspot)
        .await
        .map_err(crate::shell_error)?;
    #[cfg(not(target_os = "android"))]
    Ok(())
}
