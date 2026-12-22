//! The panel under Waft's icon in the Mac's menu bar: a small window with
//! everyone to send to (`src/routes/panel.tsx`). It opens on a click, or when
//! files are dragged onto the icon, and closes once another window is used.

use std::cell::Cell;
use std::ptr::NonNull;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSColor, NSEvent, NSEventMask, NSEventType,
    NSModalResponseOK, NSOpenPanel, NSPasteboard, NSPasteboardNameDrag, NSPasteboardTypeFileURL,
    NSPopUpMenuWindowLevel, NSRunningApplication, NSWindow, NSWindowCollectionBehavior,
    NSWorkspace,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tokio::sync::oneshot;

const LABEL: &str = "panel";
const WIDTH: f64 = 320.;
/// Between the menu bar and the panel, and the panel and the screen's edge.
const GAP: f64 = 6.;
const CORNER: f64 = 16.;

/// A click on the icon takes the focus from the panel, which closes it, before
/// the click itself arrives. This recent, it was that click.
const SAME_CLICK: Duration = Duration::from_millis(400);

#[derive(Default)]
struct State {
    /// The page has said how tall it is, so it has something to show.
    ready: bool,
    /// Open it, and whether to take the focus, as soon as it is ready.
    wanted: Option<bool>,
    height: f64,
    closed: Option<Instant>,
    /// The press now going on found the panel open.
    pressed_open: bool,
    /// The app in front before the panel, by process.
    before: Option<i32>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The mouse went down on the icon.
pub fn pressed(app: &AppHandle) {
    let open = visible(app).is_some();
    let mut state = state();
    state.pressed_open = open || state.closed.is_some_and(|at| at.elapsed() < SAME_CLICK);
}

/// The mouse came up again: a click opens the panel, or closes it.
pub fn clicked(app: &AppHandle) {
    if state().pressed_open {
        close(app);
    } else {
        open(app, true);
    }
}

fn open(app: &AppHandle, focus: bool) {
    let window = match app.get_webview_window(LABEL) {
        Some(window) => window,
        None => match build(app) {
            Ok(window) => window,
            Err(err) => return log::error!("no menu bar panel: {err}"),
        },
    };
    let ready = {
        let mut state = state();
        state.wanted = Some(focus);
        state.ready
    };
    if ready {
        show(&window);
    }
}

fn build(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("panel".into()))
        .title("Waft")
        .inner_size(WIDTH, 200.)
        .decorations(false)
        .resizable(false)
        .skip_taskbar(true)
        .accept_first_mouse(true)
        .visible(false)
        .build()?;
    if let Some(ns_window) = ns_window(&window) {
        // Above everything, on every desktop and beside a full-screen app.
        ns_window.setLevel(NSPopUpMenuWindowLevel);
        ns_window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        ns_window.setOpaque(false);
        ns_window.setBackgroundColor(Some(&NSColor::clearColor()));
        if let Some(view) = ns_window.contentView() {
            view.setWantsLayer(true);
            // SAFETY: a view that wants a layer has one, and CALayer answers these.
            unsafe {
                let layer: Option<Retained<AnyObject>> = msg_send![&*view, layer];
                if let Some(layer) = layer {
                    let _: () = msg_send![&*layer, setCornerRadius: CORNER];
                    let _: () = msg_send![&*layer, setMasksToBounds: true];
                }
            }
        }
    }
    let app = app.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::Focused(false) = event {
            hide(&app);
        }
    });
    Ok(window)
}

/// Puts the panel under the icon and shows it, if it is wanted.
fn show(window: &WebviewWindow) {
    let focus = {
        let mut state = state();
        let Some(focus) = state.wanted.take() else {
            return;
        };
        if focus {
            state.before = in_front();
        }
        focus
    };
    place(window);
    if focus {
        let _ = window.show();
        let _ = window.set_focus();
    } else if let Some(window) = ns_window(window) {
        // Without the focus, which a drag would only lose again: that closes it.
        window.orderFrontRegardless();
    }
}

/// Sizes the panel to its page, under the icon and inside the icon's screen.
/// In AppKit's own coordinates: Tauri's mix the scales of several screens.
fn place(window: &WebviewWindow) {
    let height = state().height;
    let (Some((icon, screen)), Some(panel)) = (icon_frame(window.app_handle()), ns_window(window))
    else {
        return log::warn!("no menu bar icon to open the panel under");
    };
    let (left, right) = (screen.min().x + GAP, screen.max().x - GAP - WIDTH);
    let at = NSPoint::new(
        (icon.mid().x - WIDTH / 2.).min(right).max(left),
        icon.min().y - GAP - height,
    );
    panel.setFrame_display(NSRect::new(at, NSSize::new(WIDTH, height)), true);
}

fn ns_window(window: &WebviewWindow) -> Option<&NSWindow> {
    let ns_window: *mut NSWindow = window.ns_window().ok()?.cast();
    // SAFETY: Tauri's own window, alive while `window` is, on the main thread.
    unsafe { ns_window.as_ref() }
}

/// Where the icon is, and the part of its screen that windows can use.
fn icon_frame(app: &AppHandle) -> Option<(NSRect, NSRect)> {
    app.tray_by_id("main")?
        .with_inner_tray_icon(|icon| {
            let window = icon
                .ns_status_item()?
                .button(MainThreadMarker::new()?)?
                .window()?;
            Some((window.frame(), window.screen()?.visibleFrame()))
        })
        .ok()?
}

/// The page is `height` tall. The first time, that shows a panel that waited.
pub fn resize(app: &AppHandle, height: f64) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    {
        let mut state = state();
        state.ready = true;
        state.height = height;
    }
    if window.is_visible().unwrap_or(false) {
        place(&window);
    } else {
        show(&window);
    }
}

/// Closes the panel and gives the focus back to the app that had it.
pub fn close(app: &AppHandle) {
    let Some(window) = visible(app) else { return };
    let focused = window.is_focused().unwrap_or(false);
    let before = state().before.take();
    hide(app);
    if focused
        && let Some(before) = before
        && let Some(before) = NSRunningApplication::runningApplicationWithProcessIdentifier(before)
    {
        before.activateWithOptions(NSApplicationActivationOptions::empty());
    }
}

/// Closes the panel; whatever took the focus keeps it.
pub fn hide(app: &AppHandle) {
    if let Some(window) = visible(app) {
        state().closed = Some(Instant::now());
        let _ = window.hide();
    }
}

/// Takes the focus, so that a click elsewhere closes a panel opened by a drag.
pub fn focus(app: &AppHandle) {
    if let Some(window) = visible(app) {
        state().before = in_front();
        let _ = window.set_focus();
    }
}

pub fn visible(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(LABEL)
        .filter(|window| window.is_visible().unwrap_or(false))
}

/// The app in front, unless it is Waft.
fn in_front() -> Option<i32> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let pid = app.processIdentifier();
    (pid.unsigned_abs() != std::process::id()).then_some(pid)
}

/// Asks for files and folders. Not the dialog plugin's picker: that one
/// opens as part of Waft's window, and brings the window with it.
pub fn pick(picked: oneshot::Sender<Vec<String>>) {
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
    let picked = Cell::new(Some(picked));
    let done = RcBlock::new(move |answer| {
        if let Some(picked) = picked.take()
            && answer == NSModalResponseOK
        {
            let urls = from.URLs();
            let paths = urls.iter().filter_map(|url| url.path());
            let _ = picked.send(paths.map(|path| path.to_string()).collect());
        }
    });
    panel.beginWithCompletionHandler(&done);
}

/// Opens the panel when files are dragged onto the icon. Watches the mouse
/// rather than being a drop target: macOS doesn't tell a menu bar icon about
/// drags reliably. While nothing is dragged this costs nothing.
pub fn take_drags(app: &AppHandle) {
    // SAFETY: a constant AppKit defines.
    let drags = NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag });
    let app = app.clone();
    // A drag puts something new on its pasteboard, which stays there after it.
    let seen = Cell::new(drags.changeCount());
    let over = Cell::new(false);
    let watch = RcBlock::new(move |event: NonNull<NSEvent>| {
        // SAFETY: AppKit passes an event that lives through the call.
        let event = unsafe { event.as_ref() };
        if event.r#type() == NSEventType::LeftMouseUp {
            seen.set(drags.changeCount());
            if over.replace(false) {
                close_unless_dropped(app.clone());
            }
            return;
        }
        let at = NSEvent::mouseLocation();
        let on_icon = || icon_frame(&app).is_some_and(|(icon, _)| contains(icon, at));
        if !over.get() && on_icon() && seen.get() != drags.changeCount() && has_files(&drags) {
            over.set(true);
            open(&app, false);
        }
    });
    let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp,
        &watch,
    );
    // Watches until Waft quits.
    std::mem::forget(monitor);
}

fn has_files(drags: &NSPasteboard) -> bool {
    // SAFETY: a constant AppKit defines.
    let files = unsafe { NSPasteboardTypeFileURL };
    drags
        .types()
        .is_some_and(|types| types.containsObject(files))
}

/// AppKit's rectangles hold their lowest edges, and a pointer pushed against
/// the top of the screen is right on the highest one.
fn contains(area: NSRect, at: NSPoint) -> bool {
    (area.min().x..=area.max().x).contains(&at.x) && (area.min().y..=area.max().y).contains(&at.y)
}

/// The mouse came up after a drag over the icon. A drop on someone gives the
/// panel the focus (`focus`); without one it's over.
fn close_unless_dropped(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if visible(&handle).is_some_and(|window| !window.is_focused().unwrap_or(false)) {
                hide(&handle);
            }
        });
    });
}
