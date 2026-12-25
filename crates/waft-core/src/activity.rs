//! Where each send and receive is now. Transfers, the Outbox and History
//! overlap (a queued send is in all three while it goes out), so this picks
//! one place for each recipient of each one, and the screens only look it up.
//!
//! [`place`] is pure. [`Activity`] feeds it every list the core publishes, in
//! the order they were published, and remembers the one thing the lists
//! forget: which Outbox entries left, and what their last try was.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::contacts::ContactId;
use crate::event::CoreEvent;
use crate::history::{HistoryEntry, Origins};
use crate::outbox::{OutboxEntry, OutboxId, OutboxState};
use crate::transfer::{Recipient, RecipientState, TransferId, TransferStatus, recipient_key};

/// Entries that left the Outbox, kept so a screen still showing one can say
/// how it ended.
/// shortcut: past this many, the oldest is forgotten and its row on a screen
/// left open keeps saying it waits; raise it if such a screen is ever reported.
const KEEP_LEFT: usize = 100;

/// Where a send or receive is. History shows the first two as In progress,
/// the next three as Needs attention, then Completed (GLOSSARY, History).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    /// A transfer of it runs: `transfer`.
    Running,
    /// It waits in the Outbox, or a holder keeps it: `outbox`.
    Waiting,
    /// Its transfer stopped on a name conflict.
    Asking,
    /// It waited too long in the Outbox, or its files are gone.
    Stuck,
    /// It ended badly or unconfirmed: `history`.
    Attention,
    /// It ended, and nothing is left to do: `history`.
    Completed,
    /// Its entry left the Outbox: `transfer` is its last try, or the entry's
    /// own id when no try ran, and `history` says how it ended if anything
    /// does. History shows the send's own row; this is for a screen that
    /// followed the entry.
    Left,
}

/// One recipient of one send, or one receive, and where it is. It names the
/// records a screen shows it from and acts on; it copies none of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Placed {
    /// The send it is part of, by the id the core first gave for it: its
    /// transfer, or its Outbox entry when it never had one. An attempt that
    /// runs directly has its own id until it ends and folds into its send.
    pub id: String,
    pub to: Recipient,
    pub place: Place,
    /// The transfer to show it from: the one running, or the last that ended.
    pub transfer: Option<TransferId>,
    /// The Outbox entry it waits in, or left.
    pub outbox: Option<OutboxId>,
    /// The Standby copy a holder keeps beside its offer (ADR 0013).
    pub standby: Option<OutboxId>,
    /// The History row that counts for it.
    pub history: Option<TransferId>,
}

/// An Outbox entry the core listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    entry: OutboxId,
    contact: ContactId,
    /// The send it came from, or its own id.
    send: String,
    /// The transfer delivering it when it was last listed.
    last: Option<TransferId>,
    listed: bool,
}

/// The transfer delivering `entry` now.
fn try_of(entry: &OutboxEntry) -> Option<&TransferId> {
    match &entry.state {
        OutboxState::Delivering { transfer } => Some(transfer),
        _ => None,
    }
}

fn contact(id: &ContactId) -> Recipient {
    Recipient::Contact { id: id.clone() }
}

/// The send `entry` came from: the transfer or History row whose recipient it
/// took over, else itself.
fn send_of(entry: &OutboxEntry, transfers: &[TransferStatus], history: &[HistoryEntry]) -> String {
    let key = recipient_key(&contact(&entry.contact));
    let queued = |t: &&TransferStatus| matches!(t.states.get(&key), Some(RecipientState::Queued { entry: id }) if *id == entry.id);
    let recorded = |r: &&HistoryEntry| r.queued.iter().any(|(_, id)| *id == entry.id);
    (transfers.iter().find(queued).map(|t| &t.id))
        .or_else(|| history.iter().find(recorded).map(|r| &r.id))
        .map_or_else(|| entry.id.0.clone(), |id| id.0.clone())
}

/// One row for each recipient of each send and receive: those under way
/// (newest transfer first, then the Outbox in its order), entries that left
/// (`left`, newest first), then History in its order. A screen holding an id
/// the core gave it takes the first row that has it.
pub(crate) fn place(
    transfers: &[TransferStatus],
    outbox: &[OutboxEntry],
    history: &[HistoryEntry],
    asking: &[TransferId],
    left: &[Seen],
) -> Vec<Placed> {
    // History and the Outbox are read once here, not again for each row.
    let origins = Origins::new(history);
    let recorded = |id: &str| origins.has(id);
    let origin = |id: &TransferId| origins.of(&id.0).map(|i| history[i].id.clone());
    let waiting: HashSet<&OutboxId> = outbox.iter().map(|e| &e.id).collect();
    // Rows recording how a queued recipient, or another attempt, ended: the
    // send they came from says it.
    let ends: HashSet<&str> = (history.iter())
        .flat_map(|r| {
            let rows = r.retries.rows.iter().map(|id| id.0.as_str());
            rows.chain(r.queued.iter().map(|(_, entry)| entry.0.as_str()))
        })
        .collect();
    // A record and its transfer's last event can come in either order.
    let live = |id: &TransferId| {
        (transfers.iter()).any(|t| t.id == *id && t.outcome.is_none()) && !recorded(&id.0)
    };
    let running = |id: &TransferId| match asking.contains(id) {
        true => Place::Asking,
        false => Place::Running,
    };
    // A Standby copy beside a direct offer is no send of its own (ADR 0013).
    let sends = || outbox.iter().filter(|e| e.alongside.is_none());
    let mut rows = Vec::new();

    for t in transfers.iter().rev().filter(|t| live(&t.id)) {
        // An entry going out now shows as its transfer: its row says so.
        if sends().any(|e| try_of(e) == Some(&t.id)) {
            continue;
        }
        for to in &t.recipients {
            // The Outbox took this one over: its entry's row has it.
            if let Some(RecipientState::Queued { .. }) = t.states.get(&recipient_key(to)) {
                continue;
            }
            let beside = |e: &&OutboxEntry| {
                e.alongside.as_ref() == Some(&t.id) && contact(&e.contact) == *to
            };
            rows.push(Placed {
                id: t.id.0.clone(),
                to: to.clone(),
                place: running(&t.id),
                transfer: Some(t.id.clone()),
                outbox: None,
                standby: outbox.iter().find(beside).map(|e| e.id.clone()),
                history: origin(&t.id),
            });
        }
    }

    for e in sends() {
        let trying = try_of(e);
        // Its end is recorded: the row of that says so, and it leaves next.
        if recorded(&e.id.0) || trying.is_some_and(|t| recorded(&t.0)) {
            continue;
        }
        let place = match (&e.state, trying) {
            (OutboxState::Stale, _) => Place::Stuck,
            (_, Some(t)) if live(t) => running(t),
            _ => Place::Waiting,
        };
        let shown = (trying.cloned()).unwrap_or_else(|| TransferId(e.id.0.clone()));
        rows.push(Placed {
            id: send_of(e, transfers, history),
            to: contact(&e.contact),
            place,
            transfer: trying.cloned(),
            outbox: Some(e.id.clone()),
            standby: None,
            history: origin(&shown),
        });
    }

    for s in left.iter().rev().filter(|s| !s.listed) {
        let last = (s.last.clone()).unwrap_or_else(|| TransferId(s.entry.0.clone()));
        rows.push(Placed {
            id: s.send.clone(),
            to: contact(&s.contact),
            place: Place::Left,
            history: origin(&last),
            transfer: Some(last),
            outbox: Some(s.entry.clone()),
            standby: None,
        });
    }

    for r in history.iter().filter(|r| !ends.contains(r.id.0.as_str())) {
        // Whoever still waits, or is being tried again, is under way: the
        // row is about the rest.
        let waits =
            |to: &Recipient| (r.queued.iter()).any(|(who, id)| who == to && waiting.contains(id));
        let place = match r.needs_attention {
            true => Place::Attention,
            false => Place::Completed,
        };
        for to in &r.recipients {
            if waits(to) || r.retries.running.contains(to) {
                continue;
            }
            rows.push(Placed {
                id: r.id.0.clone(),
                to: to.clone(),
                place,
                transfer: Some(r.id.clone()),
                outbox: None,
                standby: None,
                history: Some(r.id.clone()),
            });
        }
    }
    rows
}

/// The lists as the core last published them, and the rows they come to.
#[derive(Debug, Default)]
pub(crate) struct Activity {
    transfers: Vec<TransferStatus>,
    outbox: Vec<OutboxEntry>,
    history: Vec<HistoryEntry>,
    asking: Vec<TransferId>,
    seen: Vec<Seen>,
    rows: Vec<Placed>,
}

impl Activity {
    pub(crate) fn rows(&self) -> Vec<Placed> {
        self.rows.clone()
    }

    /// Takes in what the core just published. The new rows, if a list was
    /// among it and changed them.
    pub(crate) fn see(&mut self, event: &CoreEvent) -> Option<Vec<Placed>> {
        match event {
            CoreEvent::Transfers(list) => self.transfers.clone_from(list),
            CoreEvent::Outbox(list) => self.outbox.clone_from(list),
            CoreEvent::History(list) => self.history.clone_from(list),
            CoreEvent::Questions(q) => {
                self.asking = q.conflicts.iter().map(|c| c.transfer.clone()).collect();
            }
            _ => return None,
        }
        self.remember();
        let rows = place(
            &self.transfers,
            &self.outbox,
            &self.history,
            &self.asking,
            &self.seen,
        );
        (rows != self.rows).then(|| {
            self.rows.clone_from(&rows);
            rows
        })
    }

    /// Notes each listed entry's send and try, for when it has left.
    fn remember(&mut self) {
        self.seen.iter_mut().for_each(|s| s.listed = false);
        for e in &self.outbox {
            let send = send_of(e, &self.transfers, &self.history);
            let last = try_of(e).cloned();
            match self.seen.iter_mut().find(|s| s.entry == e.id) {
                Some(s) => {
                    s.listed = true;
                    // Back in the queue, its try came to nothing.
                    s.last = last;
                    // Its send's row may have gone since; what it was stays.
                    if send != e.id.0 {
                        s.send = send;
                    }
                }
                None => self.seen.push(Seen {
                    entry: e.id.clone(),
                    contact: e.contact.clone(),
                    send,
                    last,
                    listed: true,
                }),
            }
        }
        let left = self.seen.iter().filter(|s| !s.listed).count();
        let mut extra = left.saturating_sub(KEEP_LEFT);
        self.seen.retain(|s| {
            let drop = !s.listed && extra > 0;
            extra -= usize::from(drop);
            !drop
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::event::Questions;
    use crate::history::{MAX_ENTRIES, origin_of, tangled};
    use crate::transfer::{Delivery, Direction, ReceiveConflict, Retries, TransferOutcome};

    fn to(id: &str) -> Recipient {
        contact(&ContactId(id.into()))
    }

    fn transfer(id: &str, recipients: &[&str]) -> TransferStatus {
        TransferStatus {
            id: TransferId(id.into()),
            direction: Direction::Send,
            items: Vec::new(),
            recipients: recipients.iter().map(|r| to(r)).collect(),
            done: 0,
            total: 0,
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
        }
    }

    fn ended(mut t: TransferStatus) -> TransferStatus {
        t.outcome = Some(TransferOutcome::Completed);
        t
    }

    /// `t`, with `who` taken over by Outbox entry `entry`.
    fn queued(mut t: TransferStatus, who: &str, entry: &str) -> TransferStatus {
        let state = RecipientState::Queued {
            entry: OutboxId(entry.into()),
        };
        t.states.insert(recipient_key(&to(who)), state);
        t
    }

    fn entry(id: &str, who: &str, state: OutboxState) -> OutboxEntry {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "contact": who,
            "items": [],
            "state": state,
            "createdAtMs": 0,
        }))
        .unwrap()
    }

    fn delivering(transfer: &str) -> OutboxState {
        OutboxState::Delivering {
            transfer: TransferId(transfer.into()),
        }
    }

    fn held() -> OutboxState {
        OutboxState::Held {
            holder: ContactId("pc".into()),
            holder_name: "PC".into(),
            root: String::new(),
            copies: Vec::new(),
        }
    }

    fn record(id: &str, recipients: &[&str]) -> HistoryEntry {
        HistoryEntry {
            id: TransferId(id.into()),
            direction: Direction::Send,
            items: Vec::new(),
            recipients: recipients.iter().map(|r| to(r)).collect(),
            route: None,
            outcome: TransferOutcome::Completed,
            started_at_ms: 0,
            finished_at_ms: 0,
            sources: Vec::new(),
            saved_to: None,
            peer_name: None,
            missed: Vec::new(),
            send_again_to: Vec::new(),
            next: BTreeMap::new(),
            stands_for: Vec::new(),
            unverified: false,
            held_root: None,
            already_here: false,
            results: BTreeMap::new(),
            queued: Vec::new(),
            delivery: None,
            needs_attention: false,
            retries: Retries::default(),
        }
    }

    /// Each row as "place id>recipient", then the records it names.
    fn show(rows: &[Placed]) -> Vec<String> {
        let who = |to: &Recipient| match to {
            Recipient::Contact { id } => id.0.clone(),
            other => recipient_key(other),
        };
        rows.iter()
            .map(|r| {
                let mut text = format!("{:?} {}>{}", r.place, r.id, who(&r.to)).to_lowercase();
                let ids = [
                    ("transfer", r.transfer.as_ref().map(|t| &t.0)),
                    ("outbox", r.outbox.as_ref().map(|o| &o.0)),
                    ("standby", r.standby.as_ref().map(|o| &o.0)),
                    ("history", r.history.as_ref().map(|t| &t.0)),
                ];
                for (name, id) in ids {
                    if let Some(id) = id {
                        text += &format!(" {name}={id}");
                    }
                }
                text
            })
            .collect()
    }

    fn placed(
        transfers: &[TransferStatus],
        outbox: &[OutboxEntry],
        history: &[HistoryEntry],
    ) -> Vec<String> {
        show(&place(transfers, outbox, history, &[], &[]))
    }

    /// Feeds `events` in order and shows the rows after the last.
    fn after(activity: &mut Activity, events: Vec<CoreEvent>) -> Vec<String> {
        for event in &events {
            activity.see(event);
        }
        show(&activity.rows())
    }

    #[test]
    fn each_delivery_is_in_one_place() {
        let rows = placed(
            &[
                transfer("old", &["ana"]),
                transfer("going", &["sam"]),
                ended(transfer("recorded", &["sam"])),
                transfer("new", &["ana", "sam"]),
            ],
            &[
                entry("waits", "ana", OutboxState::Queued),
                entry("goes", "sam", delivering("going")),
                entry("beside", "sam", OutboxState::Queued),
                entry("stale", "ana", OutboxState::Stale),
            ],
            &[record("recorded", &["sam"]), {
                let mut bad = record("bad", &["ana"]);
                bad.needs_attention = true;
                bad
            }],
        );
        assert_eq!(
            rows,
            [
                "running new>ana transfer=new",
                "running new>sam transfer=new",
                "running old>ana transfer=old",
                "waiting waits>ana outbox=waits",
                // Going out now: its transfer shows it, with its progress.
                "running goes>sam transfer=going outbox=goes",
                "waiting beside>sam outbox=beside",
                "stuck stale>ana outbox=stale",
                "completed recorded>sam transfer=recorded history=recorded",
                "attention bad>ana transfer=bad history=bad",
            ]
        );
    }

    #[test]
    fn a_standby_copy_is_no_waiting_send() {
        let mut beside = entry("beside", "sam", held());
        beside.alongside = Some(TransferId("t".into()));
        let rows = placed(&[transfer("t", &["sam", "ana"])], &[beside], &[]);
        assert_eq!(
            rows,
            [
                "running t>sam transfer=t standby=beside",
                "running t>ana transfer=t"
            ],
            "the offer's own row names the copy beside it"
        );
    }

    #[test]
    fn a_name_conflict_needs_attention() {
        let t = [transfer("t", &["sam"])];
        let asking = [TransferId("t".into())];
        assert_eq!(
            show(&place(&t, &[], &[], &asking, &[])),
            ["asking t>sam transfer=t"]
        );

        let mut activity = Activity::default();
        let conflict: ReceiveConflict =
            serde_json::from_value(serde_json::json!({ "transfer": "t", "names": [] })).unwrap();
        let questions = Questions {
            conflicts: vec![conflict],
            ..Questions::default()
        };
        let events = vec![
            CoreEvent::Transfers(t.to_vec()),
            CoreEvent::Questions(questions),
        ];
        assert_eq!(after(&mut activity, events), ["asking t>sam transfer=t"]);
        let answered = vec![CoreEvent::Questions(Questions::default())];
        assert_eq!(after(&mut activity, answered), ["running t>sam transfer=t"]);
    }

    #[test]
    fn a_record_and_its_transfers_end_come_in_either_order() {
        let live = transfer("t", &["sam"]);
        let done = ended(live.clone());
        let row = record("t", &["sam"]);
        for record_first in [true, false] {
            let mut activity = Activity::default();
            let started = vec![CoreEvent::Transfers(vec![live.clone()])];
            assert_eq!(after(&mut activity, started), ["running t>sam transfer=t"]);
            let (first, second) = match record_first {
                true => (
                    CoreEvent::History(vec![row.clone()]),
                    CoreEvent::Transfers(vec![done.clone()]),
                ),
                false => (
                    CoreEvent::Transfers(vec![done.clone()]),
                    CoreEvent::History(vec![row.clone()]),
                ),
            };
            // Between the two it is shown once, or for a moment not at all:
            // never twice.
            assert!(after(&mut activity, vec![first]).len() <= 1);
            assert_eq!(
                after(&mut activity, vec![second]),
                ["completed t>sam transfer=t history=t"]
            );
        }
    }

    #[test]
    fn a_queued_recipient_waits_while_the_rest_of_the_send_is_recorded() {
        // Sent to Sam and Ana; Ana was offline, so the Outbox has hers.
        let mut sent = record("t", &["sam", "ana"]);
        sent.queued = vec![(to("ana"), OutboxId("o".into()))];
        let waits = entry("o", "ana", OutboxState::Queued);
        assert_eq!(
            placed(
                &[],
                std::slice::from_ref(&waits),
                std::slice::from_ref(&sent)
            ),
            [
                "waiting t>ana outbox=o history=t",
                "completed t>sam transfer=t history=t"
            ]
        );

        // Delivered: the try's own row records it, and the send's row says it.
        sent.queued = vec![(to("ana"), OutboxId("try".into()))];
        let history = [record("try", &["ana"]), sent];
        assert_eq!(
            placed(&[], &[], &history),
            [
                "completed t>sam transfer=t history=t",
                "completed t>ana transfer=t history=t"
            ]
        );
    }

    #[test]
    fn a_recipient_the_outbox_took_over_follows_its_entry() {
        // Out of reach after all: the transfer names the entry (#584).
        let t = queued(transfer("t", &["sam", "ana"]), "ana", "o");
        let waits = entry("o", "ana", OutboxState::Queued);
        assert_eq!(
            placed(&[t], &[waits], &[]),
            ["running t>sam transfer=t", "waiting t>ana outbox=o"],
            "found by the transfer's id and the recipient"
        );
    }

    #[test]
    fn a_send_that_queues_and_delivers_fast_is_followed_to_its_end() {
        let mut activity = Activity::default();
        let queue = entry("o", "sam", OutboxState::Queued);
        let goes = entry("o", "sam", delivering("try"));
        // Every list is taken in, so no screen has to have drawn between them.
        let events = vec![
            CoreEvent::Outbox(vec![queue]),
            CoreEvent::Outbox(vec![goes]),
            CoreEvent::Transfers(vec![transfer("try", &["sam"])]),
            CoreEvent::Transfers(vec![ended(transfer("try", &["sam"]))]),
            CoreEvent::History(vec![record("try", &["sam"])]),
            CoreEvent::Outbox(Vec::new()),
        ];
        assert_eq!(
            after(&mut activity, events),
            [
                "left o>sam transfer=try outbox=o history=try",
                "completed try>sam transfer=try history=try"
            ]
        );
    }

    #[test]
    fn an_entry_follows_each_try_and_ends_cancelled_without_one() {
        let mut activity = Activity::default();
        let queue = || CoreEvent::Outbox(vec![entry("o", "sam", OutboxState::Queued)]);
        let tries = vec![
            queue(),
            CoreEvent::Outbox(vec![entry("o", "sam", delivering("try"))]),
            CoreEvent::Transfers(vec![transfer("try", &["sam"])]),
        ];
        assert_eq!(
            after(&mut activity, tries),
            ["running o>sam transfer=try outbox=o"]
        );
        // The try failed and the entry is back in the queue.
        let failed = vec![
            CoreEvent::Transfers(vec![ended(transfer("try", &["sam"]))]),
            queue(),
        ];
        assert_eq!(after(&mut activity, failed), ["waiting o>sam outbox=o"]);
        // Discarded: no try is its end, so its own id stands for it.
        let gone = vec![CoreEvent::Outbox(Vec::new())];
        assert_eq!(
            after(&mut activity, gone),
            ["left o>sam transfer=o outbox=o"]
        );
    }

    #[test]
    fn a_held_sends_end_is_the_row_under_its_entrys_id() {
        let mut activity = Activity::default();
        let events = vec![
            CoreEvent::Outbox(vec![entry("o", "sam", held())]),
            CoreEvent::History(vec![record("o", &["sam"])]),
            CoreEvent::Outbox(Vec::new()),
        ];
        assert_eq!(
            after(&mut activity, events),
            [
                "left o>sam transfer=o outbox=o history=o",
                "completed o>sam transfer=o history=o"
            ]
        );
    }

    #[test]
    fn an_entry_never_listed_has_no_row() {
        // The list can lag the send that queued it: no row is not "left".
        let mut activity = Activity::default();
        let events = vec![
            CoreEvent::Outbox(vec![entry("a", "sam", OutboxState::Queued)]),
            CoreEvent::Outbox(Vec::new()),
        ];
        assert_eq!(
            after(&mut activity, events),
            ["left a>sam transfer=a outbox=a"]
        );
    }

    #[test]
    fn an_entry_that_left_keeps_the_send_it_came_from() {
        let mut activity = Activity::default();
        let t = queued(transfer("t", &["sam", "ana"]), "ana", "o");
        let mut sent = record("t", &["sam", "ana"]);
        // Its end is recorded under the try, and the send's row now names that.
        sent.queued = vec![(to("ana"), OutboxId("try".into()))];
        let events = vec![
            CoreEvent::Transfers(vec![t.clone()]),
            CoreEvent::Outbox(vec![entry("o", "ana", OutboxState::Queued)]),
            CoreEvent::Outbox(vec![entry("o", "ana", delivering("try"))]),
            CoreEvent::History(vec![record("try", &["ana"]), sent]),
            CoreEvent::Outbox(Vec::new()),
            CoreEvent::Transfers(vec![ended(t)]),
        ];
        assert_eq!(
            after(&mut activity, events),
            [
                // First, for the screen that sent it: what its entry came to.
                "left t>ana transfer=try outbox=o history=t",
                "completed t>sam transfer=t history=t",
                "completed t>ana transfer=t history=t",
            ]
        );
    }

    #[test]
    fn a_retry_folds_into_its_sends_row() {
        // Retry failed for Ana: she is being tried again, so the row is
        // about Sam alone and the attempt is under way by itself.
        let mut sent = record("t", &["sam", "ana"]);
        sent.retries.running = vec![to("ana")];
        let attempt = [transfer("again", &["ana"])];
        assert_eq!(
            placed(&attempt, &[], std::slice::from_ref(&sent)),
            [
                "running again>ana transfer=again",
                "completed t>sam transfer=t history=t"
            ]
        );

        // It ended: its row is one of the send's, which shows her again.
        sent.retries.running.clear();
        sent.retries.rows = vec![TransferId("again".into())];
        sent.results
            .insert(recipient_key(&to("ana")), Delivery::Delivered.into());
        let history = [record("again", &["ana"]), sent];
        let ended = [ended(transfer("again", &["ana"]))];
        assert_eq!(
            placed(&ended, &[], &history),
            [
                "completed t>sam transfer=t history=t",
                "completed t>ana transfer=t history=t"
            ]
        );
    }

    #[test]
    fn a_row_whose_every_recipient_is_under_way_is_not_shown() {
        let mut sent = record("t", &["ana"]);
        sent.queued = vec![(to("ana"), OutboxId("o".into()))];
        let waits = [entry("o", "ana", OutboxState::Queued)];
        assert_eq!(
            placed(&[], &waits, &[sent]),
            ["waiting t>ana outbox=o history=t"]
        );
    }

    #[test]
    fn the_same_lists_publish_nothing_new() {
        let mut activity = Activity::default();
        let list = || CoreEvent::Transfers(vec![transfer("t", &["sam"])]);
        assert!(activity.see(&list()).is_some());
        assert!(activity.see(&list()).is_none());
        assert!(activity.see(&CoreEvent::Nearby(Vec::new())).is_none());
    }

    #[test]
    fn only_the_latest_entries_that_left_are_kept() {
        let mut activity = Activity::default();
        for i in 0..KEEP_LEFT + 5 {
            let listed = entry(&format!("o{i}"), "sam", OutboxState::Queued);
            activity.see(&CoreEvent::Outbox(vec![listed]));
        }
        activity.see(&CoreEvent::Outbox(Vec::new()));
        let rows = activity.rows();
        assert_eq!(rows.len(), KEEP_LEFT);
        assert_eq!(
            rows[0].outbox,
            Some(OutboxId(format!("o{}", KEEP_LEFT + 4)))
        );
    }

    /// The same cases as `src/lib/activity-fixture.test.ts`: the rows the screen
    /// tests are given are the rows `place` says. A case's items name only what
    /// it is about, over the plain ones here.
    #[test]
    fn the_screen_tests_fixture_places_as_place_does() {
        #[derive(Deserialize)]
        struct Case {
            name: String,
            transfers: Vec<serde_json::Value>,
            outbox: Vec<serde_json::Value>,
            records: Vec<serde_json::Value>,
            asking: Vec<TransferId>,
            rows: Vec<Placed>,
        }
        fn over(plain: &mut serde_json::Value, said: serde_json::Value) {
            match (plain, said) {
                (serde_json::Value::Object(plain), serde_json::Value::Object(said)) => {
                    for (key, value) in said {
                        over(plain.entry(key).or_insert(serde_json::Value::Null), value);
                    }
                }
                (plain, said) => *plain = said,
            }
        }
        fn whole<T: Serialize + serde::de::DeserializeOwned>(
            plain: &T,
            said: Vec<serde_json::Value>,
        ) -> Vec<T> {
            let each = |said| {
                let mut item = serde_json::to_value(plain).unwrap();
                over(&mut item, said);
                serde_json::from_value(item).unwrap()
            };
            said.into_iter().map(each).collect()
        }
        let cases = include_str!("../../../src/lib/activity.cases.json");
        let cases: Vec<Case> = serde_json::from_str(cases).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let transfers = whole(&transfer("", &[]), case.transfers);
            let outbox = whole(&entry("", "", OutboxState::Queued), case.outbox);
            let records = whole(&record("", &[]), case.records);
            let rows = place(&transfers, &outbox, &records, &case.asking, &[]);
            assert_eq!(rows, case.rows, "{}", case.name);
        }
    }

    /// `place` as it was, reading History and the Outbox again for each row.
    fn place_by_scanning(
        transfers: &[TransferStatus],
        outbox: &[OutboxEntry],
        history: &[HistoryEntry],
        asking: &[TransferId],
        left: &[Seen],
    ) -> Vec<Placed> {
        let recorded = |id: &str| history.iter().any(|r| r.id.0 == id);
        let origin = |id: &TransferId| origin_of(history, id).map(|i| history[i].id.clone());
        // A record and its transfer's last event can come in either order.
        let live = |id: &TransferId| {
            (transfers.iter()).any(|t| t.id == *id && t.outcome.is_none()) && !recorded(&id.0)
        };
        let running = |id: &TransferId| match asking.contains(id) {
            true => Place::Asking,
            false => Place::Running,
        };
        // A Standby copy beside a direct offer is no send of its own (ADR 0013).
        let sends = || outbox.iter().filter(|e| e.alongside.is_none());
        let mut rows = Vec::new();

        for t in transfers.iter().rev().filter(|t| live(&t.id)) {
            // An entry going out now shows as its transfer: its row says so.
            if sends().any(|e| try_of(e) == Some(&t.id)) {
                continue;
            }
            for to in &t.recipients {
                // The Outbox took this one over: its entry's row has it.
                if let Some(RecipientState::Queued { .. }) = t.states.get(&recipient_key(to)) {
                    continue;
                }
                let beside = |e: &&OutboxEntry| {
                    e.alongside.as_ref() == Some(&t.id) && contact(&e.contact) == *to
                };
                rows.push(Placed {
                    id: t.id.0.clone(),
                    to: to.clone(),
                    place: running(&t.id),
                    transfer: Some(t.id.clone()),
                    outbox: None,
                    standby: outbox.iter().find(beside).map(|e| e.id.clone()),
                    history: origin(&t.id),
                });
            }
        }

        for e in sends() {
            let trying = try_of(e);
            // Its end is recorded: the row of that says so, and it leaves next.
            if recorded(&e.id.0) || trying.is_some_and(|t| recorded(&t.0)) {
                continue;
            }
            let place = match (&e.state, trying) {
                (OutboxState::Stale, _) => Place::Stuck,
                (_, Some(t)) if live(t) => running(t),
                _ => Place::Waiting,
            };
            let shown = (trying.cloned()).unwrap_or_else(|| TransferId(e.id.0.clone()));
            rows.push(Placed {
                id: send_of(e, transfers, history),
                to: contact(&e.contact),
                place,
                transfer: trying.cloned(),
                outbox: Some(e.id.clone()),
                standby: None,
                history: origin(&shown),
            });
        }

        for s in left.iter().rev().filter(|s| !s.listed) {
            let last = (s.last.clone()).unwrap_or_else(|| TransferId(s.entry.0.clone()));
            rows.push(Placed {
                id: s.send.clone(),
                to: contact(&s.contact),
                place: Place::Left,
                history: origin(&last),
                transfer: Some(last),
                outbox: Some(s.entry.clone()),
                standby: None,
            });
        }

        // Rows recording how a queued recipient, or another attempt, ended: the
        // send they came from says it.
        let ends = |id: &TransferId| {
            history.iter().any(|r| {
                r.retries.rows.contains(id) || r.queued.iter().any(|(_, entry)| entry.0 == id.0)
            })
        };
        for r in history.iter().filter(|r| !ends(&r.id)) {
            // Whoever still waits, or is being tried again, is under way: the
            // row is about the rest.
            let waits = |to: &Recipient| {
                (r.queued.iter()).any(|(who, id)| who == to && outbox.iter().any(|e| e.id == *id))
            };
            let place = match r.needs_attention {
                true => Place::Attention,
                false => Place::Completed,
            };
            for to in &r.recipients {
                if waits(to) || r.retries.running.contains(to) {
                    continue;
                }
                rows.push(Placed {
                    id: r.id.0.clone(),
                    to: to.clone(),
                    place,
                    transfer: Some(r.id.clone()),
                    outbox: None,
                    standby: None,
                    history: Some(r.id.clone()),
                });
            }
        }
        rows
    }

    /// Reading History and the Outbox once places what reading them for each
    /// row placed (#807).
    #[test]
    fn a_full_history_is_placed_as_it_was_row_by_row() {
        let plain = (0..MAX_ENTRIES).map(|i| record(&i.to_string(), &["sam", "ana"]));
        let history = tangled(plain.collect());
        let mut beside = entry("beside", "sam", held());
        beside.alongside = Some(TransferId("t1".into()));
        let transfers = [
            // Recorded already, so no longer under way.
            transfer("r3", &["sam"]),
            transfer("t1", &["sam", "ana"]),
            queued(transfer("t2", &["sam", "ana"]), "ana", "o40"),
            transfer("try", &["ana"]),
            ended(transfer("done", &["ana"])),
        ];
        let outbox = [
            entry("o0", "ana", OutboxState::Queued),
            entry("o5", "ana", delivering("try")),
            entry("o15", "ana", delivering("r9")),
            entry("o20", "ana", OutboxState::Stale),
            entry("o40", "ana", held()),
            entry("r13", "ana", OutboxState::Queued),
            entry("r8", "sam", OutboxState::Queued),
            entry("new", "sam", OutboxState::Queued),
            beside,
        ];
        let asking = [TransferId("t1".into()), TransferId("try".into())];
        let seen = |entry: &str, last: Option<&str>, listed| Seen {
            entry: OutboxId(entry.into()),
            contact: ContactId("ana".into()),
            send: entry.into(),
            last: last.map(|id| TransferId(id.into())),
            listed,
        };
        let left = [
            seen("o60", Some("r16"), false),
            seen("o65", None, false),
            seen("r33", None, false),
            seen("o0", None, true),
        ];

        let rows = place(&transfers, &outbox, &history, &asking, &left);
        let scanned = place_by_scanning(&transfers, &outbox, &history, &asking, &left);
        assert_eq!(rows, scanned);
        let count = |place| rows.iter().filter(|r| r.place == place).count();
        let places = [
            Place::Running,
            Place::Waiting,
            Place::Asking,
            Place::Stuck,
            Place::Attention,
            Place::Completed,
            Place::Left,
        ];
        for place in places {
            assert!(count(place) > 0, "the case has a row {place:?}");
        }
    }
}
