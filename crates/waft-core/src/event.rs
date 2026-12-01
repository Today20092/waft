use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast;

use crate::contacts::Contact;
use crate::history::HistoryEntry;
use crate::nearby::NearbyDevice;
use crate::outbox::OutboxEntry;
use crate::settings::Settings;
use crate::transfer::TransferEvent;

/// Everything the core tells the UI. List-shaped modules send their whole new
/// snapshot, so the UI never has to merge deltas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum CoreEvent {
    Transfer(TransferEvent),
    Contacts(Vec<Contact>),
    Nearby(Vec<NearbyDevice>),
    Outbox(Vec<OutboxEntry>),
    History(Vec<HistoryEntry>),
    Settings(Settings),
}

/// The one channel every module publishes into.
#[derive(Debug, Clone)]
pub(crate) struct EventBus {
    tx: broadcast::Sender<CoreEvent>,
}

impl EventBus {
    pub(crate) fn new() -> Self {
        // Progress events are frequent; a slow subscriber skips ahead rather than block the core.
        let (tx, _) = broadcast::channel(256);
        Self { tx }
    }

    pub(crate) fn emit(&self, event: CoreEvent) {
        // No subscribers is fine: the UI may not be listening yet.
        let _ = self.tx.send(event);
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.tx.subscribe()
    }
}
