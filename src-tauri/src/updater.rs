//! Updates. The desktop app keeps itself up to date from the signed feed in
//! `tauri.conf.json` (docs/releasing.md): it checks at launch and every few
//! hours, downloads and verifies a newer version in the background, and,
//! with "Install updates automatically" on, installs it when Waft is idle and
//! relaunches the way it was running (issue #163). Quitting installs a ready
//! update too, without a relaunch (issue #265). Android asks the same feed
//! only when the app wasn't installed by Play or Obtainium, which update their
//! own installs, once per [`CHECK_EVERY`]: at launch, and on coming back on
//! screen once the last answer is that old or none came. There it downloads
//! the APK the feed names, checks its SHA-256 hash and hands
//! it to Android's package installer (issue #523); a feed without an APK points
//! at the download page. iOS (the App Store) and the web are never checked.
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

/// The release feed. The desktop updater reads it from `tauri.conf.json`
/// (a test keeps the two the same); Android reads it here.
#[cfg(any(target_os = "android", test))]
const FEED: &str = "https://github.com/Today20092/waft/releases/latest/download/latest.json";

/// The APK a feed names. A relative link is beside the feed, so a Waft Dev test
/// feed works from whatever address serves its folder.
#[cfg(any(target_os = "android", test))]
fn apk_url(feed: &str, apk: &str) -> String {
    tauri::Url::parse(feed)
        .and_then(|feed| feed.join(apk))
        .map_or_else(|_| apk.to_string(), String::from)
}

/// A pasted test feed: `None` for an empty field, which turns updates off.
#[cfg(any(target_os = "android", test))]
fn parse_test_feed(pasted: &str) -> Result<Option<String>> {
    let pasted = pasted.trim();
    if pasted.is_empty() {
        return Ok(None);
    }
    match tauri::Url::parse(pasted) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(Some(url.into())),
        _ => Err(CoreError::InvalidInput {
            reason: "Paste the whole address of a latest.json, starting with http:// or https://."
                .into(),
        }),
    }
}

/// How long one check's answer stands: a running desktop app checks this
/// often, and Android checks again on coming back on screen once it is this old.
#[cfg(any(desktop, target_os = "android", test))]
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// What Android reads from the feed: its newest version, with the APK and
/// its SHA-256 hash when the release has one.
#[cfg(any(target_os = "android", test))]
#[derive(Debug, Deserialize)]
struct Feed {
    version: String,
    android: Option<FeedApk>,
}

#[cfg(any(target_os = "android", test))]
#[derive(Debug, Deserialize)]
struct FeedApk {
    url: String,
    sha256: String,
}

/// Whether Play or Obtainium installed this app, from Android's install
/// source: they update it themselves, so a Waft notice would only nag.
#[cfg(any(target_os = "android", test))]
fn store_managed(installer: Option<&str>) -> bool {
    installer.is_some_and(|i| i == "com.android.vending" || i.starts_with("dev.imranr.obtainium"))
}

/// One Android check's answer (`None`: a store updates this install) and when it came.
#[cfg(any(target_os = "android", test))]
struct Checked {
    at: std::time::Instant,
    info: Option<UpdateInfo>,
}

#[cfg(any(target_os = "android", test))]
impl Checked {
    /// The answer again, unless `fresh` ("Check now") asks the feed or it is
    /// [`CHECK_EVERY`] old.
    fn reuse(&self, fresh: bool, now: std::time::Instant) -> Option<Option<UpdateInfo>> {
        (!fresh && now.saturating_duration_since(self.at) < CHECK_EVERY).then(|| self.info.clone())
    }
}

/// The feed's answer: the newest version, and whether it's newer than this one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// The newest version; this app's own when it is up to date.
    pub version: String,
    /// The newest version is newer than this app.
    pub available: bool,
    /// Set when the update is downloaded by hand rather than installed in place,
    /// or (Android) once installing it in place has failed.
    pub download_url: Option<String>,
    /// While `available`: where the in-place update stands (desktop and Android).
    pub state: Option<UpdateState>,
    /// Desktop: why updates can't install by themselves on this install (a
    /// `.deb`, an install for all users), so the setting is off and disabled.
    pub manual_only: Option<String>,
    /// This run is the first since Waft updated itself to `version`.
    pub just_updated: bool,
    /// Desktop: the update has been `Ready` for two days without installing by
    /// itself (the window never left the screen), so someone has to act on it.
    pub overdue: bool,
}

/// An in-place update, from download to install.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UpdateState {
    Downloading {
        /// Android: how much of the APK has arrived, from 0 to 100.
        percent: Option<u8>,
    },
    /// Downloaded and its signature verified: installing only restarts.
    Ready,
    /// The download, the signature or the install failed; the current
    /// version keeps running and the next check tries again.
    Failed { reason: String },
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
/// reach the feed is an error: offline, or before the first stable release
/// publishes one. `fresh` ("Check now") asks the feed now instead of reading
/// the last check.
#[tauri::command]
#[specta::specta]
pub async fn check_for_update(app: tauri::AppHandle, fresh: bool) -> Result<Option<UpdateInfo>> {
    #[cfg(desktop)]
    {
        use tauri::Manager;
        if fresh {
            desktop::check(&app).await?;
        }
        Ok(app.state::<desktop::Updates>().info())
    }
    #[cfg(target_os = "android")]
    {
        android::check(&app, fresh).await
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = (app, fresh);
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
        overdue: false,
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
    #[cfg(target_os = "android")]
    {
        android::install(&app).await
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = app;
        Err(CoreError::Unimplemented {
            feature: "updates".into(),
        })
    }
}

/// Waft Dev only (docs/android.md): the feed it asks for updates, if one was pasted.
#[tauri::command]
#[specta::specta]
pub fn test_feed(app: tauri::AppHandle) -> Result<Option<String>> {
    #[cfg(target_os = "android")]
    if crate::WAFT_DEV {
        return android::test_feed(&app);
    }
    let _ = app;
    Err(not_waft_dev())
}

/// Waft Dev only: keeps `url` as the feed (empty: none) and asks it at once. An
/// address that can't be read is an error, but it stays kept.
#[tauri::command]
#[specta::specta]
pub async fn set_test_feed(app: tauri::AppHandle, url: String) -> Result<()> {
    #[cfg(target_os = "android")]
    if crate::WAFT_DEV {
        return android::set_test_feed(&app, &url).await;
    }
    let _ = (app, url);
    Err(not_waft_dev())
}

fn not_waft_dev() -> CoreError {
    CoreError::Unimplemented {
        feature: "a test feed".into(),
    }
}

/// The download broke off or the server refused it.
#[cfg(target_os = "android")]
const DOWNLOAD_STOPPED: &str = "The download stopped. Check your connection, then try again.";

/// Whether a SHA-256 digest is the lowercase or uppercase hex the feed gives.
#[cfg(any(target_os = "android", test))]
fn hash_matches(digest: &[u8], expected: &str) -> bool {
    use std::fmt::Write;
    let hex = digest.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    hex.eq_ignore_ascii_case(expected.trim())
}

/// What Android's installer answered, as Kotlin reports it: `Ok` once it
/// installed, else the reason shown under "Couldn't update".
#[cfg(any(target_os = "android", test))]
fn install_outcome(outcome: &str, message: Option<&str>) -> std::result::Result<(), String> {
    match outcome {
        // Installed, or a newer tap's install took over this one's wait.
        "installed" | "superseded" => Ok(()),
        "denied" => Err(
            "Waft isn't allowed to install apps. Allow it in Android settings, then try again."
                .into(),
        ),
        "cancelled" => Err("The update was cancelled.".into()),
        _ => Err(match message {
            Some(message) => format!("Android didn't install the update: {message}"),
            None => "Android didn't install the update.".into(),
        }),
    }
}

/// Android outside Play: the APK the feed names, downloaded, checked against
/// its SHA-256 hash, and handed to the package installer (issue #523).
#[cfg(target_os = "android")]
mod android {
    use std::io::Write;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use sha2::{Digest, Sha256};
    use tauri::{AppHandle, Manager};
    use tauri_specta::Event;

    use super::{
        Checked, DOWNLOAD_STOPPED, FEED, Feed, RELEASES, Result, UpdateChanged, UpdateInfo,
        UpdateState, apk_url, compare, hash_matches, install_outcome, parse_test_feed,
        store_managed, update_failed,
    };

    /// A newer APK in the feed.
    #[derive(Clone)]
    struct Apk {
        version: String,
        url: String,
        sha256: String,
    }

    /// The APK the last check found.
    static FOUND: Mutex<Option<Apk>> = Mutex::new(None);
    /// Where its update stands, so a check during a download keeps showing it.
    static STATE: Mutex<Option<UpdateState>> = Mutex::new(None);
    /// The last check's answer, reused for [`super::CHECK_EVERY`].
    static CHECKED: Mutex<Option<Checked>> = Mutex::new(None);
    /// One check at a time, so the launch notice and Settings share one.
    static CHECKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    /// One download at a time.
    static INSTALLING: AtomicBool = AtomicBool::new(false);
    /// Holds the version handed to the installer, so its first launch says "Updated".
    const MARKER: &str = "android-update.txt";
    /// The marker was found this run. Android reopens Waft hidden for a moment
    /// after an update, then can build a new screen in the same process, so
    /// every check in this process says "Updated" (the UI tells it once).
    static UPDATED: AtomicBool = AtomicBool::new(false);
    /// A slow phone connection still fetches the APK (about 25 MB) in this time.
    const DOWNLOAD_FOR: Duration = Duration::from_secs(15 * 60);
    /// The feed is small: past this, the network is down or the server stuck.
    const FEED_WAIT: Duration = Duration::from_secs(10);

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The last answer while it stands, else the feed's. A failed check
    /// isn't kept, so the next one asks again.
    pub(super) async fn check(app: &AppHandle, fresh: bool) -> Result<Option<UpdateInfo>> {
        let _one = CHECKING.lock().await;
        if let Some(info) = lock(&CHECKED)
            .as_ref()
            .and_then(|c| c.reuse(fresh, Instant::now()))
        {
            return Ok(info);
        }
        let info = ask(app)
            .await
            .inspect_err(|e| log::info!("couldn't check for updates: {e}"))?;
        *lock(&CHECKED) = Some(Checked {
            at: Instant::now(),
            info: info.clone(),
        });
        Ok(info)
    }

    /// Back on screen: a phone app stays open for days, so once the last
    /// answer is [`super::CHECK_EVERY`] old, or no check has answered yet (it
    /// was offline), checks again and shows what it finds.
    pub async fn foreground(app: AppHandle) {
        let stale = lock(&CHECKED)
            .as_ref()
            .is_none_or(|c| c.reuse(false, Instant::now()).is_none());
        if stale && let Ok(Some(info)) = check(&app, false).await {
            let _ = UpdateChanged(info).emit(&app);
        }
    }

    /// Holds Waft Dev's pasted feed.
    const TEST_FEED: &str = "test-feed.txt";

    fn test_feed_file(app: &AppHandle) -> Result<std::path::PathBuf> {
        let dir = app.path().app_data_dir().map_err(failed)?;
        Ok(dir.join(TEST_FEED))
    }

    fn failed(error: impl std::fmt::Display) -> waft_core::CoreError {
        waft_core::CoreError::Platform {
            reason: error.to_string(),
        }
    }

    pub(super) fn test_feed(app: &AppHandle) -> Result<Option<String>> {
        match std::fs::read_to_string(test_feed_file(app)?) {
            Ok(url) => Ok(Some(url)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(failed(e)),
        }
    }

    pub(super) async fn set_test_feed(app: &AppHandle, pasted: &str) -> Result<()> {
        let file = test_feed_file(app)?;
        let url = parse_test_feed(pasted)?;
        {
            // Not during a check, which would keep the old feed's answer.
            let _one = CHECKING.lock().await;
            match &url {
                Some(url) => {
                    if let Some(dir) = file.parent() {
                        std::fs::create_dir_all(dir).map_err(failed)?;
                    }
                    std::fs::write(&file, url).map_err(failed)?;
                }
                None => match std::fs::remove_file(&file) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e)),
                    _ => {}
                },
            }
            *lock(&FOUND) = None;
            *lock(&STATE) = None;
            *lock(&CHECKED) = None;
        }
        if let Some(info) = check(app, true).await? {
            let _ = UpdateChanged(info).emit(app);
        }
        Ok(())
    }

    async fn ask(app: &AppHandle) -> Result<Option<UpdateInfo>> {
        // A plugin call waits on Android: off the async threads.
        let installer = tauri::async_runtime::spawn_blocking(crate::android::installer)
            .await
            .map_err(update_failed)??;
        // Waft Dev never asks the release feed, whose APK is the real Waft: only a pasted one.
        let source = if crate::WAFT_DEV {
            test_feed(app)?
        } else if store_managed(installer.as_deref()) {
            None
        } else {
            Some(FEED.to_string())
        };
        let Some(source) = source else {
            return Ok(None);
        };
        let current = app.package_info().version.clone();
        let feed = read_feed(&source).await?;
        if crate::WAFT_DEV && feed.android.is_none() {
            return Err(update_failed("the test feed names no Android APK"));
        }
        let latest = semver::Version::parse(&feed.version).map_err(update_failed)?;
        let mut info = compare(current.clone(), latest);
        if info.available
            && let Some(super::FeedApk { url, sha256 }) = feed.android
        {
            let mut found = lock(&FOUND);
            if found.as_ref().is_none_or(|apk| apk.version != info.version) {
                *lock(&STATE) = None;
            }
            *found = Some(Apk {
                version: info.version.clone(),
                url: apk_url(&source, &url),
                sha256,
            });
            info.state = lock(&STATE).clone();
            info.download_url = fallback(info.state.as_ref());
        }
        if let Ok(dir) = app.path().app_data_dir() {
            let marker = dir.join(MARKER);
            if std::fs::read_to_string(&marker).is_ok_and(|v| v.trim() == current.to_string()) {
                UPDATED.store(true, Ordering::Relaxed);
                let _ = std::fs::remove_file(marker);
            }
        }
        info.just_updated = UPDATED.load(Ordering::Relaxed);
        Ok(Some(info))
    }

    async fn read_feed(source: &str) -> Result<Feed> {
        let client = crate::usage::client().map_err(update_failed)?;
        let body = client
            .get(source)
            .timeout(FEED_WAIT)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(update_failed)?
            .bytes()
            .await
            .map_err(update_failed)?;
        serde_json::from_slice(&body).map_err(update_failed)
    }

    /// The release page, offered once the in-place update has failed. Not in
    /// Waft Dev: that page has the real Waft.
    fn fallback(state: Option<&UpdateState>) -> Option<String> {
        (!crate::WAFT_DEV && matches!(state, Some(UpdateState::Failed { .. })))
            .then(|| RELEASES.to_string())
    }

    fn show(app: &AppHandle, apk: &Apk, state: UpdateState) {
        *lock(&STATE) = Some(state.clone());
        // A reused answer shows where the update stands now.
        if let Some(Checked {
            info: Some(info), ..
        }) = lock(&CHECKED).as_mut()
            && info.version == apk.version
        {
            info.state = Some(state.clone());
            info.download_url = fallback(Some(&state));
        }
        let info = UpdateInfo {
            version: apk.version.clone(),
            available: true,
            download_url: fallback(Some(&state)),
            state: Some(state),
            manual_only: None,
            just_updated: false,
            overdue: false,
        };
        let _ = UpdateChanged(info).emit(app);
    }

    /// "Update" and "Try again". A failure shows as [`UpdateState::Failed`]
    /// and is returned too, so the button that started it can say why.
    pub(super) async fn install(app: &AppHandle) -> Result<()> {
        let Some(apk) = lock(&FOUND).clone() else {
            return Err(update_failed(
                "No update was found. Check for updates again.",
            ));
        };
        run(app, &apk).await.map_err(|reason| {
            log::warn!("the update to {} failed: {reason}", apk.version);
            show(
                app,
                &apk,
                UpdateState::Failed {
                    reason: reason.clone(),
                },
            );
            waft_core::CoreError::Platform { reason }
        })
    }

    async fn run(app: &AppHandle, apk: &Apk) -> std::result::Result<(), String> {
        let path = app
            .path()
            .app_cache_dir()
            .map_err(|e| e.to_string())?
            .join("update.apk");
        // A second tap while the APK downloads changes nothing.
        if INSTALLING.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        show(app, apk, UpdateState::Downloading { percent: Some(0) });
        let downloaded = download(app, apk, &path).await;
        // Not held while Android answers: a confirm screen left unanswered must
        // not block "Try again", whose install supersedes the waiting one.
        INSTALLING.store(false, Ordering::SeqCst);
        let outcome = match downloaded {
            Ok(()) => hand_over(app, apk, &path).await,
            Err(e) => Err(e),
        };
        // Installed, refused or bad: the copy is done with either way.
        let _ = std::fs::remove_file(&path);
        outcome
    }

    /// Fetches the APK into `path` and checks it against the feed's hash.
    async fn download(app: &AppHandle, apk: &Apk, path: &Path) -> std::result::Result<(), String> {
        let stopped = |e: &dyn std::fmt::Display| {
            log::info!("the update download stopped: {e}");
            DOWNLOAD_STOPPED.to_string()
        };
        let client = crate::usage::client().map_err(|e| stopped(&e))?;
        let mut response = client
            .get(&apk.url)
            .timeout(DOWNLOAD_FOR)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| stopped(&e))?;
        let total = response.content_length().filter(|&n| n > 0);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let (mut got, mut shown) = (0u64, 0u8);
        while let Some(chunk) = response.chunk().await.map_err(|e| stopped(&e))? {
            file.write_all(&chunk).map_err(|e| e.to_string())?;
            hash.update(&chunk);
            got += chunk.len() as u64;
            let percent = total.map_or(0, |total| (got * 100 / total).min(100) as u8);
            if percent > shown {
                shown = percent;
                show(
                    app,
                    apk,
                    UpdateState::Downloading {
                        percent: Some(percent),
                    },
                );
            }
        }
        file.sync_all().map_err(|e| e.to_string())?;
        if !hash_matches(&hash.finalize(), &apk.sha256) {
            return Err("The download was damaged, so Waft deleted it. Try again.".into());
        }
        Ok(())
    }

    /// Asks Android to install the checked APK; returns once it has answered.
    async fn hand_over(app: &AppHandle, apk: &Apk, path: &Path) -> std::result::Result<(), String> {
        if let Ok(dir) = app.path().app_data_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join(MARKER), &apk.version);
        }
        show(app, apk, UpdateState::Ready);
        let path = path.to_path_buf();
        let answer =
            tauri::async_runtime::spawn_blocking(move || crate::android::install_apk(&path))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
        install_outcome(&answer.outcome, answer.message.as_deref())
    }
}

#[cfg(target_os = "android")]
pub use android::foreground;

#[cfg(desktop)]
pub use desktop::{Updates, install_on_quit, spawn, stop_core};

#[cfg(desktop)]
mod desktop {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant, SystemTime};

    use serde::{Deserialize, Serialize};
    use tauri::{AppHandle, Manager};
    use tauri_plugin_updater::{Update, Updater, UpdaterExt};
    use tauri_specta::Event;
    use tokio::sync::Notify;
    use waft_core::Core;

    use super::{
        CHECK_EVERY, Result, UpdateChanged, UpdateInfo, UpdateState, install_failed, update_failed,
    };
    /// How often idleness is looked at.
    const TICK: Duration = Duration::from_secs(30);
    /// How long Waft must be idle before an update installs by itself.
    const IDLE_FOR: Duration = Duration::from_secs(5 * 60);
    /// A `Ready` update still not installed after this long is shown as a
    /// "Restart to update" notice even with automatic installs on.
    const OVERDUE_AFTER: Duration = Duration::from_secs(48 * 60 * 60);
    /// The longest quitting waits for the core to close its endpoint.
    const SHUTDOWN_WAIT: Duration = Duration::from_secs(3);
    /// Failed installs of one version before it waits for "Try again".
    const MAX_TRIES: u32 = 2;
    /// Written before each install, so a relaunch knows what happened.
    const ATTEMPT: &str = "update-attempt.json";

    /// The last install started: of which version, how many times, and
    /// whether Waft was in the tray (so the relaunch stays there).
    #[derive(Debug, Default, Serialize, Deserialize)]
    #[serde(default)]
    struct Attempt {
        version: String,
        tries: u32,
        hidden: bool,
        /// The install relaunched Waft; a quit-time install didn't.
        relaunch: bool,
    }

    /// The desktop updater's state, managed by the app.
    pub struct Updates {
        current: String,
        attempt_path: PathBuf,
        attempt: Mutex<Attempt>,
        /// An install relaunched this run: whether it starts in the tray.
        relaunched_hidden: Option<bool>,
        just_updated: bool,
        info: Mutex<Option<UpdateInfo>>,
        /// Where downloaded updates are kept until installed.
        cache_dir: PathBuf,
        /// The downloaded, verified update, and its file in `cache_dir`.
        ready: Mutex<Option<(Update, PathBuf)>>,
        /// Which version became `Ready`, and when.
        ready_since: Mutex<Option<(String, SystemTime)>>,
        /// "Try again": check now.
        retry: Notify,
        /// One check at a time, so "Check now" and the timer don't download twice.
        checking: tokio::sync::Mutex<()>,
        /// An installer is starting: a second one must not.
        installing: AtomicBool,
    }

    impl Updates {
        /// Reads what the last install left: this run is either the updated
        /// version (it worked) or still the old one (it didn't).
        pub fn load(current: String, data_dir: &Path, cache_dir: PathBuf) -> Self {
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
            // This version started: its own download, and older ones, are done with.
            if let Ok(now) = semver::Version::parse(&current) {
                prune_cache(&cache_dir, |v| {
                    semver::Version::parse(v).is_ok_and(|v| v > now)
                });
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
                overdue: false,
            });
            Self {
                relaunched_hidden: (just_updated && attempt.relaunch).then_some(attempt.hidden),
                current,
                attempt_path,
                attempt: Mutex::new(if just_updated {
                    Attempt::default()
                } else {
                    attempt
                }),
                just_updated,
                info: Mutex::new(info),
                cache_dir,
                ready: Mutex::new(None),
                ready_since: Mutex::new(None),
                retry: Notify::new(),
                checking: tokio::sync::Mutex::new(()),
                installing: AtomicBool::new(false),
            }
        }

        /// Whether this run starts in the tray. A relaunch after an update
        /// follows how Waft was running then, not the arguments it was
        /// started with, which a login launch's `--hidden` would leak into.
        pub fn start_hidden(&self, started_hidden: bool) -> bool {
            self.relaunched_hidden.unwrap_or(started_hidden)
        }

        /// This launch's own arguments (`[0]` is the program). The only reader
        /// of `std::env::args` (src-tauri/clippy.toml): a relaunch after an update gets
        /// the first launch's arguments again, such as a file from "Send with
        /// Waft" that must not be picked again, so it keeps the program alone.
        #[allow(clippy::disallowed_methods)]
        pub fn launch_args(&self) -> Vec<String> {
            self.own_args(std::env::args())
        }

        fn own_args(&self, args: impl Iterator<Item = String>) -> Vec<String> {
            let keep = if self.relaunched_hidden.is_some() {
                1
            } else {
                usize::MAX
            };
            args.take(keep).collect()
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
            let overdue = {
                let mut since = lock(&self.ready_since);
                match (&state, since.as_ref()) {
                    (Some(UpdateState::Ready), Some((v, _))) if *v == version => {}
                    (Some(UpdateState::Ready), _) => {
                        *since = Some((version.clone(), SystemTime::now()));
                    }
                    _ => *since = None,
                }
                since
                    .as_ref()
                    .is_some_and(|(_, at)| is_overdue(at.elapsed().unwrap_or_default()))
            };
            let info = UpdateInfo {
                available: version != self.current,
                version,
                download_url: None,
                state,
                manual_only: manual_only(),
                just_updated: self.just_updated,
                overdue,
            };
            *lock(&self.info) = Some(info.clone());
            let _ = UpdateChanged(info).emit(app);
        }

        /// Tells the UI once a `Ready` update has waited too long.
        fn announce_overdue(&self, app: &AppHandle) {
            let due = lock(&self.ready_since)
                .as_ref()
                .is_some_and(|(_, at)| is_overdue(at.elapsed().unwrap_or_default()));
            if let Some(info) = self.info().filter(|i| due && !i.overdue) {
                self.set(app, info.version, info.state);
            }
        }

        fn state(&self) -> Option<UpdateState> {
            lock(&self.info).as_ref().and_then(|i| i.state.clone())
        }
    }

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Why this install can't update without an administrator, if it can't.
    /// Worked out once: it only changes if the install is moved or re-permitted.
    fn manual_only() -> Option<String> {
        static ANSWER: OnceLock<Option<String>> = OnceLock::new();
        ANSWER.get_or_init(manual_only_now).clone()
    }

    fn manual_only_now() -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            use tauri::utils::{config::BundleType, platform::bundle_type};
            if matches!(bundle_type(), Some(BundleType::Deb | BundleType::Rpm)) {
                return Some(
                    "Installed from a package, which needs an administrator to update.".into(),
                );
            }
            // An AppImage is replaced in its own folder.
            if let Some(dir) = std::env::var_os("APPIMAGE")
                .and_then(|file| Path::new(&file).parent().map(Path::to_path_buf))
                && !writable(&dir)
            {
                return Some(READ_ONLY.into());
            }
        }
        #[cfg(target_os = "macos")]
        {
            // `Waft.app/Contents/MacOS/waft`: the plugin swaps the bundle in
            // its folder, and asks for an administrator password if it can't.
            let exe = std::env::current_exe().ok()?;
            if let Some(dir) = exe.ancestors().nth(4)
                && !writable(dir)
            {
                return Some(READ_ONLY.into());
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

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    const READ_ONLY: &str =
        "Installed in a folder this account can't change, which needs an administrator to update.";

    /// Whether this user can create files in `dir` (permission bits alone
    /// miss ACLs and read-only mounts).
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    fn writable(dir: &Path) -> bool {
        let probe = dir.join(format!(".waft-write-test-{}", std::process::id()));
        let made = std::fs::File::create_new(&probe).is_ok();
        let _ = std::fs::remove_file(probe);
        made
    }

    /// Whether an update may install without anyone asking. Debug builds
    /// never do: a minimized `pnpm tauri dev` must not install the released
    /// app over itself.
    fn installs_unattended(
        debug: bool,
        automatic: bool,
        manual_only: bool,
        ready: bool,
        busy: bool,
    ) -> bool {
        !debug && automatic && !manual_only && ready && !busy
    }

    fn is_overdue(ready_for: Duration) -> bool {
        ready_for >= OVERDUE_AFTER
    }

    /// `update-<version>.<extension>`: one downloaded update.
    fn cache_path(dir: &Path, version: &str, url: &tauri::Url) -> PathBuf {
        let ext = Path::new(url.path())
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin");
        dir.join(format!("update-{version}.{ext}"))
    }

    /// Writes a downloaded, verified update so a half-written file is never
    /// taken for a whole one.
    fn store(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_atomic(path, bytes)
    }

    /// Replaces `path` whole: a crash mid-write leaves the old file, never half a new one.
    fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let part = path.with_extension("part");
        std::fs::write(&part, bytes)?;
        std::fs::rename(part, path)
    }

    /// Deletes every cached update whose version `keep` doesn't want.
    fn prune_cache(dir: &Path, keep: impl Fn(&str) -> bool) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let version = name
                .to_str()
                .and_then(|n| n.strip_prefix("update-"))
                .and_then(|n| n.rsplit_once('.'))
                .map(|(version, _)| version);
            if version.is_some_and(|v| !keep(v)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// The updater, with the core closed before the Windows installer ends
    /// this process. Without `relaunch` the installer doesn't reopen Waft.
    fn updater(app: &AppHandle, relaunch: bool) -> tauri_plugin_updater::Result<Updater> {
        let handle = app.clone();
        app.updater_builder()
            .restart_after_install(relaunch)
            .on_before_exit(move || stop_core(&handle))
            .build()
    }

    /// Closes the core's endpoint so peers see a clean disconnect, waiting at
    /// most [`SHUTDOWN_WAIT`]. Quitting and restarting call it from
    /// `RunEvent::Exit`; the Windows installer exits the process
    /// (`process::exit`), which skips that event, so it calls it too.
    pub fn stop_core(app: &AppHandle) {
        let Some(core) = app.try_state::<Arc<Core>>() else {
            return;
        };
        let core = core.inner().clone();
        let _ = wait_on_thread(SHUTDOWN_WAIT, async move { core.shutdown().await });
    }

    /// Runs `work` to the end on a plain thread, giving up after `limit`. A
    /// plain thread because the caller may be on the async runtime, which can't block.
    fn wait_on_thread<F>(limit: Duration, work: F) -> std::result::Result<F::Output, &'static str>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        std::thread::spawn(move || {
            // Build the timeout inside `block_on`: out here no runtime is entered, and it panics.
            tauri::async_runtime::block_on(async move { tokio::time::timeout(limit, work).await })
        })
        .join()
        .map_err(|_| "it panicked")?
        .map_err(|_| "it timed out")
    }

    /// The downloaded file for `update`, downloading it first unless an
    /// earlier run already did. The download verifies the signature.
    async fn fetch(dir: &Path, update: &Update) -> tauri_plugin_updater::Result<PathBuf> {
        // One download at a time: "Restart now" during a background download waits for it.
        static FETCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one = FETCH.lock().await;
        let path = cache_path(dir, &update.version, &update.download_url);
        if !path.is_file() {
            store(&path, &update.download(|_, _| {}, || {}).await?)?;
        }
        prune_cache(dir, |v| v == update.version);
        Ok(path)
    }

    /// Checks the feed and downloads a newer version, verifying its signature.
    /// Only failing to reach the feed is an error; a failed download shows as
    /// [`UpdateState::Failed`].
    pub(super) async fn check(app: &AppHandle) -> Result<()> {
        let updates = app.state::<Updates>();
        let _one = updates.checking.lock().await;
        let found = match updater(app, true).map_err(update_failed) {
            Ok(updater) => updater.check().await.map_err(update_failed),
            Err(e) => Err(e),
        };
        let update = match found {
            Ok(Some(update)) => update,
            Ok(None) => {
                *lock(&updates.ready) = None;
                updates.set(app, updates.current.clone(), None);
                return Ok(());
            }
            Err(e) => {
                log::info!("couldn't check for updates: {e}");
                return Err(e);
            }
        };
        let version = update.version.clone();
        let downloaded = lock(&updates.ready)
            .as_ref()
            .is_some_and(|(u, _)| u.version == version);
        if !downloaded {
            if !cache_path(&updates.cache_dir, &version, &update.download_url).is_file() {
                updates.set(
                    app,
                    version.clone(),
                    Some(UpdateState::Downloading { percent: None }),
                );
            }
            match fetch(&updates.cache_dir, &update).await {
                Ok(path) => *lock(&updates.ready) = Some((update, path)),
                Err(e) => {
                    log::warn!("the update to {version} failed: {e}");
                    let reason = e.to_string();
                    updates.set(app, version, Some(UpdateState::Failed { reason }));
                    return Ok(());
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
        Ok(())
    }

    /// Clears [`Updates::installing`] when an install gives up.
    struct Installing<'a>(&'a AtomicBool);

    impl Drop for Installing<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }

    /// Takes the one install slot, or `None` while another install holds it.
    fn start_installing(flag: &AtomicBool) -> Option<Installing<'_>> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then_some(Installing(flag))
    }

    /// [`install`] on a blocking thread: it reads the installer and starts it,
    /// which must not hold up the async runtime.
    async fn install_blocking(app: &AppHandle, hidden: bool, relaunch: bool) -> Result<()> {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || install(&app, hidden, relaunch))
            .await
            .map_err(install_failed)?
    }

    /// Installs the downloaded update, and restarts if `relaunch`. On Windows
    /// the installer takes over and this process exits inside `install`. It
    /// blocks: async callers go through [`install_blocking`].
    fn install(app: &AppHandle, hidden: bool, relaunch: bool) -> Result<()> {
        let updates = app.state::<Updates>();
        let Some(_installing) = start_installing(&updates.installing) else {
            return Err(install_failed("an update is already installing"));
        };
        let Some((update, path)) = lock(&updates.ready).clone() else {
            return Err(install_failed("no update is downloaded"));
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => {
                // Gone (cleared cache): the next check downloads it again.
                *lock(&updates.ready) = None;
                updates.retry.notify_one();
                return Err(install_failed(e));
            }
        };
        // Whether the Windows installer reopens Waft; the downloaded, verified
        // file serves either way, so quitting offline still installs it.
        let update = update.restart_after_install(relaunch);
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
            attempt.relaunch = relaunch;
            if let Err(e) = serde_json::to_vec(&*attempt)
                .map_err(|e| e.to_string())
                .and_then(|json| {
                    write_atomic(&updates.attempt_path, &json).map_err(|e| e.to_string())
                })
            {
                log::warn!("couldn't record the update attempt: {e}");
            }
        }
        log::info!("installing the update to {}", update.version);
        if let Err(e) = update.install(bytes) {
            log::warn!("the update to {} didn't install: {e}", update.version);
            if is_bad_download(&e) {
                let _ = std::fs::remove_file(&path);
                *lock(&updates.ready) = None;
            }
            let reason = e.to_string();
            updates.set(app, update.version, Some(UpdateState::Failed { reason }));
            return Err(install_failed(e));
        }
        if relaunch {
            app.restart();
        }
        *lock(&updates.ready) = None;
        Ok(())
    }

    /// A signature that doesn't verify, or doesn't name the version the feed
    /// announced, means a bad file: delete it and download again.
    fn is_bad_download(e: &tauri_plugin_updater::Error) -> bool {
        matches!(
            e,
            tauri_plugin_updater::Error::Minisign(_)
                | tauri_plugin_updater::Error::Base64(_)
                | tauri_plugin_updater::Error::SignatureUtf8(_)
                | tauri_plugin_updater::Error::SignedVersionMismatch { .. }
                | tauri_plugin_updater::Error::MissingSignedVersion
        )
    }

    /// Quitting installs a ready update, without reopening Waft: the app is
    /// closing anyway, so it costs nothing. Skipped while something is
    /// running, when updates are manual, and in debug builds.
    pub fn install_on_quit(app: &AppHandle) {
        let (Some(core), Some(updates)) =
            (app.try_state::<Arc<Core>>(), app.try_state::<Updates>())
        else {
            return;
        };
        if installs_unattended(
            cfg!(debug_assertions),
            core.settings().install_updates_automatically,
            manual_only().is_some(),
            updates.state() == Some(UpdateState::Ready),
            core.busy(),
        ) {
            let _ = install(app, false, false);
        }
    }

    pub(super) async fn install_now(app: &AppHandle) -> Result<()> {
        let updates = app.state::<Updates>();
        // After a check or download in flight, never beside one.
        let _one = updates.checking.lock().await;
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
            (_, Some(_)) => install_blocking(app, false, true).await,
            // Still downloading: fetch it now rather than wait.
            _ => {
                let Some(update) = updater(app, true)
                    .map_err(update_failed)?
                    .check()
                    .await
                    .map_err(update_failed)?
                else {
                    return Err(update_failed("no newer version"));
                };
                // The download also verifies the signature.
                let path = fetch(&updates.cache_dir, &update)
                    .await
                    .map_err(|e| match e {
                        tauri_plugin_updater::Error::Reqwest(_)
                        | tauri_plugin_updater::Error::Network(_) => update_failed(e),
                        e => install_failed(e),
                    })?;
                *lock(&updates.ready) = Some((update, path));
                install_blocking(app, false, true).await
            }
        }
    }

    /// Every window is out of the way: closed to the tray or minimized. A
    /// window left open on screen keeps the update waiting, so a relaunch
    /// never hides or raises a window someone can see.
    fn away(app: &AppHandle) -> bool {
        (app.webview_windows().values())
            .all(|w| !w.is_visible().unwrap_or(true) || w.is_minimized().unwrap_or(false))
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
                    // Offline, or no feed yet: the timer says nothing.
                    let _ = check(&app).await;
                    next_check = Instant::now() + CHECK_EVERY;
                }
                idle_since =
                    (away(&app) && !core.busy()).then(|| idle_since.unwrap_or_else(Instant::now));
                let updates = app.state::<Updates>();
                updates.announce_overdue(&app);
                if idle_since.is_some_and(|since| since.elapsed() >= IDLE_FOR)
                    // A transfer may have started since the line above.
                    && installs_unattended(
                        cfg!(debug_assertions),
                        core.settings().install_updates_automatically,
                        manual_only().is_some(),
                        updates.state() == Some(UpdateState::Ready),
                        core.busy(),
                    )
                {
                    // Only a window closed to the tray comes back hidden; a
                    // minimized one comes back on screen.
                    let hidden = app
                        .get_webview_window("main")
                        .is_none_or(|w| !w.is_visible().unwrap_or(true));
                    let _ = install_blocking(&app, hidden, true).await;
                    idle_since = None;
                }
                tokio::select! {
                    () = tokio::time::sleep(TICK) => {}
                    () = updates.retry.notified() => next_check = Instant::now(),
                }
            }
        });
    }
    #[cfg(test)]
    mod tests {
        use super::*;

        fn scratch(name: &str) -> PathBuf {
            let dir =
                std::env::temp_dir().join(format!("waft-updater-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        #[test]
        fn waits_on_a_plain_thread_without_a_runtime_entered() {
            // The quit path calls this from the main thread, outside any runtime.
            assert_eq!(wait_on_thread(SHUTDOWN_WAIT, async { 7 }), Ok(7));
            let stalled = std::future::pending::<()>();
            assert_eq!(
                wait_on_thread(Duration::from_millis(10), stalled),
                Err("it timed out")
            );
        }

        #[test]
        fn quit_installs_only_a_ready_unattended_update_with_nothing_busy() {
            // debug, automatic, manual_only, ready, busy
            assert!(installs_unattended(false, true, false, true, false));
            assert!(!installs_unattended(true, true, false, true, false));
            assert!(!installs_unattended(false, false, false, true, false));
            assert!(!installs_unattended(false, true, true, true, false));
            assert!(!installs_unattended(false, true, false, false, false));
            assert!(!installs_unattended(false, true, false, true, true));
        }

        #[test]
        fn a_download_signed_for_another_version_is_deleted() {
            use tauri_plugin_updater::Error;
            assert!(is_bad_download(&Error::SignedVersionMismatch {
                signed: "0.9.0".into(),
                announced: "0.9.1".into(),
            }));
            assert!(is_bad_download(&Error::MissingSignedVersion));
            assert!(!is_bad_download(&Error::UnsupportedOs));
        }

        #[test]
        fn the_updater_requires_the_signed_version_to_match_the_feed() {
            let conf: serde_json::Value =
                serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
            assert_eq!(conf["plugins"]["updater"]["requireSignedVersion"], true);
        }

        #[test]
        fn an_update_is_overdue_after_two_days() {
            assert!(!is_overdue(Duration::from_secs(48 * 3600 - 1)));
            assert!(is_overdue(Duration::from_secs(48 * 3600)));
        }

        #[test]
        fn the_cache_keeps_the_file_for_reuse_and_drops_the_rest() {
            let dir = scratch("cache");
            let url: tauri::Url = "https://example.com/Waft_0.9.1_x64-setup.exe"
                .parse()
                .unwrap();
            let path = cache_path(&dir, "0.9.1", &url);
            assert_eq!(path.file_name().unwrap(), "update-0.9.1.exe");
            assert!(!path.is_file());
            store(&path, b"installer").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"installer");
            let old = dir.join("update-0.9.0.exe");
            std::fs::write(&old, b"old").unwrap();
            let other = dir.join("notes.txt");
            std::fs::write(&other, b"keep").unwrap();
            // A newer version replaces the older download; unrelated files stay.
            prune_cache(&dir, |v| v == "0.9.1");
            assert!(path.is_file() && !old.exists() && other.exists());
            // The new version starting deletes its own download.
            prune_cache(&dir, |_| false);
            assert!(!path.exists() && other.exists());
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn a_folder_is_writable_only_when_files_can_be_made_in_it() {
            let dir = scratch("writable");
            assert!(writable(&dir));
            assert!(!writable(&dir.join("missing")));
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn only_a_relaunch_after_an_update_overrides_the_login_flag() {
            let dir = scratch("hidden");
            let stale = r#"{"version":"0.9.1","tries":1,"hidden":false,"relaunch":true}"#;
            std::fs::write(dir.join("update-attempt.json"), stale).unwrap();
            let relaunched = Updates::load("0.9.1".into(), &dir, dir.join("cache"));
            assert!(!relaunched.start_hidden(true));
            // Nor a file the first launch was opened with ("Send with Waft").
            let first = ["waft.exe", "C:\\tax-return.pdf"].map(String::from);
            assert_eq!(relaunched.own_args(first.clone().into_iter()), ["waft.exe"]);
            // A quit-time install didn't relaunch: the launch flag decides.
            let quit = r#"{"version":"0.9.1","tries":1,"hidden":false,"relaunch":false}"#;
            std::fs::write(dir.join("update-attempt.json"), quit).unwrap();
            let later = Updates::load("0.9.1".into(), &dir, dir.join("cache"));
            assert!(later.start_hidden(true));
            assert_eq!(later.own_args(first.clone().into_iter()), first);
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn only_one_install_runs_at_a_time() {
            let flag = AtomicBool::new(false);
            let first = start_installing(&flag).expect("the slot is free");
            // "Restart now" during an idle or quit-time install.
            assert!(start_installing(&flag).is_none());
            // A failed install gives the slot back.
            drop(first);
            assert!(start_installing(&flag).is_some());
        }

        #[test]
        fn the_attempt_file_is_replaced_whole() {
            let dir = scratch("attempt");
            let path = dir.join(ATTEMPT);
            write_atomic(&path, b"{\"tries\":1}").unwrap();
            write_atomic(&path, b"{\"tries\":2}").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"{\"tries\":2}");
            assert!(!path.with_extension("part").exists());
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CHECK_EVERY, Checked, FEED, Feed, apk_url, compare, hash_matches, install_outcome,
        parse_test_feed, store_managed,
    };
    use semver::Version;
    use std::time::{Duration, Instant};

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

    #[test]
    fn only_the_hash_the_feed_names_passes() {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(b"bundle");
        let hex = "9e4f9d8ac8b1d4a8b4ac2a8f5d48fa3ba1e3a1b6b2fd1d7c7a5f8bdbd13fcb0b";
        assert!(!hash_matches(&digest, hex));
        let right: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert!(hash_matches(&digest, &right));
        assert!(hash_matches(&digest, &right.to_uppercase()));
        assert!(!hash_matches(&digest, ""));
    }

    #[test]
    fn each_installer_answer_has_its_own_reason() {
        assert_eq!(install_outcome("installed", None), Ok(()));
        assert_eq!(install_outcome("superseded", None), Ok(()));
        let denied = install_outcome("denied", None).unwrap_err();
        let cancelled = install_outcome("cancelled", None).unwrap_err();
        let failed =
            install_outcome("failed", Some("INSTALL_FAILED_UPDATE_INCOMPATIBLE")).unwrap_err();
        assert!(denied.contains("Android settings"));
        assert!(cancelled.contains("cancelled"));
        assert!(failed.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE"));
    }

    #[test]
    fn a_check_is_reused_for_six_hours_unless_asked_fresh() {
        let at = Instant::now();
        let checked = Checked {
            at,
            info: Some(compare(v("0.8.0"), v("0.9.0"))),
        };
        let hit = checked.reuse(false, at + CHECK_EVERY - Duration::from_secs(1));
        assert_eq!(hit.flatten().map(|i| i.version), Some("0.9.0".into()));
        assert!(checked.reuse(false, at + CHECK_EVERY).is_none());
        assert!(checked.reuse(true, at).is_none());
        // A store-managed answer is kept too, so Android isn't asked again.
        let managed = Checked { at, info: None };
        assert_eq!(managed.reuse(false, at), Some(None));
    }

    #[test]
    fn play_and_obtainium_installs_are_not_checked() {
        assert!(store_managed(Some("com.android.vending")));
        assert!(store_managed(Some("dev.imranr.obtainium.fdroid")));
        assert!(!store_managed(Some("com.google.android.packageinstaller")));
        assert!(!store_managed(Some("org.fdroid.fdroid")));
        assert!(!store_managed(None));
    }

    #[test]
    fn the_feed_names_its_apk_when_the_release_has_one() {
        let with: Feed = serde_json::from_str(
            r#"{"version":"0.9.0","platforms":{},"android":{"url":"https://x/waft.apk","sha256":"ab"}}"#,
        )
        .unwrap();
        let apk = with.android.unwrap();
        assert_eq!(
            (with.version.as_str(), apk.url.as_str(), apk.sha256.as_str()),
            ("0.9.0", "https://x/waft.apk", "ab")
        );
        let without: Feed = serde_json::from_str(r#"{"version":"0.9.0","platforms":{}}"#).unwrap();
        assert!(without.android.is_none());
    }

    #[test]
    fn an_apk_link_may_be_relative_to_the_feed() {
        let feed = "http://192.168.1.5:8000/dev/latest.json";
        assert_eq!(
            apk_url(feed, "waft-dev.apk"),
            "http://192.168.1.5:8000/dev/waft-dev.apk"
        );
        let release = "https://github.com/Today20092/waft/releases/download/v0.9.0/Waft.apk";
        assert_eq!(apk_url(FEED, release), release);
    }

    #[test]
    fn a_test_feed_is_a_web_address_or_nothing() {
        let feed = "http://192.168.1.5:8000/latest.json";
        assert_eq!(
            parse_test_feed(&format!(" {feed}\n")).unwrap().as_deref(),
            Some(feed)
        );
        assert_eq!(parse_test_feed("  ").unwrap(), None);
        assert!(parse_test_feed("192.168.1.5:8000/latest.json").is_err());
        assert!(parse_test_feed("file:///sdcard/latest.json").is_err());
    }

    /// CI builds of Waft Dev are `<version>-dev.<run>` (.github/workflows/ci.yml).
    #[test]
    fn a_later_waft_dev_build_updates_an_earlier_one() {
        assert!(compare(v("0.19.0-dev.99"), v("0.19.0-dev.100")).available);
        assert!(compare(v("0.19.0-dev.100"), v("0.19.1-dev.101")).available);
        assert!(!compare(v("0.19.0-dev.100"), v("0.19.0-dev.99")).available);
    }

    #[test]
    fn android_reads_the_feed_the_desktop_updater_reads() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(conf["plugins"]["updater"]["endpoints"][0], FEED);
    }
}
