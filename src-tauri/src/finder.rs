//! "Send with Waft" in Finder's right-click menu, a macOS Service: Info.plist's
//! `NSServices` adds the menu item, and macOS calls [`Provider`] with what is
//! selected, starting Waft first if need be. The Windows one is a registry key
//! (`windows/send-with-waft.wxs`); both end in `external::open_paths`.

use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSPasteboard, NSPasteboardTypeFileURL};
use objc2_foundation::{NSString, NSURL};
use tauri::AppHandle;

use crate::{external, tray};

define_class!(
    // SAFETY: NSObject has no subclassing rules, and this doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppHandle]
    struct Provider;

    impl Provider {
        // Named by `NSMessage` in Info.plist.
        #[unsafe(method(sendWithWaft:userData:error:))]
        fn send_with_waft(&self, board: &NSPasteboard, _data: *mut NSString, _error: *mut *mut NSString) {
            let app = self.ivars();
            tray::show_window(app);
            external::open_paths(app, files_on(board));
        }
    }
);

/// Call on the main thread as the app starts, before macOS delivers the
/// selection that started it.
pub fn init(app: &AppHandle) {
    let Some(mtm) = MainThreadMarker::new() else {
        log::warn!("Send with Waft is off: not on the main thread");
        return;
    };
    let provider = Provider::alloc(mtm).set_ivars(app.clone());
    // SAFETY: NSObject's plain `init`.
    let provider: Retained<Provider> = unsafe { msg_send![super(provider), init] };
    let object: &AnyObject = &provider;
    // SAFETY: the provider answers the message Info.plist names.
    unsafe { NSApplication::sharedApplication(mtm).setServicesProvider(Some(object)) };
    // The app keeps no reference of its own, and needs it until it quits.
    std::mem::forget(provider);
}

/// The files and folders on a pasteboard, in order.
pub fn files_on(board: &NSPasteboard) -> Vec<PathBuf> {
    let Some(items) = board.pasteboardItems() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            // SAFETY: a constant AppKit defines.
            let url = item.stringForType(unsafe { NSPasteboardTypeFileURL })?;
            // Finder can name a file by its number; this gives its path.
            let path = NSURL::URLWithString(&url)?.filePathURL()?.path()?;
            Some(PathBuf::from(path.to_string()))
        })
        .collect()
}

/// Held by each test that uses a pasteboard: AppKit's crash when two threads
/// do. The app uses them on the main thread only.
#[cfg(test)]
pub static ONE_PASTEBOARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboardTypeString, NSPasteboardWriting};
    use objc2_foundation::NSArray;

    use super::*;

    #[test]
    fn a_selection_becomes_its_paths_in_order() {
        let _alone = ONE_PASTEBOARD.lock();
        let board = NSPasteboard::pasteboardWithUniqueName();
        let dir = std::fs::canonicalize(env!("CARGO_MANIFEST_DIR")).unwrap();
        let paths = [
            dir.join("Cargo.toml"),
            dir.join("src"),
            dir.join("a b 100%.txt"),
        ];
        let urls: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
            .iter()
            .map(|p| {
                ProtocolObject::from_retained(NSURL::fileURLWithPath(&NSString::from_str(
                    p.to_str().unwrap(),
                )))
            })
            .collect();
        board.clearContents();
        assert!(board.writeObjects(&NSArray::from_retained_slice(&urls)));
        assert_eq!(files_on(&board), paths);

        board.clearContents();
        // SAFETY: a constant AppKit defines.
        board.setString_forType(&NSString::from_str("/tmp"), unsafe {
            NSPasteboardTypeString
        });
        assert_eq!(files_on(&board), Vec::<PathBuf>::new());
    }
}
