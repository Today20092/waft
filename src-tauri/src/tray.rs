//! Desktop tray icon. Closing the window hides it to the tray, so the device
//! stays reachable for Contacts until the user picks Quit. While this desktop
//! holds sends for others (ADR 0013), the tray says so, and that line opens History.
//! On a Mac a click opens the menu, which sends files and the clipboard to My
//! devices and recent contacts without the window; elsewhere it opens the window.
//! Without a tray to come back from (a GNOME desktop with no tray extension, or
//! a tray that failed to build), closing the window quits instead.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Runtime, WindowEvent};
use waft_core::{Contact, ContactId, ContactKind, Core, CoreEvent, HistoryEntry, Recipient};

use crate::notification_text::{quit_busy_text, tray_actions, tray_status};

/// Builds the tray and decides what closing the window does. A tray that
/// fails to build is logged, not fatal: the window then quits on close.
/// `hidden`: Waft started without showing its window. `copied_images`: the
/// folder for images sent from the clipboard.
pub fn init(app: &App, core: Arc<Core>, hidden: bool, copied_images: PathBuf) {
    let tray = match build(app, core.clone(), copied_images) {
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
        follow(app.handle().clone(), core);
    }
}

/// Whether something shows tray icons. Linux shows them only through a
/// StatusNotifier host, which stock GNOME lacks; elsewhere there always is one.
fn host_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        let watcher = || -> zbus::Result<bool> {
            let bus = zbus::blocking::Connection::session()?;
            let dbus = zbus::blocking::fdo::DBusProxy::new(&bus)?;
            Ok(dbus.name_has_owner("org.kde.StatusNotifierWatcher".try_into()?)?)
        };
        watcher().unwrap_or_else(|err| {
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

fn build(app: &App, core: Arc<Core>, copied_images: PathBuf) -> tauri::Result<()> {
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
        .menu(&menu(app, &Shown::default())?)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "show" => show_window(app),
            "running" | "held" => {
                show_window(app);
                // The UI routes this like any waft:// link (ExternalLinks).
                crate::external::offer_link(Some(app), "waft://history".into());
            }
            "quit" => quit(app, &core),
            #[cfg(target_os = "macos")]
            id => mac::send(app, &core, id, &copied_images),
            #[cfg(not(target_os = "macos"))]
            _ => {
                let _ = &copied_images;
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
                && cfg!(not(target_os = "macos"))
            {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// What the menu says, apart from Open and Quit.
#[derive(Default, PartialEq)]
struct Shown {
    /// The transfers under way. Mac only, like `people`.
    running: Option<String>,
    people: Vec<Vec<Person>>,
    held: Option<String>,
}

/// Someone the menu can send to.
#[derive(PartialEq)]
struct Person {
    id: ContactId,
    label: String,
}

/// How many contacts the menu lists after My devices.
const RECENT: usize = 5;

/// Who the menu can send to: all of My devices, then the contacts last sent
/// to, received from or added, latest first.
pub fn people(contacts: Vec<Contact>, history: &[HistoryEntry]) -> [Vec<Contact>; 2] {
    let last = |c: &Contact| {
        let me = Recipient::Contact { id: c.id.clone() };
        (history.iter().filter(|row| row.recipients.contains(&me)))
            .map(|row| row.finished_at_ms)
            .fold(c.paired_at_ms, u64::max)
    };
    let (mut mine, mut others): (Vec<_>, Vec<_>) = (contacts.into_iter())
        .filter(|c| !c.blocked)
        .partition(|c| c.kind == ContactKind::MyDevice);
    mine.sort_by_key(|c| c.name.to_lowercase());
    others.sort_by_cached_key(|c| std::cmp::Reverse(last(c)));
    [mine, others]
}

async fn shown(core: &Core) -> Shown {
    let settings = core.settings();
    let on = settings.hold_for_my_devices || settings.hold_for_contacts;
    let held = tray_status(&core.holding().await, on);
    #[cfg(not(target_os = "macos"))]
    let (running, people) = (None, Vec::new());
    #[cfg(target_os = "macos")]
    let (running, people) = {
        use crate::notification_text::{progress_title, tray_contact};
        let person = |c: Contact| Person {
            label: tray_contact(&c.name, c.online),
            id: c.id,
        };
        let [mine, mut others] = people(core.contacts(), &core.history());
        others.truncate(RECENT);
        (
            core.running_summary().as_ref().map(progress_title),
            ([mine, others].into_iter().filter(|group| !group.is_empty()))
                .map(|group| group.into_iter().map(person).collect())
                .collect(),
        )
    };
    Shown {
        running,
        people,
        held,
    }
}

/// Rewords the tray when what it says changes.
fn follow(app: AppHandle, core: Arc<Core>) {
    use tokio::sync::broadcast::error::RecvError;
    let mut events = core.subscribe();
    tauri::async_runtime::spawn(async move {
        let mut last = None;
        // A Mac closes an open menu once nothing holds it, so the last few
        // stay: a change shows the next time the menu opens.
        let mut menus = VecDeque::new();
        loop {
            let now = shown(&core).await;
            if last.as_ref() != Some(&now) {
                if let Some(tray) = app.tray_by_id("main") {
                    if let Ok(menu) = menu(&app, &now) {
                        menus.push_back(menu.clone());
                        let _ = tray.set_menu(Some(menu));
                    }
                    if menus.len() > 8 {
                        menus.pop_front();
                    }
                    let _ = tray.set_tooltip(Some(tooltip(now.held.as_deref())));
                }
                last = Some(now);
            }
            loop {
                match events.recv().await {
                    Ok(CoreEvent::Held(_) | CoreEvent::Settings(_)) | Err(RecvError::Lagged(_)) => {
                        break;
                    }
                    Ok(
                        CoreEvent::Contacts(_) | CoreEvent::History(_) | CoreEvent::Transfers(_),
                    ) if cfg!(target_os = "macos") => break,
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

/// Open and Quit, below whatever else there is to say.
fn menu<R: Runtime, M: Manager<R>>(app: &M, shown: &Shown) -> tauri::Result<Menu<R>> {
    let menu = Menu::new(app)?;
    let item = |id: String, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let separator = || PredefinedMenuItem::separator(app);
    if let Some(running) = &shown.running {
        menu.append(&item("running".into(), running)?)?;
        menu.append(&separator()?)?;
    }
    #[cfg(target_os = "macos")]
    for group in &shown.people {
        let (files, clipboard) = crate::notification_text::tray_sends();
        for Person { id, label } in group {
            let person = Submenu::new(app, label, true)?;
            person.append(&item(format!("files:{}", id.0), &files)?)?;
            person.append(&item(format!("clipboard:{}", id.0), &clipboard)?)?;
            menu.append(&person)?;
        }
        menu.append(&separator()?)?;
    }
    if let Some(held) = &shown.held {
        menu.append(&item("held".into(), held)?)?;
        menu.append(&separator()?)?;
    }
    let (open, quit) = tray_actions();
    menu.append(&item("show".into(), &open)?)?;
    menu.append(&item("quit".into(), &quit)?)?;
    Ok(menu)
}

/// Sending from the menu.
#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSModalResponseOK, NSOpenPanel};
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    use waft_core::{Result, SendItem};

    use super::*;
    use crate::{clipboard, notification_text};

    /// What the item `id` of a contact's submenu does. Runs on the main thread.
    pub fn send(app: &AppHandle, core: &Arc<Core>, id: &str, copied_images: &Path) {
        let (app, core) = (app.clone(), core.clone());
        match id.split_once(':') {
            Some(("files", to)) => {
                let to = ContactId(to.into());
                pick(move |paths| {
                    start(app.clone(), to.clone(), core.clone(), {
                        let core = core.clone();
                        async move { core.describe_paths(paths).await }
                    });
                });
            }
            Some(("clipboard", to)) => match clipboard::read() {
                Ok(copied) => {
                    let (to, dir) = (ContactId(to.into()), copied_images.to_owned());
                    start(app, to, core.clone(), async move {
                        clipboard::items(&core, copied, &dir).await
                    });
                }
                Err(why) => say(&app, notification_text::clipboard_refusal(why)),
            },
            _ => {}
        }
    }

    /// Asks for files and folders. Not the dialog plugin's picker: that one
    /// opens as part of Waft's window, and brings the window with it.
    fn pick(picked: impl Fn(Vec<String>) + 'static) {
        let Some(mtm) = MainThreadMarker::new() else {
            return log::warn!("no file picker: not on the main thread");
        };
        // A menu bar app isn't in front, and its picker would open behind the
        // app that is.
        #[expect(deprecated)] // `activate` only asks, and is often refused.
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(true);
        let from = panel.clone();
        let done = RcBlock::new(move |answer| {
            if answer == NSModalResponseOK {
                let urls = from.URLs();
                let paths = urls.iter().filter_map(|url| url.path());
                picked(paths.map(|path| path.to_string()).collect());
            }
        });
        panel.beginWithCompletionHandler(&done);
    }

    fn start(
        app: AppHandle,
        to: ContactId,
        core: Arc<Core>,
        items: impl Future<Output = Result<Vec<SendItem>>> + Send + 'static,
    ) {
        tauri::async_runtime::spawn(async move {
            let sent = match items.await {
                Ok(items) => core.send_announced(items, to, false).await,
                Err(err) => Err(err),
            };
            if let Err(err) = sent {
                say(&app, notification_text::error_text(&err));
            }
        });
    }

    /// Says why nothing was sent. In a dialog: notifications may be off.
    fn say(app: &AppHandle, why: String) {
        app.dialog()
            .message(why)
            .title(notification_text::cannot_send())
            .kind(MessageDialogKind::Warning)
            .show(|_| {});
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn contact(name: &str, kind: &str, paired_at_ms: u64, blocked: bool) -> Contact {
        serde_json::from_value(serde_json::json!({
            "id": name, "name": name, "kind": kind, "blocked": blocked,
            "pairedAtMs": paired_at_ms, "online": false,
        }))
        .unwrap()
    }

    fn received(from: &str, at_ms: u64) -> HistoryEntry {
        serde_json::from_value(serde_json::json!({
            "id": from, "direction": "receive", "items": [],
            "recipients": [{ "kind": "contact", "id": from }],
            "route": null, "outcome": { "kind": "completed" },
            "startedAtMs": 0, "finishedAtMs": at_ms,
        }))
        .unwrap()
    }

    #[test]
    fn my_devices_come_first_then_the_latest_contacts() {
        let mut contacts: Vec<_> = (1..=7)
            .map(|n| contact(&format!("p{n}"), "person", n, false))
            .collect();
        contacts.push(contact("phone", "myDevice", 0, false));
        contacts.push(contact("Laptop", "myDevice", 0, false));
        contacts.push(contact("blocked", "person", 100, true));
        let names = people(contacts, &[received("p1", 50)])
            .map(|group| group.into_iter().map(|c| c.name).collect::<Vec<_>>());
        assert_eq!(names[0], ["Laptop", "phone"]);
        assert_eq!(names[1], ["p1", "p7", "p6", "p5", "p4", "p3", "p2"]);
    }
}
