//! System notifications: an incoming offer, a pair request, a receive
//! waiting on keep both or replace, a finished transfer. Follows the event stream, like History, and respects Settings.

use std::collections::{HashMap, HashSet};
use std::sync::Weak;

use tokio::sync::broadcast::error::RecvError;

use crate::Inner;
use crate::event::CoreEvent;
use crate::platform::Notification;
use crate::transfer::{
    Direction, Recipient, TransferChange, TransferEvent, TransferId, TransferOutcome,
};

pub(crate) async fn run_notifications(inner: Weak<Inner>) {
    let Some(mut rx) = inner.upgrade().map(|i| i.events.subscribe()) else {
        return;
    };
    // Direction, item count and first recipient of each running transfer.
    let mut running: HashMap<TransferId, (Direction, u32, Option<Recipient>)> = HashMap::new();
    // Offers that showed a notification, to take it away when they end.
    let mut offered: HashSet<TransferId> = HashSet::new();
    // Receives asking keep both or replace, to take the question away once answered.
    let mut asking: HashSet<TransferId> = HashSet::new();
    loop {
        let event = match rx.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        let Some(this) = inner.upgrade() else { return };
        let note = match event {
            CoreEvent::IncomingOffer(offer) if offer.declined => {
                Some(Notification::OfferDeclined { id: offer.id })
            }
            CoreEvent::IncomingOffer(offer) => Some(Notification::IncomingOffer {
                id: offer.id,
                // A stranger is named as the offer sheet names it, not "a nearby device".
                name: (this.contacts.get(&offer.from).map(|c| c.name))
                    .or_else(|| offer.sender.map(|s| s.name)),
                count: offer.items.len() as u32,
            }),
            // Not for a pairing this device started: its user is looking at it.
            CoreEvent::PairRequest(request) if request.incoming => {
                Some(Notification::PairRequest { name: request.name })
            }
            CoreEvent::Questions(questions) => {
                let now: HashSet<_> = questions.conflicts.iter().map(|c| &c.transfer).collect();
                for id in asking.iter().filter(|id| !now.contains(id)) {
                    this.platform
                        .notify(Notification::OfferClosed { id: id.clone() });
                }
                asking.retain(|id| now.contains(id));
                let new = questions
                    .conflicts
                    .into_iter()
                    .filter(|c| !asking.contains(&c.transfer));
                for conflict in new.collect::<Vec<_>>() {
                    let name = match running.get(&conflict.transfer) {
                        Some((_, _, Some(Recipient::Contact { id }))) => {
                            this.contacts.get(id).map(|c| c.name)
                        }
                        _ => None,
                    };
                    if this.settings.get().notifications {
                        asking.insert(conflict.transfer.clone());
                        this.platform.notify(Notification::ReceiveConflict {
                            id: conflict.transfer,
                            name,
                            names: conflict.names,
                        });
                    }
                }
                None
            }
            CoreEvent::Transfer(TransferEvent { id, change }) => match change {
                TransferChange::Started {
                    direction,
                    items,
                    recipients,
                } => {
                    let first = recipients.into_iter().next();
                    running.insert(id, (direction, items.len() as u32, first));
                    None
                }
                TransferChange::Finished { outcome } => {
                    if offered.remove(&id) {
                        this.platform
                            .notify(Notification::OfferClosed { id: id.clone() });
                    }
                    running.remove(&id).and_then(|(direction, count, _)| {
                        match (direction, outcome) {
                            (Direction::Receive, TransferOutcome::Completed) => {
                                Some(Notification::Received {
                                    count,
                                    already_here: this
                                        .history
                                        .get(&id)
                                        .is_some_and(|e| e.already_here),
                                })
                            }
                            (Direction::Send, TransferOutcome::Completed) => {
                                Some(Notification::Sent { count })
                            }
                            (direction, TransferOutcome::Failed { error }) => {
                                Some(Notification::TransferFailed {
                                    error,
                                    resend: (direction == Direction::Send).then_some(id),
                                })
                            }
                            // Worded as before the "no" was typed: a failure the
                            // user can send again.
                            (Direction::Send, TransferOutcome::Declined) => {
                                Some(Notification::TransferFailed {
                                    error: crate::error::CoreError::invalid(
                                        "the recipient declined",
                                    ),
                                    resend: Some(id),
                                })
                            }
                            // Worded as before the end was typed.
                            (_, TransferOutcome::HeldRemoved) => {
                                Some(Notification::TransferFailed {
                                    error: crate::error::CoreError::invalid(
                                        "Not delivered: the holder removed it",
                                    ),
                                    resend: Some(id),
                                })
                            }
                            (
                                _,
                                TransferOutcome::Cancelled
                                | TransferOutcome::Expired
                                | TransferOutcome::HeldExpired
                                | TransferOutcome::Declined,
                            ) => None,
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
            if let Notification::IncomingOffer { id, .. } = &note {
                offered.insert(id.clone());
            }
            this.platform.notify(note);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::transfer::{IncomingOffer, ItemSummary};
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
                recipients: vec![],
            },
        })
    }

    fn finished(id: &str, outcome: TransferOutcome) -> CoreEvent {
        CoreEvent::Transfer(TransferEvent {
            id: TransferId(id.into()),
            change: TransferChange::Finished { outcome },
        })
    }

    #[tokio::test]
    async fn each_event_becomes_a_message_key_with_parameters() {
        let platform = Arc::new(Recorder::default());
        let core = Core::start(platform.clone(), Arc::new(MemoryStorage::default()))
            .await
            .unwrap();
        // Let the notification task subscribe.
        tokio::time::sleep(Duration::from_millis(50)).await;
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
        let offer = IncomingOffer {
            id: TransferId("offer".into()),
            from: ContactId("stranger".into()),
            items: vec![],
            sender: None,
            instead_of: None,
            drop_folder: None,
            declined: false,
        };
        for event in [
            CoreEvent::IncomingOffer(offer.clone()),
            CoreEvent::IncomingOffer(IncomingOffer {
                declined: true,
                ..offer
            }),
            finished("offer", TransferOutcome::Declined),
            pair_request("Bravo", true),
            pair_request("Mine", false),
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
            core.inner.events.emit(event);
        }
        let expected = [
            Notification::IncomingOffer {
                id: TransferId("offer".into()),
                name: None,
                count: 0,
            },
            Notification::OfferDeclined {
                id: TransferId("offer".into()),
            },
            Notification::OfferClosed {
                id: TransferId("offer".into()),
            },
            Notification::PairRequest {
                name: "Bravo".into(),
            },
            Notification::Received {
                count: 2,
                already_here: false,
            },
            Notification::Sent { count: 2 },
            Notification::TransferFailed {
                error,
                resend: Some(TransferId("bad".into())),
            },
        ];
        for _ in 0..200 {
            if platform.0.lock().unwrap().len() >= expected.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*platform.0.lock().unwrap(), expected);
    }

    #[tokio::test]
    async fn a_conflict_question_shows_until_it_goes() {
        let platform = Arc::new(Recorder::default());
        let core = Core::start(platform.clone(), Arc::new(MemoryStorage::default()))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let id = TransferId("in".into());
        let asking = crate::event::Questions {
            conflicts: vec![crate::transfer::ReceiveConflict {
                transfer: id.clone(),
                names: vec!["a.txt".into()],
            }],
            ..Default::default()
        };
        core.inner.events.emit(started("in", Direction::Receive));
        // Asked once, however often the questions change while it waits.
        core.inner.events.emit(CoreEvent::Questions(asking.clone()));
        core.inner.events.emit(CoreEvent::Questions(asking));
        core.inner
            .events
            .emit(CoreEvent::Questions(crate::event::Questions::default()));
        let expected = [
            Notification::ReceiveConflict {
                id: id.clone(),
                name: None,
                names: vec!["a.txt".into()],
            },
            Notification::OfferClosed { id },
        ];
        for _ in 0..200 {
            if platform.0.lock().unwrap().len() >= expected.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*platform.0.lock().unwrap(), expected);
    }
}
