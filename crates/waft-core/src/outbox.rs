//! Outbox: sends waiting for a contact to come online. The core retries, not the UI.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::contacts::ContactId;
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{SendItem, TransferId};

const KEY: &str = "outbox";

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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OutboxEntry {
    pub id: OutboxId,
    pub contact: ContactId,
    pub items: Vec<SendItem>,
    pub state: OutboxState,
    pub created_at_ms: u64,
}

pub(crate) struct Outbox {
    storage: Arc<dyn Storage>,
    events: EventBus,
    entries: Mutex<Vec<OutboxEntry>>,
}

impl Outbox {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        let mut entries: Vec<OutboxEntry> = load_json(storage.as_ref(), KEY);
        // A delivery interrupted by a restart goes back to the queue.
        for entry in &mut entries {
            entry.state = OutboxState::Queued;
        }
        // TODO(waft): watch contact presence and start a Transfer for queued
        // entries when their contact comes online; drop the entry on Completed.
        Self {
            storage,
            events,
            entries: Mutex::new(entries),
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
        let entry = OutboxEntry {
            id: OutboxId(TransferId::random().0),
            contact,
            items,
            state: OutboxState::Queued,
            created_at_ms: now_ms(),
        };
        self.change(|entries| {
            entries.push(entry.clone());
            Ok(())
        })?;
        Ok(entry)
    }

    pub(crate) fn cancel(&self, id: &OutboxId) -> Result<()> {
        // TODO(waft): cancel the running transfer when the entry is Delivering.
        self.change(|entries| {
            let before = entries.len();
            entries.retain(|e| &e.id != id);
            if entries.len() == before {
                Err(CoreError::not_found("outbox entry"))
            } else {
                Ok(())
            }
        })
    }

    fn change(&self, edit: impl FnOnce(&mut Vec<OutboxEntry>) -> Result<()>) -> Result<()> {
        let mut entries = lock(&self.entries);
        let mut next = entries.clone();
        edit(&mut next)?;
        save_json(self.storage.as_ref(), KEY, &next)?;
        *entries = next.clone();
        drop(entries);
        self.events.emit(CoreEvent::Outbox(next));
        Ok(())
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
        outbox.cancel(&entry.id).unwrap();
        assert!(outbox.list().is_empty());
        assert!(outbox.cancel(&entry.id).is_err());
    }

    #[test]
    fn rejects_empty_sends() {
        let outbox = Outbox::load(Arc::new(MemoryStorage::default()), EventBus::new());
        assert!(outbox.enqueue(ContactId("c".into()), vec![]).is_err());
    }
}
