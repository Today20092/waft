//! Rules for text that comes from other devices: names, photos and file names.

use crate::error::{CoreError, Result};

/// Longest device or contact name, in characters.
pub(crate) const MAX_NAME_CHARS: usize = 64;
/// Room for a ~256px JPEG, PNG or WebP as a data URL.
pub(crate) const MAX_PHOTO_BYTES: usize = 256 * 1024;

/// Control (`Cc`) and format (`Cf`) characters: line breaks, bidi overrides,
/// zero-width and other invisible characters that can disguise a name.
pub(crate) fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            u32::from(c),
            0x00AD
                | 0x0600..=0x0605
                | 0x061C
                | 0x06DD
                | 0x070F
                | 0x0890..=0x0891
                | 0x08E2
                | 0x180E
                | 0x200B..=0x200F
                | 0x202A..=0x202E
                | 0x2060..=0x2064
                | 0x2066..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0001
                | 0xE0020..=0xE007F
        )
}

/// A name without hidden characters, trimmed and cut to [`MAX_NAME_CHARS`].
/// Empty if nothing visible is left.
pub(crate) fn clean_name(name: &str) -> String {
    let visible: String = name.chars().filter(|c| !is_hidden(*c)).collect();
    visible
        .trim()
        .chars()
        .take(MAX_NAME_CHARS)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// A peer's file name for an error or a notification: cleaned and cut like any
/// other name, in quotes.
pub(crate) fn quoted(name: &str) -> String {
    format!("“{}”", clean_name(name))
}

/// What to call a picked path: its last part. An Android content URI ends in an
/// encoded document id (`primary%3ADownload%2Fa.jpg`), so that is decoded and
/// its file part used.
pub(crate) fn display_name(path: &str) -> String {
    let Some(last) = path.rsplit(['/', '\\']).find(|part| !part.is_empty()) else {
        return path.to_owned();
    };
    if !path.starts_with("content://") {
        return last.to_owned();
    }
    let decoded = percent_decode(last);
    let file = decoded.rsplit(['/', '\\', ':']).find(|p| !p.is_empty());
    file.unwrap_or(last).to_owned()
}

/// `%XX` escapes decoded; an escape that isn't valid is left as it is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| {
            let h = std::str::from_utf8(h).ok()?;
            u8::from_str_radix(h, 16).ok()
        });
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A PNG, JPEG or WebP base64 data URL of at most [`MAX_PHOTO_BYTES`].
pub(crate) fn valid_photo(photo: &str) -> bool {
    if photo.len() > MAX_PHOTO_BYTES {
        return false;
    }
    [
        "data:image/png;base64,",
        "data:image/jpeg;base64,",
        "data:image/webp;base64,",
    ]
    .iter()
    .find_map(|prefix| photo.strip_prefix(prefix))
    .is_some_and(|data| data_encoding::BASE64.decode(data.as_bytes()).is_ok())
}

/// Turns a received name ("folder/a.txt") into a relative path that can't
/// escape the download folder and is a valid name on Windows, macOS, Linux
/// and Android.
pub(crate) fn safe_relative_path(name: &str) -> Result<std::path::PathBuf> {
    let mut path = std::path::PathBuf::new();
    for part in name.split('/') {
        if !safe_component(part) {
            return Err(CoreError::invalid(format!(
                "unsafe file name {}",
                quoted(name)
            )));
        }
        path.push(part);
    }
    Ok(path)
}

/// One part of a file name as [`safe_relative_path`] accepts it: characters
/// some system refuses become `_`, so a sender never offers a name the
/// receiver must turn down ("Invoice?.pdf" from a Mac lands as "Invoice_.pdf").
pub(crate) fn safe_name(part: &str) -> String {
    let mut out: String = part
        .chars()
        .map(|c| {
            if is_hidden(c) || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    out.truncate(out.trim_end_matches(['.', ' ']).len());
    if out.is_empty() || !safe_component(&out) {
        out.insert(0, '_');
    }
    out
}

/// Windows reserves these names, with or without an extension.
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3",
    "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

fn safe_component(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end();
    !part.is_empty()
        && part != "."
        && part != ".."
        && !part.ends_with(['.', ' '])
        && !part.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        && !part.chars().any(is_hidden)
        && !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_safe_name_is_always_accepted() {
        for name in [
            "Invoice?.pdf",
            "\"draft\".txt",
            "a:b",
            "CON.txt",
            "..",
            "end. ",
            "",
            "\u{202E}x",
        ] {
            let safe = safe_name(name);
            assert!(safe_relative_path(&safe).is_ok(), "{name:?} -> {safe:?}");
        }
        assert_eq!(safe_name("Invoice?.pdf"), "Invoice_.pdf");
        assert_eq!(safe_name("photo.jpg"), "photo.jpg");
    }

    #[test]
    fn names_lose_hidden_characters() {
        assert_eq!(clean_name("  Ann\u{202E}gpj.exe\n "), "Anngpj.exe");
        assert_eq!(clean_name("\u{200B}\u{2066}"), "");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn a_peers_file_name_in_an_error_is_cleaned_like_any_other_name() {
        let hostile = format!("bad\u{202E}txt.exe\n{}/..", "x".repeat(200));
        let error = safe_relative_path(&hostile).unwrap_err().to_string();
        assert!(!error.contains(['\u{202E}', '\n']) && !error.contains("\\u{"));
        assert!(error.chars().count() < MAX_NAME_CHARS + 40, "{error}");
        assert!(error.contains("unsafe file name “bad"), "{error}");
    }

    #[test]
    fn names_that_come_from_content_uris_show_their_last_part() {
        for (path, shown) in [
            ("C:\\Users\\Sam\\a.txt", "a.txt"),
            ("/home/sam/Trip/", "Trip"),
            ("D:\\", "D:"),
            (
                "content://com.android.externalstorage.documents/document/primary%3ADownload%2Fphoto%20one.jpg",
                "photo one.jpg",
            ),
            ("content://media/external/images/media/1234", "1234"),
            ("content://x/document/100%zz", "100%zz"),
        ] {
            assert_eq!(display_name(path), shown, "{path}");
        }
    }

    #[test]
    fn photos_are_small_image_data_urls() {
        assert!(valid_photo("data:image/png;base64,iVBORw0KGgo="));
        assert!(!valid_photo("data:image/svg+xml;base64,PHN2Zz4="));
        assert!(!valid_photo("javascript:alert(1)"));
        assert!(!valid_photo("data:image/png;base64,not base64!"));
        let big = format!("data:image/png;base64,{}", "A".repeat(MAX_PHOTO_BYTES));
        assert!(!valid_photo(&big));
    }

    #[test]
    fn received_names_cannot_escape_or_misbehave() {
        assert!(safe_relative_path("a/b.txt").is_ok());
        assert!(safe_relative_path("console.log").is_ok());
        for bad in [
            "../x",
            "a/../../x",
            "/etc/passwd",
            "C:\\x",
            "a//b",
            "",
            "a\\..\\b",
            "CON.txt",
            "con",
            "dir/Com1.tar.gz",
            "LPT9 .log",
            "CONIN$",
            "trailing.",
            "trailing ",
            "what?.txt",
            "a<b",
            "pipe|d",
            "evil\u{202E}txt.exe",
            "tab\tname",
        ] {
            assert!(safe_relative_path(bad).is_err(), "{bad:?}");
        }
    }
}
