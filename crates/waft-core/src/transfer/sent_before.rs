//! Which files in a save folder came from which contact. A contact that sends
//! a file again isn't asked for it twice (#400), but only a file they sent
//! themselves, unchanged since, counts as already here (PeerDrop v2 §9.6).

use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};

const KEY: &str = "sent-before";
/// The most files remembered; past it the oldest go, and arrive whole again.
const MOST: usize = 20_000;

/// A file's length, and when it changed last in nanoseconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    pub(crate) len: u64,
    pub(crate) modified: u64,
}

impl Stamp {
    /// `None` where the system doesn't say when a file changed.
    pub(crate) fn of(len: u64, modified: Option<SystemTime>) -> Option<Self> {
        let since = modified?.duration_since(UNIX_EPOCH).ok()?;
        let modified = since.as_nanos().try_into().ok()?;
        Some(Self { len, modified })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Noted {
    blake3: String,
    #[serde(flatten)]
    stamp: Stamp,
    at_ms: u64,
}

/// Every noted file, persisted, under a hash of its sender, folder and path.
pub(crate) struct SentBefore {
    storage: Arc<dyn Storage>,
    key: [u8; 32],
    all: Mutex<HashMap<String, Noted>>,
}

impl SentBefore {
    pub(crate) fn load(storage: Arc<dyn Storage>, device: &[u8; 32]) -> Arc<Self> {
        let all = Mutex::new(load_json(storage.as_ref(), KEY));
        let key = blake3::derive_key("waft/sent-before/1", device);
        Arc::new(Self { storage, key, all })
    }

    /// The files that `peer` saved in `folder`.
    pub(crate) fn by(self: &Arc<Self>, peer: &str, folder: &str) -> Arc<Notes> {
        Arc::new(Notes {
            all: self.clone(),
            peer: peer.into(),
            folder_key: *blake3::keyed_hash(&self.key, folder.as_bytes()).as_bytes(),
            changed: AtomicBool::new(false),
        })
    }

    fn save(&self) {
        let mut all = lock(&self.all);
        if all.len() > MOST {
            let mut ages: Vec<_> = all.iter().map(|(key, n)| (n.at_ms, key)).collect();
            let excess = ages.len() - MOST;
            let cutoff = ages.select_nth_unstable(excess).1;
            let (age, key) = (cutoff.0, cutoff.1.clone());
            all.retain(|k, n| (n.at_ms, k) >= (age, &key));
        }
        // Without it, the next file is received whole.
        let _ = save_json(self.storage.as_ref(), KEY, &*all);
    }
}

/// The notes of one delivery, stored when it ends.
pub(crate) struct Notes {
    all: Arc<SentBefore>,
    peer: String,
    folder_key: [u8; 32],
    changed: AtomicBool,
}

// A page keeps no files, so there it has none to compare.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
impl Notes {
    fn key(&self, path: &str) -> String {
        let of = format!("{}\0{path}", self.peer);
        blake3::keyed_hash(&self.folder_key, of.as_bytes()).to_hex()[..32].to_owned()
    }

    fn get(&self, path: &str) -> Option<Noted> {
        lock(&self.all.all).get(&self.key(path)).cloned()
    }

    /// Whether this peer saved a file of `len` bytes at `path`. Nothing else
    /// there is ever opened.
    pub(crate) fn has(&self, path: &str, len: u64) -> bool {
        self.get(path).is_some_and(|n| n.stamp.len == len)
    }

    /// Check the bytes PeerDrop hashes. A read error makes it start from zero.
    pub(crate) fn checked<R: Read>(
        &self,
        path: &str,
        stamp: Option<Stamp>,
        bytes: R,
    ) -> Option<impl Read + use<R>> {
        let noted = self.get(path).filter(|n| Some(n.stamp) == stamp)?;
        Some(Checked {
            bytes,
            hasher: blake3::Hasher::new(),
            expected: noted.blake3,
        })
    }

    pub(crate) fn add(&self, path: &str, blake3: blake3::Hash, stamp: Stamp) {
        let noted = Noted {
            blake3: blake3.to_hex().to_string(),
            stamp,
            at_ms: now_ms(),
        };
        lock(&self.all.all).insert(self.key(path), noted);
        self.changed.store(true, Ordering::Release);
    }
}

struct Checked<R> {
    bytes: R,
    hasher: blake3::Hasher,
    expected: String,
}

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.bytes.read(buf)?;
        self.hasher.update(&buf[..n]);
        if n == 0 && !buf.is_empty() && self.hasher.finalize().to_hex().as_str() != self.expected {
            return Err(std::io::Error::other("saved file changed"));
        }
        Ok(n)
    }
}

impl Drop for Notes {
    fn drop(&mut self) {
        if self.changed.load(Ordering::Acquire) {
            self.all.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStorage;

    fn stamp(len: u64, modified: u64) -> Option<Stamp> {
        Some(Stamp { len, modified })
    }

    impl Notes {
        fn unchanged(&self, path: &str, stamp: Option<Stamp>, bytes: impl Read) -> bool {
            self.checked(path, stamp, bytes)
                .is_some_and(|mut reader| std::io::copy(&mut reader, &mut std::io::sink()).is_ok())
        }
    }

    #[test]
    fn only_an_unchanged_file_of_the_same_sender_folder_and_path_counts() {
        let storage: Arc<dyn Storage> = Arc::new(MemoryStorage::default());
        let all = SentBefore::load(storage.clone(), &[1; 32]);
        let notes = all.by("bob", "inbox");
        notes.add("a.txt", blake3::hash(b"hello"), stamp(5, 7).unwrap());
        drop(notes);

        // Also after a restart.
        let other = SentBefore::load(storage.clone(), &[2; 32]);
        assert!(!other.by("bob", "inbox").has("a.txt", 5));
        let all = SentBefore::load(storage, &[1; 32]);
        let bob = all.by("bob", "inbox");
        assert!(bob.has("a.txt", 5));
        assert!(bob.unchanged("a.txt", stamp(5, 7), &b"hello"[..]));
        assert!(!bob.unchanged("a.txt", stamp(5, 7), &b"jello"[..]), "bytes");
        assert!(!bob.unchanged("a.txt", stamp(5, 8), &b"hello"[..]), "time");
        assert!(
            !bob.unchanged("a.txt", stamp(6, 7), &b"hello"[..]),
            "length"
        );
        assert!(!bob.unchanged("a.txt", None, &b"hello"[..]), "no time");
        assert!(!bob.has("a.txt", 6));
        assert!(!bob.has("b.txt", 5));
        assert!(!all.by("eve", "inbox").has("a.txt", 5));
        assert!(!all.by("bob", "other").has("a.txt", 5));
    }

    #[test]
    fn a_file_whose_time_or_length_changed_is_not_read() {
        struct Unread;
        impl Read for Unread {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                panic!("it was read")
            }
        }
        let all = SentBefore::load(Arc::new(MemoryStorage::default()), &[1; 32]);
        let notes = all.by("bob", "inbox");
        notes.add("a.txt", blake3::hash(b"hello"), stamp(5, 7).unwrap());
        assert!(!notes.unchanged("a.txt", stamp(5, 8), Unread));
        assert!(!notes.unchanged("a.txt", stamp(4, 7), Unread));
        assert!(!notes.unchanged("b.txt", stamp(5, 7), Unread));
    }

    #[test]
    fn the_oldest_notes_go_first() {
        let all = SentBefore::load(Arc::new(MemoryStorage::default()), &[1; 32]);
        for n in 0..MOST as u64 + 3 {
            let noted = Noted {
                blake3: String::new(),
                stamp: stamp(1, 1).unwrap(),
                at_ms: n / 2,
            };
            lock(&all.all).insert(n.to_string(), noted);
        }
        all.save();
        let left = lock(&all.all);
        assert_eq!(left.len(), MOST);
        assert!(!left.contains_key("1") && left.contains_key("4"));
        assert_ne!(left.contains_key("2"), left.contains_key("3"));
    }
}
