//! The recipient's side of held sends: which this device already has or is
//! receiving now, so a send kept twice (ADR 0013, decision 7), or asked for
//! directly and held beside it, is taken once.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use iroh_blobs::Hash;

use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};

const DECLINED: &str = "held_declined";
const RECEIVED: &str = "held_received";
/// How many held sends a recipient remembers having, to answer repeat offers.
const RECEIVED_KEEP: usize = 500;
const DIRECT: &str = "held_direct";
const SKEW_MS: u64 = 24 * 60 * 60 * 1000;

// Direct offers don't know which holders took a copy or their settings.
// Allow the longest possible hold, plus a day for differences in clocks.
fn forget_at(now: u64) -> u64 {
    crate::held::hold_limit(now).saturating_add(SKEW_MS)
}

type Answers = BTreeMap<Hash, u64>;

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Saved {
    Dated(Answers),
    // Upgrade old declines once. Restarting must not reset the clock.
    Legacy(Vec<Hash>),
}

fn save(storage: &dyn Storage, name: &str, answers: &Answers) {
    if let Err(e) = save_json(storage, name, answers) {
        log::warn!("could not save answers for held copies: {e}");
    }
}

fn load(storage: &dyn Storage, name: &str, now: u64) -> Mutex<Answers> {
    let answers = match load_json::<Option<Saved>>(storage, name) {
        None => Answers::new(),
        Some(Saved::Legacy(keys)) => {
            let answers = keys.into_iter().map(|k| (k, forget_at(now))).collect();
            save(storage, name, &answers);
            answers
        }
        Some(Saved::Dated(answers)) => answers,
    };
    Mutex::new(answers)
}

/// How `received` keeps a held send: by root and the device it was for, so
/// its receipt is never signed for another (#483).
fn received_key(root: &str, for_device: &str) -> String {
    format!("{root} {for_device}")
}

fn decline_key(sender: &str, attempt: &str) -> Hash {
    Hash::new(format!("{sender} {attempt}"))
}

pub(crate) struct HeldReceives {
    storage: Arc<dyn Storage>,
    /// Held sends this device already has, by root and the device they were
    /// for (a bare root, from before #483: this one).
    received: Mutex<Vec<String>>,
    /// By sender and attempt, so Send again still asks.
    declined: Mutex<Answers>,
    /// By sender and delivery. Only the device that saved it signs a receipt.
    direct: Mutex<Answers>,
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
    }
}

impl Receiving<'_> {
    /// The held send at this root arrived whole, for `for_device`.
    pub(crate) fn got_held(&self, for_device: &str) {
        let mut received = lock(&self.of.received);
        let mut next = received.clone();
        next.push(received_key(&self.key, for_device));
        let extra = next.len().saturating_sub(RECEIVED_KEEP);
        next.drain(..extra);
        if save_json(self.of.storage.as_ref(), RECEIVED, &next).is_ok() {
            *received = next;
        }
    }

    /// The direct send at this key arrived whole: its held copy hears "done".
    pub(crate) fn got_direct(&self) {
        let now = now_ms();
        let mut got = lock(&self.of.direct);
        got.retain(|_, until| *until > now);
        got.insert(Hash::new(&self.key), forget_at(now));
        save(self.of.storage.as_ref(), DIRECT, &got);
    }
}

impl HeldReceives {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        Self::load_at(storage, now_ms())
    }

    fn load_at(storage: Arc<dyn Storage>, now: u64) -> Self {
        let receives = Self {
            declined: load(storage.as_ref(), DECLINED, now),
            direct: load(storage.as_ref(), DIRECT, now),
            received: Mutex::new(load_json(storage.as_ref(), RECEIVED)),
            storage,
            receiving: Mutex::default(),
        };
        receives.prune(now);
        receives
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
        let key = received_key(root, for_device);
        // Before #483 a root alone was kept: it stands for this device only.
        let had = lock(&self.received)
            .iter()
            .any(|r| *r == key || (mine && r == root));
        if had {
            return Err(true);
        }
        let mut receiving = lock(&self.receiving);
        if receiving.contains_key(root) {
            return Err(false);
        }
        receiving.insert(root.to_owned(), 1);
        drop(receiving);
        Ok(self.guard(root))
    }

    /// The holder can offer before the sender has a chance to cancel.
    /// Keep just a fingerprint, not the sender's address or any file names.
    pub(crate) fn remember_decline(
        &self,
        sender: &str,
        attempt: &str,
        expires_at_ms: Option<u64>,
    ) -> (Hash, u64) {
        let latest = crate::held::hold_limit(now_ms());
        let until = expires_at_ms
            .unwrap_or(latest)
            .min(latest)
            .saturating_add(SKEW_MS);
        let answer = (decline_key(sender, attempt), until);
        self.merge_declines(&[answer]);
        answer
    }

    pub(crate) fn merge_declines(&self, answers: &[(Hash, u64)]) {
        let now = now_ms();
        let mut declined = lock(&self.declined);
        let before = declined.len();
        declined.retain(|_, until| *until > now);
        let mut changed = before != declined.len();
        for &(key, until) in answers {
            let until = until.min(forget_at(now));
            if until > now && declined.get(&key).is_none_or(|old| until > *old) {
                declined.insert(key, until);
                changed = true;
            }
        }
        if changed {
            save(self.storage.as_ref(), DECLINED, &declined);
        }
    }

    pub(crate) fn prune(&self, now: u64) {
        for (name, answers) in [(DECLINED, &self.declined), (DIRECT, &self.direct)] {
            let mut answers = lock(answers);
            let before = answers.len();
            answers.retain(|_, until| *until > now);
            if answers.len() != before {
                save(self.storage.as_ref(), name, &answers);
            }
        }
    }

    pub(crate) fn declines(&self) -> Vec<(Hash, u64)> {
        let now = now_ms();
        lock(&self.declined)
            .iter()
            .filter(|(_, until)| **until > now)
            .map(|(&key, &until)| (key, until))
            .collect()
    }

    pub(crate) fn declined(&self, sender: &str, attempt: &str) -> bool {
        lock(&self.declined).contains_key(&decline_key(sender, attempt))
    }

    /// A completed direct delivery (true) or one still in progress (false).
    pub(crate) fn state(&self, key: &str) -> Option<bool> {
        if lock(&self.direct)
            .get(&Hash::new(key))
            .is_some_and(|until| *until > now_ms())
        {
            return Some(true);
        }
        lock(&self.receiving).contains_key(key).then_some(false)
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
        let r = HeldReceives::load_at(storage.clone(), start + 31 * day);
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
        first.got_held("me");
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
        let r = HeldReceives::load(Arc::new(MemoryStorage::default()));
        let direct = r.mark("same");
        assert_eq!(r.state("same"), Some(false));
        direct.got_direct();
        drop(direct);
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
