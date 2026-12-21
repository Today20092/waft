//! The recipient's side of held sends: which this device already has or is
//! receiving now, so a send kept twice (ADR 0013, decision 7), or asked for
//! directly and held beside it, is taken once.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use iroh_blobs::Hash;

use crate::error::Result as CoreResult;
use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::{Contact, ContactKind};

const DECLINED: &str = "held_declined";
const RECEIVED: &str = "held_received";
const DIRECT: &str = "held_direct";
const ELSEWHERE: &str = "held_elsewhere";
pub(crate) const SKEW_MS: u64 = 7 * 24 * 60 * 60 * 1000;

// An upgraded holder can report only its own, shorter expiry. Another
// holder can still relay on day 29 without passing on the original date.
fn forget_at(now: u64) -> u64 {
    crate::held::hold_limit(crate::held::hold_limit(now)).saturating_add(SKEW_MS)
}

// A send to a person races their devices. A send to my own devices has
// independent legs, even when they share both delivery and attempt ids.
pub(crate) fn scope(sender: &Contact, target: &str) -> String {
    match sender.kind {
        ContactKind::MyDevice => format!("{} {target}", sender.id.0),
        ContactKind::Person => sender.id.0.clone(),
    }
}

// A new seal changes the encrypted root. A retry after editing a file can
// keep the delivery id. Only the pair identifies the original contents.
pub(crate) fn delivery_key(scope: &str, delivery: &str, plain: Option<Hash>) -> String {
    match plain {
        Some(root) => format!("saved {scope} {delivery} {root}"),
        None => format!("same {scope} {delivery}"),
    }
}

type Answers = BTreeMap<Hash, u64>;
pub(crate) type Answer = (Hash, u64);

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Book {
    written_ms: u64,
    entries: Answers,
    // Only this device's pre-sync declines can answer a legacy standby.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    legacy: BTreeSet<Hash>,
    #[serde(skip)]
    dirty: bool,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Saved {
    Book(Book),
    Dated(Answers),
    Legacy(Vec<String>),
}

impl Book {
    fn load(storage: &dyn Storage, name: &str, now: u64) -> Mutex<Self> {
        let mut book = Self::default();
        match load_json::<Option<Saved>>(storage, name) {
            None => {}
            Some(Saved::Book(saved)) => book = saved,
            Some(Saved::Dated(entries)) => {
                for (key, until) in entries {
                    book.entries.insert(key, until.max(forget_at(now)));
                }
                book.dirty = true;
            }
            Some(Saved::Legacy(keys)) => {
                for key in keys {
                    // Old receipts were root + target (before #483, root
                    // only). Old declines were already fingerprints.
                    let hash = if name == RECEIVED {
                        Hash::new(key)
                    } else if let Ok(hash) = key.parse() {
                        hash
                    } else {
                        continue;
                    };
                    if name == DECLINED {
                        book.legacy.insert(hash);
                    }
                    book.entries.insert(hash, forget_at(now));
                }
                book.dirty = true;
            }
        }
        Mutex::new(book)
    }

    fn merge(&mut self, answers: &[Answer], now: u64) {
        for &(key, until) in answers {
            let until = until.min(forget_at(now));
            if until > now && self.entries.get(&key).is_none_or(|old| until > *old) {
                self.entries.insert(key, until);
                self.dirty = true;
            }
        }
    }

    fn flush(&mut self, storage: &dyn Storage, name: &str, now: u64) -> CoreResult<()> {
        if !self.dirty {
            return Ok(());
        }
        self.written_ms = self.written_ms.max(now);
        // Keep a failed write in memory for the next sweep. Never confirm
        // a successful save before the record survives a restart.
        save_json(storage, name, self).or_else(|_| save_json(storage, name, self))?;
        self.dirty = false;
        Ok(())
    }
}

fn received_key(root: &str, target: &str) -> Hash {
    Hash::new(format!("{root} {target}"))
}

fn decline_key(sender: &str, attempt: &str) -> Hash {
    Hash::new(format!("{sender} {attempt}"))
}

pub(crate) struct HeldReceives {
    storage: Arc<dyn Storage>,
    received: Mutex<Book>,
    declined: Mutex<Book>,
    direct: Mutex<Book>,
    // Another device's answer suppresses the prompt but never authorizes
    // us to sign a receipt for bytes we didn't save.
    elsewhere: Mutex<Book>,
    changed: tokio::sync::Notify,
    /// Held sends being received now, by root, and direct sends that may be
    /// held beside them, by their `same` key: how many receives hold each, so
    /// one ending doesn't unmark another of the same send.
    receiving: Mutex<HashMap<String, usize>>,
}

/// A receive marked as running until dropped, however its offer ends.
pub(crate) struct Receiving<'a> {
    of: &'a HeldReceives,
    key: String,
}

impl Drop for Receiving<'_> {
    fn drop(&mut self) {
        let mut receiving = lock(&self.of.receiving);
        if let Some(n) = receiving.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                receiving.remove(&self.key);
            }
        }
        drop(receiving);
        self.of.changed.notify_waiters();
    }
}

impl Receiving<'_> {
    /// The held send at this root arrived whole, for `for_device`.
    pub(crate) fn got_held(&self, for_device: &str) -> CoreResult<Answer> {
        self.of.record(
            &self.of.received,
            RECEIVED,
            received_key(&self.key, for_device),
        )
    }

    pub(crate) fn got_direct(&self) -> CoreResult<Answer> {
        let key = Hash::new(&self.key);
        let result = self.of.record(&self.of.direct, DIRECT, key);
        if result.is_err() {
            // Keep a recovery copy in the independent receipt book before
            // reporting the original storage error. Shutdown may never run.
            self.of.record(&self.of.received, RECEIVED, key)?;
        }
        result
    }
}

impl HeldReceives {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        Self::load_at(storage, now_ms())
    }

    fn load_at(storage: Arc<dyn Storage>, now: u64) -> Self {
        let receives = Self {
            declined: Book::load(storage.as_ref(), DECLINED, now),
            direct: Book::load(storage.as_ref(), DIRECT, now),
            received: Book::load(storage.as_ref(), RECEIVED, now),
            elsewhere: Book::load(storage.as_ref(), ELSEWHERE, now),
            storage,
            receiving: Mutex::default(),
            changed: tokio::sync::Notify::new(),
        };
        receives.prune(now);
        receives
    }

    fn record(&self, book: &Mutex<Book>, name: &str, key: Hash) -> CoreResult<Answer> {
        let now = now_ms();
        let mut book = lock(book);
        book.merge(&[(key, forget_at(now))], now);
        book.flush(self.storage.as_ref(), name, now)?;
        Ok((key, book.entries[&key]))
    }

    /// Marks the held send at `root` for `for_device` (`mine`: this device)
    /// as being received, or says why not: `Err(true)` this device has it,
    /// `Err(false)` it is being received now. Asked only once the offer's
    /// sender and signer check out (#483).
    pub(crate) fn begin(
        &self,
        root: &str,
        for_device: &str,
        mine: bool,
    ) -> Result<Receiving<'_>, bool> {
        // Keep the check and reservation together. A finishing receive
        // must not drop its guard between them.
        let mut receiving = lock(&self.receiving);
        if receiving.contains_key(root) {
            return Err(false);
        }
        let key = received_key(root, for_device);
        // Before #483 a root alone was kept: it stands for this device only.
        let mut saved = lock(&self.received);
        let had = saved.entries.contains_key(&key)
            || (mine && saved.entries.contains_key(&Hash::new(root)));
        if had
            && saved
                .flush(self.storage.as_ref(), RECEIVED, now_ms())
                .is_err()
        {
            return Err(false);
        }
        drop(saved);
        if had {
            return Err(true);
        }
        receiving.insert(root.to_owned(), 1);
        drop(receiving);
        Ok(self.guard(root))
    }

    /// The holder can offer before the sender has a chance to cancel.
    /// Keep just a fingerprint, not the sender's address or any file names.
    pub(crate) fn remember_decline(&self, sender: &str, attempt: &str) -> CoreResult<Answer> {
        self.record(&self.declined, DECLINED, decline_key(sender, attempt))
    }

    pub(crate) fn merge_answers(&self, declines: &[Answer], received: &[Answer]) -> CoreResult<()> {
        let now = now_ms();
        for (name, book, answers) in [
            (DECLINED, &self.declined, declines),
            (ELSEWHERE, &self.elsewhere, received),
        ] {
            if answers.is_empty() {
                continue;
            }
            let mut book = lock(book);
            book.merge(answers, now);
            self.changed.notify_waiters();
            book.flush(self.storage.as_ref(), name, now)?;
        }
        Ok(())
    }

    pub(crate) fn prune(&self, now: u64) {
        for (name, book) in [
            (DECLINED, &self.declined),
            (DIRECT, &self.direct),
            (RECEIVED, &self.received),
            (ELSEWHERE, &self.elsewhere),
        ] {
            let mut book = lock(book);
            if now >= book.written_ms {
                let before = book.entries.len();
                book.entries.retain(|_, until| *until > now);
                if before != book.entries.len() {
                    let Book {
                        entries, legacy, ..
                    } = &mut *book;
                    legacy.retain(|key| entries.contains_key(key));
                    book.dirty = true;
                }
            }
            if let Err(e) = book.flush(self.storage.as_ref(), name, now) {
                log::warn!("could not persist {name}: {e}");
            }
        }
    }

    pub(crate) fn declines(&self) -> Vec<Answer> {
        lock(&self.declined)
            .entries
            .iter()
            .map(|(&key, &until)| (key, until))
            .collect()
    }

    pub(crate) fn saves(&self) -> Vec<Answer> {
        let mut answers = Answers::new();
        for book in [&self.received, &self.direct, &self.elsewhere] {
            let book = lock(book);
            if !book.dirty {
                for (&k, &until) in &book.entries {
                    let end = answers.entry(k).or_default();
                    *end = (*end).max(until);
                }
            }
        }
        answers.into_iter().collect()
    }

    pub(crate) fn declined(&self, sender: &str, attempt: &str) -> bool {
        lock(&self.declined)
            .entries
            .contains_key(&decline_key(sender, attempt))
    }

    pub(crate) fn declined_before_sync(&self, sender: &str, attempt: &str) -> bool {
        lock(&self.declined)
            .legacy
            .contains(&decline_key(sender, attempt))
    }

    pub(crate) fn elsewhere(&self, root: &str, target: &str, same: Option<&str>) -> bool {
        let other = lock(&self.elsewhere);
        other.entries.contains_key(&received_key(root, target))
            || same.is_some_and(|k| other.entries.contains_key(&Hash::new(k)))
    }

    pub(crate) async fn until_answered(&self, answered: impl Fn() -> bool) {
        loop {
            let changed = self.changed.notified();
            if answered() {
                return;
            }
            changed.await;
        }
    }

    /// A completed direct delivery (true) or one still in progress (false).
    pub(crate) fn state(&self, key: &str) -> Option<bool> {
        let receiving = lock(&self.receiving);
        self.saved(key)
            .or_else(|| receiving.contains_key(key).then_some(false))
    }

    fn saved(&self, key: &str) -> Option<bool> {
        let hash = Hash::new(key);
        for (book, name) in [(&self.direct, DIRECT), (&self.received, RECEIVED)] {
            let mut got = lock(book);
            if got.entries.contains_key(&hash) {
                return Some(got.flush(self.storage.as_ref(), name, now_ms()).is_ok());
            }
        }
        None
    }

    pub(crate) fn confirmed(&self, key: &str) -> bool {
        self.saved(key) == Some(true) || lock(&self.elsewhere).entries.contains_key(&Hash::new(key))
    }

    // Reserve the plaintext delivery as well as the unique sealed root.
    pub(crate) fn reserve_copy(&self, key: &str) -> Result<Receiving<'_>, bool> {
        let mut receiving = lock(&self.receiving);
        if let Some(saved) = self.saved(key) {
            return Err(saved);
        }
        if receiving.contains_key(key) {
            return Err(false);
        }
        receiving.insert(key.to_owned(), 1);
        Ok(self.guard(key))
    }

    /// Marks the held copy of the send at `key` as being saved. `None` while
    /// the direct one is: only one of them is saved.
    pub(crate) fn save_copy(&self, key: &str) -> Option<Receiving<'_>> {
        let mut receiving = lock(&self.receiving);
        if receiving.contains_key(&format!("direct {key}")) {
            return None;
        }
        let copy = format!("copy {key}");
        *receiving.entry(copy.clone()).or_default() += 1;
        Some(self.guard(&copy))
    }

    /// Marks the direct send at `key` as being saved, once a held copy that is
    /// being saved has ended. `None` when that one, or an earlier one, arrived.
    pub(crate) async fn save_direct(&self, key: &str) -> Option<Receiving<'_>> {
        loop {
            let changed = self.changed.notified();
            {
                let mut receiving = lock(&self.receiving);
                if self.confirmed(key) {
                    return None;
                }
                if !receiving.contains_key(&format!("copy {key}")) {
                    let direct = format!("direct {key}");
                    *receiving.entry(direct.clone()).or_default() += 1;
                    return Some(self.guard(&direct));
                }
            }
            changed.await;
        }
    }

    /// Marks the direct send at `key` as being asked about or received now.
    pub(crate) fn mark(&self, key: &str) -> Receiving<'_> {
        *lock(&self.receiving).entry(key.to_owned()).or_default() += 1;
        self.guard(key)
    }

    fn guard(&self, key: &str) -> Receiving<'_> {
        Receiving {
            of: self,
            key: key.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    #[test]
    fn holder_copy_first_decline_covers_a_legacy_relay_after_a_short_hold() {
        let storage = Arc::new(MemoryStorage::default());
        let r = HeldReceives::load(storage.clone());
        let day = 86_400_000;
        let now = now_ms();
        let (_, until) = r.remember_decline("sender", "attempt").unwrap();
        let r = HeldReceives::load_at(storage, now + 39 * day);
        assert!(r.declined("sender", "attempt"));
        assert!(until >= now + 67 * day);
        r.prune(until);
        assert!(!r.declined("sender", "attempt"));
    }

    #[tokio::test]
    async fn a_held_copy_and_the_direct_send_are_not_both_saved() {
        let r = HeldReceives::load(Arc::new(MemoryStorage::default()));
        let direct = r.save_direct("send").await.unwrap();
        assert!(r.save_copy("send").is_none(), "the direct one is saved now");
        drop(direct);

        let copy = r.save_copy("send").unwrap();
        let mut direct = std::pin::pin!(r.save_direct("send"));
        tokio::select! {
            biased;
            _ = &mut direct => panic!("didn't wait"),
            () = std::future::ready(()) => {}
        }
        drop(copy);
        // The copy was cut off: the direct one is still needed.
        drop(direct.await.unwrap());

        let copy = r.save_copy("send").unwrap();
        let mut direct = std::pin::pin!(r.save_direct("send"));
        tokio::select! {
            biased;
            _ = &mut direct => panic!("didn't wait"),
            () = std::future::ready(()) => {}
        }
        r.mark("send").got_direct().unwrap();
        drop(copy);
        assert!(direct.await.is_none(), "the copy arrived");
    }

    #[test]
    fn holder_copy_clock_correction_preserves_a_live_decline() {
        let storage = Arc::new(MemoryStorage::default());
        let r = HeldReceives::load(storage.clone());
        r.remember_decline("sender", "attempt").unwrap();
        r.prune(now_ms() + 32 * 86_400_000);
        let r = HeldReceives::load(storage.clone());
        assert!(r.declined("sender", "attempt"));
        // A later write made before a clock correction is evidence that
        // pruning by the corrected clock is unsafe.
        let until = r.declines()[0].1;
        let mut book = lock(&r.declined);
        book.dirty = true;
        book.flush(storage.as_ref(), DECLINED, until + 1).unwrap();
        drop(book);
        let r = HeldReceives::load_at(storage, until);
        assert!(r.declined("sender", "attempt"));
    }

    #[test]
    fn holder_copy_receipts_are_kept_until_expiry_even_after_500_more() {
        let storage = Arc::new(MemoryStorage::default());
        let r = HeldReceives::load(storage.clone());
        for i in 0..=500 {
            r.begin(&i.to_string(), "me", true)
                .ok()
                .unwrap()
                .got_held("me")
                .unwrap();
        }
        let r = HeldReceives::load(storage);
        assert_eq!(r.begin("0", "me", true).err(), Some(true));
        r.prune(forget_at(now_ms()));
        assert!(r.begin("0", "me", true).is_ok());
    }

    #[test]
    fn holder_copy_declines_survive_upgrade_then_are_pruned_from_storage() {
        let storage = Arc::new(MemoryStorage::default());
        let key = decline_key("sender", "attempt");
        // Before expiry dates the file was just a list of fingerprints.
        save_json(storage.as_ref(), DECLINED, &[key]).unwrap();
        let start = 1_000;
        let day = 86_400_000;
        for now in [start, start + 30 * day] {
            let r = HeldReceives::load_at(storage.clone(), now);
            assert!(r.declined("sender", "attempt"));
        }
        let r = HeldReceives::load_at(storage.clone(), start + 67 * day);
        assert!(!r.declined("sender", "attempt"));
        assert!(
            !storage
                .load(DECLINED)
                .unwrap()
                .unwrap()
                .contains(&key.to_string())
        );
    }

    #[test]
    fn a_held_send_is_taken_once_and_remembered_for_its_device() {
        let storage = Arc::new(MemoryStorage::default());
        let r = HeldReceives::load(storage.clone());
        let first = r.begin("root", "me", true).ok().unwrap();
        assert_eq!(r.begin("root", "me", true).err(), Some(false), "busy");
        first.got_held("me").unwrap();
        drop(first);
        assert_eq!(r.begin("root", "me", true).err(), Some(true));
        // Kept for one device: another's copy is still taken (#483).
        assert!(r.begin("root", "other", false).is_ok());
        // A receive that didn't arrive frees the root, on any path out.
        drop(r.begin("next", "me", true));
        assert!(r.begin("next", "me", true).is_ok());
        // Remembered across a restart.
        let r = HeldReceives::load(storage);
        assert_eq!(r.begin("root", "me", true).err(), Some(true));
    }

    #[test]
    fn a_direct_receive_answers_its_held_copy() {
        let storage = Arc::new(MemoryStorage::default());
        *lock(&storage.fail_saves) = Some((DIRECT, 1));
        let r = HeldReceives::load(storage.clone());
        let direct = r.mark("same");
        assert_eq!(r.state("same"), Some(false));
        direct.got_direct().unwrap();
        drop(direct);
        let r = HeldReceives::load(storage);
        assert_eq!(r.state("same"), Some(true));
        drop(r.mark("other"));
        assert_eq!(r.state("other"), None);
    }

    #[test]
    fn one_of_two_offers_of_a_send_ending_keeps_the_other_marked() {
        let r = HeldReceives::load(Arc::new(MemoryStorage::default()));
        let (first, second) = (r.mark("same"), r.mark("same"));
        // The first is declined: the second is still being asked about.
        drop(first);
        assert_eq!(r.state("same"), Some(false));
        drop(second);
        assert_eq!(r.state("same"), None);
    }
}
