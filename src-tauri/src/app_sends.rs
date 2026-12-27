//! What other programs asked the command-line tool to send (ADR 0027), by the
//! key each gave: asking again with the same key never sends twice, also
//! after either side was killed. Kept in a file of its own for a day. Also
//! where such a send is now ([`follow`]).

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use waft_core::{Delivery, HistoryEntry, Place, Placed};

const KEEP_MS: u64 = 24 * 60 * 60 * 1000;

/// What is known about a key when a program asks to send with it.
#[derive(Debug, PartialEq)]
pub enum Claim {
    /// Nobody used it: send, then [`Sends::sent`] or [`Sends::failed`].
    New,
    /// The first program with it is still being answered.
    Busy,
    /// It was sent, as this.
    Sent(Record),
    /// It was asked for something else.
    Other,
    /// Waft stopped while it was starting that send, so nobody knows.
    Unsure,
}

/// A send that started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub queued: bool,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    key: String,
    /// What was asked, so a key can't stand for two things.
    request: u64,
    at_ms: u64,
    /// `None` until the send has started.
    sent: Option<Record>,
    /// Read from the file, so its program is gone.
    #[serde(skip, default = "yes")]
    before: bool,
}

fn yes() -> bool {
    true
}

pub struct Sends {
    path: PathBuf,
    entries: Mutex<Vec<Entry>>,
}

impl Sends {
    /// A damaged file is an error, not an empty list: that would forget sends.
    pub fn open(path: PathBuf) -> std::io::Result<Self> {
        let entries = match std::fs::read(&path) {
            Ok(saved) => serde_json::from_slice(&saved)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        let entries = Mutex::new(entries);
        Ok(Self { path, entries })
    }

    /// What is known about `key`, changing nothing.
    pub fn look(&self, key: &str, request: u64, now_ms: u64) -> Claim {
        Self::known(&self.lock(), key, request, now_ms)
    }

    /// Takes `key` if it is new, on disk before anything is sent.
    pub fn claim(&self, key: &str, request: u64, now_ms: u64) -> std::io::Result<Claim> {
        let mut entries = self.lock();
        let known = Self::known(&entries, key, request, now_ms);
        if known == Claim::New {
            entries.retain(|e| fresh(e, now_ms));
            entries.push(Entry {
                key: key.into(),
                request,
                at_ms: now_ms,
                sent: None,
                before: false,
            });
            if let Err(err) = self.save(&entries) {
                entries.pop();
                return Err(err);
            }
        }
        Ok(known)
    }

    pub fn sent(&self, key: &str, record: Record) -> std::io::Result<()> {
        let mut entries = self.lock();
        if let Some(entry) = entries.iter_mut().find(|e| e.key == key) {
            entry.sent = Some(record);
        }
        self.save(&entries)
    }

    /// Nothing was sent, so the key is free again.
    pub fn failed(&self, key: &str) -> std::io::Result<()> {
        let mut entries = self.lock();
        entries.retain(|e| e.key != key);
        self.save(&entries)
    }

    fn known(entries: &[Entry], key: &str, request: u64, now_ms: u64) -> Claim {
        match entries.iter().find(|e| e.key == key && fresh(e, now_ms)) {
            None => Claim::New,
            Some(e) if e.request != request => Claim::Other,
            Some(Entry { sent: Some(r), .. }) => Claim::Sent(r.clone()),
            Some(Entry { before: true, .. }) => Claim::Unsure,
            Some(_) => Claim::Busy,
        }
    }

    /// Whole or not at all: a kill halfway leaves the file as it was.
    fn save(&self, entries: &[Entry]) -> std::io::Result<()> {
        let new = self.path.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(entries)?)?;
        std::fs::rename(new, &self.path)
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn fresh(entry: &Entry, now_ms: u64) -> bool {
    now_ms.saturating_sub(entry.at_ms) < KEEP_MS
}

/// Where a send is, for the program that asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Sending,
    /// Until the device is online.
    Waiting,
    Arrived,
    /// All of it went, but the last reply was lost: it may have arrived.
    Unconfirmed,
    NotArrived,
    /// Waft has no record of it, for example after History was cleared.
    Unknown,
}

/// Where the send with this transfer or Outbox id is, and once it ended, how.
pub fn follow(
    id: &str,
    activity: &[Placed],
    history: &[HistoryEntry],
) -> (State, Option<Delivery>) {
    let row = activity.iter().find(|p| {
        p.id == id
            || p.outbox.as_ref().is_some_and(|o| o.0 == id)
            || p.transfer.as_ref().is_some_and(|t| t.0 == id)
    });
    match row.map(|p| p.place) {
        Some(Place::Running | Place::Asking) => return (State::Sending, None),
        Some(Place::Waiting) => return (State::Waiting, None),
        // It waited too long or its files are gone: it won't go by itself.
        Some(Place::Stuck) => return (State::NotArrived, None),
        _ => {}
    }
    let ended = (history.iter())
        .find(|h| h.id.0 == id || h.stands_for.iter().any(|t| t.0 == id))
        // It went to one device, so there is one result.
        .and_then(|h| h.results.values().next());
    let Some(delivery) = ended.map(|r| r.delivery) else {
        return (State::Unknown, None);
    };
    let state = match delivery {
        Delivery::Pending => return (State::Sending, None),
        Delivery::Queued | Delivery::Held => return (State::Waiting, None),
        Delivery::Delivered
        | Delivery::Received
        | Delivery::HolderSays
        | Delivery::Served
        | Delivery::AlreadyHere => State::Arrived,
        Delivery::Unconfirmed => State::Unconfirmed,
        Delivery::Partial
        | Delivery::Declined
        | Delivery::NoAnswer
        | Delivery::Failed
        | Delivery::Expired
        | Delivery::Removed
        | Delivery::Cancelled => State::NotArrived,
    };
    (state, Some(delivery))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file to keep sends in, gone when dropped.
    struct Saved(PathBuf);

    impl Saved {
        fn new(name: &str) -> Self {
            let file = format!("waft-app-sends-{name}-{}.json", std::process::id());
            Self(std::env::temp_dir().join(file))
        }
    }

    impl Drop for Saved {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn follows_a_send_to_its_end() {
        let row = |place: &str| -> Vec<Placed> {
            vec![
                serde_json::from_value(serde_json::json!({
                    "id": "s", "to": { "kind": "contact", "id": "c" }, "place": place,
                    "transfer": null, "outbox": "o", "standby": null, "history": null,
                }))
                .unwrap(),
            ]
        };
        let ended = |delivery: &str| -> Vec<HistoryEntry> {
            vec![
                serde_json::from_value(serde_json::json!({
                    "id": "s", "direction": "send", "items": [], "recipients": [],
                    "route": null, "outcome": { "kind": "completed" },
                    "startedAtMs": 0, "finishedAtMs": 1, "standsFor": ["s", "o"],
                    "results": { "c": { "delivery": delivery } },
                }))
                .unwrap(),
            ]
        };
        assert_eq!(follow("s", &row("running"), &[]), (State::Sending, None));
        assert_eq!(follow("o", &row("waiting"), &[]), (State::Waiting, None));
        assert_eq!(follow("o", &row("stuck"), &[]), (State::NotArrived, None));
        assert_eq!(
            follow("o", &row("left"), &ended("delivered")),
            (State::Arrived, Some(Delivery::Delivered))
        );
        assert_eq!(
            follow("s", &[], &ended("declined")),
            (State::NotArrived, Some(Delivery::Declined))
        );
        assert_eq!(
            follow("s", &[], &ended("unconfirmed")),
            (State::Unconfirmed, Some(Delivery::Unconfirmed))
        );
        assert_eq!(follow("x", &[], &ended("failed")), (State::Unknown, None));
    }

    fn record() -> Record {
        let (id, name) = ("t1".into(), "a.txt".into());
        let items = vec![Item { name, size: 3 }];
        Record {
            id,
            queued: false,
            items,
        }
    }

    #[test]
    fn a_key_sends_once_also_after_a_restart() {
        let file = Saved::new("restart");
        let path = file.0.clone();
        let sends = Sends::open(path.clone()).unwrap();
        assert_eq!(sends.claim("k", 1, 0).unwrap(), Claim::New);
        assert_eq!(sends.claim("k", 1, 0).unwrap(), Claim::Busy);
        // Killed before the send had started, or just after: nobody knows.
        let reopened = Sends::open(path.clone()).unwrap();
        assert_eq!(reopened.claim("k", 1, 0).unwrap(), Claim::Unsure);

        sends.sent("k", record()).unwrap();
        let reopened = Sends::open(path).unwrap();
        assert_eq!(reopened.claim("k", 1, 5).unwrap(), Claim::Sent(record()));
        assert_eq!(reopened.look("k", 2, 5), Claim::Other);
        assert_eq!(reopened.claim("k", 1, KEEP_MS).unwrap(), Claim::New);
    }

    #[test]
    fn a_failed_send_frees_its_key_and_a_damaged_file_is_no_empty_one() {
        let file = Saved::new("failed");
        let path = file.0.clone();
        let sends = Sends::open(path.clone()).unwrap();
        sends.claim("k", 1, 0).unwrap();
        sends.failed("k").unwrap();
        assert_eq!(sends.look("k", 1, 0), Claim::New);
        std::fs::write(&path, "[{").unwrap();
        assert!(Sends::open(path).is_err());
    }
}
