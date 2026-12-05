//! Held sends: what this desktop keeps for a device that is off (issue #128).
//!
//! The records persist here; the data lives in the blob store under a
//! `waft-held-<id>` tag, so dropping a record and its tag lets GC remove it.
//! A full holder refuses a new send; it never evicts an older one (decision 3).

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};

const KEY: &str = "held";
const NOTICES: &str = "held_notices";
pub(crate) const HELD_TAG: &str = "waft-held-";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Whose send it is: one of the user's own devices, or a contact's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HeldFor {
    MyDevices,
    Contacts,
}

/// One send this device holds. It never knows file names or contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HeldSend {
    /// The send's root hash.
    pub id: String,
    /// Device ids.
    pub from_device: String,
    pub for_device: String,
    pub size: u64,
    pub expires_at_ms: u64,
    pub group: HeldFor,
}

/// What the holder settings show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Holding {
    /// `false` on phones, tablets and the browser: only desktops hold.
    pub available: bool,
    pub items: Vec<HeldSend>,
    pub used_bytes: u64,
    /// The highest storage limit allowed: free disk space. `None` when unknown.
    pub max_limit_bytes: Option<u64>,
}

/// A held send and its sealed header, which the recipient needs to open it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    send: HeldSend,
    #[serde(default)]
    header: Option<crate::seal::Sealed>,
}

/// How a held send ended, for its sender, kept until the sender hears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Notice {
    pub to: String,
    pub root: String,
    pub for_device: String,
    pub outcome: crate::wire::HeldOutcome,
}

pub(crate) struct HeldStore {
    storage: Arc<dyn Storage>,
    items: Mutex<Vec<Record>>,
    notices: Mutex<Vec<Notice>>,
}

impl HeldStore {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        let items = load_json(storage.as_ref(), KEY);
        let notices = load_json(storage.as_ref(), NOTICES);
        Self {
            storage,
            items: Mutex::new(items),
            notices: Mutex::new(notices),
        }
    }

    pub(crate) fn list(&self) -> Vec<HeldSend> {
        lock(&self.items).iter().map(|r| r.send.clone()).collect()
    }

    pub(crate) fn used(&self) -> u64 {
        lock(&self.items).iter().map(|r| r.send.size).sum()
    }

    /// The sealed header of a held send, to offer it with.
    pub(crate) fn header(&self, id: &str, for_device: &str) -> Option<crate::seal::Sealed> {
        lock(&self.items)
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
            .and_then(|r| r.header.clone())
    }

    /// Endings senders haven't heard yet.
    pub(crate) fn notices(&self) -> Vec<Notice> {
        lock(&self.notices).clone()
    }

    /// Keeps one notice for each of `removed`'s senders, unless one of
    /// `except` is the sender (it removed the send itself, or was removed).
    pub(crate) fn tell(
        &self,
        removed: &[HeldSend],
        outcome: crate::wire::HeldOutcome,
        except: &[&str],
    ) {
        let mut notices = lock(&self.notices);
        let mut next = notices.clone();
        next.extend(
            removed
                .iter()
                .filter(|h| !except.contains(&h.from_device.as_str()))
                .map(|h| Notice {
                    to: h.from_device.clone(),
                    root: h.id.clone(),
                    for_device: h.for_device.clone(),
                    outcome,
                }),
        );
        if save_json(self.storage.as_ref(), NOTICES, &next).is_ok() {
            *notices = next;
        }
    }

    /// The sender heard `notice`.
    pub(crate) fn told(&self, notice: &Notice) {
        let mut notices = lock(&self.notices);
        let next: Vec<_> = notices.iter().filter(|n| *n != notice).cloned().collect();
        if save_json(self.storage.as_ref(), NOTICES, &next).is_ok() {
            *notices = next;
        }
    }

    /// Records a send to hold for `keep_days`, or refuses it when it would pass
    /// `limit` bytes. Nothing already held is ever dropped to make room.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn admit(
        &self,
        id: String,
        from_device: String,
        for_device: String,
        size: u64,
        group: HeldFor,
        keep_days: u32,
        limit: u64,
        header: Option<crate::seal::Sealed>,
    ) -> Result<HeldSend> {
        let mut items = lock(&self.items);
        if items
            .iter()
            .any(|r| r.send.id == id && r.send.for_device == for_device)
        {
            return Err(CoreError::invalid("this send is already held"));
        }
        let used: u64 = items.iter().map(|r| r.send.size).sum();
        if used.saturating_add(size) > limit {
            return Err(CoreError::invalid("Desktop is full"));
        }
        let held = HeldSend {
            id,
            from_device,
            for_device,
            size,
            expires_at_ms: now_ms() + u64::from(keep_days) * DAY_MS,
            group,
        };
        let mut next = items.clone();
        next.push(Record {
            send: held.clone(),
            header,
        });
        self.commit(&mut items, next)?;
        Ok(held)
    }

    /// Drops every entry past its expiry; returns them.
    pub(crate) fn sweep(&self, now_ms: u64) -> Result<Vec<HeldSend>> {
        self.remove(|h| h.expires_at_ms <= now_ms)
    }

    /// Drops one entry; returns it, or nothing if it isn't held.
    pub(crate) fn drop_one(&self, id: &str) -> Result<Vec<HeldSend>> {
        self.remove(|h| h.id == id)
    }

    /// Drops one send held for one device (delivered, declined, cancelled).
    pub(crate) fn drop_for(&self, id: &str, for_device: &str) -> Result<Vec<HeldSend>> {
        self.remove(|h| h.id == id && h.for_device == for_device)
    }

    /// Drops everything held for or from a removed device or contact (decision 9).
    pub(crate) fn drop_device(&self, device: &str) -> Result<Vec<HeldSend>> {
        self.remove(|h| h.for_device == device || h.from_device == device)
    }

    fn remove(&self, gone: impl Fn(&HeldSend) -> bool) -> Result<Vec<HeldSend>> {
        let mut items = lock(&self.items);
        let (removed, kept): (Vec<_>, Vec<_>) = items.iter().cloned().partition(|r| gone(&r.send));
        if !removed.is_empty() {
            self.commit(&mut items, kept)?;
        }
        Ok(removed.into_iter().map(|r| r.send).collect())
    }

    fn commit(&self, items: &mut Vec<Record>, next: Vec<Record>) -> Result<()> {
        save_json(self.storage.as_ref(), KEY, &next)?;
        *items = next;
        Ok(())
    }
}

/// Lets the blob store collect what the removed entries kept.
pub(crate) async fn release(blobs: &iroh_blobs::api::Store, removed: &[HeldSend]) {
    for held in removed {
        // Best effort: an orphaned tag is cleared by the next drop of the same id.
        let _ = blobs
            .tags()
            .delete(format!("{HELD_TAG}{}-{}", held.id, held.for_device))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    const GB: u64 = 1 << 30;

    fn store() -> (HeldStore, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        (HeldStore::load(storage.clone()), storage)
    }

    fn admit(s: &HeldStore, id: &str, for_device: &str, size: u64) -> Result<HeldSend> {
        s.admit(
            id.into(),
            "phone".into(),
            for_device.into(),
            size,
            HeldFor::MyDevices,
            7,
            10 * GB,
            None,
        )
    }

    #[test]
    fn refuses_when_full_and_keeps_what_it_holds() {
        let (s, _) = store();
        admit(&s, "a", "laptop", 6 * GB).unwrap();
        assert!(admit(&s, "b", "laptop", 5 * GB).is_err());
        assert_eq!(s.list().len(), 1);
        admit(&s, "c", "laptop", 4 * GB).unwrap();
        assert_eq!(s.used(), 10 * GB);
    }

    #[test]
    fn sweep_drops_only_expired() {
        let (s, _) = store();
        let held = admit(&s, "a", "laptop", 1).unwrap();
        assert!(held.expires_at_ms >= now_ms() + 7 * DAY_MS - 1000);
        assert!(s.sweep(now_ms()).unwrap().is_empty());
        let gone = s.sweep(held.expires_at_ms).unwrap();
        assert_eq!(gone, vec![held]);
        assert!(s.list().is_empty());
    }

    #[test]
    fn drops_one_and_by_device() {
        let (s, _) = store();
        admit(&s, "a", "laptop", 1).unwrap();
        admit(&s, "b", "laptop", 1).unwrap();
        admit(&s, "c", "tablet", 1).unwrap();
        assert_eq!(s.drop_one("a").unwrap().len(), 1);
        assert!(s.drop_one("a").unwrap().is_empty());
        assert_eq!(s.drop_device("laptop").unwrap().len(), 1);
        assert_eq!(s.list()[0].id, "c");
    }

    #[test]
    fn persists() {
        let (s, storage) = store();
        let held = admit(&s, "a", "laptop", 5).unwrap();
        let again = HeldStore::load(storage);
        assert_eq!(again.list(), vec![held]);
        assert_eq!(again.used(), 5);
    }
}
