//! The shell's permission commands: whether Android, iOS or macOS lets Waft
//! notify, whether a phone lets it reach the local network, and a way to ask.
//! Windows and Linux need no permission for either.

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
    /// Finding phones over Bluetooth (ADR 0025); `None` where Waft has no such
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
    #[cfg(target_os = "macos")]
    let notifications = macos::notifications().await;
    #[cfg(all(desktop, not(target_os = "macos")))]
    let notifications = Access::Granted;
    #[cfg(desktop)]
    Ok(Permissions {
        notifications,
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
    #[cfg(target_os = "macos")]
    if permission == Permission::Notifications {
        macos::ask_notifications().await?;
    }
    #[cfg(desktop)]
    {
        let _ = permission;
        permissions().await
    }
}

/// Notifications in macOS's own settings, for those `notifications::mac` posts.
#[cfg(target_os = "macos")]
pub(crate) mod macos {
    use std::sync::Mutex;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNNotificationSettings,
        UNUserNotificationCenter,
    };
    use tokio::sync::oneshot;

    use super::Access;
    use crate::{Result, shell_error};

    /// macOS answers at once; this only keeps a system that never does from
    /// holding up the screen.
    pub(crate) const ANSWER_WAIT: Duration = Duration::from_secs(3);

    /// Outside an app bundle (`pnpm tauri dev`) macOS keeps no such setting,
    /// and asking for the notification center crashes.
    pub(crate) fn bundled() -> bool {
        let bundle = NSBundle::mainBundle();
        bundle.bundleIdentifier().is_some() && bundle.bundlePath().to_string().ends_with(".app")
    }

    /// An Objective-C block can be called more than once; the first call answers.
    fn answer<T>() -> (impl Fn(T), oneshot::Receiver<T>) {
        let (tx, rx) = oneshot::channel();
        let tx = Mutex::new(Some(tx));
        let send = move |value| {
            if let Some(tx) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = tx.send(value);
            }
        };
        (send, rx)
    }

    pub(crate) async fn notifications() -> Access {
        if !bundled() {
            return Access::Granted;
        }
        let rx = {
            let (send, rx) = answer();
            let block = RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
                // SAFETY: macOS passes a live settings object for the call.
                send(unsafe { settings.as_ref() }.authorizationStatus());
            });
            UNUserNotificationCenter::currentNotificationCenter()
                .getNotificationSettingsWithCompletionHandler(&block);
            rx
        };
        match tokio::time::timeout(ANSWER_WAIT, rx).await {
            Ok(Ok(status)) => access(status),
            _ => {
                log::warn!("macOS didn't say whether Waft may notify");
                Access::Granted
            }
        }
    }

    fn access(status: UNAuthorizationStatus) -> Access {
        match status {
            UNAuthorizationStatus::Denied => Access::Blocked,
            UNAuthorizationStatus::NotDetermined => Access::Ask,
            _ => Access::Granted,
        }
    }

    /// Shows macOS's question the first time, and Waft's page in System
    /// Settings once it has been answered.
    pub async fn ask_notifications() -> Result<()> {
        match notifications().await {
            Access::Granted | Access::Unsupported => Ok(()),
            Access::Ask => {
                let rx = {
                    let (send, rx) = answer();
                    let block = RcBlock::new(move |_: Bool, _: *mut NSError| send(()));
                    UNUserNotificationCenter::currentNotificationCenter()
                        .requestAuthorizationWithOptions_completionHandler(
                            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                            &block,
                        );
                    rx
                };
                // Waits for the person, so no time limit.
                let _ = rx.await;
                Ok(())
            }
            Access::Blocked => {
                let id = NSBundle::mainBundle()
                    .bundleIdentifier()
                    .map(|id| id.to_string())
                    .unwrap_or_default();
                tauri_plugin_opener::open_url(
                    format!(
                        "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id={id}"
                    ),
                    None::<&str>,
                )
                .map_err(shell_error)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_a_no_in_system_settings_is_blocked() {
            assert_eq!(access(UNAuthorizationStatus::Denied), Access::Blocked);
            assert_eq!(access(UNAuthorizationStatus::NotDetermined), Access::Ask);
            assert_eq!(access(UNAuthorizationStatus::Authorized), Access::Granted);
            assert_eq!(access(UNAuthorizationStatus::Provisional), Access::Granted);
        }
    }
}
