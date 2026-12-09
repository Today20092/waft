//! Files that reach Waft from outside the UI: dropped on the window (desktop)
//! or shared from another app (Android). The UI gets them as one typed event.

#[cfg(desktop)]
use std::path::PathBuf;
#[cfg(desktop)]
use std::sync::Arc;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::AppHandle;
use tauri_specta::Event;
#[cfg(desktop)]
use waft_core::Core;
use waft_core::{ContactId, SendItem};

/// Items dropped on the window or shared from another app, ready to send.
/// `to` is set when the share picked one of my devices in Android's share
/// sheet (Direct Share): send straight to it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, Type, Event)]
pub struct ExternalItems {
    pub items: Vec<SendItem>,
    pub to: Option<ContactId>,
}

/// Shares that arrived before the UI first asked (a share that launched the
/// app), each with its own target. `None` once the UI has taken them; from
/// then on events suffice.
static PENDING: Mutex<Option<Vec<ExternalItems>>> = Mutex::new(Some(Vec::new()));

pub fn offer(app: Option<&AppHandle>, items: Vec<SendItem>, to: Option<ContactId>) {
    if items.is_empty() {
        return;
    }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    match (pending.as_mut(), app) {
        (None, Some(app)) => {
            let _ = ExternalItems { items, to }.emit(app);
        }
        // Kept apart: a later Direct Share must not send an earlier share's items.
        (Some(buffer), _) => buffer.push(ExternalItems { items, to }),
        (None, None) => {}
    }
}

/// Everything buffered so far. After this call new items arrive only as events.
pub fn take() -> Vec<ExternalItems> {
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default()
}

/// A `waft://` link opened from outside (a scanned QR code, a tapped link).
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct ExternalLink(pub String);

/// The link that launched the app, until the UI first asks; `None` after.
static PENDING_LINK: Mutex<Option<Option<String>>> = Mutex::new(Some(None));

// shortcut: only Android and iOS open waft:// links; desktop needs the deep-link plugin.
#[cfg(mobile)]
pub fn offer_link(app: Option<&AppHandle>, url: String) {
    let mut pending = PENDING_LINK.lock().unwrap_or_else(|e| e.into_inner());
    match (pending.as_mut(), app) {
        (None, Some(app)) => {
            let _ = ExternalLink(url).emit(app);
        }
        // Only the latest matters: it is what the person just opened.
        (Some(slot), _) => *slot = Some(url),
        (None, None) => {}
    }
}

/// The link that launched the app, if any. After this, links arrive as events.
pub fn take_link() -> Option<String> {
    PENDING_LINK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .flatten()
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

/// Offers files and folders opened from outside: the launch's arguments, or a
/// second launch's that the single-instance guard passed on.
#[cfg(desktop)]
pub fn open_paths(app: &AppHandle, paths: Vec<PathBuf>) {
    use tauri::Manager;
    if paths.is_empty() {
        return;
    }
    let mut early = EARLY_PATHS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(early) = early.as_mut() {
        early.extend(paths);
        return;
    }
    drop(early);
    if let Some(core) = app.try_state::<Arc<Core>>() {
        tauri::async_runtime::spawn(offer_paths(app.clone(), core.inner().clone(), paths));
    }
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
    let mut items = Vec::new();
    for path in paths {
        match core.describe_paths(vec![path.display().to_string()]).await {
            Ok(described) => items.extend(described),
            Err(err) => eprintln!("waft: dropped item skipped: {err}"),
        }
    }
    offer(Some(&app), items, None);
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
    fn buffered_shares_keep_their_own_target() {
        let item = |path: &str| -> SendItem {
            serde_json::from_value(serde_json::json!({
                "name": path, "size": 0, "source": { "kind": "path", "path": path }
            }))
            .unwrap()
        };
        offer(None, vec![item("x")], None);
        offer(None, vec![item("y")], Some(ContactId("phone".into())));
        let shares = take();
        assert_eq!(shares.len(), 2);
        assert_eq!((shares[0].items.len(), &shares[0].to), (1, &None));
        assert_eq!(shares[1].items.len(), 1);
        assert_eq!(shares[1].to, Some(ContactId("phone".into())));
        assert!(take().is_empty());
    }
}
