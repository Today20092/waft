//! Desktop tray icon. Closing the window hides it to the tray, so the device
//! stays reachable for Contacts until the user picks Quit.

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, WindowEvent};

pub fn init(app: &App) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Open Waft", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Waft", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;

    // macOS recolours a black template icon for the menu bar; Windows and Linux
    // get the white seed (docs/brand/assets/tray-*.svg, rendered to PNG by build.py).
    #[cfg(target_os = "macos")]
    let icon = tauri::include_image!("tray/tray-template.png");
    #[cfg(not(target_os = "macos"))]
    let icon = tauri::include_image!("tray/tray-white.png");

    TrayIconBuilder::with_id("main")
        // A template only on macOS; elsewhere this is plain `icon`.
        .icon_templated(icon)
        .tooltip("Waft")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_window(app),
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
    Ok(())
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
