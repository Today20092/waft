//! The recipient's side of held sends: which this device already has or is
//! receiving now, so a send kept twice (ADR 0013, decision 7), or asked for
//! directly and held beside it, is taken once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use n0_future::time::Instant;

use crate::platform::{Storage, load_json, lock, save_json};

const DECLINED: &str = "held_declined";
const RECEIVED: &str = "held_received";
/// How many held sends a recipient remembers having, to answer repeat offers.
const RECEIVED_KEEP: usize = 500;
/// How long a direct receive answers its held copy "done".
const JUST_GOT: Duration = Duration::from_secs(10 * 60);

/// How `received` keeps a held send: by root and the device it was for, so
/// its receipt is never signed for another (#483).
fn received_key(root: &str, for_device: &str) -> String {
    format!("{root} {for_device}")
}

pub(crate) struct HeldReceives {
    storage: Arc<dyn Storage>,
    /// Held sends this device already has, by root and the device they were
    /// for (a bare root, from before #483: this one).
    received: Mutex<Vec<String>>,
    /// Direct offers refused before their sender could cancel a standby.
    /// Only the original sender and delivery identify the matching copy.
    declined: Mutex<Vec<String>>,
    /// Held sends being received now, by root, and direct sends that may be
    /// held beside them, by their `same` key: how many receives hold each, so
    /// one ending doesn't unmark another of the same send.
    receiving: Mutex<HashMap<String, usize>>,
    /// Sends received directly a short while ago, so a held copy whose
    /// cancel is late isn't asked again. In memory and short, so a re-send
    /// of the same files later still arrives.
    just_got: Mutex<Vec<(String, Instant)>>,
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

    /// The holder may offer as soon as the sender goes away, before it
    /// can hear the cancel. Remember the answer across a recipient restart.
    pub(crate) fn declined_direct(&self) {
        let mut declined = lock(&self.of.declined);
        declined.retain(|k| k != &self.key);
        declined.push(self.key.clone());
        let extra = declined.len().saturating_sub(RECEIVED_KEEP);
        declined.drain(..extra);
        if let Err(e) = save_json(self.of.storage.as_ref(), DECLINED, &*declined) {
            log::warn!("could not save a decline for a standby copy: {e}");
        }
    }

    /// The direct send at this key arrived whole: its held copy hears "done".
    pub(crate) fn got_direct(&self) {
        let mut got = lock(&self.of.just_got);
        got.retain(|(_, at)| at.elapsed() < JUST_GOT);
        got.push((self.key.clone(), Instant::now()));
    }
}

impl HeldReceives {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        Self {
            declined: Mutex::new(load_json(storage.as_ref(), DECLINED)),
            received: Mutex::new(load_json(storage.as_ref(), RECEIVED)),
            storage,
            receiving: Mutex::default(),
            just_got: Mutex::default(),
        }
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

    pub(crate) fn declined(&self, key: &str) -> bool {
        lock(&self.declined).iter().any(|k| k == key)
    }

    /// Whether the direct send at `key` arrived a short while ago
    /// (`Some(true)`) or is being received or asked about now (`Some(false)`).
    pub(crate) fn state(&self, key: &str) -> Option<bool> {
        let mut got = lock(&self.just_got);
        got.retain(|(_, at)| at.elapsed() < JUST_GOT);
        if got.iter().any(|(k, _)| k == key) {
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
