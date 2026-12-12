//! What the UI shows of each Transfer, folded here from its events so the UI
//! only displays snapshots, and a reloaded WebView gets them back.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use specta::Type;

use super::{
    Direction, ItemSummary, Recipient, RecipientResult, RecipientState, Route, TransferChange,
    TransferEvent, TransferId, TransferOutcome, result,
};

/// Finished transfers kept for the screens showing them; History has the rest.
const KEEP_FINISHED: usize = 100;

/// One Transfer as its events left it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransferStatus {
    pub id: TransferId,
    pub direction: Direction,
    pub items: Vec<ItemSummary>,
    pub recipients: Vec<Recipient>,
    /// Bytes moved: the sums of `progress`, or the items' size before any.
    pub done: u64,
    pub total: u64,
    /// Per recipient, keyed by [`recipient_key`].
    pub states: BTreeMap<String, RecipientState>,
    pub progress: BTreeMap<String, Bytes>,
    pub routes: BTreeMap<String, Route>,
    /// The latest of `routes`.
    pub route: Option<Route>,
    pub link: Option<String>,
    /// When the link stops working (milliseconds since the Unix epoch).
    pub link_expires_at_ms: Option<u64>,
    /// The Wormhole code a code share waits on.
    pub wormhole_code: Option<String>,
    /// Somebody asked to stop it, and how it ended isn't known yet.
    pub cancelling: bool,
    pub outcome: Option<TransferOutcome>,
    /// What each recipient got so far, keyed like `states`.
    pub results: BTreeMap<String, RecipientResult>,
}

impl TransferStatus {
    /// What the states and the outcome come to.
    fn settle(&mut self) {
        let of = |to: &Recipient| {
            let key = recipient_key(to);
            let state = self.states.get(&key);
            let got = result(self.direction, to, state, self.outcome.as_ref());
            (key, got)
        };
        self.results = self.recipients.iter().map(of).collect();
    }
}

/// Bytes moved for one recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Bytes {
    pub done: u64,
    pub total: u64,
}

/// A stable key for a recipient; the UI's `recipientKey` matches it.
pub(crate) fn recipient_key(recipient: &Recipient) -> String {
    match recipient {
        Recipient::Contact { id } => format!("contact:{}", id.0),
        Recipient::Nearby { device_id } => format!("nearby:{device_id}"),
        Recipient::Link => "link".into(),
        // One request link per send: its kind is key enough.
        Recipient::Request { .. } => "request".into(),
        Recipient::Wormhole => "wormhole".into(),
    }
}

/// Applies one event. Events for a transfer that never started are dropped.
pub(super) fn apply(list: &mut Vec<TransferStatus>, TransferEvent { id, change }: &TransferEvent) {
    if let TransferChange::Started {
        direction,
        items,
        recipients,
    } = change
    {
        let mut status = TransferStatus {
            id: id.clone(),
            direction: *direction,
            items: items.clone(),
            recipients: recipients.clone(),
            done: 0,
            total: items.iter().map(|i| i.size).sum(),
            states: BTreeMap::new(),
            progress: BTreeMap::new(),
            routes: BTreeMap::new(),
            route: None,
            link: None,
            link_expires_at_ms: None,
            wormhole_code: None,
            cancelling: false,
            outcome: None,
            results: BTreeMap::new(),
        };
        status.settle();
        list.push(status);
        return;
    }
    let Some(t) = list.iter_mut().find(|t| t.id == *id) else {
        return;
    };
    match change {
        TransferChange::Started { .. } => {}
        TransferChange::Progress {
            recipient,
            done,
            total,
        } => {
            let bytes = Bytes {
                done: *done,
                total: *total,
            };
            t.progress.insert(recipient_key(recipient), bytes);
            t.done = t.progress.values().map(|p| p.done).sum();
            t.total = t.progress.values().map(|p| p.total).sum();
        }
        TransferChange::Recipient { recipient, state } => {
            // One queued from the start wasn't among those asked now.
            let queued = matches!(state, RecipientState::Queued { .. });
            if queued && !t.recipients.contains(recipient) {
                t.recipients.push(recipient.clone());
            }
            t.states.insert(recipient_key(recipient), state.clone());
            t.settle();
        }
        TransferChange::Route { recipient, route } => {
            t.routes.insert(recipient_key(recipient), *route);
            t.route = Some(*route);
        }
        TransferChange::LinkReady { url, expires_at_ms } => {
            t.link = Some(url.clone());
            t.link_expires_at_ms = Some(*expires_at_ms);
        }
        TransferChange::WormholeCodeReady { code } => t.wormhole_code = Some(code.clone()),
        TransferChange::Cancelling => t.cancelling = t.outcome.is_none(),
        TransferChange::Finished { outcome } => {
            t.cancelling = false;
            t.outcome = Some(outcome.clone());
            t.settle();
            // An app left open for weeks would otherwise keep every transfer.
            let finished = list.iter().filter(|t| t.outcome.is_some()).count();
            let mut extra = finished.saturating_sub(KEEP_FINISHED);
            list.retain(|t| {
                let drop = extra > 0 && t.outcome.is_some();
                extra -= usize::from(drop);
                !drop
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contacts::ContactId;

    fn event(id: &str, change: TransferChange) -> TransferEvent {
        TransferEvent {
            id: TransferId(id.into()),
            change,
        }
    }

    fn started(id: &str, recipients: Vec<Recipient>) -> TransferEvent {
        let items = vec![ItemSummary {
            name: "a".into(),
            size: 10,
            text: None,
        }];
        event(
            id,
            TransferChange::Started {
                direction: Direction::Send,
                items,
                recipients,
            },
        )
    }

    fn finished(id: &str) -> TransferEvent {
        let outcome = TransferOutcome::Completed;
        event(id, TransferChange::Finished { outcome })
    }

    #[test]
    fn folds_a_transfer_from_start_to_finish() {
        let c1 = Recipient::Contact {
            id: ContactId("c1".into()),
        };
        let c2 = Recipient::Contact {
            id: ContactId("c2".into()),
        };
        let mut list = Vec::new();
        for e in [
            started("t1", vec![c1.clone(), c2.clone()]),
            event(
                "t1",
                TransferChange::Progress {
                    recipient: c1.clone(),
                    done: 4,
                    total: 10,
                },
            ),
            event(
                "t1",
                TransferChange::Progress {
                    recipient: c2.clone(),
                    done: 6,
                    total: 10,
                },
            ),
            event(
                "t1",
                TransferChange::Recipient {
                    recipient: c1,
                    state: RecipientState::Transferring,
                },
            ),
            event(
                "t1",
                TransferChange::Route {
                    recipient: c2,
                    route: Route::Direct,
                },
            ),
            finished("t1"),
            // Never started: dropped.
            finished("x"),
        ] {
            apply(&mut list, &e);
        }
        let [t] = list.as_slice() else {
            panic!("one transfer: {list:?}")
        };
        assert_eq!((t.done, t.total), (10, 20));
        assert_eq!(t.route, Some(Route::Direct));
        assert_eq!(t.routes["contact:c2"], Route::Direct);
        assert_eq!(t.states["contact:c1"], RecipientState::Transferring);
        assert_eq!(t.outcome, Some(TransferOutcome::Completed));
    }

    #[test]
    fn keeps_only_the_newest_finished_transfers() {
        let mut list = Vec::new();
        apply(&mut list, &started("running", vec![]));
        for i in 0..=KEEP_FINISHED {
            let id = format!("t{i}");
            apply(&mut list, &started(&id, vec![]));
            apply(&mut list, &finished(&id));
        }
        assert_eq!(list.len(), KEEP_FINISHED + 1);
        assert_eq!(list[0].id.0, "running");
        assert_eq!(list[1].id.0, "t1");
    }
}
