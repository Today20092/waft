//! Files that reach Waft from outside the UI: dropped on the window (desktop)
//! or shared from another app (Android). The UI gets them as one typed event.

#[cfg(desktop)]
use std::path::PathBuf;
#[cfg(desktop)]
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::AppHandle;
use tauri_specta::Event;
#[cfg(desktop)]
use waft_core::Core;
use waft_core::{ContactId, SendItem};

/// Items dropped on the window or shared from another app, ready to send.
/// `to` is set when the share picked one of my devices in Android's share
/// sheet (Direct Share): send straight to it. `unreadable` counts the files
/// left out because Waft can't read them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct ExternalItems {
    pub items: Vec<SendItem>,
    pub to: Option<ContactId>,
    pub unreadable: u32,
}

/// Items wait in [`take`]. The event doesn't carry them: on Android the process
/// can outlive a window, and emitting to an absent WebView succeeds, so a share
/// that opens a new window would be lost.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct ExternalItemsWaiting;

/// What the UI hasn't taken yet, each share with its own target.
/// Kept apart: a later Direct Share must not send an earlier share's items.
static PENDING: Mutex<Vec<ExternalItems>> = Mutex::new(Vec::new());

pub fn offer(app: Option<&AppHandle>, shared: ExternalItems) {
    if shared.items.is_empty() && shared.unreadable == 0 {
        return;
    }
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(shared);
    if let Some(app) = app {
        let _ = ExternalItemsWaiting.emit(app);
    }
}

/// Everything offered since the last call.
pub fn take() -> Vec<ExternalItems> {
    std::mem::take(&mut PENDING.lock().unwrap_or_else(|e| e.into_inner()))
}

/// A `waft://` link opened from outside (a scanned QR code, a tapped link).
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct ExternalLink {
    pub serial: u32,
    pub url: String,
}

/// A service can outlive several windows. Emitting to an absent WebView
/// succeeds, so only the window that handled a link may retire it.
struct PendingLink {
    serial: u32,
    link: Option<(Instant, String)>,
}

static PENDING_LINK: Mutex<PendingLink> = Mutex::new(PendingLink {
    serial: 0,
    link: None,
});
const LINK_LIFETIME: Duration = Duration::from_secs(60);

pub fn offer_link(app: Option<&AppHandle>, url: String) {
    let serial = {
        let mut pending = PENDING_LINK.lock().unwrap_or_else(|e| e.into_inner());
        pending.serial = pending.serial.wrapping_add(1);
        pending.link = Some((Instant::now(), url.clone()));
        pending.serial
    };
    if let Some(app) = app {
        let _ = ExternalLink { serial, url }.emit(app);
    }
}

/// A late acknowledgement cannot consume the next tap, even on the same URL.
pub fn take_link(handled: Option<u32>) -> Option<ExternalLink> {
    take_link_at(handled, Instant::now())
}

fn take_link_at(handled: Option<u32>, now: Instant) -> Option<ExternalLink> {
    let mut pending = PENDING_LINK.lock().unwrap_or_else(|e| e.into_inner());
    if handled == Some(pending.serial)
        || pending
            .link
            .as_ref()
            .is_some_and(|(received, _)| now.duration_since(*received) >= LINK_LIFETIME)
    {
        pending.link = None;
    }
    pending.link.clone().map(|(_, url)| ExternalLink {
        serial: pending.serial,
        url,
    })
}

/// The files and folders in a launch's arguments (`args[0]` is the program):
/// "Send with Waft" in Explorer's right-click menu runs `waft <path>`. Other
/// arguments, such as flags, aren't existing paths and are left out.
#[cfg(desktop)]
pub fn paths_from_args(
    args: impl IntoIterator<Item = String>,
    cwd: &std::path::Path,
) -> Vec<PathBuf> {
    args.into_iter()
        .skip(1)
        .map(|arg| cwd.join(arg))
        .filter(|path| path.exists())
        .collect()
}

/// Paths opened before the core started (the launch's own, or a second
/// launch's that arrived early); `None` once it has.
#[cfg(desktop)]
static EARLY_PATHS: Mutex<Option<Vec<PathBuf>>> = Mutex::new(Some(Vec::new()));

/// How long a second launch's paths wait for more. Explorer runs one
/// `waft.exe "<path>"` per selected item, so a multi-select arrives as a burst
/// of launches that should reach the UI as one selection.
#[cfg(desktop)]
const BURST_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Paths from second launches, gathered until none has arrived for [`BURST_WAIT`].
#[cfg(desktop)]
#[derive(Default)]
struct Burst {
    paths: Vec<PathBuf>,
    /// Counts arrivals; a wait offers the burst only if none came after it.
    last: u64,
}

#[cfg(desktop)]
impl Burst {
    /// Adds an arrival's paths and returns its mark.
    fn add(&mut self, paths: Vec<PathBuf>) -> u64 {
        self.paths.extend(paths);
        self.last += 1;
        self.last
    }

    /// The whole burst, if the arrival marked `mark` was the last one.
    fn take_if_last(&mut self, mark: u64) -> Option<Vec<PathBuf>> {
        (self.last == mark && !self.paths.is_empty()).then(|| std::mem::take(&mut self.paths))
    }
}

#[cfg(desktop)]
static BURST: Mutex<Burst> = Mutex::new(Burst {
    paths: Vec::new(),
    last: 0,
});

/// Offers files and folders opened from outside: the launch's arguments, or a
/// second launch's that the single-instance guard passed on.
#[cfg(desktop)]
pub fn open_paths(app: &AppHandle, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let mut early = EARLY_PATHS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(early) = early.as_mut() {
        early.extend(paths);
        return;
    }
    drop(early);
    let mark = BURST.lock().unwrap_or_else(|e| e.into_inner()).add(paths);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        use tauri::Manager;
        tokio::time::sleep(BURST_WAIT).await;
        let burst = BURST
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_if_last(mark);
        if let (Some(paths), Some(core)) = (burst, app.try_state::<Arc<Core>>()) {
            let core = core.inner().clone();
            offer_paths(app, core, paths).await;
        }
    });
}

/// Call once the core is managed: offers the paths opened before it started.
#[cfg(desktop)]
pub fn core_started(app: &AppHandle, core: Arc<Core>) {
    let paths = EARLY_PATHS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default();
    if !paths.is_empty() {
        tauri::async_runtime::spawn(offer_paths(app.clone(), core, paths));
    }
}

/// Offers dropped files and folders, one at a time so that one the core can't
/// read doesn't take the others with it.
#[cfg(desktop)]
pub async fn offer_paths(app: AppHandle, core: Arc<Core>, paths: Vec<PathBuf>) {
    let mut shared = ExternalItems::default();
    for path in paths {
        match core.describe_paths(vec![path.display().to_string()]).await {
            Ok(described) => shared.items.extend(described),
            Err(err) => {
                eprintln!("waft: dropped item skipped: {err}");
                shared.unreadable += 1;
            }
        }
    }
    offer(Some(&app), shared);
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    #[test]
    fn launch_arguments_keep_only_existing_paths() {
        let cwd = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let args = ["waft.exe", "Cargo.toml", "--hidden", "missing.txt", "src"];
        let paths = paths_from_args(args.map(String::from), cwd);
        assert_eq!(paths, [cwd.join("Cargo.toml"), cwd.join("src")]);
        // An absolute path stays as it is.
        let absolute = cwd.join("build.rs").display().to_string();
        let paths = paths_from_args(["waft".into(), absolute.clone()], cwd);
        assert_eq!(paths, [PathBuf::from(absolute)]);
    }

    #[test]
    fn a_burst_of_launches_is_offered_once() {
        let mut burst = Burst::default();
        let first = burst.add(vec!["a".into()]);
        let second = burst.add(vec!["b".into()]);
        // The first wait ends while the second launch's is still running.
        assert_eq!(burst.take_if_last(first), None);
        let paths = burst.take_if_last(second).expect("the last wait offers");
        assert_eq!(paths, [PathBuf::from("a"), PathBuf::from("b")]);
        assert_eq!(burst.take_if_last(second), None);
        // A later launch starts a new burst.
        let third = burst.add(vec!["c".into()]);
        assert_eq!(burst.take_if_last(third), Some(vec![PathBuf::from("c")]));
    }

    #[test]
    fn buffered_shares_keep_their_own_target() {
        let item = |path: &str| -> SendItem {
            serde_json::from_value(serde_json::json!({
                "name": path, "size": 0, "source": { "kind": "path", "path": path }
            }))
            .unwrap()
        };
        let share = |path: &str, to: Option<&str>| ExternalItems {
            items: vec![item(path)],
            to: to.map(|id| ContactId(id.into())),
            unreadable: 0,
        };
        // An earlier window took everything, and is gone by the next share.
        assert!(take().is_empty());
        offer(None, share("x", None));
        offer(None, share("y", Some("phone")));
        offer(None, ExternalItems::default());
        let shares = take();
        assert_eq!(shares.len(), 2);
        assert_eq!((shares[0].items.len(), &shares[0].to), (1, &None));
        assert_eq!(shares[1].items.len(), 1);
        assert_eq!(shares[1].to, Some(ContactId("phone".into())));
        assert!(take().is_empty());
    }
}

#[test]
fn a_new_window_gets_the_tap_missed_by_the_previous_window() {
    assert!(take_link(None).is_none());
    for url in [
        "waft://history#second",
        "waft://people",
        "waft://prompt#offer:undo",
    ] {
        // The process is alive, but no WebView can hear the event.
        offer_link(None, url.into());
        let first = take_link(None).unwrap();
        assert_eq!(first.url, url);
        assert_eq!(take_link(None).unwrap().serial, first.serial);
        offer_link(None, url.into());
        let next = take_link(Some(first.serial)).unwrap();
        assert_ne!(next.serial, first.serial);
        assert!(take_link(Some(next.serial)).is_none());
        assert!(take_link(None).is_none());
    }
    offer_link(None, "waft://history#old".into());
    let now = Instant::now();
    assert!(take_link_at(None, now + Duration::from_secs(59)).is_some());
    assert!(take_link_at(None, now + Duration::from_secs(61)).is_none());
}
