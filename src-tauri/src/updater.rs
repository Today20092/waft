//! Updates. The desktop app updates itself in place from the signed feed in
//! `tauri.conf.json` (docs/releasing.md). Android asks the same feed only when
//! the app wasn't installed by Play, which updates its own installs, and points
//! at the download. iOS (the App Store) and the web are never checked.
//!
//! Built on `tauri-plugin-updater` (MIT OR Apache-2.0).

use serde::Serialize;
use specta::Type;
use waft_core::CoreError;

type Result<T> = std::result::Result<T, CoreError>;

/// Where the newest release is downloaded by hand (Android outside Play).
#[cfg(any(target_os = "android", test))]
const RELEASES: &str = "https://github.com/Today20092/waft/releases/latest";

/// The feed's answer: the newest version, and whether it's newer than this one.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// The newest version; this app's own when it is up to date.
    pub version: String,
    /// The newest version is newer than this app.
    pub available: bool,
    /// Set when the update is downloaded by hand rather than installed in place.
    pub download_url: Option<String>,
}

/// Every updater failure (a bad feed, a failed download, a signature that
/// doesn't verify) is reported to the UI as a network error.
#[cfg(any(desktop, target_os = "android"))]
fn update_failed(error: impl std::fmt::Display) -> CoreError {
    CoreError::Network {
        reason: error.to_string(),
    }
}

/// The newer release, if the feed has one.
#[cfg(desktop)]
async fn find(app: &tauri::AppHandle) -> Result<Option<tauri_plugin_updater::Update>> {
    use tauri_plugin_updater::UpdaterExt;
    app.updater()
        .map_err(update_failed)?
        .check()
        .await
        .map_err(update_failed)
}

/// Whether the feed has a newer version, or `None` where this install isn't
/// checked (Play, the App Store). Failing to reach the feed is an error the
/// UI ignores: offline, or before the first stable release publishes one.
#[tauri::command]
#[specta::specta]
pub async fn check_for_update(app: tauri::AppHandle) -> Result<Option<UpdateInfo>> {
    let current = app.package_info().version.clone();
    #[cfg(desktop)]
    {
        Ok(Some(match find(&app).await? {
            Some(update) => UpdateInfo {
                version: update.version,
                available: true,
                download_url: None,
            },
            None => UpdateInfo {
                version: current.to_string(),
                available: false,
                download_url: None,
            },
        }))
    }
    #[cfg(target_os = "android")]
    {
        // Kotlin reads the feed off the main thread; it skips Play installs.
        let latest = tauri::async_runtime::spawn_blocking(crate::android::latest_version)
            .await
            .map_err(update_failed)??;
        let Some(latest) = latest else {
            return Ok(None);
        };
        let newer = semver::Version::parse(&latest).map_err(update_failed)?;
        Ok(Some(compare(current, newer)))
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = current;
        Ok(None)
    }
}

/// A hand-downloaded update, if `latest` is newer than `current`.
#[cfg(any(target_os = "android", test))]
fn compare(current: semver::Version, latest: semver::Version) -> UpdateInfo {
    let available = latest > current;
    UpdateInfo {
        version: latest.to_string(),
        available,
        download_url: available.then(|| RELEASES.to_string()),
    }
}

/// Downloads the newer version, verifies its signature, installs it and
/// restarts. The installer needs the same key as the one in `tauri.conf.json`.
#[tauri::command]
#[specta::specta]
pub async fn install_update(app: tauri::AppHandle) -> Result<()> {
    #[cfg(desktop)]
    {
        // The feed can change between the check and the tap.
        let Some(update) = find(&app).await? else {
            return Err(update_failed("no newer version"));
        };
        update
            .download_and_install(|_, _| {}, || {})
            .await
            .map_err(update_failed)?;
        app.restart();
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Err(CoreError::Unimplemented {
            feature: "updates".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::compare;
    use semver::Version;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn a_stable_release_updates_its_release_candidate() {
        let info = compare(v("0.8.0-rc.3"), v("0.8.0"));
        assert!(info.available);
        assert!(info.download_url.is_some());
    }

    #[test]
    fn the_same_or_an_older_version_is_up_to_date() {
        assert!(!compare(v("0.8.0"), v("0.8.0")).available);
        let older = compare(v("0.9.0"), v("0.8.0"));
        assert!(!older.available);
        assert!(older.download_url.is_none());
    }
}
