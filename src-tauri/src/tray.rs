//! Desktop tray icon. Closing the window hides it to the tray, so the device
//! stays reachable for Contacts until the user picks Quit. While this desktop
//! holds sends for others (ADR 0013), the tray says so, and that line opens History.
//! A click opens the window; on a Mac, the panel that sends without it (`panel`).
//! Without a tray to come back from (a GNOME desktop with no tray extension, or
//! a tray that failed to build), closing the window quits instead.

use std::sync::Arc;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Runtime, WindowEvent};
use waft_core::{Core, CoreEvent};

use crate::notification_text::{quit_busy_text, tray_actions, tray_status};

/// Builds the tray and decides what closing the window does. A tray that
/// fails to build is logged, not fatal: the window then quits on close.
/// `hidden`: Waft started without showing its window.
pub fn init(app: &App, core: Arc<Core>, hidden: bool) {
    let tray = match build(app, core.clone()) {
        Ok(()) => host_available(),
        Err(err) => {
            log::warn!("no tray icon: {err}");
            false
        }
    };
    if !tray {
        log::info!("no tray to hide to: closing the window quits Waft");
    }
    if let Some(window) = app.get_webview_window("main") {
        let hide = window.clone();
        let quitting = core.clone();
        window.on_window_event(move |event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if tray {
                    let _ = hide.hide();
                    in_dock(hide.app_handle(), false);
                } else {
                    quit(hide.app_handle(), &quitting);
                }
            }
        });
    }
    // Without a tray the Dock is the only way back to the window.
    if hidden && !tray {
        in_dock(app.handle(), true);
    }
    if tray {
        follow_holding(app.handle().clone(), core);
    }
}

/// Whether something shows tray icons. Linux shows them only through a
/// StatusNotifier host, which stock GNOME lacks; elsewhere there always is one.
fn host_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        let watcher = async || -> zbus::Result<bool> {
            let bus = zbus::Connection::session().await?;
            let dbus = zbus::fdo::DBusProxy::new(&bus).await?;
            Ok(dbus
                .name_has_owner("org.kde.StatusNotifierWatcher".try_into()?)
                .await?)
        };
        zbus::block_on(watcher()).unwrap_or_else(|err| {
            log::warn!("couldn't look for a tray: {err}");
            false
        })
    }
    #[cfg(not(target_os = "linux"))]
    true
}

/// Quits, first asking when a transfer or question would be cut off. The
/// core shuts down in `RunEvent::Exit`.
fn quit(app: &AppHandle, core: &Core) {
    if !core.busy() {
        app.exit(0);
        return;
    }
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let text = quit_busy_text();
    let handle = app.clone();
    app.dialog()
        .message(text.body)
        .title(text.title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(text.quit, text.cancel))
        .show(move |confirmed| {
            if confirmed {
                handle.exit(0);
            }
        });
}

fn build(app: &App, core: Arc<Core>) -> tauri::Result<()> {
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
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "show" => show_window(app),
            "held" => {
                show_window(app);
                // The UI routes this like any waft:// link (ExternalLinks).
                crate::external::offer_link(Some(app), "waft://history".into());
            }
            "quit" => quit(app, &core),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            let app = tray.app_handle();
            match event {
                #[cfg(target_os = "macos")]
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state,
                    ..
                } => match button_state {
                    MouseButtonState::Down => crate::panel::mac::pressed(app),
                    MouseButtonState::Up => crate::panel::mac::clicked(app),
                },
                #[cfg(not(target_os = "macos"))]
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => show_window(app),
                _ => {}
            }
        })
        .build(app)?;
    #[cfg(target_os = "macos")]
    crate::panel::mac::take_drags(app.handle());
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

/// macOS: Waft is in the Dock and the app switcher only while its window is
/// open; a minimised window counts. The menu bar icon stays throughout.
pub fn in_dock(app: &AppHandle, shown: bool) {
    #[cfg(target_os = "macos")]
    {
        // Not `set_dock_visibility`: tao skips a hide right after a show.
        let policy = if shown {
            tauri::ActivationPolicy::Regular
        } else {
            tauri::ActivationPolicy::Accessory
        };
        if let Err(err) = app.set_activation_policy(policy) {
            log::warn!("couldn't change the Dock icon: {err}");
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, shown);
}

/// Like `in_dock(app, false)`, before there is an app.
#[cfg(target_os = "macos")]
pub fn leave_dock_early() {
    #[repr(C)]
    struct ProcessSerialNumber {
        high: u32,
        low: u32,
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn TransformProcessType(process: *const ProcessSerialNumber, to: u32) -> i32;
    }
    const CURRENT_PROCESS: ProcessSerialNumber = ProcessSerialNumber { high: 0, low: 2 };
    const TO_UI_ELEMENT: u32 = 4;
    // SAFETY: the signature and constants of Processes.h; it only reads the struct.
    let status = unsafe { TransformProcessType(&CURRENT_PROCESS, TO_UI_ELEMENT) };
    if status != 0 {
        eprintln!("waft: couldn't start outside the Dock: {status}");
    }
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        in_dock(app, true);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        // Joining the Dock drops the focus macOS just gave: ask again after it.
        #[cfg(target_os = "macos")]
        tauri::async_runtime::spawn(async move { window.set_focus() });
    }
}
