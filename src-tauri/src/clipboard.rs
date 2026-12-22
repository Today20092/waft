//! What is on the Mac's clipboard, for "Send clipboard" in the menu bar panel.

use std::collections::HashSet;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use objc2::runtime::NSObjectProtocol;
use objc2::sel;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardAccessBehavior,
    NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSDate, NSDateFormatter, NSDictionary, NSLocale, NSString};
use waft_core::{Core, CoreError, ItemSource, Result, SendItem};

use crate::finder::files_on;

/// How password managers mark what they copy (nspasteboard.org).
const SECRET: [&str; 2] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
];

/// How long a copied image is kept once nothing in Waft needs it.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// The folder for copied images that are sent, managed by the app.
pub struct CopiedImages(pub PathBuf);

#[derive(Debug, PartialEq)]
pub enum Copied {
    Files(Vec<PathBuf>),
    Text(String),
    /// A PNG.
    Image(Vec<u8>),
}

/// Why there is nothing to send.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Refusal {
    Empty,
    Secret,
    /// The user told macOS not to let Waft read the clipboard.
    Blocked,
}

pub fn read() -> std::result::Result<Copied, Refusal> {
    read_from(&NSPasteboard::generalPasteboard())
}

fn read_from(board: &NSPasteboard) -> std::result::Result<Copied, Refusal> {
    let types = board.types().map(|t| t.to_vec()).unwrap_or_default();
    if types
        .iter()
        .any(|t| SECRET.contains(&t.to_string().as_str()))
    {
        return Err(Refusal::Secret);
    }
    // macOS 15.4 and later.
    if board.respondsToSelector(sel!(accessBehavior))
        && board.accessBehavior() == NSPasteboardAccessBehavior::AlwaysDeny
    {
        return Err(Refusal::Blocked);
    }
    // Files first: Finder puts their names and icons beside them. Then text:
    // spreadsheets put a picture of the cells beside it.
    let files = files_on(board);
    if !files.is_empty() {
        return Ok(Copied::Files(files));
    }
    // SAFETY: a constant AppKit defines.
    if let Some(text) = board.stringForType(unsafe { NSPasteboardTypeString }) {
        let text = text.to_string();
        if !text.trim().is_empty() {
            return Ok(Copied::Text(text));
        }
    }
    image_on(board).map(Copied::Image).ok_or(Refusal::Empty)
}

fn image_on(board: &NSPasteboard) -> Option<Vec<u8>> {
    // SAFETY: constants AppKit defines.
    let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
    if let Some(png) = board.dataForType(png) {
        return Some(png.to_vec());
    }
    let image = NSBitmapImageRep::imageRepWithData(&*board.dataForType(tiff)?)?;
    // SAFETY: no properties, so none of the wrong type.
    let png = unsafe {
        image.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}

/// `copied` as something to send. An image becomes a file in `dir`, where a
/// send that waits, or is sent again, still finds it.
pub async fn items(core: &Core, copied: Copied, dir: &Path) -> Result<Vec<SendItem>> {
    match copied {
        Copied::Files(paths) => describe(core, &paths).await,
        // The Send screen's pasted text has this name too.
        Copied::Text(text) => Ok(vec![SendItem {
            name: "Text.txt".into(),
            size: text.len() as u64,
            files: None,
            source: ItemSource::Text { text },
        }]),
        Copied::Image(png) => {
            tidy_up(core, dir);
            let saved = save_image(dir, &png).map_err(|err| CoreError::Storage {
                reason: err.to_string(),
            })?;
            describe(core, &[saved]).await
        }
    }
}

async fn describe(core: &Core, paths: &[PathBuf]) -> Result<Vec<SendItem>> {
    let paths = paths.iter().map(|p| p.display().to_string()).collect();
    core.describe_paths(paths).await
}

/// Saves under the time it was copied, so the receiver doesn't get a second
/// file of the same name to decide about.
fn save_image(dir: &Path, png: &[u8]) -> std::io::Result<PathBuf> {
    let format = NSDateFormatter::new();
    format.setLocale(Some(&NSLocale::localeWithLocaleIdentifier(
        &NSString::from_str("en_US_POSIX"),
    )));
    format.setDateFormat(Some(&NSString::from_str("yyyy-MM-dd HH.mm.ss")));
    let name = format!("Image {}", format.stringFromDate(&NSDate::now()));
    std::fs::create_dir_all(dir)?;
    let mut path = dir.join(format!("{name}.png"));
    let mut nth = 1;
    // Never over another image: a send may still be reading it.
    let mut file = loop {
        match std::fs::File::create_new(&path) {
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                nth += 1;
                path = dir.join(format!("{name} {nth}.png"));
            }
            opened => break opened?,
        }
    };
    file.write_all(png)?;
    Ok(path)
}

/// Deletes the copied images that no send needs any more.
pub fn tidy_up(core: &Core, dir: &Path) {
    tidy(dir, &in_use(core));
}

/// The files a waiting send, or "Send again" in History, would read.
fn in_use(core: &Core) -> HashSet<PathBuf> {
    let queued = core.outbox().into_iter().flat_map(|entry| entry.items);
    let sent = core.history().into_iter().flat_map(|row| row.sources);
    (queued.chain(sent))
        .filter_map(|item| match item.source {
            ItemSource::Path { path } => Some(PathBuf::from(path)),
            _ => None,
        })
        .collect()
}

/// Deletes the images in `dir` that nothing needs any more.
// shortcut: a send still running after `KEEP` would lose its image, which
// matters only if one image can take a day to send.
fn tidy(dir: &Path, in_use: &HashSet<PathBuf>) {
    let Ok(files) = std::fs::read_dir(dir) else {
        return;
    };
    for file in files.flatten() {
        let age = file.metadata().and_then(|m| m.modified());
        let old = age.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP));
        if old && !in_use.contains(&file.path()) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use objc2::rc::Retained;
    use objc2_foundation::NSData;

    use super::*;

    /// A one-pixel TIFF, uncompressed.
    fn tiff() -> Retained<NSData> {
        let png = include_bytes!("../tray/tray-white.png");
        let image = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(png)).unwrap();
        // SAFETY: no properties, so none of the wrong type.
        unsafe {
            image.representationUsingType_properties(
                NSBitmapImageFileType::TIFF,
                &NSDictionary::new(),
            )
        }
        .unwrap()
    }

    fn put(board: &NSPasteboard, kind: &str, text: &str) {
        board.setString_forType(&NSString::from_str(text), &NSString::from_str(kind));
    }

    #[test]
    fn reads_what_was_copied_and_refuses_secrets() {
        let _alone = crate::finder::ONE_PASTEBOARD.lock();
        let board = NSPasteboard::pasteboardWithUniqueName();
        let text = "public.utf8-plain-text";
        let fresh = || {
            board.clearContents();
        };

        fresh();
        assert_eq!(read_from(&board), Err(Refusal::Empty));
        put(&board, text, " \n");
        assert_eq!(read_from(&board), Err(Refusal::Empty));

        fresh();
        put(&board, text, "hello");
        assert_eq!(read_from(&board), Ok(Copied::Text("hello".into())));
        for secret in SECRET {
            fresh();
            put(&board, text, "hunter2");
            put(&board, secret, "");
            assert_eq!(read_from(&board), Err(Refusal::Secret));
        }

        // A file wins over the name Finder puts beside it.
        fresh();
        put(&board, "public.file-url", "file:///tmp/a%20b.txt");
        put(&board, text, "a b.txt");
        let files = Copied::Files(vec!["/tmp/a b.txt".into()]);
        assert_eq!(read_from(&board), Ok(files));

        fresh();
        // SAFETY: a constant AppKit defines.
        board.setData_forType(Some(&tiff()), unsafe { NSPasteboardTypeTIFF });
        let Ok(Copied::Image(png)) = read_from(&board) else {
            panic!("no image");
        };
        assert!(png.starts_with(b"\x89PNG"));
    }

    #[test]
    fn an_old_image_goes_unless_a_send_needs_it() {
        let dir = std::env::temp_dir().join(format!("waft-clipboard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, age: Duration| {
            let path = dir.join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(std::time::SystemTime::now() - age)
                .unwrap();
            path
        };
        let queued = make("queued.png", KEEP * 2);
        let new = make("new.png", Duration::ZERO);
        let old = make("old.png", KEEP * 2);
        tidy(&dir, &HashSet::from([queued.clone()]));
        assert!(queued.exists() && new.exists() && !old.exists());
        let [one, two] = [b"1", b"2"].map(|png| save_image(&dir, png).unwrap());
        assert!(one != two && std::fs::read(&one).unwrap() == b"1");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
