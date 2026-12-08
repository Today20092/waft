//! Open at login, desktop only. The OS keeps the setting (the Run key on
//! Windows, a LaunchAgent on macOS, an autostart entry on Linux), so turning it
//! off in Task Manager or System Settings shows here too; Waft stores no copy.
//! A login launch starts in the tray with the window hidden.
//!
//! Built on `tauri-plugin-autostart` (MIT OR Apache-2.0).

use waft_core::CoreError;

type Result<T> = std::result::Result<T, CoreError>;

/// Added to the login launch so it starts hidden.
#[cfg(desktop)]
const HIDDEN: &str = "--hidden";

#[cfg(desktop)]
pub fn plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri_plugin_autostart::Builder::new().arg(HIDDEN).build()
}

/// Whether the OS started this launch at login, from `Updates::launch_args`.
#[cfg(desktop)]
pub fn started_hidden(args: &[String]) -> bool {
    args.iter().any(|arg| arg == HIDDEN)
}

#[cfg(desktop)]
fn failed(error: impl std::fmt::Display) -> CoreError {
    CoreError::Platform {
        reason: error.to_string(),
    }
}

/// Whether Waft opens when the user signs in. Always false on phones.
#[tauri::command]
#[specta::specta]
pub fn open_at_login(app: tauri::AppHandle) -> Result<bool> {
    #[cfg(desktop)]
    {
        use tauri_plugin_autostart::ManagerExt;
        app.autolaunch().is_enabled().map_err(failed)
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(false)
    }
}

/// Turns opening at login on or off, and returns the state the OS now reports.
#[tauri::command]
#[specta::specta]
pub fn set_open_at_login(app: tauri::AppHandle, on: bool) -> Result<bool> {
    #[cfg(desktop)]
    {
        use tauri_plugin_autostart::ManagerExt;
        let launcher = app.autolaunch();
        if on {
            launcher.enable()
        } else {
            launcher.disable()
        }
        .map_err(failed)?;
        launcher.is_enabled().map_err(failed)
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, on);
        Err(CoreError::Unimplemented {
            feature: "opening at login".into(),
        })
    }
}
