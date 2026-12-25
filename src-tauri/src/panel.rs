//! What the page of the Mac's menu bar panel asks the shell for. The window
//! itself is `panel/mac.rs`.

#[cfg(target_os = "macos")]
pub mod mac;

use serde::{Deserialize, Serialize};
use specta::Type;
use waft_core::{ContactId, Result};

/// One thing the panel asks for.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PanelAction {
    /// The page is this tall now.
    Resize {
        height: u32,
    },
    Close,
    /// Opens Waft itself, at the screen `link` names.
    Open {
        link: Option<String>,
    },
    /// Asks for files and folders, and sends them.
    SendPicked {
        to: ContactId,
    },
    /// Sends files dropped on someone.
    SendPaths {
        to: ContactId,
        paths: Vec<String>,
    },
    SendClipboard {
        to: ContactId,
    },
}

/// Returns why there was nothing to send, for the panel to say.
#[tauri::command]
#[specta::specta]
pub async fn panel(
    app: tauri::AppHandle,
    core: crate::CoreState<'_>,
    action: PanelAction,
) -> Result<Option<String>> {
    #[cfg(target_os = "macos")]
    return act(app, core.inner().clone(), action).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, core, action);
        Err(waft_core::CoreError::Unimplemented {
            feature: "the menu bar panel".into(),
        })
    }
}

#[cfg(target_os = "macos")]
async fn act(
    app: tauri::AppHandle,
    core: std::sync::Arc<waft_core::Core>,
    action: PanelAction,
) -> Result<Option<String>> {
    use tauri::Manager;
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

    use crate::{clipboard, external, notification_text, tray};

    let sends = !matches!(
        action,
        PanelAction::Resize { .. } | PanelAction::Close | PanelAction::Open { .. }
    );
    let done = async {
        match action {
            PanelAction::Resize { height } => {
                on_main(&app, move |app| mac::resize(app, height.into())).await?
            }
            PanelAction::Close => on_main(&app, mac::close).await?,
            PanelAction::Open { link } => {
                on_main(&app, move |app| {
                    mac::hide(app);
                    tray::show_window(app);
                    if let Some(link) = link {
                        external::offer_link(Some(app), link);
                    }
                })
                .await?;
            }
            PanelAction::SendPicked { to } => {
                let (picked, paths) = tokio::sync::oneshot::channel();
                on_main(&app, move |app| {
                    mac::hide(app);
                    mac::pick(picked);
                })
                .await?;
                // Dropped unsent when the picker is cancelled.
                let Ok(paths) = paths.await else {
                    return Ok(None);
                };
                let items = core.describe_paths(paths).await?;
                core.send_announced(items, to, false).await?;
            }
            PanelAction::SendPaths { to, paths } => {
                on_main(&app, mac::focus).await?;
                let items = core.describe_paths(paths).await?;
                core.send_announced(items, to, false).await?;
            }
            PanelAction::SendClipboard { to } => {
                let copied = match on_main(&app, |_| clipboard::read()).await? {
                    Ok(copied) => copied,
                    Err(why) => return Ok(Some(notification_text::clipboard_refusal(why))),
                };
                let dir = app.state::<clipboard::CopiedImages>().0.clone();
                let items = clipboard::items(&core, copied, &dir).await?;
                core.send_announced(items, to, false).await?;
            }
        }
        Ok(None)
    };
    match done.await {
        // The panel can't say it: it was closed while the files were read.
        Err(err) if sends && !on_main(&app, |app| mac::visible(app).is_some()).await? => {
            app.dialog()
                .message(waft_core::wording::error_text(&err))
                .title(notification_text::cannot_send())
                .kind(MessageDialogKind::Warning)
                .show(|_| {});
            Ok(None)
        }
        done => done,
    }
}

/// Runs `act` on the main thread, where AppKit has to be used.
#[cfg(target_os = "macos")]
async fn on_main<T: Send + 'static>(
    app: &tauri::AppHandle,
    act: impl FnOnce(&tauri::AppHandle) -> T + Send + 'static,
) -> Result<T> {
    let (done, result) = tokio::sync::oneshot::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let _ = done.send(act(&handle));
    })
    .map_err(crate::shell_error)?;
    result.await.map_err(crate::shell_error)
}
