//! Who a transfer is with and what it carries, as its notification says them.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::contacts::{Contact, ContactKind};
use crate::transfer::{ItemSource, ItemSummary, SendItem};

/// Who is on the other side of a transfer, so a notification can't let a
/// stranger's chosen name read like a contact's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TransferPeer {
    /// One of My devices, by its name.
    MyDevice { name: String },
    /// Someone in my contacts, by the name saved here.
    Contact { name: String },
    /// Not in my contacts. `name` is their own word, if they gave one: show it
    /// only labelled as such.
    Stranger { name: Option<String> },
}

impl TransferPeer {
    pub(super) fn stranger(name: Option<String>) -> Self {
        Self::Stranger {
            name: name.filter(|n| !n.is_empty()),
        }
    }
}

impl TransferPeer {
    /// Without the name, still saying how well this device knows them.
    pub(super) fn hide(&mut self) {
        match self {
            Self::MyDevice { name }
            | Self::Contact { name }
            | Self::Stranger { name: Some(name) } => name.clear(),
            Self::Stranger { name: None } => {}
        }
    }
}

impl From<Contact> for TransferPeer {
    fn from(Contact { name, kind, .. }: Contact) -> Self {
        match kind {
            ContactKind::MyDevice => Self::MyDevice { name },
            ContactKind::Person => Self::Contact { name },
        }
    }
}

/// What sort of thing an item is, told by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ContentKind {
    Photo,
    Video,
    Audio,
    Document,
    Folder,
    Archive,
    Text,
    Link,
    /// Anything else.
    File,
    /// More than one of the kinds above.
    Mixed,
}

/// What a transfer carries: "3 videos", their size and the first names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ContentSummary {
    pub kind: ContentKind,
    /// Top-level items: a folder counts once.
    pub count: u32,
    /// Bytes, all items together.
    pub size: u64,
    /// A single item's name, or the first one or two that fit on a line.
    pub names: Vec<String>,
}

impl ContentSummary {
    /// `count` files of which nothing else is known.
    pub(super) fn files(count: u32) -> Self {
        Self {
            kind: ContentKind::File,
            count,
            size: 0,
            names: Vec::new(),
        }
    }

    /// Adds another transfer's; name the files that Open will show.
    pub(super) fn add(&mut self, more: &Self) {
        if self.kind != more.kind {
            self.kind = ContentKind::Mixed;
        }
        self.names.clone_from(&more.names);
        self.count = self.count.saturating_add(more.count);
        self.size = self.size.saturating_add(more.size);
    }
}

/// The most letters several items' names may take in a notification.
const NAMES_FIT: usize = 40;

/// Sums up `items`; `folders` names those that are folders, which an
/// [`ItemSummary`] doesn't say.
pub(crate) fn summarize(items: &[ItemSummary], folders: &HashSet<String>) -> ContentSummary {
    let mut kinds = items.iter().map(|i| kind_of(i, folders.contains(&i.name)));
    let first = kinds.next().unwrap_or(ContentKind::File);
    let mut room = NAMES_FIT;
    let names = (items.iter().take(2))
        .map_while(|i| {
            let len = i.name.chars().count();
            let fits = items.len() == 1 || len <= room;
            room = room.saturating_sub(len);
            fits.then(|| i.name.clone())
        })
        .collect();
    ContentSummary {
        kind: if kinds.all(|k| k == first) {
            first
        } else {
            ContentKind::Mixed
        },
        count: items.len() as u32,
        // A peer's sizes can be anything.
        size: items.iter().fold(0, |sum, i| sum.saturating_add(i.size)),
        names,
    }
}

/// Sums up what is about to be sent.
pub(crate) fn summary_of(items: &[SendItem]) -> ContentSummary {
    let folders = (items.iter().filter(|i| i.files.is_some()))
        .map(|i| i.name.clone())
        .collect();
    let items: Vec<_> = (items.iter())
        .map(|i| ItemSummary {
            name: i.name.clone(),
            size: i.size,
            text: match &i.source {
                ItemSource::Text { text } => Some(text.clone()),
                _ => None,
            },
        })
        .collect();
    summarize(&items, &folders)
}

fn kind_of(item: &ItemSummary, folder: bool) -> ContentKind {
    if folder {
        return ContentKind::Folder;
    }
    if let Some(text) = &item.text {
        let text = text.trim();
        let link = text.starts_with("https://") || text.starts_with("http://");
        return if link && !text.contains(char::is_whitespace) {
            ContentKind::Link
        } else {
            ContentKind::Text
        };
    }
    let extension = item.name.rsplit_once('.').map_or("", |(_, e)| e);
    match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "svg" | "avif" | "bmp"
        | "tif" | "tiff" | "dng" => ContentKind::Photo,
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "3gp" => ContentKind::Video,
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" => ContentKind::Audio,
        "zip" | "rar" | "7z" | "gz" | "tgz" | "tar" | "bz2" | "xz" | "zst" => ContentKind::Archive,
        "pdf" | "doc" | "docx" | "odt" | "txt" | "md" | "rtf" | "pages" | "xls" | "xlsx"
        | "ods" | "csv" | "numbers" | "ppt" | "pptx" | "odp" | "key" | "epub" => {
            ContentKind::Document
        }
        _ => ContentKind::File,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> ItemSummary {
        ItemSummary {
            name: name.into(),
            size: 10,
            text: None,
        }
    }

    fn kind(names: &[&str]) -> ContentKind {
        let items: Vec<_> = names.iter().map(|n| item(n)).collect();
        summarize(&items, &HashSet::from(["Trip".into(), "v1.zip".into()])).kind
    }

    #[test]
    fn an_items_kind_comes_from_its_name() {
        for (name, expected) in [
            ("IMG_2041.JPG", ContentKind::Photo),
            ("clip.mov", ContentKind::Video),
            ("song.mp3", ContentKind::Audio),
            ("cv.pdf", ContentKind::Document),
            ("backup.tar.gz", ContentKind::Archive),
            ("Trip", ContentKind::Folder),
            // A folder whatever its name looks like, and no guess without one.
            ("v1.zip", ContentKind::Folder),
            ("README", ContentKind::File),
            ("jpg", ContentKind::File),
            ("setup.exe", ContentKind::File),
        ] {
            assert_eq!(kind(&[name]), expected, "{name}");
        }
        let text = |text: &str| ItemSummary {
            text: Some(text.into()),
            ..item("Text.txt")
        };
        let kind_of = |item| super::kind_of(&item, false);
        assert_eq!(kind_of(text(" https://usewaft.app\n")), ContentKind::Link);
        assert_eq!(kind_of(text("see https://usewaft.app")), ContentKind::Text);
    }

    #[test]
    fn several_items_share_a_kind_or_are_mixed() {
        assert_eq!(kind(&["a.jpg", "b.png"]), ContentKind::Photo);
        assert_eq!(kind(&["a.jpg", "b.png", "c.mp4"]), ContentKind::Mixed);
        assert_eq!(kind(&["Trip", "a.jpg"]), ContentKind::Mixed);
        assert_eq!(kind(&[]), ContentKind::File);
    }

    #[test]
    fn names_stay_while_they_fit() {
        let names = |names: &[&str]| {
            let items: Vec<_> = names.iter().map(|n| item(n)).collect();
            let summary = summarize(&items, &HashSet::new());
            assert_eq!(summary.size, 10 * names.len() as u64);
            summary.names
        };
        let long = "x".repeat(50);
        assert_eq!(names(&[&long]), [long.as_str()]);
        assert_eq!(names(&["a", "b", "c"]), ["a", "b"]);
        assert_eq!(names(&["a", &long]), ["a"]);
        assert!(names(&[&long, "a"]).is_empty());
    }
}
