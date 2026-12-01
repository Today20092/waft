//! Transfer: send items to a recipient, receive an offer into a sink, cancel,
//! and a typed event stream with progress, per-recipient state and route.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::contacts::ContactId;
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::History;
use crate::platform::lock;

/// Identifies one transfer for its whole life, in events and in History.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct TransferId(pub String);

impl TransferId {
    pub(crate) fn random() -> Self {
        let mut bytes = [0u8; 12];
        getrandom::fill(&mut bytes).expect("the OS random source is available");
        Self(data_encoding::BASE32_NOPAD.encode(&bytes).to_lowercase())
    }
}

/// Who a send goes to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Recipient {
    /// A paired contact: one of my devices or another person.
    Contact { id: ContactId },
    /// An unpaired device seen in Nearby.
    Nearby {
        #[serde(rename = "deviceId")]
        device_id: String,
    },
    /// Anyone with the link or QR code.
    Link,
}

/// One file or folder to send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SendItem {
    pub name: String,
    pub size: u64,
    pub source: ItemSource,
}

/// Where the platform adapter reads an item from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ItemSource {
    /// A filesystem path (desktop) or content URI (Android).
    Path { path: String },
    /// A browser `File` registered with the web adapter under this handle.
    Browser { handle: u32 },
}

/// What a receiver is offered: a link or QR ticket, or an incoming request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Offer {
    pub ticket: String,
}

/// Where received items go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ReceiveSink {
    /// The Download folder from Settings.
    DownloadDir,
    Directory {
        path: String,
    },
    /// The browser's download mechanism.
    Browser,
}

/// How bytes travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Route {
    /// Same local network.
    Local,
    /// A direct, hole-punched path across networks.
    Direct,
    /// Through a relay that only sees encrypted traffic.
    Relay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Send,
    Receive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RecipientState {
    Waiting,
    Connecting,
    Transferring,
    Done,
    Declined,
    Failed { error: CoreError },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TransferOutcome {
    Completed,
    Cancelled,
    Failed { error: CoreError },
}

/// Name and size of one item, as shown in progress and History.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ItemSummary {
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TransferEvent {
    pub id: TransferId,
    pub change: TransferChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TransferChange {
    Started {
        direction: Direction,
        items: Vec<ItemSummary>,
        recipients: Vec<Recipient>,
    },
    Progress {
        done: u64,
        total: u64,
    },
    Recipient {
        recipient: Recipient,
        state: RecipientState,
    },
    Route {
        route: Route,
    },
    /// A Link send is ready: anyone with `url` can receive.
    LinkReady {
        url: String,
    },
    Finished {
        outcome: TransferOutcome,
    },
}

pub(crate) struct Transfers {
    events: EventBus,
    history: Arc<History>,
    active: Mutex<HashMap<TransferId, Direction>>,
}

impl Transfers {
    pub(crate) fn new(events: EventBus, history: Arc<History>) -> Self {
        Self {
            events,
            history,
            active: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) async fn send(&self, items: Vec<SendItem>, to: Recipient) -> Result<TransferId> {
        if items.is_empty() {
            return Err(CoreError::invalid("nothing to send"));
        }
        let _ = to;
        // TODO(waft): import items through the Platform file source into iroh-blobs,
        // serve them on the device endpoint behind a per-transfer guest list, dial the
        // recipient (Contact/Nearby) or mint a ticket (Link), and emit Started,
        // Route, Recipient, Progress and Finished. Never fail when the relay times out.
        Err(CoreError::unimplemented("sending"))
    }

    pub(crate) async fn receive(&self, offer: Offer, sink: ReceiveSink) -> Result<TransferId> {
        if offer.ticket.trim().is_empty() {
            return Err(CoreError::invalid("the link or code is empty"));
        }
        let _ = sink;
        // TODO(waft): parse the ticket, fetch with iroh-blobs, export into the
        // Platform sink, and emit the same event sequence as `send`.
        Err(CoreError::unimplemented("receiving"))
    }

    pub(crate) fn cancel(&self, id: &TransferId) -> Result<()> {
        if !lock(&self.active).contains_key(id) {
            return Err(CoreError::not_found("transfer"));
        }
        // TODO(waft): stop the running task; it then emits Finished { Cancelled }.
        self.emit(TransferEvent {
            id: id.clone(),
            change: TransferChange::Finished {
                outcome: TransferOutcome::Cancelled,
            },
        });
        Ok(())
    }

    /// The only way transfer events leave this module: History records each one
    /// before the UI hears about it.
    pub(crate) fn emit(&self, event: TransferEvent) {
        match &event.change {
            TransferChange::Started { direction, .. } => {
                lock(&self.active).insert(event.id.clone(), *direction);
            }
            TransferChange::Finished { .. } => {
                lock(&self.active).remove(&event.id);
            }
            _ => {}
        }
        self.history.record(&event);
        self.events.emit(CoreEvent::Transfer(event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    fn transfers() -> (Transfers, Arc<History>, EventBus) {
        let events = EventBus::new();
        let history = Arc::new(History::load(
            Arc::new(MemoryStorage::default()),
            events.clone(),
        ));
        (
            Transfers::new(events.clone(), history.clone()),
            history,
            events,
        )
    }

    #[tokio::test]
    async fn send_rejects_empty_selection() {
        let (t, _, _) = transfers();
        let err = t.send(vec![], Recipient::Link).await.unwrap_err();
        assert!(matches!(err, CoreError::InvalidInput { .. }));
    }

    #[test]
    fn cancel_unknown_transfer_is_not_found() {
        let (t, _, _) = transfers();
        let err = t.cancel(&TransferId("nope".into())).unwrap_err();
        assert!(matches!(err, CoreError::NotFound { .. }));
    }

    #[test]
    fn cancel_finishes_an_active_transfer_into_history() {
        let (t, history, events) = transfers();
        let mut rx = events.subscribe();
        let id = TransferId::random();
        t.emit(TransferEvent {
            id: id.clone(),
            change: TransferChange::Started {
                direction: Direction::Send,
                items: vec![],
                recipients: vec![Recipient::Link],
            },
        });
        t.cancel(&id).unwrap();
        assert_eq!(history.list()[0].outcome, TransferOutcome::Cancelled);
        assert!(matches!(rx.try_recv().unwrap(), CoreEvent::Transfer(_)));
        assert!(
            t.cancel(&id).is_err(),
            "a finished transfer is no longer active"
        );
    }

    #[test]
    fn ids_are_unique() {
        assert_ne!(TransferId::random(), TransferId::random());
    }
}
