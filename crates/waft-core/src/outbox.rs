//! Outbox: sends waiting for a contact to come online. The core delivers them,
//! not the UI: when the contact comes online, again after a failure, and after
//! a restart. An entry waiting 7 days goes `stale` and asks the user again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast::error::RecvError;

use crate::Inner;
use crate::contacts::ContactId;
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{
    Recipient, RecipientState, SendItem, TransferChange, TransferId, TransferOutcome,
};

const KEY: &str = "outbox";
const STALE_AFTER_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// How often queued entries are retried for contacts that are online.
const RETRY_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct OutboxId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OutboxState {
    /// Waiting for the contact to come online.
    Queued,
    /// A transfer is running for this entry.
    Delivering { transfer: TransferId },
    /// Waited 7 days. Not delivered until the user keeps it (`keep_outbox`) or cancels it.
    Stale,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OutboxEntry {
    pub id: OutboxId,
    pub contact: ContactId,
    pub items: Vec<SendItem>,
    pub state: OutboxState,
    pub created_at_ms: u64,
    /// When the current 7-day wait started (creation, or the last "keep").
    #[serde(default)]
    pub waiting_since_ms: u64,
}

pub(crate) struct Outbox {
    storage: Arc<dyn Storage>,
    events: EventBus,
    entries: Mutex<Vec<OutboxEntry>>,
    /// Deliveries the contact declined: dropped when their transfer finishes.
    declined: Mutex<Vec<TransferId>>,
}

impl Outbox {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        let mut entries: Vec<OutboxEntry> = load_json(storage.as_ref(), KEY);
        // A delivery interrupted by a restart goes back to the queue.
        for entry in &mut entries {
            if matches!(entry.state, OutboxState::Delivering { .. }) {
                entry.state = OutboxState::Queued;
            }
            if entry.waiting_since_ms == 0 {
                entry.waiting_since_ms = entry.created_at_ms;
            }
        }
        Self {
            storage,
            events,
            entries: Mutex::new(entries),
            declined: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn list(&self) -> Vec<OutboxEntry> {
        lock(&self.entries).clone()
    }

    /// Queues `items` for `contact`. The caller checks the contact exists.
    pub(crate) fn enqueue(&self, contact: ContactId, items: Vec<SendItem>) -> Result<OutboxEntry> {
        if items.is_empty() {
            return Err(CoreError::invalid("nothing to send"));
        }
        let now = now_ms();
        let entry = OutboxEntry {
            id: OutboxId(TransferId::random().0),
            contact,
            items,
            state: OutboxState::Queued,
            created_at_ms: now,
            waiting_since_ms: now,
        };
        self.change(|entries| {
            entries.push(entry.clone());
            Ok(())
        })?;
        Ok(entry)
    }

    /// Removes an entry; returns the transfer to cancel if it was delivering.
    pub(crate) fn cancel(&self, id: &OutboxId) -> Result<Option<TransferId>> {
        let mut running = None;
        self.change(|entries| {
            let index = entries
                .iter()
                .position(|e| &e.id == id)
                .ok_or_else(|| CoreError::not_found("outbox entry"))?;
            if let OutboxState::Delivering { transfer } = entries.remove(index).state {
                running = Some(transfer);
            }
            Ok(())
        })?;
        Ok(running)
    }

    /// Keeps waiting for a stale entry: another 7 days.
    pub(crate) fn keep(&self, id: &OutboxId) -> Result<()> {
        self.change(|entries| {
            let entry = entries
                .iter_mut()
                .find(|e| &e.id == id)
                .ok_or_else(|| CoreError::not_found("outbox entry"))?;
            entry.waiting_since_ms = now_ms();
            if entry.state == OutboxState::Stale {
                entry.state = OutboxState::Queued;
            }
            Ok(())
        })
    }

    /// Marks entries stale after 7 days and returns the queued ones for `online` contacts.
    fn due(&self, online: &[ContactId]) -> Vec<OutboxEntry> {
        let now = now_ms();
        let _ = self.change(|entries| {
            for e in entries.iter_mut() {
                if e.state == OutboxState::Queued && now >= e.waiting_since_ms + STALE_AFTER_MS {
                    e.state = OutboxState::Stale;
                }
            }
            Ok(())
        });
        self.list()
            .into_iter()
            .filter(|e| e.state == OutboxState::Queued && online.contains(&e.contact))
            .collect()
    }

    fn set_state(&self, id: &OutboxId, state: OutboxState) {
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                e.state = state;
            }
            Ok(())
        });
    }

    /// A delivery finished: drop the entry when done or declined, else queue it again.
    fn finished(&self, transfer: &TransferId, outcome: &TransferOutcome) {
        let declined = {
            let mut declined = lock(&self.declined);
            let was = declined.contains(transfer);
            declined.retain(|t| t != transfer);
            was
        };
        let _ = self.change(|entries| {
            let delivering =
                |e: &OutboxEntry| matches!(&e.state, OutboxState::Delivering { transfer: t } if t == transfer);
            if *outcome == TransferOutcome::Completed || declined {
                entries.retain(|e| !delivering(e));
            } else if let Some(e) = entries.iter_mut().find(|e| delivering(e)) {
                e.state = OutboxState::Queued;
            }
            Ok(())
        });
    }

    fn change(&self, edit: impl FnOnce(&mut Vec<OutboxEntry>) -> Result<()>) -> Result<()> {
        let mut entries = lock(&self.entries);
        let mut next = entries.clone();
        edit(&mut next)?;
        if next == *entries {
            return Ok(());
        }
        save_json(self.storage.as_ref(), KEY, &next)?;
        *entries = next.clone();
        drop(entries);
        self.events.emit(CoreEvent::Outbox(next));
        Ok(())
    }
}

/// Delivers queued entries: on presence changes, on a timer, and follows each
/// delivery's transfer to its end.
pub(crate) async fn run_delivery(inner: Weak<Inner>) {
    let Some(mut rx) = inner.upgrade().map(|i| i.events.subscribe()) else {
        return;
    };
    let mut tick = n0_future::time::interval(RETRY_EVERY);
    // Which outbox entry each running delivery belongs to.
    let mut deliveries: HashMap<TransferId, OutboxId> = HashMap::new();
    loop {
        let event = tokio::select! {
            event = rx.recv() => match event {
                Ok(event) => Some(event),
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => None,
        };
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        if let Some(CoreEvent::Transfer(event)) = &event
            && deliveries.contains_key(&event.id)
        {
            match &event.change {
                TransferChange::Recipient {
                    state: RecipientState::Declined,
                    ..
                } => lock(&this.outbox.declined).push(event.id.clone()),
                TransferChange::Finished { outcome } => {
                    deliveries.remove(&event.id);
                    this.outbox.finished(&event.id, outcome);
                }
                _ => {}
            }
            continue;
        }
        if !matches!(event, None | Some(CoreEvent::Contacts(_))) {
            continue;
        }
        let online: Vec<ContactId> = this
            .contacts
            .list()
            .into_iter()
            .filter(|c| c.online && !c.blocked)
            .map(|c| c.id)
            .collect();
        for entry in this.outbox.due(&online) {
            let to = vec![Recipient::Contact {
                id: entry.contact.clone(),
            }];
            // shortcut: an entry that can't start (a file gone missing) stays
            // queued and retries each tick; surface it once there's a diagnostics event.
            if let Ok(transfer) = this.send(entry.items.clone(), to).await {
                deliveries.insert(transfer.clone(), entry.id.clone());
                this.outbox
                    .set_state(&entry.id, OutboxState::Delivering { transfer });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;
    use crate::transfer::ItemSource;

    fn item() -> SendItem {
        SendItem {
            name: "a.txt".into(),
            size: 1,
            source: ItemSource::Path {
                path: "C:/a.txt".into(),
            },
        }
    }

    #[test]
    fn enqueue_persists_and_cancel_removes() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new());
        let entry = outbox.enqueue(ContactId("c".into()), vec![item()]).unwrap();
        assert_eq!(
            Outbox::load(storage.clone(), EventBus::new()).list(),
            vec![entry.clone()]
        );
        assert_eq!(outbox.cancel(&entry.id).unwrap(), None);
        assert!(outbox.list().is_empty());
        assert!(outbox.cancel(&entry.id).is_err());
    }

    #[test]
    fn rejects_empty_sends() {
        let outbox = Outbox::load(Arc::new(MemoryStorage::default()), EventBus::new());
        assert!(outbox.enqueue(ContactId("c".into()), vec![]).is_err());
    }

    #[test]
    fn goes_stale_after_a_week_until_kept() {
        let outbox = Outbox::load(Arc::new(MemoryStorage::default()), EventBus::new());
        let c = ContactId("c".into());
        let entry = outbox.enqueue(c.clone(), vec![item()]).unwrap();
        outbox
            .change(|e| {
                e[0].waiting_since_ms -= STALE_AFTER_MS;
                Ok(())
            })
            .unwrap();
        assert!(outbox.due(std::slice::from_ref(&c)).is_empty());
        assert_eq!(outbox.list()[0].state, OutboxState::Stale);
        outbox.keep(&entry.id).unwrap();
        assert_eq!(outbox.due(&[c]).len(), 1);
    }

    #[test]
    fn a_restart_requeues_deliveries_and_a_failure_retries() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new());
        let entry = outbox.enqueue(ContactId("c".into()), vec![item()]).unwrap();
        let t = TransferId("t".into());
        outbox.set_state(
            &entry.id,
            OutboxState::Delivering {
                transfer: t.clone(),
            },
        );
        let reloaded = Outbox::load(storage, EventBus::new());
        assert_eq!(reloaded.list()[0].state, OutboxState::Queued);

        let failed = TransferOutcome::Failed {
            error: CoreError::network("x"),
        };
        outbox.finished(&t, &failed);
        assert_eq!(outbox.list()[0].state, OutboxState::Queued);
        outbox.set_state(
            &entry.id,
            OutboxState::Delivering {
                transfer: t.clone(),
            },
        );
        outbox.finished(&t, &TransferOutcome::Completed);
        assert!(outbox.list().is_empty());
    }
}
