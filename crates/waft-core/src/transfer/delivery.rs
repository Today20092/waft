//! Whether a direct send arrived when its last reply was lost (#589).
//! PeerDrop keeps how each delivery ended on the receiver (`app_state`), and
//! the sender asks over PeerDrop when a reply was lost.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast::error::RecvError;

use super::{Carrier, Recipient, TransferChange, TransferEvent, TransferId, recipient_key};
use crate::Inner;
use crate::contacts::ContactId;
use crate::error::{CoreError, Result};
use crate::event::CoreEvent;
use crate::history::{HistoryEntry, now_ms};

/// How long an unconfirmed delivery is worth checking.
const KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// What a sender keeps to ask about a delivery later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentDelivery {
    pub(crate) id: String,
    pub(crate) root: String,
    /// How many files it offers a PeerDrop app; 0 for other recipients.
    #[serde(default)]
    pub(crate) files: usize,
    /// PeerDrop file ids and their top-level items while an answer is outstanding.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) offered: Vec<(String, u32)>,
    /// A peer may require a fresh offer id. Keep the shared id for retry folding.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub(crate) replacements: HashMap<String, String>,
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
        if let (Some(sent), Some((_, Carrier::Iroh(peer)))) = (&row.delivery, self.carrier(to)?)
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
        Ok(DeliveryCheck::Unsupported)
    }
}

/// Seconds before each ask: at once, then once the link has settled, then their
/// device may still be saving, or the link drop once more.
const CHECK_WAITS: [u64; 5] = [0, 1, 10, 60, 300];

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
                        // Too soon to take that for its last word.
                        Ok(DeliveryCheck::Unknown) if wait == 0 => {}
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
                && (row.results.get(&recipient_key(to))).is_some_and(|r| r.unconfirmed())
        })
        .map(|(row, to)| (row.id.clone(), to.clone()))
        .collect()
}
