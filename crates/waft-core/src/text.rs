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
            return Err(CoreError::invalid(format!("unsafe file name {name:?}")));
        }
        path.push(part);
    }
    Ok(path)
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
    fn names_lose_hidden_characters() {
        assert_eq!(clean_name("  Ann\u{202E}gpj.exe\n "), "Anngpj.exe");
        assert_eq!(clean_name("\u{200B}\u{2066}"), "");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), MAX_NAME_CHARS);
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
