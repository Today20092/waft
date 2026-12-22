//! Which notifications are up, and what to show or take away next. Pure: the
//! loop in `notify` reads the core's state and hands the result to the platform.

use super::summary::ContentSummary;
use crate::ContactId;
use crate::pairing::PairRequestId;
use crate::platform::Notification;
use crate::transfer::{Direction, QuestionId, TransferId};

/// What a question's notification is filed under: one each, replaced in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Key {
    Transfer(TransferId),
    Pair(PairRequestId),
    MyDevice(crate::ContactId),
}

/// A question waiting for the user, and the notification that asks it.
pub(super) struct Question {
    pub(super) key: Key,
    pub(super) question: QuestionId,
    /// Declined and waiting out its undo window: answered, so it only turns
    /// a notification already shown into "Declined · Undo".
    pub(super) declined: bool,
    pub(super) note: Notification,
}

/// Where the open questions belong now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// Waft is away: each has one notification.
    Notified,
    /// Waft is in view and asks them itself, or notifications are off.
    AppOnly,
    /// As `AppOnly`, where a notification can't be taken away: what is up
    /// stays counted, so leaving the app doesn't show it twice.
    AppOnlyKept,
}

/// The questions with a notification up, each as it was shown.
#[derive(Default)]
pub(super) struct Alerts(Vec<(Key, QuestionId, bool)>);

impl Alerts {
    /// What to show and take away so the notifications match `open`.
    pub(super) fn reconcile(&mut self, open: Vec<Question>, place: Place) -> Vec<Notification> {
        let mut notes = Vec::new();
        self.0.retain(|(key, ..)| {
            let stays = place != Place::AppOnly && open.iter().any(|q| q.key == *key);
            if !stays {
                notes.push(match key {
                    Key::Transfer(id) => Notification::OfferClosed { id: id.clone() },
                    Key::MyDevice(id) => Notification::MyDeviceClosed { id: id.clone() },
                    Key::Pair(id) => Notification::PairClosed { id: id.clone() },
                });
            }
            stays
        });
        if place != Place::Notified {
            return notes;
        }
        for q in open {
            match self.0.iter_mut().find(|(key, ..)| *key == q.key) {
                Some((_, question, declined)) => {
                    if (&*question, *declined) == (&q.question, q.declined) {
                        continue;
                    }
                    (*question, *declined) = (q.question, q.declined);
                }
                None if q.declined => continue,
                None => self.0.push((q.key, q.question, q.declined)),
            }
            notes.push(q.note);
        }
        notes
    }
}

/// Finished transfers notified since Waft was last in view: a folder syncing
/// file by file grows one notification instead of adding one per file.
#[derive(Default)]
pub(super) struct Batches(Vec<Batch>);

struct Batch {
    direction: Direction,
    with: ContactId,
    already_here: bool,
    alert: TransferId,
    content: ContentSummary,
}

impl Batches {
    /// Adds transfer `id` and returns the notification it belongs to and all
    /// that one now sums up. Strangers and links stay apart: two of them may
    /// share a name.
    pub(super) fn add(
        &mut self,
        id: &TransferId,
        direction: Direction,
        with: Option<&ContactId>,
        already_here: bool,
        content: ContentSummary,
    ) -> (TransferId, ContentSummary) {
        let Some(with) = with else {
            return (id.clone(), content);
        };
        let same = |b: &&mut Batch| {
            (b.direction, &b.with, b.already_here) == (direction, with, already_here)
        };
        if let Some(batch) = self.0.iter_mut().find(same) {
            batch.content.add(&content);
            return (batch.alert.clone(), batch.content.clone());
        }
        self.0.push(Batch {
            direction,
            with: with.clone(),
            already_here,
            alert: id.clone(),
            content: content.clone(),
        });
        (id.clone(), content)
    }

    /// The user is looking at Waft: what comes later is news again.
    pub(super) fn seen(&mut self) {
        self.0.clear();
    }
}

/// `note` without what "Needs attention" leaves out: transfers that went well,
/// or are still on their way.
pub(super) fn needs_attention(note: &Notification) -> bool {
    match note {
        Notification::Received { .. } | Notification::Sent { .. } => false,
        Notification::SendEnded { results, .. } => results.iter().any(|r| r.delivery.missed()),
        _ => true,
    }
}

/// `note` naming no person, device, file or text.
pub(super) fn private(mut note: Notification) -> Notification {
    let (peer, content) = match &mut note {
        Notification::IncomingOffer {
            from,
            content,
            instead_of,
            drop_folder,
            ..
        } => {
            for name in [instead_of, drop_folder].into_iter().flatten() {
                name.clear();
            }
            (Some(from), Some(content))
        }
        Notification::ReceiveConflict {
            from,
            content,
            names,
            ..
        } => {
            names.iter_mut().for_each(String::clear);
            (from.as_mut(), Some(content))
        }
        Notification::PairRequest { name, .. } | Notification::MyDeviceRequest { name, .. } => {
            name.clear();
            (None, None)
        }
        Notification::Received { from, content, .. } => (from.as_mut(), Some(content)),
        Notification::Sending { to, content, .. }
        | Notification::Sent { to, content, .. }
        | Notification::SendEnded { to, content, .. } => (to.as_mut(), Some(content)),
        Notification::TransferFailed { error, peer, .. } => {
            *error = None;
            (peer.as_mut(), None)
        }
        Notification::Clear
        | Notification::OfferDeclined { .. }
        | Notification::OfferClosed { .. }
        | Notification::MyDeviceClosed { .. }
        | Notification::PairClosed { .. } => (None, None),
    };
    if let Some(peer) = peer {
        peer.hide();
    }
    if let Some(content) = content {
        content.names.clear();
    }
    note
}

#[cfg(test)]
mod tests {
    use super::super::summary::{ContentKind, TransferPeer};
    use super::*;
    use crate::CoreError;

    fn id(id: &str) -> TransferId {
        TransferId(id.into())
    }

    fn laptop() -> Option<TransferPeer> {
        Some(TransferPeer::MyDevice {
            name: "Laptop".into(),
        })
    }

    fn files(count: u32) -> ContentSummary {
        ContentSummary {
            names: vec!["secret.txt".into()],
            size: 10,
            ..ContentSummary::files(count)
        }
    }

    fn conflict(transfer: &str, question: &str) -> Question {
        Question {
            key: Key::Transfer(id(transfer)),
            question: QuestionId(question.into()),
            declined: false,
            note: Notification::ReceiveConflict {
                id: id(transfer),
                question: QuestionId(question.into()),
                from: laptop(),
                content: files(1),
                names: vec!["secret.txt".into()],
            },
        }
    }

    fn declined(transfer: &str, question: &str) -> Question {
        Question {
            declined: true,
            note: Notification::OfferDeclined {
                id: id(transfer),
                question: QuestionId(question.into()),
            },
            ..conflict(transfer, question)
        }
    }

    fn closed(transfer: &str) -> Notification {
        Notification::OfferClosed { id: id(transfer) }
    }

    #[test]
    fn a_question_asked_in_view_gets_one_alert_each_time_the_app_is_left() {
        let mut alerts = Alerts::default();
        let asked = || vec![conflict("t", "q")];
        // Asked while Waft is in view: its own sheet is enough.
        assert_eq!(alerts.reconcile(asked(), Place::AppOnly), vec![]);
        // Left unanswered: one alert, however often anything else changes.
        let note = conflict("t", "q").note;
        let shown = alerts.reconcile(asked(), Place::Notified);
        assert_eq!(shown, vec![note.clone()]);
        assert_eq!(alerts.reconcile(asked(), Place::Notified), vec![]);
        // Back in view it goes, so leaving again shows one, not two.
        let back = alerts.reconcile(asked(), Place::AppOnly);
        assert_eq!(back, vec![closed("t")]);
        assert_eq!(alerts.reconcile(asked(), Place::Notified), vec![note]);
        // Answered.
        assert_eq!(alerts.reconcile(vec![], Place::Notified), vec![closed("t")]);
        assert_eq!(alerts.reconcile(vec![], Place::Notified), vec![]);
    }

    #[test]
    fn an_alert_that_cant_be_taken_away_shows_once() {
        let mut alerts = Alerts::default();
        let asked = || vec![conflict("t", "q")];
        assert_eq!(alerts.reconcile(asked(), Place::Notified).len(), 1);
        assert_eq!(alerts.reconcile(asked(), Place::AppOnlyKept), vec![]);
        assert_eq!(alerts.reconcile(asked(), Place::Notified), vec![]);
        // The transfer's next question is another one.
        let next = alerts.reconcile(vec![conflict("t", "q2")], Place::Notified);
        assert_eq!(next, vec![conflict("t", "q2").note]);
    }

    #[test]
    fn two_transfers_questions_keep_their_own_alerts() {
        let mut alerts = Alerts::default();
        let both = vec![conflict("a", "qa"), conflict("b", "qb")];
        assert_eq!(alerts.reconcile(both, Place::Notified).len(), 2);
        let left = alerts.reconcile(vec![conflict("b", "qb")], Place::Notified);
        assert_eq!(left, vec![closed("a")]);
    }

    #[test]
    fn a_decline_only_changes_an_alert_already_up() {
        let mut alerts = Alerts::default();
        // Declined in the app, then left within the undo window: nothing to ask.
        let away = alerts.reconcile(vec![declined("t", "q")], Place::Notified);
        assert_eq!(away, vec![]);
        alerts.reconcile(vec![conflict("t", "q")], Place::Notified);
        let undo = alerts.reconcile(vec![declined("t", "q")], Place::Notified);
        assert_eq!(undo, vec![declined("t", "q").note]);
        // Undone: asked again.
        let again = alerts.reconcile(vec![conflict("t", "q")], Place::Notified);
        assert_eq!(again, vec![conflict("t", "q").note]);
    }

    #[test]
    fn transfers_with_one_device_grow_one_notification_until_seen() {
        let mut batches = Batches::default();
        let first = ContactId("first".into());
        let second = ContactId("second".into());
        let mut got = |t: &str, with: Option<&ContactId>, n| {
            let (alert, sum) = batches.add(&id(t), Direction::Receive, with, false, files(n));
            (alert.0, sum.count, sum.size)
        };
        assert_eq!(got("a", Some(&first), 1), ("a".into(), 1, 10));
        assert_eq!(got("b", Some(&first), 2), ("a".into(), 3, 20));
        // Another contact with the same name still has another id.
        assert_eq!(got("c", Some(&second), 1), ("c".into(), 1, 10));
        assert_eq!(got("d", None, 1), ("d".into(), 1, 10));
        assert_eq!(got("e", None, 1), ("e".into(), 1, 10));
        let (sent, _) = batches.add(&id("f"), Direction::Send, Some(&first), false, files(1));
        assert_eq!(sent, id("f"));
        batches.seen();
        let (next, sum) = batches.add(&id("g"), Direction::Receive, Some(&first), false, files(1));
        assert_eq!((next, sum.count), (id("g"), 1));
    }

    #[test]
    fn a_mixed_batch_says_items() {
        let mut sum = files(1);
        sum.add(&ContentSummary {
            kind: ContentKind::Photo,
            ..files(1)
        });
        assert_eq!((sum.kind, sum.count), (ContentKind::Mixed, 2));
    }

    #[test]
    fn private_wording_leaves_no_name_in_any_notification() {
        let secret = || String::from("secret");
        let contact = || TransferPeer::Contact { name: secret() };
        let (t, q) = (id("t"), QuestionId("q".into()));
        let notes = [
            Notification::IncomingOffer {
                id: t.clone(),
                question: q.clone(),
                from: TransferPeer::stranger(Some(secret())),
                content: files(1),
                instead_of: Some(secret()),
                drop_folder: Some(secret()),
            },
            Notification::OfferDeclined {
                id: t.clone(),
                question: q,
            },
            conflict("t", "q").note,
            Notification::PairRequest {
                id: PairRequestId("p".into()),
                name: secret(),
            },
            Notification::Received {
                id: t.clone(),
                alert: t.clone(),
                saved: true,
                from: Some(contact()),
                content: files(1),
                already_here: false,
            },
            Notification::Sending {
                id: t.clone(),
                to: Some(contact()),
                content: files(1),
                queued: false,
                by_app: true,
            },
            Notification::Sent {
                id: t.clone(),
                alert: t.clone(),
                to: Some(contact()),
                content: files(1),
            },
            Notification::SendEnded {
                id: t.clone(),
                to: Some(contact()),
                content: files(1),
                results: vec![],
                action: None,
            },
            Notification::TransferFailed {
                id: t,
                error: Some(CoreError::storage(secret())),
                peer: Some(contact()),
                sending: false,
                action: None,
            },
        ];
        for note in notes {
            let shown = serde_json::to_string(&private(note)).unwrap();
            assert!(!shown.contains("secret"), "{shown}");
            assert!(!shown.contains("Laptop"), "{shown}");
        }
    }
}
