//! Whether a direct send arrived when its last reply was lost (#589). The
//! receiver keeps how each delivery ended, and the sender can ask. A delivery
//! keeps its id across attempts, so an attempt at one that already arrived
//! hears so, and nothing is asked or saved twice.
//!
//! The receiver saves the files, then keeps the end, then replies. Lost before
//! the end is kept, the delivery stays unknown: never a reason to say it failed.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast::error::RecvError;

use super::carrier::End;
use super::carrier::iroh::ended;
use super::result::failed_items;
use super::retry::Left;
use super::{
    Carrier, Delivery, Recipient, RecipientResult, TransferChange, TransferEvent, TransferId,
    recipient_key,
};
use crate::contacts::ContactId;
use crate::control::Dial;
use crate::error::{CoreError, Result};
use crate::event::CoreEvent;
use crate::history::{HistoryEntry, now_ms};
use crate::platform::{Storage, load_json, lock, save_json};
use crate::wire::{DELIVERY_PROTOCOL, OfferMsg, Reply, Request};
use crate::{DeviceKind, Inner};

const KEY: &str = "deliveries";
/// How many ends a receiver keeps, and for how long.
const KEEP: usize = 500;
const KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Ends that name more items than this aren't kept: the delivery stays unknown.
pub(super) const MAX_ITEMS: usize = 1000;

/// One delivery as its receiver knows it: from whom, under which id, and the
/// root of what was offered. Another sender or other content never matches.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct DeliveryKey {
    from: String,
    id: String,
    root: String,
}

impl DeliveryKey {
    /// `None` for an id no Waft device makes.
    pub(crate) fn new(from: EndpointId, id: &str, root: &str) -> Option<Self> {
        let named = |s: &str| {
            (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        (named(id) && named(root)).then(|| Self {
            from: from.to_string(),
            id: id.to_owned(),
            root: root.to_owned(),
        })
    }

    /// A direct offer's; a held send has its receipts instead (#321).
    pub(crate) fn of(from: EndpointId, offer: &OfferMsg) -> Option<Self> {
        let id = offer.delivery.as_ref().unwrap_or(&offer.transfer.0);
        (!offer.held)
            .then(|| Self::new(from, id, &offer.root))
            .flatten()
    }
}

/// What a sender keeps to ask about a delivery later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentDelivery {
    pub(crate) id: String,
    pub(crate) root: String,
    /// How many files it offers a PeerDrop app; 0 for other recipients.
    #[serde(default)]
    pub(crate) files: usize,
}

#[derive(Clone, Serialize, Deserialize)]
struct Ended {
    key: DeliveryKey,
    /// The attempt that ended so, by its sender's id for it.
    attempt: TransferId,
    reply: Reply,
    at_ms: u64,
}

pub(crate) struct Deliveries {
    storage: Arc<dyn Storage>,
    ended: Mutex<Vec<Ended>>,
    /// Deliveries being received now. A second attempt waits for the first.
    running: Mutex<HashMap<DeliveryKey, Arc<tokio::sync::Mutex<()>>>>,
}

/// A delivery's turn, until dropped.
pub(crate) struct Turn<'a> {
    of: &'a Deliveries,
    pub(crate) key: DeliveryKey,
    held: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut running = lock(&self.of.running);
        self.held.take();
        // Nobody else waits for it: only the map still has it.
        if (running.get(&self.key)).is_some_and(|turn| Arc::strong_count(turn) == 1) {
            running.remove(&self.key);
        }
    }
}

impl Deliveries {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        Self {
            ended: Mutex::new(load_json(storage.as_ref(), KEY)),
            storage,
            running: Mutex::default(),
        }
    }

    /// Waits for an earlier attempt at `key` to end, then takes its place.
    pub(crate) async fn turn(&self, key: DeliveryKey) -> Turn<'_> {
        let turn = lock(&self.running).entry(key.clone()).or_default().clone();
        Turn {
            of: self,
            held: Some(turn.lock_owned().await),
            key,
        }
    }

    /// What `attempt` is answered without receiving anything: the delivery
    /// arrived, or this very attempt already ended.
    pub(crate) fn replay(&self, key: &DeliveryKey, attempt: &TransferId) -> Option<Reply> {
        let ended = self.ended(key, now_ms())?;
        (matches!(ended.reply, Reply::Done) || ended.attempt == *attempt).then_some(ended.reply)
    }

    /// The answer to "did it arrive?".
    pub(crate) fn status(&self, key: &DeliveryKey) -> Reply {
        match self.ended(key, now_ms()) {
            Some(ended) => ended.reply,
            None => Reply::Unrecorded {
                saving: lock(&self.running).contains_key(key),
            },
        }
    }

    fn ended(&self, key: &DeliveryKey, now: u64) -> Option<Ended> {
        (lock(&self.ended).iter())
            .find(|e| e.key == *key && now.saturating_sub(e.at_ms) < KEEP_MS)
            .cloned()
    }

    /// Keeps how `attempt` ended. One that arrived stays arrived.
    pub(crate) fn keep(&self, key: &DeliveryKey, attempt: &TransferId, reply: &Reply) {
        self.keep_at(key, attempt, reply, now_ms());
    }

    fn keep_at(&self, key: &DeliveryKey, attempt: &TransferId, reply: &Reply, now: u64) {
        if matches!(reply, Reply::Failed { items, .. } if items.len() > MAX_ITEMS) {
            return;
        }
        let mut ended = lock(&self.ended);
        if (ended.iter()).any(|e| e.key == *key && matches!(e.reply, Reply::Done)) {
            return;
        }
        ended.retain(|e| e.key != *key && now.saturating_sub(e.at_ms) < KEEP_MS);
        ended.push(Ended {
            key: key.clone(),
            attempt: attempt.clone(),
            reply: reply.clone(),
            at_ms: now,
        });
        let extra = ended.len().saturating_sub(KEEP);
        ended.drain(..extra);
        // Unsaved, it is lost on a restart, and the sender then hears "unknown".
        if let Err(e) = save_json(self.storage.as_ref(), KEY, &*ended) {
            log::warn!("couldn't keep how a delivery ended: {e}");
        }
    }
}

/// What checking an unconfirmed delivery came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryCheck {
    /// Their device said how it ended, and the results now say so.
    Settled,
    /// Their device has it all and is still saving, or asking its person.
    Saving,
    /// Their device doesn't know it: still neither delivered nor failed.
    Unknown,
    /// Their app can't be asked.
    Unsupported,
}

impl Inner {
    /// Asks `to`'s device how the send `id` ended there, if this one doesn't know.
    pub(crate) async fn check_delivery(
        self: &Arc<Self>,
        id: &TransferId,
        to: &Recipient,
    ) -> Result<DeliveryCheck> {
        if self.history.get(id).is_none() {
            return Err(CoreError::not_found("history entry"));
        }
        let Some((row, to)) = self.history.unconfirmed(id, to) else {
            return Ok(DeliveryCheck::Settled);
        };
        let (id, to) = (&row.id, &to);
        let contact = match to {
            Recipient::Contact { id } => self.contacts.get(id),
            _ => None,
        };
        if let (Some(sent), Some((_, Carrier::PeerDrop(peer)))) = (&row.delivery, self.carrier(to)?)
        {
            let (check, result) = self.check_peerdrop(sent, peer).await?;
            if let Some(result) = result
                && self.history.confirm(id, to, result, None).is_some()
            {
                self.transfers.results_changed(id);
            }
            return Ok(check);
        }
        let browser = (contact.as_ref()).is_some_and(|c| c.device_kind == DeviceKind::Browser);
        // Sent over PeerDrop (ADR 0022): a Waft device answers there.
        if let (Some(sent), Some((_, Carrier::Iroh(peer))), false) =
            (&row.delivery, self.carrier(to)?, browser)
            && sent.files > 0
            && let Some((check, result)) = self.check_waft(sent, peer).await?
        {
            if let Some(result) = result
                && self.history.confirm(id, to, result, None).is_some()
            {
                self.transfers.results_changed(id);
            }
            return Ok(check);
        }
        let too_old = (contact.as_ref()).is_some_and(|c| c.protocol < DELIVERY_PROTOCOL);
        let (Some(sent), Some((_, Carrier::Iroh(peer))), false) =
            (row.delivery, self.carrier(to)?, too_old)
        else {
            return Ok(DeliveryCheck::Unsupported);
        };
        let ask = Request::Delivery {
            id: sent.id,
            root: sent.root,
        };
        let offered = row.items.len();
        let mut left = None;
        let result: RecipientResult = match self.call(peer, Dial::Standard, &ask).await? {
            Reply::Unrecorded { saving: true } => return Ok(DeliveryCheck::Saving),
            Reply::Unrecorded { saving: false } => return Ok(DeliveryCheck::Unknown),
            Reply::Unsupported => return Ok(DeliveryCheck::Unsupported),
            reply @ (Reply::Done | Reply::Failed { .. }) => match ended(reply, offered) {
                // A browser asked for a download, and can't say it was saved (#586).
                Ok(End::Done) if browser => Delivery::Received.into(),
                Ok(End::Done) => Delivery::Delivered.into(),
                Ok(_) => Delivery::Declined.into(),
                Err(End::Partial(error, ends)) => {
                    // The content is gone by now, and its failed items' root with it.
                    left = (error != CoreError::Cancelled)
                        .then(|| failed_items(offered as u32, &ends))
                        .filter(|items| !items.is_empty())
                        .map(|items| Left {
                            items,
                            root: String::new(),
                        });
                    super::tally(&error, offered, &ends).into()
                }
                Err(End::Cancelled) => Delivery::Cancelled.into(),
                Err(_) => Delivery::Failed.into(),
            },
            _ => return Err(CoreError::network("the device gave no answer")),
        };
        if self.history.confirm(id, to, result, left).is_some() {
            self.transfers.results_changed(id);
        }
        Ok(DeliveryCheck::Settled)
    }
}

/// Seconds before each ask: the link settles first, then their device may
/// still be saving, or the link drop once more.
const CHECK_WAITS: [u64; 4] = [1, 10, 60, 300];

/// Asks how each unconfirmed send ended, when its Contact comes online and
/// when one has just ended so (#590). It only asks: nothing is sent again.
pub(crate) async fn run_checks(inner: Weak<Inner>) {
    let Some(mut rx) = inner.upgrade().map(|i| i.events.subscribe()) else {
        return;
    };
    let mut online: HashSet<ContactId> = HashSet::new();
    // One chain of checks per send and Recipient: a link that comes and goes
    // starts it over. Bounded by History's rows.
    let mut checks = HashMap::new();
    loop {
        let event = match rx.recv().await {
            Ok(event) => Some(event),
            Err(RecvError::Lagged(_)) => None,
            Err(RecvError::Closed) => return,
        };
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        let rows = match event {
            None | Some(CoreEvent::Contacts(_)) => {
                let now: HashSet<ContactId> = (this.contacts.list().into_iter())
                    .filter(|c| c.online && !c.blocked)
                    .map(|c| c.id)
                    .collect();
                let back: Vec<ContactId> = now.difference(&online).cloned().collect();
                online = now;
                if back.is_empty() {
                    continue;
                }
                unconfirmed(&this.history.list(), &back, now_ms())
            }
            Some(CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::Finished { .. },
            })) => {
                let row: Vec<_> = this.history.get(&id).into_iter().collect();
                let online: Vec<ContactId> = online.iter().cloned().collect();
                unconfirmed(&row, &online, now_ms())
            }
            _ => continue,
        };
        for (id, to) in rows {
            let inner = inner.clone();
            let key = (id.clone(), recipient_key(&to));
            let check = n0_future::task::spawn(async move {
                for wait in CHECK_WAITS {
                    n0_future::time::sleep(Duration::from_secs(wait)).await;
                    let Some(this) = inner.upgrade() else { return };
                    match this.check_delivery(&id, &to).await {
                        Ok(DeliveryCheck::Saving) => {}
                        Ok(_) => return,
                        Err(e) => log::debug!("couldn't check a delivery: {e}"),
                    }
                }
            });
            if let Some(old) = checks.insert(key, check) {
                old.abort();
            }
        }
    }
}

/// The sends in `rows` to one of `contacts` that may have arrived, while their
/// device may still know.
fn unconfirmed(
    rows: &[HistoryEntry],
    contacts: &[ContactId],
    now: u64,
) -> Vec<(TransferId, Recipient)> {
    (rows.iter())
        .filter(|row| row.delivery.is_some() && now.saturating_sub(row.finished_at_ms) < KEEP_MS)
        .flat_map(|row| row.recipients.iter().map(move |to| (row, to)))
        .filter(|(row, to)| {
            matches!(to, Recipient::Contact { id } if contacts.contains(id))
                && (row.results.get(&recipient_key(to)))
                    .is_some_and(|r| r.delivery == Delivery::Unconfirmed)
        })
        .map(|(row, to)| (row.id.clone(), to.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    fn key(id: &str) -> DeliveryKey {
        DeliveryKey::new(iroh::SecretKey::from_bytes(&[1; 32]).public(), id, "root").unwrap()
    }

    fn attempt(id: &str) -> TransferId {
        TransferId(id.into())
    }

    #[test]
    fn an_end_is_kept_across_restarts_until_it_expires() {
        let storage = Arc::new(MemoryStorage::default());
        let kept = Deliveries::load(storage.clone());
        kept.keep_at(&key("d"), &attempt("1"), &Reply::Done, 1000);
        let again = Deliveries::load(storage);
        assert!(again.ended(&key("d"), 1000 + KEEP_MS - 1).is_some());
        assert!(again.ended(&key("d"), 1000 + KEEP_MS).is_none());
    }

    #[test]
    fn a_late_failure_does_not_undo_an_arrival() {
        let kept = Deliveries::load(Arc::new(MemoryStorage::default()));
        kept.keep(&key("d"), &attempt("1"), &Reply::failed("failed"));
        assert!(matches!(
            kept.replay(&key("d"), &attempt("1")),
            Some(Reply::Failed { .. })
        ));
        assert!(
            kept.replay(&key("d"), &attempt("2")).is_none(),
            "a new attempt may try again"
        );
        kept.keep(&key("d"), &attempt("2"), &Reply::Done);
        kept.keep(&key("d"), &attempt("1"), &Reply::failed("failed"));
        assert!(matches!(kept.status(&key("d")), Reply::Done));
        assert!(matches!(
            kept.replay(&key("d"), &attempt("3")),
            Some(Reply::Done)
        ));
    }

    #[test]
    fn only_so_many_ends_are_kept() {
        let kept = Deliveries::load(Arc::new(MemoryStorage::default()));
        for n in 0..=KEEP {
            kept.keep(&key(&n.to_string()), &attempt("1"), &Reply::Done);
        }
        assert!(matches!(
            kept.status(&key("0")),
            Reply::Unrecorded { saving: false }
        ));
        assert!(matches!(kept.status(&key("1")), Reply::Done));
    }

    #[tokio::test]
    async fn a_second_attempt_waits_for_the_first() {
        let kept = Deliveries::load(Arc::new(MemoryStorage::default()));
        let first = kept.turn(key("d")).await;
        assert!(matches!(
            kept.status(&key("d")),
            Reply::Unrecorded { saving: true }
        ));
        let mut second = Box::pin(kept.turn(key("d")));
        assert!(ready_now(&mut second).await.is_none());
        drop(first);
        drop(second.await);
        assert!(lock(&kept.running).is_empty());
    }

    /// `future`'s value if it is ready now.
    async fn ready_now<F: Future + Unpin>(future: &mut F) -> Option<F::Output> {
        tokio::select! {
            biased;
            done = future => Some(done),
            () = std::future::ready(()) => None,
        }
    }
}
