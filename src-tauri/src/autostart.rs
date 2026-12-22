//! Open at login, desktop only. The OS keeps the setting (the Run key on
//! Windows, a LaunchAgent on macOS, an autostart entry on Linux), so turning it
//! off in Task Manager or System Settings shows here too; Waft stores no copy.
//! macOS keeps the LaunchAgent's file when System Settings turns it off, so
//! there the file alone doesn't answer: `login_items` asks the system.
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
        let enabled = app.autolaunch().is_enabled().map_err(failed)?;
        #[cfg(target_os = "macos")]
        let enabled = enabled && !login_items::turned_off(&app)?;
        Ok(enabled)
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(false)
    }
}

/// Turns opening at login on or off, and returns the state the OS now reports.
/// On macOS only the user can undo a "no" in System Settings, so turning it on
/// then returns `false` and opens the page where they can.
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
        let enabled = launcher.is_enabled().map_err(failed)?;
        #[cfg(target_os = "macos")]
        if enabled && login_items::turned_off(&app)? {
            login_items::open_settings();
            return Ok(false);
        }
        Ok(enabled)
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, on);
        Err(CoreError::Unimplemented {
            feature: "opening at login".into(),
        })
    }
}

/// What System Settings → Login Items says about Waft's LaunchAgent.
#[cfg(target_os = "macos")]
mod login_items {
    use objc2::runtime::AnyClass;
    use objc2_foundation::{NSString, NSURL};
    use objc2_service_management::{SMAppService, SMAppServiceStatus};
    use tauri::Manager;

    use super::{Result, failed};

    /// `SMAppService` came with macOS 13, as did the switches it reads.
    fn available() -> bool {
        AnyClass::get(c"SMAppService").is_some()
    }

    /// Whether the user turned Waft off there. Any other answer (a file written
    /// a moment ago that macOS hasn't read yet) leaves the file's word standing.
    pub fn turned_off<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<bool> {
        if !available() {
            return Ok(false);
        }
        // Where `auto-launch` writes it.
        let agent = app
            .path()
            .home_dir()
            .map_err(failed)?
            .join("Library/LaunchAgents")
            .join(format!("{}.plist", app.package_info().name));
        let url = NSURL::fileURLWithPath(&NSString::from_str(&agent.to_string_lossy()));
        // SAFETY: the class exists (checked above), and `url` is a file URL.
        let status = unsafe { SMAppService::statusForLegacyURL(&url) };
        Ok(status == SMAppServiceStatus::RequiresApproval)
    }

    pub fn open_settings() {
        if available() {
            // SAFETY: the class exists (checked above); it takes no arguments.
            unsafe { SMAppService::openSystemSettingsLoginItems() };
        }
    }
}
