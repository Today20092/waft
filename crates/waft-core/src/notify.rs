//! System notifications: an incoming offer, a pair request, a receive
//! waiting on keep both or replace, a finished transfer. Follows the event
//! stream, like History, and respects Settings. `alerts` decides what is shown.

mod alerts;
mod inbox;
mod notification;
mod summary;
pub mod wording;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

use alerts::{Alerts, Batches, Key, Place, Question};
pub(crate) use inbox::{Inbox, Input, Reader};
pub use notification::{Notification, SendAction};
use summary::summarize;
pub(crate) use summary::summary_of;
pub use summary::{ContentKind, ContentSummary, TransferPeer};

use crate::Inner;
use crate::error::CoreError;
use crate::event::CoreEvent;
use crate::history::HistoryEntry;
use crate::outbox::OutboxState;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{
    Delivery, Direction, IncomingOffer, QuestionId, Recipient, RecipientResult, RecipientState,
    TransferChange, TransferEvent, TransferId, TransferOutcome,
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
    // Android requires a service notification even with alerts off. Keep
    // its progress bar, but reserve personal details for All transfers.
    let settings = inner.settings.get();
    let only = (running.len() == 1 && settings.notifications && !settings.notify_attention_only)
        .then_some(first);
    let mut peer = only.and_then(|t| peer_of(inner, &t.recipients));
    let mut content = only.map(|t| summarize(&t.items, &inner.transfers.folders(&t.id)));
    if settings.notify_private {
        peer.iter_mut().for_each(TransferPeer::hide);
        content.iter_mut().for_each(|c| c.names.clear());
    }
    Some(RunningSummary {
        direction: (running.iter().all(|t| t.direction == first.direction))
            .then_some(first.direction),
        peer,
        content,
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

/// What the notifications need that no event carries.
#[derive(Default)]
pub(crate) struct AlertState {
    /// Sends already sent again, so an old notification doesn't repeat one.
    pub(crate) resent: Mutex<HashSet<TransferId>>,
}

/// The open questions, each with the notification that asks it. `senders` are
/// those of the offers, as each named itself.
fn open_questions(inner: &Inner, senders: &HashMap<TransferId, TransferPeer>) -> Vec<Question> {
    let questions = inner.events.questions();
    let offers = questions
        .offers
        .into_iter()
        // Left for the device it was for: nothing to undo, nobody told.
        .filter(|offer| !(offer.declined && offer.instead_of.is_some()))
        .map(|offer| {
            let (id, question) = (offer.id.clone(), offer.question.clone());
            let note = if offer.declined {
                Notification::OfferDeclined { id, question }
            } else {
                let from = senders.get(&offer.id).cloned();
                Notification::IncomingOffer {
                    id,
                    question,
                    from: from.unwrap_or_else(|| sender_of(inner, &offer)),
                    content: summarize(&offer.items, &inner.transfers.folders(&offer.id)),
                    instead_of: offer.instead_of,
                    drop_folder: offer.drop_folder,
                }
            };
            Question {
                key: Key::Transfer(offer.id),
                question: offer.question,
                declined: offer.declined,
                note,
            }
        });
    let conflicts = questions.conflicts.into_iter().map(|conflict| {
        let running = inner.transfers.statuses();
        let running = running.iter().find(|t| t.id == conflict.transfer);
        let content = match running {
            Some(t) => summarize(&t.items, &inner.transfers.folders(&t.id)),
            None => ContentSummary::files(conflict.names.len() as u32),
        };
        let peer = running.and_then(|t| peer_of(inner, &t.recipients));
        Question {
            key: Key::Transfer(conflict.transfer.clone()),
            question: conflict.question.clone(),
            declined: false,
            note: Notification::ReceiveConflict {
                from: senders.get(&conflict.transfer).cloned().or(peer),
                content,
                id: conflict.transfer,
                question: conflict.question,
                names: conflict.names,
            },
        }
    });
    let pairs = questions
        .pair_requests
        .into_iter()
        // Not for a pairing this device started: its user is looking at it.
        .filter(|request| request.incoming)
        .map(|request| Question {
            key: Key::Pair(request.id.clone()),
            question: QuestionId::default(),
            declined: false,
            note: Notification::PairRequest {
                id: request.id,
                name: request.name,
            },
        });
    let devices = inner
        .contacts
        .list()
        .into_iter()
        .filter(|c| !c.blocked && c.my_device_request == Some(crate::MyDeviceRequest::Received))
        .map(|contact| Question {
            key: Key::MyDevice(contact.id.clone()),
            question: QuestionId::default(),
            declined: false,
            note: Notification::MyDeviceRequest {
                id: contact.id,
                name: contact.name,
            },
        });
    offers
        .chain(conflicts)
        .chain(pairs)
        .chain(devices)
        .collect()
}

fn sender_of(inner: &Inner, offer: &IncomingOffer) -> TransferPeer {
    match inner.contacts.get(&offer.from) {
        Some(contact) => contact.into(),
        None => TransferPeer::stranger(offer.sender.as_ref().map(|s| s.name.clone())),
    }
}

/// Keep only IDs and result states, never file or peer names. An empty
/// state remembers a cancellation until its History row ages out: the
/// process can die between saving History and Android removing the alert.
type ActionState = (SendAction, Vec<RecipientResult>);
type Actions = HashMap<TransferId, Option<ActionState>>;
const ACTIONS: &str = "notification-actions";

fn action_state(row: &HistoryEntry) -> Option<ActionState> {
    Some((row.action()?, row.results.values().cloned().collect()))
}

fn save_actions(storage: &dyn Storage, actions: &Actions) {
    if let Err(error) = save_json(storage, ACTIONS, actions) {
        tracing::warn!("could not save notification actions: {error}");
    }
}

/// Recheck only results that actually had a button. Never cancel a
/// successful batch merely because its first row has no action.
fn reconcile_actions(
    inner: &Inner,
    actions: &mut Actions,
    storage: &dyn Storage,
    startup: bool,
    cleared: bool,
) {
    let settings = inner.settings.get();
    let mut changed = false;
    actions.retain(|id, was| {
        let row = inner.history.origin(id);
        if row.is_none() {
            changed = true;
        }
        let now = row.as_ref().and_then(action_state);
        if *was != now {
            *was = now;
            changed = true;
        } else if !startup && !cleared {
            return row.is_some();
        }
        // A saved revision only means we handed it to the shell. Replay
        // on startup in case the phone died before its next posting slot.
        if let (Some(row), Some((action, results))) = (&row, was.as_ref()) {
            if settings.notifications {
                let note = Notification::SendEnded {
                    id: id.clone(),
                    to: peer_of(inner, &row.recipients),
                    content: summarize(&row.items, &inner.transfers.folders(id)),
                    results: results.clone(),
                    action: Some(*action),
                };
                inner.platform.notify(if settings.notify_private {
                    alerts::private(note)
                } else {
                    note
                });
            }
        } else if !cleared {
            inner
                .platform
                .notify(Notification::OfferClosed { id: id.clone() });
        }
        row.is_some()
    });
    if changed {
        save_actions(storage, actions);
    }
}

pub(crate) async fn run_notifications(
    inner: Weak<Inner>,
    mut rx: inbox::Reader,
    storage: Arc<dyn Storage>,
    mut private: bool,
) {
    let mut actions: Actions = load_json(storage.as_ref(), ACTIONS);
    {
        let Some(this) = inner.upgrade() else { return };
        if private {
            this.platform.notify(Notification::Clear);
        }
        reconcile_actions(&this, &mut actions, storage.as_ref(), true, private);
    }
    // A phone starts the core with its window.
    let mut looking = cfg!(any(target_os = "android", target_os = "ios"));
    // Direction, content and other side of each running transfer.
    let mut running: HashMap<TransferId, (Direction, ContentSummary, Option<TransferPeer>)> =
        HashMap::new();
    // The sender as each offer named it: it may be gone from Nearby by the end.
    let mut senders: HashMap<TransferId, TransferPeer> = HashMap::new();
    // Running sends whose start was notified.
    let mut announced: HashSet<TransferId> = HashSet::new();
    // Outbox entries notified as waiting, by their id.
    let mut waiting: HashSet<TransferId> = HashSet::new();
    let mut alerts = Alerts::default();
    let mut batches = Batches::default();
    while let Some(batch) = rx.next().await {
        let Some(this) = inner.upgrade() else { return };
        let settings = this.settings.get();
        let cleared = !private && (settings.notify_private || batch.hide);
        if cleared {
            this.platform.notify(Notification::Clear);
            alerts = Alerts::default();
            batches.seen();
        }
        private = settings.notify_private;
        if batch.history || cleared {
            reconcile_actions(&this, &mut actions, storage.as_ref(), false, cleared);
        }
        let mut reconcile = batch.reconcile;
        let mut events = batch.events.into_iter().peekable();
        while let Some(event) = events.next() {
            if let Input::InView(visible) = event {
                looking = visible;
            }
            if looking {
                batches.seen();
            }
            let notify = |note| {
                let note = if settings.notify_private {
                    alerts::private(note)
                } else {
                    note
                };
                this.platform.notify(note);
            };
            // Nobody asked for it on Waft's screens, so they don't show it either.
            let say = |id: &TransferId, to, content, queued, by_app| {
                if settings.notifications {
                    let id = id.clone();
                    notify(Notification::Sending {
                        id,
                        to,
                        content,
                        queued,
                        by_app,
                    });
                }
            };
            if let Input::Transfer(TransferEvent {
                id,
                change: TransferChange::Finished { .. },
            }) = &event
                && (announced.remove(id) || waiting.remove(id))
            {
                this.platform
                    .notify(Notification::OfferClosed { id: id.clone() });
            }
            let mut contact = None;
            let ended = match event {
                Input::Announced(id, by_app) => {
                    // Gone from here once it ended, which is said instead.
                    if let Some((_, content, to)) = running.get(&id) {
                        say(&id, to.clone(), content.clone(), false, by_app);
                        announced.insert(id);
                    }
                    None
                }
                Input::AnnouncedQueued(id, content, to, by_app) => {
                    say(&id, peer_of(&this, &[to]), content, true, by_app);
                    waiting.insert(id);
                    None
                }
                // The moment it asks, before a quick answer could take it away.
                Input::Offer(id, from, name) => {
                    let peer = this
                        .contacts
                        .get(&from)
                        .map(Into::into)
                        .unwrap_or_else(|| TransferPeer::stranger(name));
                    senders.entry(id).or_insert(peer);
                    None
                }
                Input::Reconcile | Input::InView(_) => {
                    reconcile = true;
                    None
                }
                Input::Started(id, direction, content, recipient) => {
                    let peer = recipient
                        .as_ref()
                        .and_then(|r| peer_of(&this, std::slice::from_ref(r)));
                    running.insert(id, (direction, content, peer));
                    None
                }
                Input::Transfer(TransferEvent { id, change }) => match change {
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
                            action: None,
                        }),
                    TransferChange::Finished { outcome } => {
                        let retried = lock(&this.transfers.retried).remove(&id);
                        let sender = senders.remove(&id);
                        running.remove(&id).and_then(|(direction, content, peer)| {
                            // The Outbox tries again by itself, and shows so;
                            // but it asks nobody twice.
                            if retried
                                && matches!(&outcome, TransferOutcome::Failed { error }
                                    if *error != CoreError::NoAnswer)
                            {
                                return None;
                            }
                            let row = this.history.get(&id);
                            let action = (this.history.origin(&id)).and_then(|row| row.action());
                            let peer = sender.or(peer);
                            if let Some([Recipient::Contact { id }]) =
                                row.as_ref().map(|r| r.recipients.as_slice())
                                && matches!(
                                    peer,
                                    Some(
                                        TransferPeer::Contact { .. }
                                            | TransferPeer::MyDevice { .. }
                                    )
                                )
                            {
                                contact = Some(id.clone());
                            }
                            match direction {
                                Direction::Receive => {
                                    receive_ended(row, id, peer, content, outcome)
                                }
                                Direction::Send => {
                                    send_ended(row, action, id, peer, content, outcome)
                                }
                            }
                        })
                    }
                    _ => None,
                },
            };
            // Questions are a live snapshot. Reading one on an old startup
            // event can show a later question before its view change. Wait for
            // the queue to catch up, but always withdraw an answered question
            // before its result replaces it under the same notification ID.
            if reconcile && (events.peek().is_none() || ended.is_some()) {
                let open = open_questions(&this, &senders);
                reconcile = events.peek().is_some();
                let place = if !settings.notifications
                    || (looking && this.platform.can_close_notifications())
                {
                    Place::AppOnly
                } else if looking || reconcile {
                    Place::AppOnlyKept
                } else {
                    Place::Notified
                };
                alerts.reconcile(open, place).into_iter().for_each(notify);
            }
            // In view, the screens say it.
            if let Some(note) = ended
                && settings.notifications
                && !looking
                && (!settings.notify_attention_only || alerts::needs_attention(&note))
            {
                // Remember the revision we actually sent. A confirmation
                // racing this post may already have changed History.
                let issued = match &note {
                    Notification::SendEnded {
                        id,
                        action: Some(action),
                        results,
                        ..
                    } => Some((id, (*action, results.clone()))),
                    Notification::TransferFailed {
                        id,
                        action: Some(action),
                        ..
                    } => this
                        .history
                        .origin(id)
                        .map(|row| (id, (*action, row.results.into_values().collect()))),
                    _ => None,
                };
                if let Some((id, state)) = issued {
                    actions.insert(id.clone(), Some(state));
                    save_actions(storage.as_ref(), &actions);
                }
                notify(grouped(&mut batches, contact.as_ref(), note));
            }
        }
        // On its way now, under a Transfer's own id, or cancelled.
        if !waiting.is_empty() {
            let entries = this.outbox.list();
            waiting.retain(|id| {
                let waits = entries.iter().any(|entry| {
                    entry.id.0 == id.0 && !matches!(entry.state, OutboxState::Delivering { .. })
                });
                if !waits {
                    let id = id.clone();
                    this.platform.notify(Notification::OfferClosed { id });
                }
                waits
            });
        }
        #[cfg(test)]
        for done in batch.waiters {
            let _ = done.send(());
        }
    }
}

/// `note` in the notification it shares with earlier ones, if any.
fn grouped(
    batches: &mut Batches,
    with: Option<&crate::ContactId>,
    mut note: Notification,
) -> Notification {
    let (id, alert, direction, already_here, content) = match &mut note {
        Notification::Received {
            id,
            alert,
            content,
            already_here,
            ..
        } => (id, alert, Direction::Receive, *already_here, content),
        Notification::Sent {
            id, alert, content, ..
        } => (id, alert, Direction::Send, false, content),
        _ => return note,
    };
    (*alert, *content) = batches.add(id, direction, with, already_here, content.clone());
    note
}

/// What a receive's end is announced as.
fn receive_ended(
    row: Option<HistoryEntry>,
    id: TransferId,
    from: Option<TransferPeer>,
    content: ContentSummary,
    outcome: TransferOutcome,
) -> Option<Notification> {
    match outcome {
        TransferOutcome::Completed => Some(Notification::Received {
            alert: id.clone(),
            id,
            saved: row.as_ref().is_some_and(|e| e.saved_to.is_some()),
            from,
            content,
            already_here: row.is_some_and(|e| e.already_here),
        }),
        TransferOutcome::Failed { error } => Some(Notification::TransferFailed {
            id,
            error: Some(error),
            peer: from,
            sending: false,
            action: None,
        }),
        _ => None,
    }
}

/// What a send's end is announced as, from each recipient's result in its
/// History row.
fn send_ended(
    row: Option<HistoryEntry>,
    action: Option<SendAction>,
    id: TransferId,
    to: Option<TransferPeer>,
    content: ContentSummary,
    outcome: TransferOutcome,
) -> Option<Notification> {
    if matches!(
        outcome,
        TransferOutcome::Cancelled | TransferOutcome::Expired | TransferOutcome::HeldExpired
    ) {
        return None;
    }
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
                id,
                error: Some(error),
                peer: to,
                sending: true,
                action,
            }
        }
        _ if all(Delivery::Delivered) => Notification::Sent {
            alert: id.clone(),
            id,
            to,
            content,
        },
        _ => Notification::SendEnded {
            id,
            to,
            content,
            results,
            action,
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
        (platform, core)
    }

    /// Acknowledge the whole batch, including closes and unexpected
    /// extras. An empty expectation waits on the same barrier.
    async fn settled(core: &Core, platform: &Recorder, count: usize) {
        tokio::time::timeout(
            Duration::from_secs(5),
            core.inner.events.notifications_settled(),
        )
        .await
        .unwrap();
        assert_eq!(platform.0.lock().unwrap().len(), count);
    }

    async fn assert_shown(core: &Core, platform: &Recorder, expected: &[Notification]) {
        settled(core, platform, expected.len()).await;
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
            question: question(id),
        }
    }

    fn question(id: &str) -> QuestionId {
        QuestionId(format!("question {id}"))
    }

    fn incoming(id: &str) -> Notification {
        Notification::IncomingOffer {
            id: TransferId(id.into()),
            question: question(id),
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
            question: question(id),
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
            question: question(id),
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
        let pair_request = |name: &str, incoming| PairRequest {
            id: crate::PairRequestId(name.into()),
            device_id: name.into(),
            name: name.into(),
            photo: None,
            code: None,
            via_link: false,
            incoming,
        };
        let questions = |change: fn(&mut Questions)| core.inner.events.questions_change(change);
        questions(|q| q.offers.push(offer("offer")));
        settled(&core, &platform, 1).await;
        questions(|q| q.offers[0].declined = true);
        settled(&core, &platform, 2).await;
        core.inner.events.questions_change(|q| {
            q.pair_requests = vec![pair_request("Bravo", true), pair_request("Mine", false)];
        });
        settled(&core, &platform, 3).await;
        // The offer and the pair request were answered.
        questions(|q| *q = Questions::default());
        settled(&core, &platform, 5).await;
        // A send keeps what it sent: without it, nothing can be offered.
        let again = vec![crate::SendItem {
            name: "a.txt".into(),
            size: 1,
            files: None,
            source: crate::ItemSource::Text { text: "a".into() },
        }];
        (core.inner.history).remember_sources(&TransferId("bad".into()), again);
        for event in [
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
            &core,
            &platform,
            &[
                incoming("offer"),
                Notification::OfferDeclined {
                    id: TransferId("offer".into()),
                    question: question("offer"),
                },
                Notification::PairRequest {
                    id: bravo.clone(),
                    name: "Bravo".into(),
                },
                closed("offer"),
                Notification::PairClosed { id: bravo },
                Notification::Received {
                    id: TransferId("in".into()),
                    alert: TransferId("in".into()),
                    saved: false,
                    from: None,
                    content: two_documents(),
                    already_here: false,
                },
                Notification::Sent {
                    id: TransferId("out".into()),
                    alert: TransferId("out".into()),
                    to: None,
                    content: two_documents(),
                },
                Notification::TransferFailed {
                    id: TransferId("bad".into()),
                    error: Some(error),
                    peer: None,
                    sending: true,
                    action: Some(SendAction::RetryFailed),
                },
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn an_announced_send_is_said_only_while_it_runs() {
        let (platform, core) = start().await;
        let announce = |id: &str| {
            let id = TransferId(id.into());
            core.inner.events.announce(Input::Announced(id, false));
        };
        let sending = |id: &str, content, queued| Notification::Sending {
            id: TransferId(id.into()),
            to: None,
            content,
            queued,
            by_app: queued,
        };
        let emit = |event: CoreEvent| {
            if let CoreEvent::Transfer(event) = &event {
                core.inner.history.record(event);
            }
            core.inner.events.emit(event);
        };
        // Over before it could be said: its end is all there is to say.
        emit(started("quick", Direction::Send));
        emit(finished("quick", TransferOutcome::Cancelled));
        announce("quick");
        emit(started("stop", Direction::Send));
        announce("stop");
        // A cancel has no notification of its own, so this one goes.
        emit(finished("stop", TransferOutcome::Cancelled));
        core.inner.events.announce(Input::AnnouncedQueued(
            TransferId("later".into()),
            two_documents(),
            Recipient::Link,
            true,
        ));
        assert_shown(
            &core,
            &platform,
            &[
                sending("stop", two_documents(), false),
                closed("stop"),
                sending("later", two_documents(), true),
                // The Outbox has no such entry (any more).
                closed("later"),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn an_announced_send_that_waits_is_said_until_it_stops_waiting() {
        let phone = "a".repeat(64);
        let storage = MemoryStorage::default();
        let contacts = serde_json::json!([{
            "id": phone, "name": "Phone", "kind": "myDevice", "blocked": false,
            "pairedAtMs": 1, "online": false,
        }]);
        storage.save("contacts", &contacts.to_string()).unwrap();
        let platform = Arc::new(Recorder::default());
        let core = Core::start(platform.clone(), Arc::new(storage))
            .await
            .unwrap();
        let items = vec![crate::SendItem {
            name: "Text.txt".into(),
            size: 2,
            files: None,
            source: crate::ItemSource::Text { text: "hi".into() },
        }];
        let sent = core
            .send_announced(items, crate::ContactId(phone), false)
            .await
            .unwrap();
        settled(&core, &platform, 1).await;
        core.cancel_outbox(&sent.queued[0].id).unwrap();
        settled(&core, &platform, 2).await;
        let shown = platform.0.lock().unwrap();
        assert!(matches!(
            shown[0],
            Notification::Sending { queued: true, .. }
        ));
        assert_eq!(shown[1], closed(&sent.queued[0].id.0));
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
        ] {
            core.inner.events.emit(event);
        }
        let events = &core.inner.events;
        events.questions_change(|q| q.offers.push(offer("after")));
        let used = Notification::SendEnded {
            id: TransferId("used".into()),
            to: None,
            content: two_documents(),
            results: vec![Delivery::Served.into()],
            action: None,
        };
        assert_shown(&core, &platform, &[used, incoming("after")]).await;
    }

    #[tokio::test]
    async fn an_accepted_offer_goes_before_its_receive_ends() {
        let (platform, core) = start().await;
        let events = &core.inner.events;
        events.questions_change(|q| q.offers.push(offer("in")));
        settled(&core, &platform, 1).await;
        events.emit(started("in", Direction::Receive));
        // Accepted: the offer leaves the questions while the receive runs.
        events.questions_change(|q| q.offers.clear());
        assert_shown(&core, &platform, &[incoming("in"), closed("in")]).await;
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
                app: None,
            }),
            ..offer("folder")
        };
        events.questions_change(|q| q.offers = vec![held]);
        settled(&core, &platform, 1).await;
        // Left for the phone: not "Declined", nothing to undo.
        events.questions_change(|q| q.offers[0].declined = true);
        settled(&core, &platform, 2).await;
        events.questions_change(|q| q.offers = vec![folder.clone()]);
        events.emit(CoreEvent::IncomingOffer(folder));
        settled(&core, &platform, 3).await;
        // Accepted, and a Nearby sender keeps its name in the conflict question.
        events.questions_change(|q| q.offers.clear());
        settled(&core, &platform, 4).await;
        events.questions_change(|q| q.conflicts = vec![conflict("folder")]);
        assert_shown(
            &core,
            &platform,
            &[
                Notification::IncomingOffer {
                    id: TransferId("held".into()),
                    question: question("held"),
                    from: TransferPeer::Stranger { name: None },
                    content: ContentSummary::files(0),
                    instead_of: Some("Phone".into()),
                    drop_folder: None,
                },
                closed("held"),
                Notification::IncomingOffer {
                    id: TransferId("folder".into()),
                    question: question("folder"),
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
    async fn switching_views_before_the_first_poll_preserves_which_end_was_visible() {
        let (platform, core) = start().await;
        for (id, visible) in [("seen", true), ("away", false)] {
            core.set_in_view(visible);
            for event in [
                started(id, Direction::Receive),
                finished(id, TransferOutcome::Completed),
            ] {
                core.inner.transfers.emit(transfer(event));
            }
        }
        core.set_in_view(true);
        assert_shown(
            &core,
            &platform,
            &[Notification::Received {
                id: TransferId("away".into()),
                alert: TransferId("away".into()),
                saved: false,
                from: None,
                content: two_documents(),
                already_here: false,
            }],
        )
        .await;
    }

    #[tokio::test]
    async fn a_result_replaces_its_question_before_the_next_offer() {
        let (platform, core) = start().await;
        let events = &core.inner.events;
        events.questions_change(|q| q.offers.push(offer("in")));
        settled(&core, &platform, 1).await;
        for event in [
            started("in", Direction::Receive),
            finished("in", TransferOutcome::Completed),
        ] {
            core.inner.transfers.emit(transfer(event));
        }
        events.questions_change(|q| q.offers.push(offer("next")));
        assert_shown(
            &core,
            &platform,
            &[
                incoming("in"),
                closed("in"),
                Notification::Received {
                    id: TransferId("in".into()),
                    alert: TransferId("in".into()),
                    saved: false,
                    from: None,
                    content: two_documents(),
                    already_here: false,
                },
                incoming("next"),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn a_held_delivery_notifies_once_but_a_cancelled_entry_stays_quiet() {
        let (platform, core) = start().await;
        for (id, outcome) in [
            ("cancel", TransferOutcome::Cancelled),
            ("sent", TransferOutcome::Completed),
        ] {
            core.inner.record_held_end(
                crate::OutboxId(id.into()),
                id.into(),
                vec![crate::SendItem {
                    name: "photo.jpg".into(),
                    size: 10,
                    files: None,
                    source: crate::ItemSource::Path {
                        path: "photo.jpg".into(),
                    },
                }],
                Recipient::Contact {
                    id: ContactId("peer".into()),
                },
                true,
                outcome,
            );
        }
        let id = TransferId("sent".into());
        assert_shown(
            &core,
            &platform,
            &[Notification::Sent {
                id: id.clone(),
                alert: id,
                to: None,
                content: ContentSummary {
                    kind: ContentKind::Photo,
                    count: 1,
                    size: 10,
                    names: vec!["photo.jpg".into()],
                },
            }],
        )
        .await;
    }

    #[tokio::test]
    async fn a_finish_survives_a_full_broadcast_before_the_first_poll() {
        let (platform, core) = start().await;
        let failed = TransferOutcome::Failed {
            error: CoreError::Busy,
        };
        let events = &core.inner.events;
        events.emit(started("cut", Direction::Receive));
        events.emit(finished("cut", failed.clone()));
        for _ in 0..300 {
            events.emit(CoreEvent::Transfers(Vec::new()));
        }
        events.emit(finished("cut", failed));
        assert_shown(
            &core,
            &platform,
            &[Notification::TransferFailed {
                id: TransferId("cut".into()),
                error: Some(CoreError::Busy),
                peer: None,
                sending: false,
                action: None,
            }],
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
        assert_shown(
            &core,
            &platform,
            &[
                incoming("offer"),
                asked("in", None, ContentSummary::files(1)),
            ],
        )
        .await;
        // Answered, then more events than the channel holds, so the task
        // would miss the change itself on the UI broadcast.
        events.questions_change(|q| *q = Questions::default());
        for _ in 0..300 {
            events.emit(started("busy", Direction::Send));
        }
        assert_shown(
            &core,
            &platform,
            &[
                incoming("offer"),
                asked("in", None, ContentSummary::files(1)),
                closed("offer"),
                closed("in"),
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn a_conflict_question_shows_until_it_goes() {
        let (platform, core) = start().await;
        let events = &core.inner.events;
        core.inner
            .transfers
            .emit(transfer(started("in", Direction::Receive)));
        // Asked once, however often the questions change while it waits.
        events.questions_change(|q| q.conflicts.push(conflict("in")));
        settled(&core, &platform, 1).await;
        events.emit(CoreEvent::Questions(core.questions()));
        events.questions_change(|q| *q = Questions::default());
        assert_shown(
            &core,
            &platform,
            &[asked("in", None, two_documents()), closed("in")],
        )
        .await;
    }

    fn transfer(event: CoreEvent) -> TransferEvent {
        match event {
            CoreEvent::Transfer(event) => event,
            other => panic!("not a transfer: {other:?}"),
        }
    }

    fn patch(core: &Core, patch: crate::SettingsPatch) {
        core.patch_settings(patch).unwrap();
    }

    #[tokio::test]
    async fn minimizing_with_an_open_question_shows_one_alert() {
        let (platform, core) = start().await;
        core.set_in_view(true);
        core.inner.events.questions_change(|q| {
            q.offers.push(offer("offer"));
            q.conflicts.push(conflict("in"));
        });
        // A send that ends in view is on the screen already.
        for event in [
            started("out", Direction::Send),
            finished("out", TransferOutcome::Completed),
        ] {
            core.inner.transfers.emit(transfer(event));
        }
        assert_shown(&core, &platform, &[]).await;
        let conflict = || asked("in", None, ContentSummary::files(1));
        core.set_in_view(false);
        let mut expected = vec![incoming("offer"), conflict()];
        assert_shown(&core, &platform, &expected).await;
        // Focus again: they go, and the next time out shows what is still open.
        core.set_in_view(true);
        expected.extend([closed("offer"), closed("in")]);
        assert_shown(&core, &platform, &expected).await;
        core.inner.events.questions_change(|q| q.offers.clear());
        core.set_in_view(false);
        expected.push(conflict());
        assert_shown(&core, &platform, &expected).await;
    }

    #[tokio::test]
    async fn needs_attention_and_off_keep_quiet_about_what_went_well() {
        let (platform, core) = start().await;
        let run = |id: &str, outcome| {
            (core.inner.transfers).emit(transfer(started(id, Direction::Receive)));
            core.inner.transfers.emit(transfer(finished(id, outcome)));
        };
        let failed = || TransferOutcome::Failed {
            error: CoreError::Busy,
        };
        let alert = |id: &str| Notification::TransferFailed {
            id: TransferId(id.into()),
            error: Some(CoreError::Busy),
            peer: None,
            sending: false,
            action: None,
        };
        let attention = crate::SettingsPatch {
            notify_attention_only: Some(true),
            ..Default::default()
        };
        patch(&core, attention);
        run("fine", TransferOutcome::Completed);
        run("bad", failed());
        settled(&core, &platform, 1).await;
        core.inner
            .events
            .questions_change(|q| q.offers.push(offer("offer")));
        let mut expected = vec![alert("bad"), incoming("offer")];
        assert_shown(&core, &platform, &expected).await;
        // Off takes the open one away and shows nothing more.
        let off = crate::SettingsPatch {
            notifications: Some(false),
            ..Default::default()
        };
        patch(&core, off);
        run("late", failed());
        expected.push(closed("offer"));
        assert_shown(&core, &platform, &expected).await;
    }

    #[tokio::test]
    async fn a_my_device_request_waits_for_people_and_closes_when_blocked() {
        let (platform, core) = start().await;
        let id = ContactId("peer".into());
        let mut contact = crate::Contact::new(id.clone(), "Laptop", crate::DeviceKind::Computer);
        contact.my_device_request = Some(crate::MyDeviceRequest::Sent);
        core.inner.contacts.upsert(contact.clone()).unwrap();
        assert_shown(&core, &platform, &[]).await;
        contact.my_device_request = Some(crate::MyDeviceRequest::Received);
        core.inner.contacts.upsert(contact).unwrap();
        let ask = |name: &str| Notification::MyDeviceRequest {
            id: id.clone(),
            name: name.into(),
        };
        let close = Notification::MyDeviceClosed { id: id.clone() };
        settled(&core, &platform, 1).await;
        core.inner.events.emit(CoreEvent::Contacts(core.contacts()));
        core.set_in_view(true);
        settled(&core, &platform, 2).await;
        patch(
            &core,
            crate::SettingsPatch {
                notify_private: Some(true),
                ..Default::default()
            },
        );
        core.set_in_view(false);
        settled(&core, &platform, 4).await;
        core.inner.contacts.set_blocked(&id, true).unwrap();
        assert_shown(
            &core,
            &platform,
            &[
                ask("Laptop"),
                close.clone(),
                Notification::Clear,
                ask(""),
                close,
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn a_failed_automatic_retry_alerts_nobody() {
        let (platform, core) = start().await;
        let id = TransferId("retry".into());
        lock(&core.inner.transfers.retried).insert(id);
        let failed = TransferOutcome::Failed {
            error: CoreError::Busy,
        };
        for event in [started("retry", Direction::Send), finished("retry", failed)] {
            core.inner.transfers.emit(transfer(event));
        }
        assert_shown(&core, &platform, &[]).await;
        // It is in History all the same.
        assert_eq!(core.history().len(), 1);
    }

    #[tokio::test]
    async fn one_progress_bar_tracks_the_running_set_and_hides_details_when_quiet() {
        let (_, core) = start().await;
        let emit = |event| core.inner.transfers.emit(transfer(event));
        emit(started("out", Direction::Send));
        let single = core.running_summary().unwrap();
        assert_eq!(single.content, Some(two_documents()));
        emit(started("in", Direction::Receive));
        let both = core.running_summary().unwrap();
        assert_eq!(both.direction, None);
        assert_eq!(both.content, None);
        assert_eq!(both.total, 2 * single.total);
        emit(finished("in", TransferOutcome::Cancelled));
        assert_eq!(core.running_summary(), Some(single));
        for notifications in [true, false] {
            patch(
                &core,
                crate::SettingsPatch {
                    notifications: Some(notifications),
                    notify_attention_only: Some(notifications),
                    ..Default::default()
                },
            );
            let quiet = core.running_summary().unwrap();
            assert_eq!((quiet.peer, quiet.content), (None, None));
        }
        emit(finished("out", TransferOutcome::Cancelled));
        assert_eq!(core.running_summary(), None);
    }

    #[tokio::test]
    async fn private_wording_reaches_every_shell() {
        let (platform, core) = start().await;
        let private = crate::SettingsPatch {
            notify_private: Some(true),
            ..Default::default()
        };
        patch(&core, private);
        (core.inner.transfers).emit(transfer(started("in", Direction::Receive)));
        let running = core.running_summary().unwrap();
        assert!(running.content.unwrap().names.is_empty());
        core.inner
            .events
            .questions_change(|q| q.conflicts.push(conflict("in")));
        let content = ContentSummary {
            names: vec![],
            ..two_documents()
        };
        assert_shown(
            &core,
            &platform,
            &[
                Notification::Clear,
                Notification::ReceiveConflict {
                    id: TransferId("in".into()),
                    question: question("in"),
                    from: None,
                    content,
                    names: vec![String::new()],
                },
            ],
        )
        .await;
    }

    #[tokio::test]
    async fn hiding_names_withdraws_an_already_posted_result() {
        let (platform, core) = start().await;
        for event in [
            started("private", Direction::Receive),
            finished("private", TransferOutcome::Completed),
        ] {
            core.inner.transfers.emit(transfer(event));
        }
        settled(&core, &platform, 1).await;
        patch(
            &core,
            crate::SettingsPatch {
                notify_private: Some(true),
                ..Default::default()
            },
        );
        settled(&core, &platform, 2).await;
        assert_eq!(
            platform.0.lock().unwrap().last(),
            Some(&Notification::Clear)
        );
    }

    #[tokio::test]
    async fn confirmation_retires_check_delivery() {
        check_confirmation(false).await;
    }

    #[tokio::test]
    async fn confirmation_after_restart_retires_the_previous_runs_alert() {
        check_confirmation(true).await;
    }

    async fn check_confirmation(restart: bool) {
        let platform = Arc::new(Recorder::default());
        let storage = Arc::new(MemoryStorage::default());
        let mut core = Core::start(platform.clone(), storage.clone())
            .await
            .unwrap();
        let id = TransferId("check".into());
        let to = Recipient::Contact {
            id: ContactId("peer".into()),
        };
        for event in [
            started("check", Direction::Send),
            CoreEvent::Transfer(TransferEvent {
                id: id.clone(),
                change: TransferChange::Recipient {
                    recipient: to.clone(),
                    state: RecipientState::Failed {
                        error: CoreError::Unconfirmed,
                    },
                },
            }),
            finished("check", TransferOutcome::Completed),
        ] {
            core.inner.transfers.emit(transfer(event));
        }
        settled(&core, &platform, 1).await;
        assert!(matches!(
            platform.0.lock().unwrap()[0],
            Notification::SendEnded {
                action: Some(SendAction::Check),
                ..
            }
        ));
        if restart {
            core.shutdown().await;
            core = Core::start(platform.clone(), storage).await.unwrap();
            settled(&core, &platform, 2).await;
            let notes = platform.0.lock().unwrap();
            assert_eq!(notes[1], notes[0]);
        }
        core.inner
            .history
            .confirm(&id, &to, Delivery::Delivered.into(), None)
            .unwrap();
        settled(&core, &platform, if restart { 3 } else { 2 }).await;
        assert_eq!(platform.0.lock().unwrap().last(), Some(&closed("check")));
    }

    #[test]
    fn repeated_snapshot_signals_have_one_pending_read() {
        let mut events = crate::event::EventBus::new();
        let queue = events.notifications();
        for _ in 0..10_000 {
            events.emit(CoreEvent::Contacts(vec![]));
        }
        assert_eq!(queue.pending(), 1);
    }

    #[test]
    fn a_batch_names_the_file_its_button_opens() {
        let mut earlier = two_documents();
        let mut latest = two_documents();
        latest.names = vec!["second.pdf".into()];
        earlier.add(&latest);
        assert_eq!(earlier.names, latest.names);
    }

    #[tokio::test]
    async fn a_failed_localsend_has_no_send_again_action() {
        let (platform, core) = start().await;
        let mut start = transfer(started("local", Direction::Send));
        if let TransferChange::Started { recipients, .. } = &mut start.change {
            *recipients = vec![Recipient::Nearby {
                device_id: "localsend:peer".into(),
            }];
        }
        core.inner.transfers.emit(start);
        core.inner.transfers.emit(transfer(finished(
            "local",
            TransferOutcome::Failed {
                error: CoreError::Busy,
            },
        )));
        settled(&core, &platform, 1).await;
        assert!(matches!(
            platform.0.lock().unwrap()[0],
            Notification::TransferFailed {
                sending: true,
                action: None,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn startup_retries_an_interrupted_privacy_clear() {
        let storage = Arc::new(MemoryStorage::default());
        let core = Core::start(Arc::new(Recorder::default()), storage.clone())
            .await
            .unwrap();
        patch(
            &core,
            crate::SettingsPatch {
                notify_private: Some(true),
                ..Default::default()
            },
        );
        core.shutdown().await;
        let platform = Arc::new(Recorder::default());
        let restarted = Core::start(platform.clone(), storage).await.unwrap();
        assert_shown(&restarted, &platform, &[Notification::Clear]).await;
    }

    async fn confirm_first_of_two(core: &Core, platform: &Recorder) -> (TransferId, Recipient) {
        let id = TransferId("group".into());
        let to = ["sam", "lee"].map(|name| Recipient::Contact {
            id: ContactId(name.into()),
        });
        let mut start = transfer(started("group", Direction::Send));
        if let TransferChange::Started { recipients, .. } = &mut start.change {
            *recipients = to.to_vec();
        }
        core.inner.transfers.emit(start);
        for recipient in &to {
            core.inner.transfers.emit(TransferEvent {
                id: id.clone(),
                change: TransferChange::Recipient {
                    recipient: recipient.clone(),
                    state: RecipientState::Failed {
                        error: CoreError::Unconfirmed,
                    },
                },
            });
        }
        core.inner
            .transfers
            .emit(transfer(finished("group", TransferOutcome::Completed)));
        settled(core, platform, 1).await;
        core.inner
            .history
            .confirm(&id, &to[0], Delivery::Delivered.into(), None)
            .unwrap();
        settled(core, platform, 2).await;
        assert!(matches!(
            &platform.0.lock().unwrap()[1],
            Notification::SendEnded { id: shown, results, action: Some(SendAction::Check), .. }
            if *shown == id && results.contains(&Delivery::Delivered.into())
                && results.contains(&Delivery::Unconfirmed.into())
        ));
        (id, to[1].clone())
    }

    #[tokio::test]
    async fn one_confirmation_updates_the_same_alert_until_everyone_is_done() {
        let (platform, core) = start().await;
        let (id, remaining) = confirm_first_of_two(&core, &platform).await;
        core.inner
            .history
            .confirm(&id, &remaining, Delivery::Delivered.into(), None)
            .unwrap();
        settled(&core, &platform, 3).await;
        assert_eq!(platform.0.lock().unwrap()[2], closed("group"));
    }

    #[tokio::test]
    async fn startup_reposts_a_partial_confirmation_lost_in_the_phone_queue() {
        let storage = Arc::new(MemoryStorage::default());
        let platform = Arc::new(Recorder::default());
        let core = Core::start(platform.clone(), storage.clone())
            .await
            .unwrap();
        let (id, _) = confirm_first_of_two(&core, &platform).await;
        // The first alert was tapped. Android accepted the correction,
        // but the process died before the next posting slot.
        let queued = platform.0.lock().unwrap()[1].clone();
        core.shutdown().await;
        let restarted = Arc::new(Recorder::default());
        let core = Core::start(restarted.clone(), storage).await.unwrap();
        assert_eq!(
            core.inner.history.origin(&id).unwrap().action(),
            Some(SendAction::Check)
        );
        assert_shown(&core, &restarted, &[queued]).await;
    }

    #[tokio::test]
    async fn privacy_clear_precedes_all_sixteen_redacted_results() {
        let (platform, core) = start().await;
        for n in 0..16 {
            let key = format!("check{n}");
            for event in [
                started(&key, Direction::Send),
                CoreEvent::Transfer(TransferEvent {
                    id: TransferId(key.clone()),
                    change: TransferChange::Recipient {
                        recipient: Recipient::Contact {
                            id: ContactId("peer".into()),
                        },
                        state: RecipientState::Failed {
                            error: CoreError::Unconfirmed,
                        },
                    },
                }),
                finished(&key, TransferOutcome::Completed),
            ] {
                core.inner.transfers.emit(transfer(event));
            }
        }
        settled(&core, &platform, 16).await;
        patch(
            &core,
            crate::SettingsPatch {
                notify_private: Some(true),
                ..Default::default()
            },
        );
        settled(&core, &platform, 33).await;
        let notes = platform.0.lock().unwrap();
        assert_eq!(notes[16], Notification::Clear);
        for note in &notes[17..] {
            assert!(
                matches!(note, Notification::SendEnded {content, ..} if content.names.is_empty())
            );
        }
    }

    #[tokio::test]
    async fn startup_retires_an_alert_if_confirmation_was_saved_before_cleanup() {
        let storage = Arc::new(MemoryStorage::default());
        let platform = Arc::new(Recorder::default());
        let core = Core::start(platform.clone(), storage.clone())
            .await
            .unwrap();
        let id = TransferId("old".into());
        let recipient = Recipient::Contact {
            id: ContactId("peer".into()),
        };
        core.inner
            .transfers
            .emit(transfer(started("old", Direction::Send)));
        core.inner.transfers.emit(TransferEvent {
            id: id.clone(),
            change: TransferChange::Recipient {
                recipient: recipient.clone(),
                state: RecipientState::Failed {
                    error: CoreError::Unconfirmed,
                },
            },
        });
        core.inner
            .transfers
            .emit(transfer(finished("old", TransferOutcome::Completed)));
        settled(&core, &platform, 1).await;
        core.shutdown().await;
        // Persist the correction without a live worker to close the OS notice.
        let history = crate::history::History::load(storage.clone(), crate::event::EventBus::new());
        history
            .confirm(&id, &recipient, Delivery::Delivered.into(), None)
            .unwrap();
        let restarted = Arc::new(Recorder::default());
        let core = Core::start(restarted.clone(), storage).await.unwrap();
        assert_shown(&core, &restarted, &[closed("old")]).await;
    }
}
