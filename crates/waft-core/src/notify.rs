//! System notifications: an incoming offer, a pair request, a receive
//! waiting on keep both or replace, a finished transfer. Follows the event stream, like History, and respects Settings.

mod summary;

use std::collections::{HashMap, HashSet};
use std::sync::Weak;

use summary::summarize;
pub use summary::{ContentKind, ContentSummary, TransferPeer};
use tokio::sync::broadcast::error::RecvError;

use crate::Inner;
use crate::event::CoreEvent;
use crate::history::HistoryEntry;
use crate::pairing::PairRequestId;
use crate::platform::Notification;
use crate::transfer::{
    Delivery, Direction, Recipient, RecipientResult, RecipientState, TransferChange, TransferEvent,
    TransferId, TransferOutcome,
};

/// Every running Transfer together, for the notification that follows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningSummary {
    /// `None` when they go both ways.
    pub direction: Option<Direction>,
    /// The other side and the items, when a single transfer runs.
    pub peer: Option<TransferPeer>,
    pub content: Option<ContentSummary>,
    pub done: u64,
    pub total: u64,
}

pub(crate) fn running_summary(inner: &Inner) -> Option<RunningSummary> {
    let mut running = inner.transfers.statuses();
    running.retain(|t| t.outcome.is_none());
    let first = running.first()?;
    let only = (running.len() == 1).then_some(first);
    Some(RunningSummary {
        direction: (running.iter().all(|t| t.direction == first.direction))
            .then_some(first.direction),
        peer: only.and_then(|t| peer_of(inner, &t.recipients)),
        content: only.map(|t| summarize(&t.items, &inner.transfers.folders(&t.id))),
        done: running.iter().map(|t| t.done).sum(),
        total: running.iter().map(|t| t.total).sum(),
    })
}

/// Who a transfer with `recipients` is with; `None` when it can't name one:
/// several, or a link or code anyone may use.
fn peer_of(inner: &Inner, recipients: &[Recipient]) -> Option<TransferPeer> {
    match recipients {
        [Recipient::Contact { id }] => inner.contacts.get(id).map(Into::into),
        [with @ (Recipient::Nearby { .. } | Recipient::Request { .. })] => {
            Some(TransferPeer::stranger(inner.peer_name(with)))
        }
        _ => None,
    }
}

pub(crate) async fn run_notifications(inner: Weak<Inner>) {
    let Some(mut rx) = inner.upgrade().map(|i| i.events.subscribe()) else {
        return;
    };
    // Direction, content and other side of each running transfer.
    let mut running: HashMap<TransferId, (Direction, ContentSummary, Option<TransferPeer>)> =
        HashMap::new();
    // The sender as each offer named it: it may be gone from Nearby by the end.
    let mut senders: HashMap<TransferId, TransferPeer> = HashMap::new();
    // Offers, conflict questions and pair requests that showed a notification,
    // to take it away once they leave the open questions.
    let mut offered: HashSet<TransferId> = HashSet::new();
    let mut asking: HashSet<TransferId> = HashSet::new();
    let mut pairing: HashSet<PairRequestId> = HashSet::new();
    loop {
        let event = match rx.recv().await {
            Ok(event) => Some(event),
            // Some were missed: check against the open questions whole.
            Err(RecvError::Lagged(_)) => None,
            Err(RecvError::Closed) => return,
        };
        let Some(this) = inner.upgrade() else { return };
        let event = event.unwrap_or_else(|| CoreEvent::Questions(this.events.questions()));
        let close = |id: &TransferId| {
            this.platform
                .notify(Notification::OfferClosed { id: id.clone() })
        };
        let note = match event {
            CoreEvent::IncomingOffer(offer) => {
                let from = match this.contacts.get(&offer.from) {
                    Some(contact) => contact.into(),
                    None => TransferPeer::stranger(offer.sender.map(|s| s.name)),
                };
                senders.insert(offer.id.clone(), from.clone());
                if offer.declined && offer.instead_of.is_some() {
                    // Left for the device it was for: nothing to undo, nobody told.
                    close(&offer.id);
                    None
                } else if offer.declined {
                    Some(Notification::OfferDeclined { id: offer.id })
                } else {
                    Some(Notification::IncomingOffer {
                        content: summarize(&offer.items, &this.transfers.folders(&offer.id)),
                        id: offer.id,
                        from,
                        instead_of: offer.instead_of,
                        drop_folder: offer.drop_folder,
                    })
                }
            }
            // Not for a pairing this device started: its user is looking at it.
            CoreEvent::PairRequest(request) if request.incoming => {
                Some(Notification::PairRequest {
                    id: request.id,
                    name: request.name,
                })
            }
            CoreEvent::Questions(questions) => {
                // An accepted offer goes now, not when its receive ends.
                let open: HashSet<_> = questions.offers.iter().map(|o| &o.id).collect();
                offered.retain(|id| {
                    open.contains(id) || {
                        close(id);
                        false
                    }
                });
                let open: HashSet<_> = questions.conflicts.iter().map(|c| &c.transfer).collect();
                asking.retain(|id| {
                    open.contains(id) || {
                        close(id);
                        false
                    }
                });
                let open: HashSet<_> = questions.pair_requests.iter().map(|r| &r.id).collect();
                pairing.retain(|id| {
                    open.contains(id) || {
                        this.platform
                            .notify(Notification::PairClosed { id: id.clone() });
                        false
                    }
                });
                for conflict in questions.conflicts {
                    if asking.contains(&conflict.transfer) || !this.settings.get().notifications {
                        continue;
                    }
                    let (content, peer) = match running.get(&conflict.transfer) {
                        Some((_, content, peer)) => (content.clone(), peer.clone()),
                        // Its start was missed: the files asked about stand in.
                        None => {
                            let count = conflict.names.len() as u32;
                            (ContentSummary::files(count), None)
                        }
                    };
                    asking.insert(conflict.transfer.clone());
                    this.platform.notify(Notification::ReceiveConflict {
                        from: senders.get(&conflict.transfer).cloned().or(peer),
                        content,
                        id: conflict.transfer,
                        names: conflict.names,
                    });
                }
                None
            }
            CoreEvent::Transfer(TransferEvent { id, change }) => match change {
                TransferChange::Started {
                    direction,
                    items,
                    recipients,
                } => {
                    let content = summarize(&items, &this.transfers.folders(&id));
                    running.insert(id, (direction, content, peer_of(&this, &recipients)));
                    None
                }
                // A link goes on for hours after a download: the first one is the
                // news, so its end says nothing more.
                TransferChange::Recipient {
                    recipient: Recipient::Link,
                    state: RecipientState::Done,
                } if matches!(running.get(&id), Some((Direction::Send, ..))) => running
                    .remove(&id)
                    .map(|(_, content, _)| Notification::SendEnded {
                        id,
                        to: None,
                        content,
                        results: vec![Delivery::Served.into()],
                        resend: false,
                    }),
                TransferChange::Finished { outcome } => {
                    let sender = senders.remove(&id);
                    running.remove(&id).and_then(|(direction, content, peer)| {
                        let peer = sender.or(peer);
                        match (direction, outcome) {
                            (Direction::Receive, TransferOutcome::Completed) => {
                                Some(Notification::Received {
                                    from: peer,
                                    content,
                                    already_here: this
                                        .history
                                        .get(&id)
                                        .is_some_and(|e| e.already_here),
                                })
                            }
                            (Direction::Receive, TransferOutcome::Failed { error }) => {
                                Some(Notification::TransferFailed {
                                    error,
                                    peer,
                                    resend: None,
                                })
                            }
                            (Direction::Receive, _)
                            | (
                                _,
                                TransferOutcome::Cancelled
                                | TransferOutcome::Expired
                                | TransferOutcome::HeldExpired,
                            ) => None,
                            (Direction::Send, outcome) => {
                                send_ended(this.history.get(&id), id, peer, content, outcome)
                            }
                        }
                    })
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(note) = note
            && this.settings.get().notifications
        {
            match &note {
                Notification::IncomingOffer { id, .. } | Notification::OfferDeclined { id } => {
                    offered.insert(id.clone());
                }
                Notification::PairRequest { id, .. } => {
                    pairing.insert(id.clone());
                }
                _ => {}
            }
            this.platform.notify(note);
        }
    }
}

/// What a send's end is announced as, from each recipient's result in its
/// History row.
fn send_ended(
    row: Option<HistoryEntry>,
    id: TransferId,
    to: Option<TransferPeer>,
    content: ContentSummary,
    outcome: TransferOutcome,
) -> Option<Notification> {
    let results: Vec<_> = row?.results.into_values().collect();
    // Someone offline joins a send after it started: then it names nobody.
    let to = to.filter(|_| results.len() == 1);
    let all = |delivery| {
        results
            .iter()
            .all(|r| *r == RecipientResult::from(delivery))
    };
    Some(match outcome {
        TransferOutcome::Failed { error } if all(Delivery::Failed) => {
            Notification::TransferFailed {
                error,
                peer: to,
                resend: Some(id),
            }
        }
        _ if all(Delivery::Delivered) => Notification::Sent { to, content },
        _ => Notification::SendEnded {
            id,
            to,
            content,
            resend: results.iter().any(|r| r.delivery.missed()),
            results,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::event::Questions;
    use crate::transfer::{IncomingOffer, ItemSummary, OfferSender, ReceiveConflict};
    use crate::{ContactId, Core, CoreError, MemoryStorage, PairRequest, Platform};

    #[derive(Default)]
    struct Recorder(Mutex<Vec<Notification>>);

    impl Platform for Recorder {
        fn default_device_name(&self) -> String {
            "Test device".into()
        }
        fn load_secret(&self, _: &str) -> crate::Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn store_secret(&self, _: &str, _: &[u8]) -> crate::Result<()> {
            Ok(())
        }
        fn notify(&self, note: Notification) {
            self.0.lock().unwrap().push(note);
        }
        fn keep_alive(&self, _: bool) {}
    }

    async fn start() -> (Arc<Recorder>, Core) {
        let platform = Arc::new(Recorder::default());
        let core = Core::start(platform.clone(), Arc::new(MemoryStorage::default()))
            .await
            .unwrap();
        // Let the notification task subscribe.
        tokio::time::sleep(Duration::from_millis(50)).await;
        (platform, core)
    }

    /// Waits for `expected`, then a little longer for anything extra.
    async fn assert_shown(platform: &Recorder, expected: &[Notification]) {
        for _ in 0..200 {
            if platform.0.lock().unwrap().len() >= expected.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*platform.0.lock().unwrap(), expected);
    }

    fn started(id: &str, direction: Direction) -> CoreEvent {
        let item = ItemSummary {
            name: "a.txt".into(),
            size: 1,
            text: None,
        };
        CoreEvent::Transfer(TransferEvent {
            id: TransferId(id.into()),
            change: TransferChange::Started {
                direction,
                items: vec![item.clone(), item],
                recipients: vec![Recipient::Contact {
                    id: ContactId("peer".into()),
                }],
            },
        })
    }

    fn finished(id: &str, outcome: TransferOutcome) -> CoreEvent {
        CoreEvent::Transfer(TransferEvent {
            id: TransferId(id.into()),
            change: TransferChange::Finished { outcome },
        })
    }

    fn offer(id: &str) -> IncomingOffer {
        IncomingOffer {
            id: TransferId(id.into()),
            from: ContactId("stranger".into()),
            items: vec![],
            sender: None,
            instead_of: None,
            drop_folder: None,
            declined: false,
        }
    }

    fn incoming(id: &str) -> Notification {
        Notification::IncomingOffer {
            id: TransferId(id.into()),
            from: TransferPeer::Stranger { name: None },
            content: ContentSummary::files(0),
            instead_of: None,
            drop_folder: None,
        }
    }

    fn closed(id: &str) -> Notification {
        Notification::OfferClosed {
            id: TransferId(id.into()),
        }
    }

    fn conflict(id: &str) -> ReceiveConflict {
        ReceiveConflict {
            transfer: TransferId(id.into()),
            names: vec!["a.txt".into()],
        }
    }

    fn pixel() -> TransferPeer {
        TransferPeer::Stranger {
            name: Some("Pixel".into()),
        }
    }

    /// What [`started`] transfers carry.
    fn two_documents() -> ContentSummary {
        ContentSummary {
            kind: ContentKind::Document,
            count: 2,
            size: 2,
            names: vec!["a.txt".into(), "a.txt".into()],
        }
    }

    fn asked(id: &str, from: Option<TransferPeer>, content: ContentSummary) -> Notification {
        Notification::ReceiveConflict {
            id: TransferId(id.into()),
            from,
            content,
            names: vec!["a.txt".into()],
        }
    }

    #[tokio::test]
    async fn each_event_becomes_a_message_key_with_parameters() {
        let (platform, core) = start().await;
        let error = CoreError::Network {
            reason: "timed out".into(),
        };
        let pair_request = |name: &str, incoming| {
            CoreEvent::PairRequest(PairRequest {
                id: crate::PairRequestId(name.into()),
                device_id: name.into(),
                name: name.into(),
                photo: None,
                code: None,
                via_link: false,
                incoming,
            })
        };
        for event in [
            CoreEvent::IncomingOffer(offer("offer")),
            CoreEvent::IncomingOffer(IncomingOffer {
                declined: true,
                ..offer("offer")
            }),
            pair_request("Bravo", true),
            pair_request("Mine", false),
            // The offer and the pair request were answered.
            CoreEvent::Questions(Questions::default()),
            started("in", Direction::Receive),
            finished("in", TransferOutcome::Completed),
            started("out", Direction::Send),
            finished("out", TransferOutcome::Completed),
            started("stop", Direction::Send),
            finished("stop", TransferOutcome::Cancelled),
            started("bad", Direction::Send),
            finished(
                "bad",
                TransferOutcome::Failed {
                    error: error.clone(),
                },
            ),
        ] {
            if let CoreEvent::Transfer(event) = &event {
                core.inner.history.record(event);
            }
            core.inner.events.emit(event);
        }
        let bravo = crate::PairRequestId("Bravo".into());
        assert_shown(
            &platform,
            &[
                incoming("offer"),
                Notification::OfferDeclined {
                    id: TransferId("offer".into()),
                },
                Notification::PairRequest {
                    id: bravo.clone(),
                    name: "Bravo".into(),
                },
                closed("offer"),
                Notification::PairClosed { id: bravo },
                Notification::Received {
                    from: None,
                    content: two_documents(),
                    already_here: false,
                },
                Notification::Sent {
                    to: None,
                    content: two_documents(),
                },
                Notification::TransferFailed {
                    error,
                    peer: None,
                    resend: Some(TransferId("bad".into())),
                },
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn a_link_is_announced_on_its_first_download_only() {
        let (platform, core) = start().await;
        let link = |id: &str, change| {
            let id = TransferId(id.into());
            CoreEvent::Transfer(TransferEvent { id, change })
        };
        let shared = |id| {
            let CoreEvent::Transfer(mut event) = started(id, Direction::Send) else {
                unreachable!()
            };
            if let TransferChange::Started { recipients, .. } = &mut event.change {
                *recipients = vec![Recipient::Link];
            }
            CoreEvent::Transfer(event)
        };
        let served = || TransferChange::Recipient {
            recipient: Recipient::Link,
            state: RecipientState::Done,
        };
        for event in [
            shared("used"),
            link("used", served()),
            link("used", served()),
            finished("used", TransferOutcome::Completed),
            shared("unused"),
            finished("unused", TransferOutcome::Expired),
            CoreEvent::IncomingOffer(offer("after")),
        ] {
            core.inner.events.emit(event);
        }
        let used = Notification::SendEnded {
            id: TransferId("used".into()),
            to: None,
            content: two_documents(),
            results: vec![Delivery::Served.into()],
            resend: false,
        };
        assert_shown(&platform, &[used, incoming("after")]).await;
    }

    #[tokio::test]
    async fn an_accepted_offer_goes_before_its_receive_ends() {
        let (platform, core) = start().await;
        let events = &core.inner.events;
        events.questions_change(|q| q.offers.push(offer("in")));
        events.emit(CoreEvent::IncomingOffer(offer("in")));
        events.emit(started("in", Direction::Receive));
        // Accepted: the offer leaves the questions while the receive runs.
        events.questions_change(|q| q.offers.clear());
        assert_shown(&platform, &[incoming("in"), closed("in")]).await;
    }

    #[tokio::test]
    async fn offers_name_who_they_are_for_and_their_drop_folder() {
        let (platform, core) = start().await;
        let events = &core.inner.events;
        let held = IncomingOffer {
            instead_of: Some("Phone".into()),
            ..offer("held")
        };
        let folder = IncomingOffer {
            drop_folder: Some("Scans".into()),
            sender: Some(OfferSender {
                name: "Pixel".into(),
                photo: None,
                known: false,
            }),
            ..offer("folder")
        };
        events.emit(CoreEvent::IncomingOffer(held.clone()));
        // Left for the phone: not "Declined", nothing to undo.
        events.emit(CoreEvent::IncomingOffer(IncomingOffer {
            declined: true,
            ..held
        }));
        events.emit(CoreEvent::Questions(Questions {
            offers: vec![folder.clone()],
            ..Default::default()
        }));
        events.emit(CoreEvent::IncomingOffer(folder));
        // Accepted, and a Nearby sender keeps its name in the conflict question.
        events.emit(CoreEvent::Questions(Questions {
            conflicts: vec![conflict("folder")],
            ..Default::default()
        }));
        assert_shown(
            &platform,
            &[
                Notification::IncomingOffer {
                    id: TransferId("held".into()),
                    from: TransferPeer::Stranger { name: None },
                    content: ContentSummary::files(0),
                    instead_of: Some("Phone".into()),
                    drop_folder: None,
                },
                closed("held"),
                // Gone from the questions too: a second close is harmless.
                closed("held"),
                Notification::IncomingOffer {
                    id: TransferId("folder".into()),
                    from: pixel(),
                    content: ContentSummary::files(0),
                    instead_of: None,
                    drop_folder: Some("Scans".into()),
                },
                closed("folder"),
                asked("folder", Some(pixel()), ContentSummary::files(1)),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn missed_events_still_close_what_was_answered() {
        let (platform, core) = start().await;
        let events = &core.inner.events;
        events.questions_change(|q| {
            q.offers.push(offer("offer"));
            q.conflicts.push(conflict("in"));
        });
        events.emit(CoreEvent::IncomingOffer(offer("offer")));
        assert_shown(
            &platform,
            &[
                asked("in", None, ContentSummary::files(1)),
                incoming("offer"),
            ],
        )
        .await;
        // Answered, then more events than the channel holds, so the task
        // misses the change itself.
        events.questions_change(|q| *q = Questions::default());
        for _ in 0..300 {
            events.emit(started("busy", Direction::Send));
        }
        assert_shown(
            &platform,
            &[
                asked("in", None, ContentSummary::files(1)),
                incoming("offer"),
                closed("offer"),
                closed("in"),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn a_conflict_question_shows_until_it_goes() {
        let (platform, core) = start().await;
        let asking = Questions {
            conflicts: vec![conflict("in")],
            ..Default::default()
        };
        core.inner.events.emit(started("in", Direction::Receive));
        // Asked once, however often the questions change while it waits.
        core.inner.events.emit(CoreEvent::Questions(asking.clone()));
        core.inner.events.emit(CoreEvent::Questions(asking));
        core.inner
            .events
            .emit(CoreEvent::Questions(Questions::default()));
        assert_shown(
            &platform,
            &[asked("in", None, two_documents()), closed("in")],
        )
        .await;
    }
}
