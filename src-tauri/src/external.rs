//! Files that reach Waft from outside the UI: dropped on the window (desktop)
//! or shared from another app (Android). The UI gets them as one typed event.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::AppHandle;
use tauri_specta::Event;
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

/// Describes a file or folder on disk as a [`SendItem`].
#[cfg(desktop)]
pub fn item_for_path(path: &std::path::Path) -> std::io::Result<SendItem> {
    fn size(path: &std::path::Path) -> std::io::Result<u64> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_dir() {
            return Ok(meta.len());
        }
        std::fs::read_dir(path)?.try_fold(0, |sum, entry| Ok(sum + size(&entry?.path())?))
    }
    Ok(SendItem {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string()),
        size: size(path)?,
        source: waft_core::ItemSource::Path {
            path: path.display().to_string(),
        },
    })
}
