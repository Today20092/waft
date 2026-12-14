//! The shell's permission commands: whether Android or iOS lets Waft notify and
//! reach the local network, and a way to ask. Desktop needs no permission for either.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Access {
    Granted,
    /// The system dialog can still ask.
    Ask,
    /// Only the system's settings can turn it on.
    Blocked,
    /// This device can't do it at all.
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    Notifications,
    LocalNetwork,
    Bluetooth,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    pub notifications: Access,
    /// `None` where the system has no such permission (before Android 16,
    /// desktop) or can't report it (iOS, which asks on first use).
    pub local_network: Option<Access>,
    /// Finding phones over Bluetooth (ADR 0022); `None` where Waft has no such
    /// thing. Asked for only once the user turns it on.
    #[serde(default)]
    pub bluetooth: Option<Access>,
    /// Whether a push can wake Waft here (ADR 0016): Android with Google Play
    /// Services. Without it Wake by push can't work, so the UI hides it.
    #[serde(default)]
    pub push_wake: bool,
}

/// What the system allows Waft right now.
#[tauri::command]
#[specta::specta]
pub async fn permissions() -> Result<Permissions> {
    #[cfg(target_os = "android")]
    return tauri::async_runtime::spawn_blocking(crate::android::permissions)
        .await
        .map_err(crate::shell_error)?;
    #[cfg(target_os = "ios")]
    return tauri::async_runtime::spawn_blocking(crate::ios::permissions)
        .await
        .map_err(crate::shell_error)?;
    #[cfg(desktop)]
    Ok(Permissions {
        notifications: Access::Granted,
        local_network: None,
        bluetooth: None,
        push_wake: false,
    })
}

/// Shows the system's dialog for `permission`, or its settings page once the
/// dialog can't show any more. Returns the permissions after the dialog; after
/// the settings page, the UI checks again when it comes back.
#[tauri::command]
#[specta::specta]
pub async fn ask_permission(permission: Permission) -> Result<Permissions> {
    #[cfg(target_os = "android")]
    return tauri::async_runtime::spawn_blocking(move || {
        crate::android::ask_permission(permission)
    })
    .await
    .map_err(crate::shell_error)?;
    #[cfg(target_os = "ios")]
    return tauri::async_runtime::spawn_blocking(move || crate::ios::ask_permission(permission))
        .await
        .map_err(crate::shell_error)?;
    #[cfg(desktop)]
    {
        let _ = permission;
        permissions().await
    }
}
