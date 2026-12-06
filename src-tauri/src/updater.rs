//! Updates. The desktop app keeps itself up to date from the signed feed in
//! `tauri.conf.json` (docs/releasing.md): it checks at launch and every few
//! hours, downloads and verifies a newer version in the background, and,
//! with "Install updates automatically" on, installs it when Waft is idle and
//! relaunches the way it was running (issue #163). Android asks the same feed
//! only when the app wasn't installed by Play, which updates its own installs,
//! and points at the download. iOS (the App Store) and the web are never checked.
//!
//! Built on `tauri-plugin-updater` (MIT OR Apache-2.0).

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri_specta::Event;
use waft_core::CoreError;

type Result<T> = std::result::Result<T, CoreError>;

/// Where the newest release is downloaded by hand (Android outside Play).
#[cfg(any(target_os = "android", test))]
const RELEASES: &str = "https://github.com/Today20092/waft/releases/latest";

/// The feed's answer: the newest version, and whether it's newer than this one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// The newest version; this app's own when it is up to date.
    pub version: String,
    /// The newest version is newer than this app.
    pub available: bool,
    /// Set when the update is downloaded by hand rather than installed in place.
    pub download_url: Option<String>,
    /// Desktop, while `available`: where the in-place update stands.
    pub state: Option<UpdateState>,
    /// Desktop: why updates can't install by themselves on this install (a
    /// `.deb`, an install for all users), so the setting is off and disabled.
    pub manual_only: Option<String>,
    /// This run is the first since Waft updated itself to `version`.
    pub just_updated: bool,
}

/// An in-place update, from download to install.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UpdateState {
    Downloading,
    /// Downloaded and its signature verified: installing only restarts.
    Ready,
    /// The download, the signature or the install failed; the current
    /// version keeps running and the next check tries again.
    Failed {
        reason: String,
    },
}

/// The update changed: found, downloaded, failed or installed.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct UpdateChanged(pub UpdateInfo);

/// Reaching the feed or the download failed: a network error.
#[cfg(any(desktop, target_os = "android"))]
fn update_failed(error: impl std::fmt::Display) -> CoreError {
    CoreError::Network {
        reason: error.to_string(),
    }
}

/// A signature that doesn't verify or an install that fails: not the
/// network, so the UI doesn't send someone to check their connection.
#[cfg(desktop)]
fn install_failed(error: impl std::fmt::Display) -> CoreError {
    CoreError::Platform {
        reason: error.to_string(),
    }
}

/// Where the update stands, or `None` where this install isn't checked (Play,
/// the App Store) and, on desktop, until the first check answers. Failing to
/// reach the feed is an error the UI ignores: offline, or before the first
/// stable release publishes one.
#[tauri::command]
#[specta::specta]
pub async fn check_for_update(app: tauri::AppHandle) -> Result<Option<UpdateInfo>> {
    #[cfg(desktop)]
    {
        use tauri::Manager;
        Ok(app.state::<desktop::Updates>().info())
    }
    #[cfg(target_os = "android")]
    {
        let current = app.package_info().version.clone();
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
        let _ = app;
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
        state: None,
        manual_only: None,
        just_updated: false,
    }
}

/// "Restart to update" and "Restart now": installs the downloaded update and
/// restarts, downloading it first if it isn't yet. After a failure, "Try
/// again": lets the next idle moment install it, or checks again now.
#[tauri::command]
#[specta::specta]
pub async fn install_update(app: tauri::AppHandle) -> Result<()> {
    #[cfg(desktop)]
    {
        desktop::install_now(&app).await
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Err(CoreError::Unimplemented {
            feature: "updates".into(),
        })
    }
}

#[cfg(desktop)]
pub use desktop::{Updates, spawn};

#[cfg(desktop)]
mod desktop {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use serde::{Deserialize, Serialize};
    use tauri::{AppHandle, Manager};
    use tauri_plugin_updater::{Update, UpdaterExt};
    use tauri_specta::Event;
    use tokio::sync::Notify;
    use waft_core::Core;

    use super::{Result, UpdateChanged, UpdateInfo, UpdateState, install_failed, update_failed};

    /// How often a running app looks for a newer version.
    const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
    /// How often idleness is looked at.
    const TICK: Duration = Duration::from_secs(30);
    /// How long Waft must be idle before an update installs by itself.
    const IDLE_FOR: Duration = Duration::from_secs(5 * 60);
    /// Failed installs of one version before it waits for "Try again".
    const MAX_TRIES: u32 = 2;
    /// Written before each install, so a relaunch knows what happened.
    const ATTEMPT: &str = "update-attempt.json";

    /// The last install started: of which version, how many times, and
    /// whether Waft was in the tray (so the relaunch stays there).
    #[derive(Debug, Default, Serialize, Deserialize)]
    struct Attempt {
        version: String,
        tries: u32,
        hidden: bool,
    }

    /// The desktop updater's state, managed by the app.
    pub struct Updates {
        current: String,
        attempt_path: PathBuf,
        attempt: Mutex<Attempt>,
        /// This run started in the tray because an automatic install relaunched it.
        relaunched_hidden: bool,
        just_updated: bool,
        info: Mutex<Option<UpdateInfo>>,
        /// The downloaded, verified update.
        ready: Mutex<Option<(Update, Arc<Vec<u8>>)>>,
        /// "Try again": check now.
        retry: Notify,
    }

    impl Updates {
        /// Reads what the last install left: this run is either the updated
        /// version (it worked) or still the old one (it didn't).
        pub fn load(current: String, data_dir: &std::path::Path) -> Self {
            let attempt_path = data_dir.join(ATTEMPT);
            let attempt: Attempt = std::fs::read(&attempt_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let just_updated = attempt.version == current;
            if just_updated {
                let _ = std::fs::remove_file(&attempt_path);
            } else if attempt.tries > 0 {
                log::warn!(
                    "the update to {} didn't install ({} tries)",
                    attempt.version,
                    attempt.tries
                );
            }
            // Just updated: this is the newest version, so "Updated to" shows
            // even before the first check answers.
            let info = just_updated.then(|| UpdateInfo {
                version: current.clone(),
                available: false,
                download_url: None,
                state: None,
                manual_only: manual_only(),
                just_updated: true,
            });
            Self {
                relaunched_hidden: just_updated && attempt.hidden,
                current,
                attempt_path,
                attempt: Mutex::new(if just_updated {
                    Attempt::default()
                } else {
                    attempt
                }),
                just_updated,
                info: Mutex::new(info),
                ready: Mutex::new(None),
                retry: Notify::new(),
            }
        }

        /// An automatic install relaunched this run from the tray, so its
        /// window stays hidden.
        pub fn relaunched_hidden(&self) -> bool {
            self.relaunched_hidden
        }

        pub(super) fn info(&self) -> Option<UpdateInfo> {
            lock(&self.info).clone()
        }

        fn tries(&self, version: &str) -> u32 {
            let attempt = lock(&self.attempt);
            if attempt.version == version {
                attempt.tries
            } else {
                0
            }
        }

        fn set(&self, app: &AppHandle, version: String, state: Option<UpdateState>) {
            let info = UpdateInfo {
                available: version != self.current,
                version,
                download_url: None,
                state,
                manual_only: manual_only(),
                just_updated: self.just_updated,
            };
            *lock(&self.info) = Some(info.clone());
            let _ = UpdateChanged(info).emit(app);
        }

        fn state(&self) -> Option<UpdateState> {
            lock(&self.info).as_ref().and_then(|i| i.state.clone())
        }
    }

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Why this install can't update without an administrator, if it can't.
    fn manual_only() -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            use tauri::utils::{config::BundleType, platform::bundle_type};
            if matches!(bundle_type(), Some(BundleType::Deb | BundleType::Rpm)) {
                return Some(
                    "Installed from a package, which needs an administrator to update.".into(),
                );
            }
        }
        #[cfg(windows)]
        {
            // The installer is per user; one under Program Files needs elevation.
            let exe = std::env::current_exe().ok()?;
            let machine_wide = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
                .iter()
                .filter_map(std::env::var_os)
                .any(|dir| exe.starts_with(dir));
            if machine_wide {
                return Some(
                    "Installed for all users, which needs an administrator to update.".into(),
                );
            }
        }
        None
    }

    /// Checks the feed and downloads a newer version, verifying its signature.
    async fn check(app: &AppHandle) {
        let updates = app.state::<Updates>();
        let found = match app.updater().map_err(update_failed) {
            Ok(updater) => updater.check().await.map_err(update_failed),
            Err(e) => Err(e),
        };
        let update = match found {
            Ok(Some(update)) => update,
            Ok(None) => {
                *lock(&updates.ready) = None;
                updates.set(app, updates.current.clone(), None);
                return;
            }
            // Offline, or no feed yet: say nothing.
            Err(e) => {
                log::info!("couldn't check for updates: {e}");
                return;
            }
        };
        let version = update.version.clone();
        let downloaded = lock(&updates.ready)
            .as_ref()
            .is_some_and(|(u, _)| u.version == version);
        if !downloaded {
            updates.set(app, version.clone(), Some(UpdateState::Downloading));
            match update.download(|_, _| {}, || {}).await {
                Ok(bytes) => *lock(&updates.ready) = Some((update, Arc::new(bytes))),
                Err(e) => {
                    log::warn!("the update to {version} failed: {e}");
                    let reason = e.to_string();
                    updates.set(app, version, Some(UpdateState::Failed { reason }));
                    return;
                }
            }
        }
        let state = if updates.tries(&version) >= MAX_TRIES {
            UpdateState::Failed {
                reason: "It failed to install twice.".into(),
            }
        } else {
            UpdateState::Ready
        };
        updates.set(app, version, Some(state));
    }

    /// Installs the downloaded update and restarts. On Windows the installer
    /// takes over and this process exits inside `install`.
    fn install(app: &AppHandle, hidden: bool) -> Result<()> {
        let updates = app.state::<Updates>();
        let Some((update, bytes)) = lock(&updates.ready).clone() else {
            return Err(install_failed("no update is downloaded"));
        };
        {
            let mut attempt = lock(&updates.attempt);
            if attempt.version != update.version {
                *attempt = Attempt {
                    version: update.version.clone(),
                    ..Attempt::default()
                };
            }
            attempt.tries += 1;
            attempt.hidden = hidden;
            if let Err(e) = serde_json::to_vec(&*attempt)
                .map_err(|e| e.to_string())
                .and_then(|json| {
                    std::fs::write(&updates.attempt_path, json).map_err(|e| e.to_string())
                })
            {
                log::warn!("couldn't record the update attempt: {e}");
            }
        }
        log::info!("installing the update to {}", update.version);
        if let Err(e) = update.install(bytes.as_slice()) {
            log::warn!("the update to {} didn't install: {e}", update.version);
            let reason = e.to_string();
            updates.set(app, update.version, Some(UpdateState::Failed { reason }));
            return Err(install_failed(e));
        }
        app.restart();
    }

    pub(super) async fn install_now(app: &AppHandle) -> Result<()> {
        let updates = app.state::<Updates>();
        let ready = lock(&updates.ready)
            .as_ref()
            .map(|(u, _)| u.version.clone());
        match (updates.state(), ready) {
            // "Try again": clear the tally; the next idle moment installs.
            (Some(UpdateState::Failed { .. }), ready) => {
                let mut attempt = lock(&updates.attempt);
                attempt.tries = 0;
                let _ = std::fs::remove_file(&updates.attempt_path);
                drop(attempt);
                match ready {
                    Some(version) => updates.set(app, version, Some(UpdateState::Ready)),
                    None => updates.retry.notify_one(),
                }
                Ok(())
            }
            (_, Some(_)) => install(app, false),
            // Still downloading: fetch it now rather than wait.
            _ => {
                let Some(update) = app
                    .updater()
                    .map_err(update_failed)?
                    .check()
                    .await
                    .map_err(update_failed)?
                else {
                    return Err(update_failed("no newer version"));
                };
                // The download also verifies the signature.
                let bytes = update
                    .download(|_, _| {}, || {})
                    .await
                    .map_err(|e| match e {
                        tauri_plugin_updater::Error::Reqwest(_)
                        | tauri_plugin_updater::Error::Network(_) => update_failed(e),
                        e => install_failed(e),
                    })?;
                *lock(&updates.ready) = Some((update, Arc::new(bytes)));
                install(app, false)
            }
        }
    }

    /// The window is out of the way: closed to the tray or minimized. A
    /// window left open on screen keeps the update waiting, so a relaunch
    /// never hides or raises a window someone can see.
    fn away(app: &AppHandle) -> bool {
        app.get_webview_window("main")
            .is_none_or(|w| !w.is_visible().unwrap_or(true) || w.is_minimized().unwrap_or(false))
    }

    /// Checks at launch and every [`CHECK_EVERY`], and installs a ready
    /// update once Waft has been idle for [`IDLE_FOR`]: the window out of the
    /// way and nothing the core is doing (`Core::busy`) cut off by a restart.
    pub fn spawn(app: AppHandle, core: Arc<Core>) {
        tauri::async_runtime::spawn(async move {
            let mut next_check = Instant::now();
            let mut idle_since: Option<Instant> = None;
            loop {
                if Instant::now() >= next_check {
                    check(&app).await;
                    next_check = Instant::now() + CHECK_EVERY;
                }
                idle_since =
                    (away(&app) && !core.busy()).then(|| idle_since.unwrap_or_else(Instant::now));
                let updates = app.state::<Updates>();
                let wanted = core.settings().install_updates_automatically
                    && manual_only().is_none()
                    && updates.state() == Some(UpdateState::Ready);
                if wanted
                    && idle_since.is_some_and(|since| since.elapsed() >= IDLE_FOR)
                    // A transfer may have started since the line above.
                    && !core.busy()
                {
                    // Only a window closed to the tray comes back hidden; a
                    // minimized one comes back on screen.
                    let hidden = app
                        .get_webview_window("main")
                        .is_none_or(|w| !w.is_visible().unwrap_or(true));
                    let _ = install(&app, hidden);
                    idle_since = None;
                }
                tokio::select! {
                    () = tokio::time::sleep(TICK) => {}
                    () = updates.retry.notified() => next_check = Instant::now(),
                }
            }
        });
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
