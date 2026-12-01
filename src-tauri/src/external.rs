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
use waft_core::SendItem;

/// Items dropped on the window or shared from another app, ready to send.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct ExternalItems(pub Vec<SendItem>);

/// Items that arrived before the UI first asked (a share that launched the
/// app). `None` once the UI has taken them; from then on events suffice.
static PENDING: Mutex<Option<Vec<SendItem>>> = Mutex::new(Some(Vec::new()));

pub fn offer(app: Option<&AppHandle>, items: Vec<SendItem>) {
    if items.is_empty() {
        return;
    }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    match (pending.as_mut(), app) {
        (None, Some(app)) => {
            let _ = ExternalItems(items).emit(app);
        }
        (Some(buffer), _) => buffer.extend(items),
        (None, None) => {}
    }
}

/// Everything buffered so far. After this call new items arrive only as events.
pub fn take() -> Vec<SendItem> {
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default()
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
    offer(Some(&app), items);
}
