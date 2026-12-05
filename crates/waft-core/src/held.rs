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
const RECEIVED: &str = "held_received";
/// How many held sends a recipient remembers having, to answer repeat offers.
const RECEIVED_KEEP: usize = 500;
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
    /// The other holders keeping a copy (decision 7): at most one.
    #[serde(default)]
    pub copies: Vec<String>,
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
    /// The chosen held-sends folder isn't there (an unplugged drive): holding
    /// is paused until it is back. Its sends are kept.
    pub folder_missing: bool,
}

/// A held send and its sealed header, which the recipient needs to open it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    send: HeldSend,
    #[serde(default)]
    header: Option<crate::seal::Sealed>,
    /// The recipient's other devices, which may collect it (decision 8).
    #[serde(default)]
    also: Vec<String>,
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
    events: crate::event::EventBus,
    items: Mutex<Vec<Record>>,
    notices: Mutex<Vec<Notice>>,
    /// Recipient side: held sends this device already has, by root.
    received: Mutex<Vec<String>>,
    /// Recipient side: held sends being received now, by root.
    receiving: Mutex<std::collections::HashSet<String>>,
}

impl HeldStore {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: crate::event::EventBus) -> Self {
        let items = load_json(storage.as_ref(), KEY);
        let notices = load_json(storage.as_ref(), NOTICES);
        let received = load_json(storage.as_ref(), RECEIVED);
        Self {
            storage,
            events,
            items: Mutex::new(items),
            notices: Mutex::new(notices),
            received: Mutex::new(received),
            receiving: Mutex::default(),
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

    /// The devices a held send may go to: its own first, then the recipient's
    /// others.
    pub(crate) fn devices(&self, id: &str, for_device: &str) -> Vec<String> {
        let items = lock(&self.items);
        let Some(r) = items
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
        else {
            return Vec::new();
        };
        std::iter::once(r.send.for_device.clone())
            .chain(r.also.iter().filter(|d| **d != r.send.for_device).cloned())
            .collect()
    }

    /// Another of the recipient's devices said no: it isn't asked again.
    pub(crate) fn skip_device(&self, id: &str, for_device: &str, device: &str) {
        self.edit(id, for_device, |r| r.also.retain(|d| d != device));
    }

    /// The sender names the other holders of a send from it; false if none here.
    pub(crate) fn set_copies(
        &self,
        id: &str,
        for_device: &str,
        from: &str,
        copies: Vec<String>,
    ) -> bool {
        let theirs = self
            .list()
            .iter()
            .any(|h| h.id == id && h.for_device == for_device && h.from_device == from);
        theirs && self.edit(id, for_device, |r| r.send.copies = copies)
    }

    fn edit(&self, id: &str, for_device: &str, change: impl FnOnce(&mut Record)) -> bool {
        let mut items = lock(&self.items);
        let mut next = items.clone();
        let Some(r) = next
            .iter_mut()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
        else {
            return false;
        };
        change(r);
        self.commit(&mut items, next).is_ok()
    }

    /// Recipient side: whether this device already has the held send at
    /// `root`, or is receiving it now. Otherwise marks it as being received.
    pub(crate) fn begin_receiving(&self, root: &str) -> Option<bool> {
        if lock(&self.received).iter().any(|r| r == root) {
            return Some(true);
        }
        if !lock(&self.receiving).insert(root.to_owned()) {
            return Some(false);
        }
        None
    }

    /// Recipient side: the receive at `root` ended; `had` when it arrived whole.
    pub(crate) fn end_receiving(&self, root: &str, had: bool) {
        lock(&self.receiving).remove(root);
        if !had {
            return;
        }
        let mut received = lock(&self.received);
        let mut next = received.clone();
        next.push(root.to_owned());
        let extra = next.len().saturating_sub(RECEIVED_KEEP);
        next.drain(..extra);
        if save_json(self.storage.as_ref(), RECEIVED, &next).is_ok() {
            *received = next;
        }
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
        // Delivered or declined, the other copy goes too (decision 9).
        let ended = matches!(
            outcome,
            crate::wire::HeldOutcome::Delivered | crate::wire::HeldOutcome::Declined
        );
        for h in removed {
            let copies = h.copies.iter().filter(|_| ended);
            for to in std::iter::once(&h.from_device).chain(copies) {
                if !except.contains(&to.as_str()) {
                    next.push(Notice {
                        to: to.clone(),
                        root: h.id.clone(),
                        for_device: h.for_device.clone(),
                        outcome,
                    });
                }
            }
        }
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
        also: Vec<String>,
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
            copies: Vec::new(),
        };
        let mut next = items.clone();
        next.push(Record {
            send: held.clone(),
            header,
            also,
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
        self.events.emit(crate::event::CoreEvent::Held(
            next.iter().map(|r| r.send.clone()).collect(),
        ));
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

/// The store a move left behind, deleted once it is no longer the one in use.
const OLD_STORE: &str = "held_old_store";

/// Copies a held send (its hash sequence and every blob in it) into `to`,
/// under `tag`, for a move to another folder.
pub(crate) async fn copy_held(
    from: &iroh_blobs::api::Store,
    to: &iroh_blobs::api::Store,
    root: iroh_blobs::Hash,
    tag: String,
) -> Result<()> {
    let seq = from.get_bytes(root).await.map_err(CoreError::storage)?;
    let seq = iroh_blobs::hashseq::HashSeq::try_from(seq).map_err(CoreError::storage)?;
    for hash in std::iter::once(root).chain(seq.iter()) {
        copy_blob(from, to, hash).await?;
    }
    to.tags()
        .set(tag, iroh_blobs::HashAndFormat::hash_seq(root))
        .await
        .map_err(CoreError::storage)
}

/// Streams one complete blob, verified data and tree, from `from` into `to`.
async fn copy_blob(
    from: &iroh_blobs::api::Store,
    to: &iroh_blobs::api::Store,
    hash: iroh_blobs::Hash,
) -> Result<()> {
    use iroh_blobs::api::blobs::EncodedItem;
    use iroh_blobs::api::proto::BlobStatus;
    use n0_future::StreamExt;
    let size = match from
        .blobs()
        .status(hash)
        .await
        .map_err(CoreError::storage)?
    {
        BlobStatus::Complete { size } => size,
        _ => return Err(CoreError::storage("a held send is incomplete")),
    };
    // The empty blob is always there.
    let Some(size) = std::num::NonZeroU64::new(size) else {
        return Ok(());
    };
    let handle = to
        .import_bao(hash, size, 32)
        .await
        .map_err(CoreError::storage)?;
    let mut items = from.export_bao(hash, bao_tree::ChunkRanges::all()).stream();
    while let Some(item) = items.next().await {
        let item = match item {
            EncodedItem::Parent(parent) => parent.into(),
            EncodedItem::Leaf(leaf) => leaf.into(),
            EncodedItem::Size(_) => continue,
            EncodedItem::Done => break,
            EncodedItem::Error(e) => return Err(CoreError::storage(e)),
        };
        handle.tx.send(item).await.map_err(CoreError::storage)?;
    }
    drop(handle.tx);
    handle
        .rx
        .await
        .map_err(CoreError::storage)?
        .map_err(CoreError::storage)
}

impl HeldStore {
    /// Remembers `dir`, the store a move leaves, to delete on a later start.
    pub(crate) fn leave_store(&self, dir: &std::path::Path) -> Result<()> {
        save_json(self.storage.as_ref(), OLD_STORE, &dir.to_string_lossy())
    }
}

/// Deletes the store a move left, unless it is `current` again.
// shortcut: one on a drive unplugged at this start is forgotten, not deleted; track it if that leaks space.
pub(crate) fn forget_old_store(storage: &dyn Storage, current: Option<&std::path::Path>) {
    let old: String = load_json(storage, OLD_STORE);
    if old.is_empty() {
        return;
    }
    let old = std::path::PathBuf::from(old);
    let gone =
        Some(old.as_path()) == current || !old.exists() || std::fs::remove_dir_all(&old).is_ok();
    if gone {
        let _ = save_json(storage, OLD_STORE, &String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::CoreEvent;
    use crate::platform::MemoryStorage;

    const GB: u64 = 1 << 30;

    fn store() -> (HeldStore, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        (
            HeldStore::load(storage.clone(), crate::event::EventBus::new()),
            storage,
        )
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
            Vec::new(),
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
    fn every_change_tells_the_ui() {
        let (s, _) = store();
        let mut rx = s.events.subscribe();
        let held = admit(&s, "a", "laptop", 1).unwrap();
        assert_eq!(rx.try_recv().unwrap(), CoreEvent::Held(vec![held]));
        s.drop_one("a").unwrap();
        assert_eq!(rx.try_recv().unwrap(), CoreEvent::Held(vec![]));
    }

    #[test]
    fn persists() {
        let (s, storage) = store();
        let held = admit(&s, "a", "laptop", 5).unwrap();
        let again = HeldStore::load(storage, crate::event::EventBus::new());
        assert_eq!(again.list(), vec![held]);
        assert_eq!(again.used(), 5);
    }

    #[tokio::test]
    async fn a_held_send_copies_whole_into_another_store() {
        use iroh_blobs::format::collection::Collection;
        use iroh_blobs::store::mem::MemStore;
        let (from, to) = (MemStore::new(), MemStore::new());
        let big = vec![7u8; 300_000];
        let a = from.add_bytes(big.clone()).temp_tag().await.unwrap();
        let b = from.add_bytes(b"small".to_vec()).temp_tag().await.unwrap();
        let mut collection = Collection::default();
        collection.push("0".into(), a.hash());
        collection.push("1".into(), b.hash());
        let root = collection.store(&from).await.unwrap().hash();

        copy_held(&from, &to, root, "waft-held-x".into())
            .await
            .unwrap();

        let tag = to.tags().get("waft-held-x").await.unwrap().unwrap();
        assert_eq!(tag.hash, root);
        assert_eq!(to.get_bytes(a.hash()).await.unwrap(), big);
        let copied = Collection::load(root, &*to).await.unwrap();
        assert_eq!(copied.len(), 2);
    }
}
