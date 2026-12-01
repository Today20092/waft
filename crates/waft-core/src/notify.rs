//! System notifications: an incoming offer, a pair request, a finished
//! transfer. Follows the event stream, like History, and respects Settings.

use std::collections::HashMap;
use std::sync::Weak;

use tokio::sync::broadcast::error::RecvError;

use crate::event::CoreEvent;
use crate::platform::Notification;
use crate::transfer::{Direction, TransferChange, TransferEvent, TransferId, TransferOutcome};
use crate::{ContactId, Inner};

// shortcut: English text; pass message keys to the platform if notifications
// need the UI's languages.
pub(crate) async fn run_notifications(inner: Weak<Inner>) {
    let Some(mut rx) = inner.upgrade().map(|i| i.events.subscribe()) else {
        return;
    };
    // Direction and item count of each running transfer.
    let mut running: HashMap<TransferId, (Direction, usize)> = HashMap::new();
    loop {
        let event = match rx.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        let Some(this) = inner.upgrade() else { return };
        let note = match event {
            CoreEvent::IncomingOffer(offer) => Some((
                format!("{} wants to send you files", this.name_of(&offer.from)),
                items(offer.items.len()),
            )),
            CoreEvent::PairRequest(request) if request.incoming => Some((
                "Pair request".to_owned(),
                format!("{} wants to pair with this device", request.name),
            )),
            CoreEvent::Transfer(TransferEvent { id, change }) => match change {
                TransferChange::Started {
                    direction, items, ..
                } => {
                    running.insert(id, (direction, items.len()));
                    None
                }
                TransferChange::Finished { outcome } => {
                    running
                        .remove(&id)
                        .and_then(|(direction, count)| match (direction, outcome) {
                            (Direction::Receive, TransferOutcome::Completed) => {
                                Some(("Received".to_owned(), items(count)))
                            }
                            (Direction::Send, TransferOutcome::Completed) => {
                                Some(("Sent".to_owned(), items(count)))
                            }
                            (_, TransferOutcome::Failed { error }) => {
                                Some(("Transfer failed".to_owned(), error.to_string()))
                            }
                            (_, TransferOutcome::Cancelled) => None,
                        })
                }
                _ => None,
            },
            _ => None,
        };
        if let Some((title, body)) = note
            && this.settings.get().notifications
        {
            this.platform.notify(Notification { title, body });
        }
    }
}

fn items(count: usize) -> String {
    match count {
        1 => "1 item".to_owned(),
        n => format!("{n} items"),
    }
}

impl Inner {
    fn name_of(&self, id: &ContactId) -> String {
        self.contacts
            .get(id)
            .map_or_else(|| "A nearby device".to_owned(), |c| c.name)
    }
}
