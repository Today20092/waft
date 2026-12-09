//! Desktop tray icon. Closing the window hides it to the tray, so the device
//! stays reachable for Contacts until the user picks Quit. While this desktop
//! holds sends for others (ADR 0013), the tray says so, and that line opens History.

use std::sync::Arc;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Runtime, WindowEvent};
use tauri_specta::Event;
use waft_core::{Core, CoreEvent};

use crate::external::ExternalLink;
use crate::notification_text::{tray_actions, tray_status};

pub fn init(app: &App, core: Arc<Core>) -> tauri::Result<()> {
    // macOS recolours a black template icon for the menu bar; Windows and Linux
    // get the white seed (docs/brand/assets/tray-*.svg, rendered to PNG by build.py).
    #[cfg(target_os = "macos")]
    let icon = tauri::include_image!("tray/tray-template.png");
    #[cfg(not(target_os = "macos"))]
    let icon = tauri::include_image!("tray/tray-white.png");

    TrayIconBuilder::with_id("main")
        // A template only on macOS; elsewhere this is plain `icon`.
        .icon_templated(icon)
        .tooltip(tooltip(None))
        .menu(&menu(app, None)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_window(app),
            "held" => {
                show_window(app);
                // The UI routes this like any waft:// link (ExternalLinks).
                let _ = ExternalLink("waft://history".into()).emit(app);
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;

    if let Some(window) = app.get_webview_window("main") {
        let hide = window.clone();
        window.on_window_event(move |event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = hide.hide();
            }
        });
    }

    follow_holding(app.handle().clone(), core);
    Ok(())
}

/// Rewords the tray when what's held, or the holding settings, change.
fn follow_holding(app: AppHandle, core: Arc<Core>) {
    use tokio::sync::broadcast::error::RecvError;
    let mut events = core.subscribe();
    tauri::async_runtime::spawn(async move {
        let mut shown = None;
        loop {
            let settings = core.settings();
            let on = settings.hold_for_my_devices || settings.hold_for_contacts;
            let status = tray_status(&core.holding().await, on);
            if shown.as_ref() != Some(&status) {
                if let Some(tray) = app.tray_by_id("main") {
                    let _ = menu(&app, status.as_deref()).map(|m| tray.set_menu(Some(m)));
                    let _ = tray.set_tooltip(Some(tooltip(status.as_deref())));
                }
                shown = Some(status);
            }
            loop {
                match events.recv().await {
                    Ok(CoreEvent::Held(_) | CoreEvent::Settings(_)) | Err(RecvError::Lagged(_)) => {
                        break;
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                }
            }
        }
    });
}

fn tooltip(status: Option<&str>) -> String {
    match status {
        Some(status) => format!("Waft — {status}"),
        None => "Waft".into(),
    }
}

/// Open and Quit, with the holding line above them when there is one.
fn menu<R: Runtime, M: Manager<R>>(app: &M, status: Option<&str>) -> tauri::Result<Menu<R>> {
    let (open, quit) = tray_actions();
    let menu = Menu::new(app)?;
    if let Some(status) = status {
        menu.append(&MenuItem::with_id(app, "held", status, true, None::<&str>)?)?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    menu.append(&MenuItem::with_id(app, "show", open, true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "quit", quit, true, None::<&str>)?)?;
    Ok(menu)
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
