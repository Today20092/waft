//! In-place updates, desktop only. The feed and the public key live in
//! `tauri.conf.json`; the owner generates the key pair (AGENTS.md, "Releases").
//! Until a real public key replaces the placeholder there, nothing is checked.
//!
//! Built on `tauri-plugin-updater` (MIT OR Apache-2.0).

use serde::Serialize;
use specta::Type;
use waft_core::CoreError;

type Result<T> = std::result::Result<T, CoreError>;

/// The placeholder in `tauri.conf.json` starts with this.
#[cfg(desktop)]
const PLACEHOLDER_KEY: &str = "REPLACE";

/// A newer version that can be installed.
#[derive(Debug, Clone, Serialize, Type)]
pub struct UpdateInfo {
    pub version: String,
}

/// Every updater failure (a bad feed, a failed download, a signature that
/// doesn't verify) is reported to the UI as a network error.
#[cfg(desktop)]
fn update_failed(error: impl std::fmt::Display) -> CoreError {
    CoreError::Network {
        reason: error.to_string(),
    }
}

/// The newer release, if the feed has one. `None` while no real key is set.
#[cfg(desktop)]
async fn find(app: &tauri::AppHandle) -> Result<Option<tauri_plugin_updater::Update>> {
    use tauri_plugin_updater::UpdaterExt;
    let keyed = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|updater| updater.get("pubkey"))
        .and_then(|key| key.as_str())
        .is_some_and(|key| !key.starts_with(PLACEHOLDER_KEY));
    if !keyed {
        return Ok(None);
    }
    app.updater()
        .map_err(update_failed)?
        .check()
        .await
        .map_err(update_failed)
}

/// Whether the feed has a newer version. Failing to reach it is an error the
/// UI ignores: offline, or before the first release publishes a feed.
#[tauri::command]
#[specta::specta]
pub async fn check_for_update(app: tauri::AppHandle) -> Result<Option<UpdateInfo>> {
    #[cfg(desktop)]
    {
        Ok(find(&app).await?.map(|update| UpdateInfo {
            version: update.version,
        }))
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(None)
    }
}

/// Downloads the newer version, verifies its signature, installs it and
/// restarts. The installer needs the same key as the one in `tauri.conf.json`.
#[tauri::command]
#[specta::specta]
pub async fn install_update(app: tauri::AppHandle) -> Result<()> {
    #[cfg(desktop)]
    {
        if let Some(update) = find(&app).await? {
            update
                .download_and_install(|_, _| {}, || {})
                .await
                .map_err(update_failed)?;
            app.restart();
        }
        Ok(())
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Err(CoreError::Unimplemented {
            feature: "updates".into(),
        })
    }
}
