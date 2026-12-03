use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast;

use crate::contacts::Contact;
use crate::history::HistoryEntry;
use crate::nearby::{NearbyDevice, NearbyUnavailable};
use crate::outbox::OutboxEntry;
use crate::pairing::{PairRequest, PairRequestId, PairWaiting};
use crate::settings::Settings;
use crate::transfer::{IncomingOffer, ReceiveConflict, TransferEvent};

/// Everything the core tells the UI. List-shaped modules send their whole new
/// snapshot, so the UI never has to merge deltas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum CoreEvent {
    Transfer(TransferEvent),
    Contacts(Vec<Contact>),
    /// A device wants to send; the transfer waits for `respond_to_offer`.
    IncomingOffer(IncomingOffer),
    /// A pairing waits for `respond_to_pair_request`.
    PairRequest(PairRequest),
    /// A pair request is no longer waiting (answered, timed out, or the other
    /// side gave up): close its sheet.
    PairRequestClosed(PairRequestId),
    /// The user confirmed a pairing they asked of a Nearby device: show this
    /// code until it answers too.
    PairWaiting(PairWaiting),
    /// A receive waits for `resolve_conflict`.
    ReceiveConflict(ReceiveConflict),
    Nearby(Vec<NearbyDevice>),
    /// Why Nearby can't run here; `None` once it runs again.
    NearbyUnavailable(Option<NearbyUnavailable>),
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
