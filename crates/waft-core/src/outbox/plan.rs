//! When the Outbox tries each queued send, wakes its Contact and hands it to a
//! holder (ADR 0013, ADR 0016). Pure and clock-injected: `run_delivery` reads
//! the world into a [`Look`], carries out the [`Action`]s and reports back.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use n0_future::time::Instant;

use super::{Backoff, Outbox, OutboxEntry, OutboxId, OutboxState, WAKE_WAIT, WakeStage};
use crate::contacts::ContactId;
use crate::transfer::TransferId;

/// A device that could hold a send: whether right away, and whether online
/// (`false`: only listed by a contact as its own holder).
pub(crate) type Holder = (ContactId, bool, bool);

/// What a look at the Outbox sees.
pub(crate) struct Look<'a> {
    /// The entries, already marked stale where their week ran out.
    pub entries: &'a [OutboxEntry],
    /// Contacts online and not blocked.
    pub online: Vec<ContactId>,
    /// Each Contact's devices a send to it may go to (`person_reach`).
    pub reach: Vec<(ContactId, Vec<ContactId>)>,
    /// Devices this device may wake: a push ID and not blocked. Empty where
    /// it sends no wakes.
    pub pushable: Vec<ContactId>,
    pub holders: Vec<Holder>,
    /// One of my desktops takes sends right away: no wait for the wake.
    pub right_away: bool,
    /// Entries whose Drop folder a no or Pause stopped.
    pub paused: Vec<OutboxId>,
    /// Queued entries a holder may take (`Outbox::holdable`).
    pub holdable: Vec<Holdable>,
}

pub(crate) struct Holdable {
    pub id: OutboxId,
    pub contact: ContactId,
    /// Out of reach after the usual misses (`Outbox::unreachable`).
    pub unreachable: bool,
    /// The user handed it to their own holder: now, and only to my own.
    pub handed: bool,
    /// A holder to try, of those it may go to.
    pub any_holder: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    /// Push-wake this device.
    Wake(ContactId),
    /// What the entry's row says about the wake (#399).
    SetWake(OutboxId, WakeStage),
    /// Read the entry's files, then send it direct to `target`: report with
    /// [`Planner::sent`].
    Import { id: OutboxId, target: ContactId },
    /// Keep the app awake until each send held, went direct or had a try.
    KeepAwake(bool),
    /// Offer the entry to holders: report with [`Planner::handed_off`].
    HandOff {
        id: OutboxId,
        handed: bool,
        epoch: u64,
    },
}

/// How a direct send went once its import came back.
pub(crate) enum Sent {
    Started(TransferId),
    /// Cancelled or paused during the read: not a failed try.
    NotDue,
    Failed,
}

pub(crate) struct Planner {
    /// When each entry may be sent direct again.
    direct: Backoff,
    /// When each entry may be offered to holders again, and the hand-offs running.
    holds: Backoff,
    holding: HashSet<OutboxId>,
    /// Bumped on each new holder: a hand-off begun before it starts no wait (#463).
    epoch: u64,
    /// When each offline Contact with queued or held entries may be woken again.
    wakes: Backoff<ContactId>,
    /// When each of them was first woken since it was last online.
    woken: HashMap<ContactId, Instant>,
    /// Entries whose hand-off waited for a wake, and Contacts such a wait didn't
    /// bring online since they were last online: their sends skip the wait.
    waited: HashSet<OutboxId>,
    unwoken: HashSet<ContactId>,
    /// Entries whose first hand-off try ended: until then the app stays awake.
    tried: HashSet<OutboxId>,
    /// Entries whose contact came back while a delivery was running: that
    /// delivery may fail on the old connection, and the return still counts.
    returned: HashSet<OutboxId>,
    importing: HashSet<OutboxId>,
    /// Which entry each running delivery belongs to.
    deliveries: HashMap<TransferId, OutboxId>,
    /// When the entries were last looked at: a wait ending later needs a look.
    looked: Instant,
    /// Who was online then, to tell who has come back since.
    online: Vec<ContactId>,
    holders: Vec<Holder>,
}

impl Planner {
    pub(crate) fn new(hold_retry: Duration, now: Instant) -> Self {
        Self {
            direct: Backoff::default(),
            holds: Backoff::new(hold_retry, hold_retry),
            holding: HashSet::new(),
            epoch: 0,
            wakes: Backoff::default(),
            woken: HashMap::new(),
            waited: HashSet::new(),
            unwoken: HashSet::new(),
            tried: HashSet::new(),
            returned: HashSet::new(),
            importing: HashSet::new(),
            deliveries: HashMap::new(),
            looked: now,
            online: Vec::new(),
            holders: Vec::new(),
        }
    }

    /// When a wait ends that needs a look.
    pub(crate) fn next(&self) -> Option<Instant> {
        let no_answer =
            (self.woken.values().map(|at| *at + WAKE_WAIT)).filter(|t| *t > self.looked);
        [
            self.direct.next_after(self.looked),
            self.holds.next_after(self.looked),
            no_answer.min(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// The entry a running delivery belongs to.
    pub(crate) fn delivery(&self, transfer: &TransferId) -> Option<OutboxId> {
        self.deliveries.get(transfer).cloned()
    }

    /// A delivery this loop started finished. Says whether to look now: it
    /// failed, and its contact returned meanwhile or is out of reach, so a
    /// holder may take it at once.
    pub(crate) fn finished(
        &mut self,
        transfer: &TransferId,
        completed: bool,
        unreachable: bool,
        now: Instant,
    ) -> bool {
        let Some(id) = self.deliveries.remove(transfer) else {
            return false;
        };
        if completed {
            self.direct.forget(&id);
            self.returned.remove(&id);
            return false;
        }
        self.direct.failed(&id, now);
        self.returned.contains(&id) || unreachable
    }

    /// A delivery that ended unseen (events skipped, or not started here):
    /// `completed` from History, `false` too when History has no end.
    pub(crate) fn ended_unseen(
        &mut self,
        transfer: &TransferId,
        id: &OutboxId,
        completed: bool,
        now: Instant,
    ) {
        self.deliveries.remove(transfer);
        if completed {
            self.direct.forget(id);
        } else {
            self.direct.failed(id, now);
        }
    }

    pub(crate) fn tracks(&self, transfer: &TransferId) -> bool {
        self.deliveries.contains_key(transfer)
    }

    /// An import from [`Action::Import`] came back and was sent, or not.
    pub(crate) fn sent(&mut self, id: &OutboxId, sent: Sent, now: Instant) {
        self.importing.remove(id);
        match sent {
            Sent::Started(transfer) => {
                self.deliveries.insert(transfer, id.clone());
                // It went direct: no wake wait was its own.
                self.waited.remove(id);
            }
            Sent::NotDue => self.direct.forget(id),
            Sent::Failed => self.direct.failed(id, now),
        }
    }

    /// A hand-off from [`Action::HandOff`] ended, held or not. Offering
    /// again waits a while, unless a holder came online meanwhile: that one
    /// is tried at once (#463).
    pub(crate) fn handed_off(&mut self, id: &OutboxId, epoch: u64, now: Instant) {
        if epoch == self.epoch {
            self.holds.failed(id, now);
        }
        self.tried.insert(id.clone());
        self.holding.remove(id);
    }

    pub(crate) fn plan(&mut self, now: Instant, look: Look) -> Vec<Action> {
        let mut actions = Vec::new();
        let entries = look.entries;
        let listed = |id: &OutboxId| entries.iter().any(|e| &e.id == id);
        self.looked = now;
        self.direct.retain(listed);
        self.holds.retain(listed);
        self.returned.retain(listed);
        self.waited.retain(listed);
        self.tried.retain(listed);
        let online_before = std::mem::replace(&mut self.online, look.online);
        let online = &self.online;
        for entry in entries {
            let back = online.contains(&entry.contact) && !online_before.contains(&entry.contact);
            if back && matches!(entry.state, OutboxState::Delivering { .. }) {
                self.returned.insert(entry.id.clone());
            }
        }
        self.unwoken.retain(|c| !online.contains(c));
        // An offline Contact that gave a push ID is woken (ADR 0016): at once,
        // then once per Outbox backoff window; online again starts over. A
        // held send keeps waking it too, whatever its holder does.
        let waiting = |c: &ContactId| {
            !online.contains(c)
                && (entries.iter()).any(|e| {
                    &e.contact == c
                        && matches!(
                            e.state,
                            OutboxState::Queued
                                | OutboxState::Copying { .. }
                                | OutboxState::Held { .. }
                        )
                })
        };
        // Every offline device of the person that can be woken, not only the
        // one the send names (#435).
        let wake_reach: HashMap<&ContactId, Vec<&ContactId>> = (look.reach.iter())
            .filter(|(c, _)| waiting(c))
            .map(|(c, reach)| {
                let devices = reach.iter().filter(|d| !online.contains(d));
                (
                    c,
                    devices
                        .filter(|d| look.pushable.contains(d))
                        .collect::<Vec<_>>(),
                )
            })
            .filter(|(_, devices)| !devices.is_empty())
            .collect();
        let wanted = |c: &ContactId| wake_reach.values().any(|d| d.contains(&c));
        self.wakes.retain(wanted);
        self.woken.retain(|c, _| wanted(c));
        for device in &look.pushable {
            if wanted(device) && self.wakes.take(device, now, false) {
                self.wakes.failed(device, now);
                actions.push(Action::Wake(device.clone()));
                self.woken.entry(device.clone()).or_insert(now);
            }
        }
        // What each waiting send's row says about the wake (#399): from the
        // first of the person's devices woken.
        for e in entries {
            let first = (wake_reach.get(&e.contact))
                .and_then(|devices| devices.iter().filter_map(|d| self.woken.get(*d)).min());
            let stage = match first {
                None => WakeStage::None,
                Some(at) if now < *at + WAKE_WAIT => WakeStage::Waking,
                Some(_) => WakeStage::NoAnswer,
            };
            if e.wake != stage {
                actions.push(Action::SetWake(e.id.clone(), stage));
            }
        }
        // A send to a person goes out once one of their devices is online
        // (#129), and is asked on each of them (#309).
        let reach: HashMap<&ContactId, &ContactId> = (look.reach.iter())
            .filter_map(|(c, reach)| Some((c, reach.iter().find(|id| online.contains(id))?)))
            .collect();
        for entry in entries.iter().filter(|e| Outbox::sendable(e)) {
            if self.importing.contains(&entry.id) || look.paused.contains(&entry.id) {
                continue;
            }
            // A device that may have it all already is asked first, alone: it
            // says so, and nothing is saved twice (#590).
            let target = match &entry.unsure {
                Some(device) => Some(device).filter(|d| online.contains(d)),
                None => reach.get(&entry.contact).copied(),
            };
            let Some(target) = target else {
                continue;
            };
            let came_back = !online_before.contains(target) || self.returned.contains(&entry.id);
            if !self.direct.take(&entry.id, now, came_back) {
                continue;
            }
            self.returned.remove(&entry.id);
            self.importing.insert(entry.id.clone());
            let target = target.clone();
            actions.push(Action::Import {
                id: entry.id.clone(),
                target,
            });
        }
        // Not while another of the person's devices is online to take it direct.
        let holdable: Vec<Holdable> = (look.holdable.into_iter())
            .filter(|e| reach.get(&e.contact).is_none_or(|to| **to == e.contact) || e.unreachable)
            .collect();
        let fresh = (holdable.iter()).any(|e| !self.tried.contains(&e.id));
        actions.push(Action::KeepAwake(fresh));
        // A new holder: the sends that waited for one go now, and a wait for
        // a wake too once one takes sends right away (#416). Coming online,
        // turning holding or "right away" on, or a contact sharing its own
        // holder all count (#438).
        let holders_before = std::mem::replace(&mut self.holders, look.holders);
        if self.holders.iter().any(|h| !holders_before.contains(h)) {
            let (waited, right_away) = (&self.waited, look.right_away);
            self.holds.retain(|id| !right_away && waited.contains(id));
            self.epoch += 1;
        }
        for entry in holdable {
            if self.holding.contains(&entry.id) {
                continue;
            }
            // Wake first, then hold: a Contact that can be woken gets a while
            // to come online and take the send direct.
            let wakeable = !look.right_away
                && !entry.handed
                && wake_reach.contains_key(&entry.contact)
                && !self.unwoken.contains(&entry.contact);
            if wakeable && !self.holds.contains(&entry.id) {
                self.holds.wait_until(&entry.id, now + WAKE_WAIT);
                self.waited.insert(entry.id);
                continue;
            }
            if !entry.handed && !self.holds.take(&entry.id, now, false) {
                continue;
            }
            // No holder to try: no try, so no wait; a holder coming online looks again.
            if !entry.any_holder {
                self.tried.insert(entry.id);
                continue;
            }
            if self.waited.remove(&entry.id) && !entry.handed {
                self.unwoken.insert(entry.contact.clone());
            }
            self.holding.insert(entry.id.clone());
            actions.push(Action::HandOff {
                id: entry.id,
                handed: entry.handed,
                epoch: self.epoch,
            });
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> OutboxId {
        OutboxId(s.into())
    }

    fn c(s: &str) -> ContactId {
        ContactId(s.into())
    }

    fn entry(name: &str, to: &str, state: OutboxState) -> OutboxEntry {
        OutboxEntry {
            id: id(name),
            contact: c(to),
            items: Vec::new(),
            state,
            created_at_ms: 0,
            waiting_since_ms: 0,
            note: None,
            drop_folder: None,
            alongside: None,
            wake: WakeStage::None,
            files_gone: false,
            not_saved: false,
            past_roots: Vec::new(),
            maybe_held: Vec::new(),
            delivery: None,
            unsure: None,
            uncounted: true,
        }
    }

    fn holdable(name: &str, to: &str) -> Holdable {
        Holdable {
            id: id(name),
            contact: c(to),
            unreachable: false,
            handed: false,
            any_holder: true,
        }
    }

    /// Romeo offline with a push ID, one queued entry "e" for him, a holder online.
    fn look<'a>(entries: &'a [OutboxEntry], right_away: bool) -> Look<'a> {
        Look {
            entries,
            online: vec![c("holder")],
            reach: vec![(c("romeo"), vec![c("romeo")])],
            pushable: vec![c("romeo")],
            holders: vec![(c("holder"), right_away, true)],
            right_away,
            paused: Vec::new(),
            holdable: vec![holdable("e", "romeo")],
        }
    }

    fn hand_offs(actions: &[Action]) -> Vec<&OutboxId> {
        (actions.iter())
            .filter_map(|a| match a {
                Action::HandOff { id, .. } => Some(id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_wakeable_contact_gets_the_wake_wait_before_a_holder() {
        let t0 = Instant::now();
        let mut p = Planner::new(Duration::from_secs(300), t0);
        let entries = [entry("e", "romeo", OutboxState::Queued)];
        let actions = p.plan(t0, look(&entries, false));
        assert!(actions.contains(&Action::Wake(c("romeo"))));
        assert!(actions.contains(&Action::SetWake(id("e"), WakeStage::Waking)));
        assert!(hand_offs(&actions).is_empty(), "waits for the wake");
        assert_eq!(p.next(), Some(t0 + WAKE_WAIT));
        // No answer: the holder takes it, and the row says so.
        let later = t0 + WAKE_WAIT;
        let actions = p.plan(later, look(&entries, false));
        assert_eq!(hand_offs(&actions), [&id("e")]);
        assert!(actions.contains(&Action::SetWake(id("e"), WakeStage::NoAnswer)));
        assert!(
            !actions.contains(&Action::Wake(c("romeo"))),
            "one wake per window"
        );
        // A second send to the same offline device goes to the holder
        // immediately. No time elapses between the two decisions.
        p.handed_off(&id("e"), p.epoch, later);
        let next = [entry("next", "romeo", OutboxState::Queued)];
        let mut again = look(&next, false);
        again.holdable = vec![holdable("next", "romeo")];
        assert_eq!(hand_offs(&p.plan(later, again)), [&id("next")]);
    }

    /// A try that got every byte there but no answer goes back to that device,
    /// not to another of the person's, which would save a second copy (#590).
    #[test]
    fn an_unanswered_try_goes_only_to_the_device_that_may_have_it() {
        let t0 = Instant::now();
        let mut p = Planner::new(Duration::from_secs(300), t0);
        let mut e = entry("e", "romeo", OutboxState::Queued);
        e.unsure = Some(c("tablet"));
        let entries = [e];
        let on = |devices: &[&str]| Look {
            online: devices.iter().map(|d| c(d)).collect(),
            reach: vec![(c("romeo"), vec![c("romeo"), c("tablet")])],
            holdable: Vec::new(),
            ..look(&entries, false)
        };
        let tries = |actions: Vec<Action>| {
            (actions.into_iter())
                .filter_map(|a| match a {
                    Action::Import { target, .. } => Some(target),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(tries(p.plan(t0, on(&["romeo"]))).is_empty());
        assert_eq!(tries(p.plan(t0, on(&["romeo", "tablet"]))), [c("tablet")]);
    }

    #[test]
    fn right_away_and_hand_now_skip_the_wake_wait() {
        let t0 = Instant::now();
        let entries = [entry("e", "romeo", OutboxState::Queued)];
        let mut p = Planner::new(Duration::from_secs(300), t0);
        assert_eq!(hand_offs(&p.plan(t0, look(&entries, true))), [&id("e")]);

        let mut p = Planner::new(Duration::from_secs(300), t0);
        let mut handed = look(&entries, false);
        handed.holdable[0].handed = true;
        assert_eq!(hand_offs(&p.plan(t0, handed)), [&id("e")]);
    }

    #[test]
    fn a_hand_off_waits_before_the_next_unless_a_holder_came_meanwhile() {
        let t0 = Instant::now();
        let retry = Duration::from_secs(300);
        let entries = [entry("e", "romeo", OutboxState::Queued)];
        let epoch_of = |actions: &[Action]| {
            (actions.iter()).find_map(|a| match a {
                Action::HandOff { epoch, .. } => Some(*epoch),
                _ => None,
            })
        };
        let mut p = Planner::new(retry, t0);
        let first = epoch_of(&p.plan(t0, look(&entries, true))).unwrap();
        // Running: not offered twice.
        assert_eq!(epoch_of(&p.plan(t0, look(&entries, true))), None);
        p.handed_off(&id("e"), first, t0);
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(epoch_of(&p.plan(t1, look(&entries, true))), None);
        assert!(epoch_of(&p.plan(t0 + retry, look(&entries, true))).is_some());

        // A holder coming online during the hand-off: no wait after it (#463).
        let mut p = Planner::new(retry, t0);
        let first = epoch_of(&p.plan(t0, look(&entries, true))).unwrap();
        let mut more = look(&entries, true);
        more.holders.push((c("desk"), true, true));
        p.plan(t0, more);
        p.handed_off(&id("e"), first, t0);
        let mut more = look(&entries, true);
        more.holders.push((c("desk"), true, true));
        assert!(epoch_of(&p.plan(t1, more)).is_some());
    }

    #[test]
    fn a_failed_direct_send_backs_off_until_its_contact_comes_back() {
        let t0 = Instant::now();
        let entries = [entry("e", "romeo", OutboxState::Queued)];
        let online = |p: &mut Planner, at, online: Vec<ContactId>| {
            let mut l = look(&entries, false);
            l.online = online;
            l.holdable.clear();
            let imports = p.plan(at, l).into_iter();
            imports
                .filter(|a| matches!(a, Action::Import { .. }))
                .count()
        };
        let mut p = Planner::new(Duration::from_secs(300), t0);
        assert_eq!(online(&mut p, t0, vec![c("romeo")]), 1);
        // Still importing: not twice.
        assert_eq!(online(&mut p, t0, vec![c("romeo")]), 0);
        p.sent(&id("e"), Sent::Failed, t0);
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(online(&mut p, t1, vec![c("romeo")]), 0, "backs off");
        // Gone and back: the wait is cut short once.
        assert_eq!(online(&mut p, t1, vec![]), 0);
        assert_eq!(online(&mut p, t1, vec![c("romeo")]), 1);
        p.sent(&id("e"), Sent::Started(TransferId("t".into())), t1);
        assert_eq!(p.delivery(&TransferId("t".into())), Some(id("e")));
        // Out of reach after the usual misses: a holder may take it at once.
        assert!(p.finished(&TransferId("t".into()), false, true, t1));
    }

    #[test]
    fn with_no_holder_to_try_an_entry_counts_as_tried_without_a_wait() {
        let t0 = Instant::now();
        let entries = [entry("e", "romeo", OutboxState::Queued)];
        let mut p = Planner::new(Duration::from_secs(300), t0);
        let mut l = look(&entries, true);
        l.holdable[0].any_holder = false;
        let actions = p.plan(t0, l);
        assert!(actions.contains(&Action::KeepAwake(true)));
        assert!(hand_offs(&actions).is_empty());
        // Tried: the app needn't stay awake for it.
        assert!(
            p.plan(t0, look(&entries, true))
                .contains(&Action::KeepAwake(false))
        );
    }
}
