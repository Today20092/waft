//! The hand-off: the sender's side of a Held send (ADR 0013). Chooses the
//! holder for a waiting send ([`choose`]), hands a queued one over or copies
//! one beside its direct offer (a Standby copy), releases and cancels those
//! copies, and takes a holder's word, or the recipient's Receipt, that one
//! ended; `settle` decides what that word does. What the Outbox keeps for it
//! is here too: the held states of an entry and the cancels saved for holders.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use super::{
    CANCELS_KEY, COPY_GONE_MS, Cache, HeldCopy, Outbox, OutboxEntry, OutboxId, OutboxState,
    answered, new_entry, settle,
};
use crate::contacts::{Contact, ContactId, ContactKind};
use crate::error::{CoreError, Result};
use crate::held::{HeldOutcome, Receipt};
use crate::history::now_ms;
use crate::holding::x_hold::{HoldReply, HoldRequest};
use crate::platform::{lock, save_json};
use crate::transfer::{
    Content, HandOff, HoldAsk, Recipient, RecipientState, Route, SendItem, TransferChange,
    TransferEvent, TransferId, TransferOutcome,
};
use crate::{Inner, my_devices, net};

/// What waits for a holder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Waits {
    /// A queued entry a holder may take. `own_only`: the user handed it to
    /// their own holder, so a contact's desktop is never asked (ADR 0013,
    /// "take sends right away").
    Queued { own_only: bool },
    /// A direct offer still waiting for its answer.
    Offer,
}

/// Where a waiting send goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Choice {
    /// No holder takes it now: it stays on this device.
    Keep,
    /// Handed over: the holders to ask, best first, each with its name and
    /// whether it is one of the sender's or recipient's own.
    HandOver(Vec<(EndpointId, String, bool)>),
    /// Copied to this holder of mine beside the direct offer, as a Standby
    /// copy.
    CopyAlongside(Box<Contact>),
}

/// My own devices among `contacts` that hold sends and are online now, those
/// on the same network first: where "Hand to …" and "take sends right away"
/// go.
fn own_holders(contacts: &[Contact]) -> Vec<Contact> {
    let mut mine: Vec<Contact> = (contacts.iter())
        .filter(|c| c.kind == ContactKind::MyDevice && c.holds && c.online && !c.blocked)
        .cloned()
        .collect();
    mine.sort_by_key(|c| c.route != Some(Route::Local));
    mine
}

/// Which holder a send for `to` goes to, and how (ADR 0013). `contacts` is
/// everyone this device knows and `me` its own id.
/// A queued entry is handed over, to the holders best first (decision 6): the
/// recipient's own, the sender's own, then a contact's desktop that offers
/// holding. An offer waiting for its answer gets a copy beside it on one of my
/// desktops that takes sends right away.
pub(super) fn choose(waits: Waits, to: &Contact, contacts: &[Contact], me: &str) -> Choice {
    match waits {
        Waits::Queued { own_only } => {
            let mine: Vec<String> = (own_holders(contacts).into_iter())
                .map(|c| c.id.0)
                .collect();
            let reachable = |c: &Contact| c.online && !c.blocked;
            let theirs = my_devices::person_devices(contacts, to)
                .into_iter()
                .filter(|d| d.holds)
                .map(|d| (d.id.0, d.name, true));
            let own = contacts
                .iter()
                .filter(|c| c.kind == ContactKind::MyDevice && c.holds && reachable(c))
                .map(|c| (c.id.0.clone(), c.name.clone(), true));
            let others = contacts
                .iter()
                .filter(|c| c.kind == ContactKind::Person && c.holds_for_contacts && reachable(c))
                .map(|c| (c.id.0.clone(), c.name.clone(), false));
            let mut seen = HashSet::new();
            let holders: Vec<(EndpointId, String, bool)> = theirs
                .chain(own)
                .chain(others)
                .filter(|(id, ..)| *id != to.id.0 && *id != me && seen.insert(id.clone()))
                .filter_map(|(id, name, own)| Some((net::parse_id(&id).ok()?, name, own)))
                .filter(|(h, ..)| !own_only || mine.contains(&h.to_string()))
                .collect();
            match holders.is_empty() {
                true => Choice::Keep,
                false => Choice::HandOver(holders),
            }
        }
        Waits::Offer => {
            // The switch costs a second upload, so only over this network.
            let local = |h: &Contact| h.holds_now && h.route == Some(Route::Local);
            match own_holders(contacts).into_iter().find(local) {
                Some(holder) if to.seals && !to.blocked && to.id != holder.id => {
                    Choice::CopyAlongside(Box::new(holder))
                }
                _ => Choice::Keep,
            }
        }
    }
}

/// A cancel for a holder's copy, saved until the holder confirms it, so a
/// holder that was away when Cancel was pressed doesn't deliver the send
/// later. Kept after that too, to hear whether the send had already gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingCancel {
    pub holder: String,
    pub root: String,
    pub for_device: String,
    /// The Outbox entry the user cancelled, whose History row says so;
    /// `None` for a copy dropped because the send went another way.
    pub entry: Option<OutboxId>,
    /// The holder confirmed it.
    #[serde(default)]
    pub told: bool,
    pub at_ms: u64,
}

/// Save every withdrawal before forgetting the standby. A second crash
/// between the two writes must neither lose the cancel nor duplicate it.
pub(super) fn withdraw_copies(
    entry: &OutboxEntry,
    cancels: &mut Vec<PendingCancel>,
    by_user: bool,
) {
    let mut held: Vec<(&String, &String)> = entry.maybe_held.iter().map(|(h, r)| (h, r)).collect();
    if let OutboxState::Held {
        holder,
        root,
        copies,
        ..
    } = &entry.state
    {
        held.push((&holder.0, root));
        held.extend(copies.iter().map(|c| (&c.holder.0, root)));
    }
    for (holder, root) in held {
        if !cancels
            .iter()
            .any(|c| c.holder == *holder && c.root == *root && c.for_device == entry.contact.0)
        {
            cancels.push(PendingCancel {
                holder: holder.clone(),
                root: root.clone(),
                for_device: entry.contact.0.clone(),
                entry: by_user.then(|| entry.id.clone()),
                told: false,
                at_ms: now_ms(),
            });
        }
    }
}

/// The entry's last held copy ended without proof of delivery: it waits here
/// again, saying why, to be held again or sent direct (#321).
fn wait_again(entry: &mut OutboxEntry, note: String) {
    if let OutboxState::Held { root, .. } = &entry.state {
        entry.past_roots.push(root.clone());
    }
    entry.state = OutboxState::Queued;
    entry.note = Some(note);
    // A fresh week's wait: the copy may have been kept longer.
    entry.waiting_since_ms = now_ms();
}

impl Outbox {
    pub(crate) fn change_cancels(&self, f: impl FnOnce(&mut Vec<PendingCancel>)) {
        let mut cancels = lock(&self.cancels);
        f(&mut cancels);
        cancels.retain(|c| now_ms().saturating_sub(c.at_ms) < COPY_GONE_MS);
        // shortcut: a failed write keeps the cancel in memory only, told until
        // a restart; the copy then waits for its holder's expiry.
        let _ = save_json(self.storage.as_ref(), CANCELS_KEY, &*cancels);
    }

    /// Cancels their holders haven't confirmed yet.
    pub(crate) fn untold_cancels(&self) -> Vec<PendingCancel> {
        lock(&self.cancels)
            .iter()
            .filter(|c| !c.told && now_ms().saturating_sub(c.at_ms) < COPY_GONE_MS)
            .cloned()
            .collect()
    }

    /// The holder confirmed `cancel`.
    fn cancel_told(&self, cancel: &PendingCancel) {
        self.change_cancels(|cancels| {
            for c in cancels.iter_mut().filter(|c| {
                c.holder == cancel.holder
                    && c.root == cancel.root
                    && c.for_device == cancel.for_device
                    // Else due again since: the copy may have come after it.
                    && c.at_ms == cancel.at_ms
            }) {
                c.told = true;
            }
        });
    }

    /// The send a holder kept ended there: removes its cancels, returning one
    /// if there was.
    fn take_cancel(&self, holder: &str, root: &str, for_device: &str) -> Option<PendingCancel> {
        let mut taken = None;
        self.change_cancels(|cancels| {
            cancels.retain(|c| {
                let this = c.holder == holder && c.root == root && c.for_device == for_device;
                if this {
                    taken = Some(c.clone());
                }
                !this
            });
        });
        taken
    }

    /// The entry the user cancelled whose held copy was `root`, whichever
    /// holder kept it.
    fn cancelled(&self, root: &str, for_device: &str) -> Option<PendingCancel> {
        (lock(&self.cancels).iter())
            .find(|c| c.entry.is_some() && c.root == root && c.for_device == for_device)
            .cloned()
    }

    /// An entry for a copy of `transfer`'s send to `contact`, made beside its
    /// direct offer while that waits for its answer. `None` if it has one
    /// already. Added copying in one step: a moment as queued would let the
    /// delivery loop offer it direct a second time.
    fn add_alongside(
        &self,
        contact: ContactId,
        items: Vec<SendItem>,
        transfer: TransferId,
        copying: OutboxState,
    ) -> Result<Option<OutboxEntry>> {
        let entry = OutboxEntry {
            state: copying,
            // The same delivery, should it go direct after all.
            delivery: Some((self.history.delivery(&transfer)).unwrap_or(transfer.0.clone())),
            alongside: Some(transfer),
            ..new_entry(contact, items, None)?
        };
        let mut added = false;
        self.change(|entries| {
            let twin =
                |e: &OutboxEntry| e.alongside == entry.alongside && e.contact == entry.contact;
            if !entries.iter().any(twin) {
                entries.push(entry.clone());
                added = true;
            }
            Ok(())
        })?;
        Ok(added.then_some(entry))
    }

    /// The entry waiting beside `transfer`'s offer to `contact`, if any.
    pub(crate) fn alongside_of(
        &self,
        transfer: &TransferId,
        contact: &ContactId,
    ) -> Option<OutboxEntry> {
        lock(&self.entries)
            .iter()
            .find(|e| e.alongside.as_ref() == Some(transfer) && &e.contact == contact)
            .cloned()
    }

    /// The direct offer an entry waited beside ended without the send: it
    /// carries on as an ordinary entry. Returns it as it was.
    fn detach(&self, id: &OutboxId) -> Option<OutboxEntry> {
        let mut was = None;
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                was = Some(e.clone());
                e.alongside = None;
            }
            Ok(())
        });
        was
    }

    /// A queued entry starts going to `holder`; false if it isn't queued.
    fn set_copying(&self, id: &OutboxId, copying: OutboxState) -> bool {
        let mut set = false;
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| {
                &e.id == id && matches!(e.state, OutboxState::Queued | OutboxState::Copying { .. })
            }) {
                e.state = copying;
                set = true;
            }
            Ok(())
        });
        set
    }

    /// The holder has `bytes` of a copying entry. Told on whole percents only.
    /// Kept in memory, not saved: a copy cut off starts over anyway, and
    /// rewriting the whole Outbox 100 times a copy costs more than it tells (#413).
    fn copied(&self, id: &OutboxId, bytes: u64) {
        let percent = |done: u64, total: u64| done.saturating_mul(100) / total.max(1);
        let _ = self.change_unsaved(|entries| {
            if let Some(OutboxState::Copying { done, total, .. }) = entries
                .iter_mut()
                .find(|e| &e.id == id)
                .map(|e| &mut e.state)
                && percent(bytes, *total) != percent(*done, *total)
            {
                *done = bytes.min(*total);
            }
            Ok(())
        });
    }

    /// A copy that no holder took: the entry is queued again.
    fn not_copied(&self, id: &OutboxId) {
        let _ = self.change(|entries| {
            if let Some(e) = entries
                .iter_mut()
                .find(|e| &e.id == id && matches!(e.state, OutboxState::Copying { .. }))
            {
                e.state = OutboxState::Queued;
            }
            Ok(())
        });
    }

    /// A holder took a queued entry; false if it is no longer queued. `note`
    /// says why it was held when that isn't plain.
    fn set_held(&self, id: &OutboxId, state: OutboxState, note: Option<String>) -> bool {
        let mut held = false;
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| {
                &e.id == id && matches!(e.state, OutboxState::Queued | OutboxState::Copying { .. })
            }) {
                if let OutboxState::Held {
                    holder,
                    root,
                    copies,
                    ..
                } = &state
                {
                    let keeps = |h: &str| holder.0 == h || copies.iter().any(|c| c.holder.0 == h);
                    e.maybe_held.retain(|(h, r)| r != root || !keeps(h));
                }
                e.state = state;
                e.note = note;
                // From here, the time a holder can keep it.
                e.waiting_since_ms = now_ms();
                held = true;
            }
            Ok(())
        });
        held
    }

    /// `holder` is about to be handed the copy `root` of `id`: noted first, as
    /// its answer may never come. False if it was noted before.
    fn may_hold(&self, id: &OutboxId, holder: EndpointId, root: &str) -> bool {
        let copy = (holder.to_string(), root.to_owned());
        let mut new = false;
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id)
                && !e.maybe_held.contains(&copy)
            {
                e.maybe_held.push(copy);
                new = true;
            }
            Ok(())
        });
        new
    }

    /// `holder` answered that it didn't keep that copy.
    fn not_held(&self, id: &OutboxId, holder: EndpointId, root: &str) {
        let holder = holder.to_string();
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                e.maybe_held.retain(|(h, r)| *h != holder || r != root);
            }
            Ok(())
        });
    }

    /// Saves a cancel for each copy a holder has, or may have, of `entry`,
    /// before the entry leaves the list. Its holders hear it from
    /// [`Inner::tell_cancels`].
    pub(super) fn withdraw(&self, entry: &OutboxEntry, by_user: bool) -> Result<()> {
        let mut cancels = lock(&self.cancels);
        let mut next = cancels.clone();
        withdraw_copies(entry, &mut next, by_user);
        if next != *cancels {
            save_json(self.storage.as_ref(), CANCELS_KEY, &next)?;
            *cancels = next;
        }
        Ok(())
    }

    /// `device` was forgotten or blocked, or left My devices: no send waits
    /// for it to deliver (#726). It is told to drop its copy, and a send that
    /// nobody else holds waits here again.
    pub(crate) fn forget_holder(&self, device: &ContactId) {
        let held: Vec<(String, String)> = (self.list().into_iter())
            .filter_map(|e| match e.state {
                OutboxState::Held {
                    holder,
                    root,
                    copies,
                    ..
                } if holder == *device || copies.iter().any(|c| c.holder == *device) => {
                    Some((root, e.contact.0))
                }
                _ => None,
            })
            .collect();
        if held.is_empty() {
            return;
        }
        for (root, for_device) in held {
            self.cancel_copy(device.0.clone(), root.clone(), for_device.clone());
            let note = settle::HOLDER_LOST.to_owned();
            if let Err(e) = self.take_held(&device.0, &root, &for_device, false, Some(note), |_| {})
            {
                log::warn!("a send still waits for a holder that was removed: {e}");
            }
        }
        self.wake.notify_one();
    }

    /// Saves a cancel for `holder`'s copy, due again if it was told before: the
    /// copy may have been kept since.
    fn cancel_copy(&self, holder: String, root: String, for_device: String) {
        self.change_cancels(|cancels| {
            let same = |c: &&mut PendingCancel| {
                c.holder == holder && c.root == root && c.for_device == for_device
            };
            if let Some(c) = cancels.iter_mut().find(same) {
                (c.told, c.at_ms) = (false, now_ms());
                return;
            }
            cancels.push(PendingCancel {
                holder,
                root,
                for_device,
                entry: None,
                told: false,
                at_ms: now_ms(),
            });
        });
    }

    /// `holder`'s copy of `root` for `for_device` ended. The entry closes,
    /// and is returned, when `last` (delivered, declined) or when no other
    /// holder keeps a copy; otherwise only that holder leaves it. With
    /// `requeue`, an entry whose last copy ended undelivered goes back to the
    /// queue with that note instead (#321). `ending` runs before a closing
    /// entry leaves the list, with the Outbox lock held: it must not touch the
    /// Outbox.
    fn take_held(
        &self,
        holder: &str,
        root: &str,
        for_device: &str,
        last: bool,
        requeue: Option<String>,
        ending: impl FnOnce(&OutboxEntry),
    ) -> Result<Option<OutboxEntry>> {
        let mut taken = None;
        self.change(|entries| {
            let held = |e: &OutboxEntry| {
                e.contact.0 == for_device
                    && matches!(&e.state, OutboxState::Held { holder: h, root: r, copies, .. }
                        if r == root && (h.0 == holder || copies.iter().any(|c| c.holder.0 == holder)))
            };
            let Some(index) = entries.iter().position(held) else {
                return Ok(());
            };
            let OutboxState::Held {
                holder: h,
                holder_name,
                copies,
                ..
            } = &mut entries[index].state
            else {
                return Ok(());
            };
            copies.retain(|c| c.holder.0 != holder);
            if !last && h.0 != holder {
                // Another holder still keeps it.
            } else if !last && !copies.is_empty() {
                let next = copies.remove(0);
                *h = next.holder;
                *holder_name = next.holder_name;
            } else if let (false, Some(note)) = (last, requeue) {
                // Beside a direct offer: that goes on alone.
                if entries[index].alongside.is_some() {
                    entries.remove(index);
                } else {
                    wait_again(&mut entries[index], note);
                }
            } else {
                ending(&entries[index]);
                taken = Some(entries.remove(index));
            }
            Ok(())
        })?;
        Ok(taken)
    }

    /// `id` arrived after all: it leaves the list, `ending` run first as in
    /// [`Self::take_held`]. Returns it as it was.
    fn take_arrived(
        &self,
        id: &OutboxId,
        ending: impl FnOnce(&OutboxEntry),
    ) -> Result<Option<OutboxEntry>> {
        let mut taken = None;
        self.change(|entries| {
            if let Some(index) = entries.iter().position(|e| &e.id == id) {
                ending(&entries[index]);
                taken = Some(entries.remove(index));
            }
            Ok(())
        })?;
        Ok(taken)
    }

    /// `holder` made a copy of `root` for `for_device` on `copy` (#322): the
    /// entry lists it. False if no entry is held there.
    fn add_copy(&self, holder: &str, root: &str, for_device: &str, copy: HeldCopy) -> bool {
        let mut added = false;
        let _ = self.change(|entries| {
            for e in entries.iter_mut().filter(|e| e.contact.0 == for_device) {
                if let OutboxState::Held {
                    holder: h,
                    root: r,
                    copies,
                    ..
                } = &mut e.state
                    && h.0 == holder
                    && r == root
                {
                    if copy.holder != *h && !copies.iter().any(|c| c.holder == copy.holder) {
                        copies.push(copy.clone());
                    }
                    added = true;
                }
            }
            Ok(())
        });
        added
    }

    /// A holder that is gone for good (wiped, or reinstalled under a new key)
    /// never says how a send ended: once no copy can be left, the send waits
    /// here again (#726).
    pub(super) fn give_up_on_holders(&self) {
        let now = now_ms();
        let _ = self.change(|entries| {
            for e in entries.iter_mut() {
                if matches!(e.state, OutboxState::Held { .. })
                    && now >= e.waiting_since_ms.saturating_add(COPY_GONE_MS)
                {
                    wait_again(e, settle::EXPIRED.to_owned());
                }
            }
            Ok(())
        });
    }
}

impl Inner {
    /// A holder says a held send ended. The entry closes (or only leaves that
    /// holder, decision 9), and History records its end before the entry
    /// leaves the list, so no screen sees it gone with its end unknown.
    /// False when no entry holds `root` yet but one for `for_device` is
    /// queued or delivering: its hand-off may not have recorded the holder
    /// (a lost "Done", or the notice beat it), so the holder tells again. Also
    /// when the end couldn't be saved.
    pub(crate) fn settle_held(
        &self,
        holder: &str,
        root: &str,
        for_device: &str,
        outcome: HeldOutcome,
        receipt: Option<Receipt>,
    ) -> bool {
        let to = self.contacts.get(&ContactId(for_device.to_owned()));
        let recipient: Vec<String> = (to.iter())
            .flat_map(|to| {
                let others = self.other_devices(to).into_iter().map(|d| d.to_string());
                std::iter::once(to.id.0.clone()).chain(others)
            })
            .collect();
        let older_holder = (self.contacts.get(&ContactId(holder.to_owned())))
            .is_some_and(|c| !c.supports_receipts());
        let entries = self.outbox.list();
        let word = settle::Word {
            holder,
            root,
            for_device,
            outcome,
            receipt: receipt.as_ref(),
        };
        let known = settle::Known {
            entries: &entries,
            recipient: &recipient,
            recipient_signs: to.as_ref().is_some_and(Contact::supports_receipts),
            older_holder,
            cancel: (self.outbox.take_cancel(holder, root, for_device)).or_else(|| {
                // Proven by the recipient: the holders' own cancels stay.
                let signed = receipt.as_ref()?;
                let proven = recipient.contains(&signed.by.to_string())
                    && signed.checks_out(root, for_device);
                proven.then(|| self.outbox.cancelled(root, for_device))?
            }),
        };
        let (verify, settled) = settle::decide(&word, known);
        if verify {
            // It may have closed on an older holder's word already.
            let got = match to.as_ref().is_some_and(|c| self.only_receives(&c.id)) {
                true => crate::Delivery::Received,
                false => crate::Delivery::Delivered,
            };
            if let Some(row) = self.history.verify(root, got) {
                self.transfers.results_changed(&row);
            }
        }
        let ended = |entry: &OutboxEntry, outcome| {
            let to = Recipient::Contact {
                id: entry.contact.clone(),
            };
            let delivery = entry.delivery().to_owned();
            self.record_held_end(
                entry.id.clone(),
                delivery,
                entry.items.clone(),
                to,
                true,
                outcome,
            );
        };
        let (holder, last, requeue, outcome, unverified) = match settled {
            settle::Settle::Later => return false,
            settle::Settle::Cancelled {
                delivered,
                unverified,
            } => {
                if let Some(entry) = delivered {
                    self.delivered_before_cancel(&entry, unverified.then_some(root));
                }
                return true;
            }
            settle::Settle::Arrived(id) => {
                let arrived = |e: &OutboxEntry| ended(e, TransferOutcome::Completed);
                // Not saved: told again.
                let Ok(taken) = self.outbox.take_arrived(&id, arrived) else {
                    return false;
                };
                if let Some(entry) = &taken {
                    self.count_delivery(entry, Some(&TransferOutcome::Completed), now_ms());
                }
                // Held again meanwhile: those copies go, told by the loop.
                if let Some(entry) = taken
                    && let OutboxState::Held {
                        holder,
                        root,
                        copies,
                        ..
                    } = entry.state
                {
                    let holders =
                        std::iter::once(holder).chain(copies.into_iter().map(|c| c.holder));
                    self.outbox.change_cancels(|cancels| {
                        cancels.extend(holders.map(|holder| PendingCancel {
                            holder: holder.0,
                            root: root.clone(),
                            for_device: for_device.to_owned(),
                            entry: None,
                            told: false,
                            at_ms: now_ms(),
                        }));
                    });
                    self.outbox.wake.notify_one();
                }
                return true;
            }
            settle::Settle::Close {
                holder,
                last,
                requeue,
                outcome,
                unverified,
            } => (holder, last, requeue, outcome, unverified),
        };
        let requeue = requeue.map(str::to_owned);
        let saved = self
            .outbox
            .take_held(&holder, root, for_device, last, requeue, |entry| {
                if unverified {
                    let id = TransferId(entry.id.0.clone());
                    self.history.mark_unverified(&id, root);
                }
                ended(entry, outcome.clone());
            });
        match saved {
            // No receipt proves an unverified one, and nothing says it was lost.
            Ok(Some(mut entry)) if !unverified => {
                // Its holder ended it, so the copy did more than stand by.
                entry.alongside = None;
                self.count_delivery(&entry, Some(&outcome), now_ms());
            }
            Ok(_) => {}
            Err(e) => {
                log::warn!("a held send's end wasn't saved: {e}");
                return false;
            }
        }
        // An entry back in the queue is looked at now.
        self.outbox.wake.notify_one();
        true
    }

    /// A send the user cancelled had reached its recipient before the cancel
    /// arrived: its History row says delivered, `unverified` when only the
    /// holder says so.
    fn delivered_before_cancel(&self, entry: &OutboxId, unverified: Option<&str>) {
        let id = TransferId(entry.0.clone());
        let Some(row) = self.history.get(&id) else {
            return;
        };
        // Told before, by the recipient or the other holder.
        if row.outcome == TransferOutcome::Completed {
            return;
        }
        let Some(to) = row.recipients.into_iter().next() else {
            return;
        };
        if let Some(root) = unverified {
            self.history.mark_unverified(&id, root);
        }
        let outcome = TransferOutcome::Completed;
        let delivery = row.delivery.map_or_else(|| entry.0.clone(), |d| d.id);
        self.record_held_end(entry.clone(), delivery, row.sources, to, true, outcome);
    }

    /// A holder of a send from here copied it to another own holder (#322):
    /// the entry says "Held on A and B", and a cancel reaches both.
    pub(crate) fn held_copied(
        &self,
        holder: &str,
        root: &str,
        for_device: &str,
        copies: Vec<String>,
    ) -> bool {
        let to = self.contacts.get(&ContactId(for_device.to_owned()));
        let shared = to.map(|to| self.person_devices(&to)).unwrap_or_default();
        let name = |id: &str| {
            let contact = self.contacts.get(&ContactId(id.to_owned())).map(|c| c.name);
            let shared = || shared.iter().find(|d| d.id.0 == id).map(|d| d.name.clone());
            contact
                .or_else(shared)
                .unwrap_or_else(|| "another desktop".into())
        };
        // Untrusted: one valid device id, as a holder makes one copy.
        let copy = copies.into_iter().find(|c| net::parse_id(c).is_ok());
        copy.is_some_and(|copy| {
            let copy = HeldCopy {
                holder_name: name(&copy),
                holder: ContactId(copy),
            };
            self.outbox.add_copy(holder, root, for_device, copy)
        })
    }

    /// [`choose`] over my contacts now.
    pub(super) fn hand_off_choice(&self, waits: Waits, to: &Contact) -> Choice {
        choose(waits, to, &self.contacts.list(), &self.node.device_id())
    }

    /// The recipient's other devices, which may collect a send for `to`
    /// (decision 8): a contact's shared My devices, or my own group.
    fn other_devices(&self, to: &Contact) -> Vec<EndpointId> {
        let me = self.node.device_id();
        let ids: Vec<String> = if to.kind == ContactKind::MyDevice {
            self.group
                .entries()
                .into_iter()
                .filter(|e| e.member)
                .map(|e| e.id)
                .collect()
        } else {
            self.person_devices(to)
                .into_iter()
                .map(|d| d.id.0)
                .collect()
        };
        ids.into_iter()
            .filter(|id| *id != to.id.0 && *id != me)
            .filter_map(|id| net::parse_id(&id).ok())
            .collect()
    }

    /// My own devices that hold sends and are online now, those on the same
    /// network first: where "Hand to …" and "take sends right away" go.
    pub(crate) fn my_holders(&self) -> Vec<Contact> {
        own_holders(&self.contacts.list())
    }

    /// The state of a send going to `holder`, before it says how much it has.
    fn copying(holder: EndpointId, name: &str, total: u64) -> OutboxState {
        OutboxState::Copying {
            holder: ContactId(holder.to_string()),
            holder_name: name.to_owned(),
            done: 0,
            total,
        }
    }

    /// Seals a queued send for its offline recipient, once per entry (kept in
    /// `cache` between tries, so a retry offers the same root), and hands it
    /// to the first holder that takes it, and, when that is one of the sender's or
    /// recipient's own, to a second own holder (decision 7). Nothing to do
    /// when there's no holder.
    /// `own_only`: the user handed it to their own holder, so a contact's
    /// desktop is never asked (ADR 0013, "take sends right away").
    pub(super) async fn hold_queued(
        self: &Arc<Self>,
        entry: OutboxEntry,
        cache: &Cache,
        own_only: bool,
    ) -> Result<()> {
        let to = self.usable_contact(&entry.contact)?;
        let Choice::HandOver(holders) = self.hand_off_choice(Waits::Queued { own_only }, &to)
        else {
            return Ok(());
        };
        let for_device = net::parse_id(&to.id.0)?;
        let also = self.other_devices(&to);
        let cached = lock(cache).get(&entry.id).and_then(|c| c.sealed.clone());
        let content = match cached {
            Some(content) => content,
            None => {
                let plain = self.entry_content(&entry, cache).await?;
                let sealed_for: Vec<EndpointId> = std::iter::once(for_device)
                    .chain(also.iter().copied())
                    .collect();
                let content = Arc::new(self.seal_content(&plain, &sealed_for).await?);
                let mut cache = lock(cache);
                cache.entry(entry.id.clone()).or_default().sealed = Some(content.clone());
                content
            }
        };
        let also: Vec<String> = also.iter().map(ToString::to_string).collect();
        let mut taken: Vec<(EndpointId, String)> = Vec::new();
        let mut full = None;
        // Whether the first holder that took it can wake the recipient too.
        let mut waking = false;
        let expires_at_ms = Some(crate::held::hold_limit(now_ms()));
        for (holder, name, own) in holders {
            // A contact's desktop keeps the only copy; a second one is own.
            if taken.len() == 2 || (!taken.is_empty() && !own) {
                break;
            }
            // Only the recipient's or the sender's own holders learn its push ID.
            let push = to.push_id.clone().filter(|_| own);
            let pushed = push.is_some();
            // The first copy shows its progress: "Copying to Desktop… 40%".
            if taken.is_empty() {
                let copying = Self::copying(holder, &name, content.total);
                if !self.outbox.set_copying(&entry.id, copying) {
                    break;
                }
            }
            let (id, first) = (&entry.id, taken.is_empty());
            let copied = |done| {
                if first {
                    self.outbox.copied(id, done);
                }
            };
            let ask = HoldAsk {
                expires_at_ms,
                also: also.clone(),
                push,
                standby: false,
            };
            let answer = self.hand_copy(&entry.id, holder, &content, for_device, ask, copied);
            match answer.await {
                Ok(HandOff::Held) => {
                    waking |= taken.is_empty() && pushed;
                    taken.push((holder, name));
                    if !own {
                        break;
                    }
                }
                Ok(HandOff::Full) if taken.is_empty() => full = Some(name),
                Ok(_) => {}
                Err(e) => log::debug!("a holder didn't take a send: {e}"),
            }
        }
        let root = content.root.to_string();
        let Some((holder, holder_name)) = taken.first().cloned() else {
            self.outbox.not_copied(&entry.id);
            if let Some(name) = full {
                self.outbox.set_note(
                    &entry.id,
                    Some(format!("{name} is full, kept on this device instead")),
                );
            }
            return Ok(());
        };
        let copies = taken[1..]
            .iter()
            .map(|(h, name)| HeldCopy {
                holder: ContactId(h.to_string()),
                holder_name: name.clone(),
            })
            .collect();
        // Held although the contact shows online: say why (#162).
        let note = if to.online {
            Some(format!(
                "Couldn't reach {} from this device, so {holder_name} is delivering it",
                to.name
            ))
        } else {
            // The contact is the device: "Romeo", not "Romeo's phone", which
            // a tablet or a closed desktop app isn't.
            let name = &to.name;
            waking.then(|| format!("Held on {holder_name} · {holder_name} keeps waking {name}"))
        };
        let state = OutboxState::Held {
            holder: ContactId(holder.to_string()),
            holder_name,
            root: root.clone(),
            copies,
        };
        if !self.outbox.set_held(&entry.id, state, note) {
            // Cancelled or delivered meanwhile: the copies go too.
            for (h, _) in &taken {
                self.cancel_held(*h, root.clone(), to.id.0.clone());
            }
            return Ok(());
        }
        if to.online {
            self.usage.count_held_unreachable();
        }
        if taken.len() > 1 {
            for (h, _) in &taken {
                let copies = taken
                    .iter()
                    .filter(|(o, _)| o != h)
                    .map(|(o, _)| o.to_string())
                    .collect();
                let request = HoldRequest::Copies {
                    root: root.clone(),
                    for_device: to.id.0.clone(),
                    copies,
                };
                if let Err(e) = self.call_hold(*h, &request).await {
                    log::debug!("a holder didn't hear of the other copy: {e}");
                }
            }
        }
        Ok(())
    }

    /// Hands a copy of `entry` to `holder`. The entry says so first: the
    /// answer can get lost, or this app closed, after the holder kept it, and a
    /// cancel must still reach that copy (#726).
    async fn hand_copy(
        self: &Arc<Self>,
        entry: &OutboxId,
        holder: EndpointId,
        content: &Content,
        for_device: EndpointId,
        ask: HoldAsk,
        copied: impl Fn(u64),
    ) -> Result<HandOff> {
        let root = content.root.to_string();
        let new = self.outbox.may_hold(entry, holder, &root);
        let answer = (self.hand_off(holder, content, for_device, ask, copied)).await;
        match &answer {
            Ok(HandOff::Refused | HandOff::Full) if new => {
                self.outbox.not_held(entry, holder, &root);
            }
            // Cancelled or delivered meanwhile: that cancel may have come
            // before the copy.
            Err(_) if self.outbox.get(entry).is_none() => {
                self.cancel_held(holder, root, for_device.to_string());
            }
            _ => {}
        }
        answer
    }

    /// Copies `transfer`'s send to `contact` to my own `holder`, beside its
    /// direct offer still waiting for an answer (ADR 0013, "take sends right
    /// away"). The holder keeps it unoffered while this device is online; an
    /// answer to the direct offer drops it.
    pub(crate) fn copy_alongside(
        self: &Arc<Self>,
        transfer: &TransferId,
        contact: &ContactId,
        holder: &Contact,
    ) -> Result<()> {
        let to = self.usable_contact(contact)?;
        if !to.seals {
            return Err(CoreError::invalid(format!(
                "{} runs an older Waft that can't take held sends",
                to.name
            )));
        }
        if !holder.supports_standby() {
            return Err(CoreError::invalid(format!(
                "{} runs an older Waft that can't keep a copy beside a send",
                holder.name
            )));
        }
        let items = self.history.sources(transfer);
        if items.is_empty() || !self.transfers.is_running(transfer) {
            return Err(CoreError::not_found("send"));
        }
        let holder_id = net::parse_id(&holder.id.0)?;
        let copying = Self::copying(holder_id, &holder.name, 0);
        let added = (self.outbox).add_alongside(contact.clone(), items, transfer.clone(), copying);
        // Already copying (the switch and a tap at once): one copy is enough.
        let Some(entry) = added? else {
            return Ok(());
        };
        let (this, name) = (self.clone(), holder.name.clone());
        n0_future::task::spawn(async move {
            let work = crate::holding::HoldWork::start(&this);
            if let Err(e) = this.copy_entry_alongside(&entry, holder_id, &name).await {
                log::debug!("a copy beside a direct offer wasn't held: {e}");
                // Still beside its offer: that goes on alone. Detached: queued.
                match this.outbox.get(&entry.id) {
                    Some(e) if e.alongside.is_some() => drop(this.cancel_queued(&e.id, false)),
                    Some(e) => this.outbox.not_copied(&e.id),
                    None => {}
                }
            }
            drop(work);
        });
        Ok(())
    }

    async fn copy_entry_alongside(
        self: &Arc<Self>,
        entry: &OutboxEntry,
        holder: EndpointId,
        name: &str,
    ) -> Result<()> {
        let to = self.usable_contact(&entry.contact)?;
        let for_device = net::parse_id(&to.id.0)?;
        let also = self.other_devices(&to);
        let expires_at_ms = Some(crate::held::hold_limit(now_ms()));
        // shortcut: reads the files again, as the direct offer's content isn't
        // kept where this can reach it; share it if sealing big sends shows.
        let mut plain = self.import(&entry.items).await?;
        plain.delivery = Some(entry.delivery().to_owned());
        let sealed_for: Vec<EndpointId> = std::iter::once(for_device)
            .chain(also.iter().copied())
            .collect();
        let content = self
            .seal_copy(&plain, &sealed_for, entry.alongside.as_ref())
            .await?;
        let id = &entry.id;
        if !(self.outbox).set_copying(id, Self::copying(holder, name, content.total)) {
            return Ok(());
        }
        let ask = HoldAsk {
            expires_at_ms,
            also: also.iter().map(ToString::to_string).collect(),
            push: to.push_id.clone(),
            standby: true,
        };
        let copied = |done| self.outbox.copied(id, done);
        let answer = self.hand_copy(id, holder, &content, for_device, ask, copied);
        let answer = answer.await?;
        if answer != HandOff::Held {
            return Err(CoreError::network("the holder didn't take it"));
        }
        let root = content.root.to_string();
        let state = OutboxState::Held {
            holder: ContactId(holder.to_string()),
            holder_name: name.to_owned(),
            root: root.clone(),
            copies: Vec::new(),
        };
        if !self.outbox.set_held(id, state, None) {
            // Answered or cancelled meanwhile: the copy goes.
            self.cancel_held(holder, root, to.id.0);
        } else if self.outbox.get(id).is_some_and(|e| e.alongside.is_none()) {
            // The direct offer ended without the send meanwhile.
            self.release_held(holder, root, to.id.0);
        }
        Ok(())
    }

    /// Follows the direct offers copies wait beside: an answer drops the copy,
    /// any other end lets its holder deliver it. A waiting offer gets a copy
    /// when one of my desktops on this network takes sends right away.
    pub(super) fn follow_alongside(self: &Arc<Self>, event: &TransferEvent) {
        let finished = match &event.change {
            TransferChange::Recipient {
                recipient: Recipient::Contact { id },
                state,
            } => {
                let outcome = match state {
                    RecipientState::Waiting => return self.copy_right_away(&event.id, id),
                    RecipientState::Done => Some(&TransferOutcome::Completed),
                    RecipientState::Declined => Some(&TransferOutcome::Declined),
                    RecipientState::Failed {
                        error: CoreError::NoAnswer,
                    } => Some(&TransferOutcome::Failed {
                        error: CoreError::NoAnswer,
                    }),
                    RecipientState::Failed { .. } | RecipientState::Partial { .. } => None,
                    _ => return,
                };
                if let Some(entry) = self.outbox.alongside_of(&event.id, id) {
                    self.end_alongside(entry, outcome);
                }
                return;
            }
            TransferChange::Finished { outcome } => outcome,
            _ => return,
        };
        let beside = |e: &OutboxEntry| e.alongside.as_ref() == Some(&event.id);
        for entry in self.outbox.list().into_iter().filter(beside) {
            // We may have missed this recipient's decline in a mixed send.
            let saved = self.history.outbox_outcome(&entry, &event.id);
            self.end_alongside(entry, saved.as_ref().or(Some(finished)));
        }
    }

    pub(super) fn copy_right_away(self: &Arc<Self>, transfer: &TransferId, contact: &ContactId) {
        let Some(to) = self.contacts.get(contact) else {
            return;
        };
        let Choice::CopyAlongside(holder) = self.hand_off_choice(Waits::Offer, &to) else {
            return;
        };
        // A receive has no sources: only my own sends get a copy.
        if self.history.sources(transfer).is_empty() {
            return;
        }
        let tried = (transfer.clone(), contact.clone());
        if !lock(&self.outbox.copied_beside).insert(tried) {
            return;
        }
        if let Err(e) = self.copy_alongside(transfer, contact, &holder) {
            log::debug!("no copy beside a direct offer: {e}");
        }
    }

    /// The direct offer `entry` waits beside ended with `outcome`, or without
    /// an answer.
    pub(crate) fn end_alongside(
        self: &Arc<Self>,
        entry: OutboxEntry,
        outcome: Option<&TransferOutcome>,
    ) {
        if let Some(outcome) = outcome.filter(|o| answered(Some(o))) {
            if self.cancel_queued(&entry.id, false).is_ok() {
                self.count_delivery(&entry, Some(outcome), now_ms());
            }
            return;
        }
        // Not delivered direct: the copy delivers it, now or once it's held.
        if let Some(OutboxState::Held {
            holder,
            root,
            copies,
            ..
        }) = self.outbox.detach(&entry.id).map(|e| e.state)
        {
            let holders = std::iter::once(holder).chain(copies.into_iter().map(|c| c.holder));
            for holder in holders.filter_map(|h| net::parse_id(&h.0).ok()) {
                self.release_held(holder, root.clone(), entry.contact.0.clone());
            }
        }
    }

    /// Tells a holder a standby copy may be offered now, best effort: it
    /// offers it anyway once this device is offline.
    fn release_held(self: &Arc<Self>, holder: EndpointId, root: String, for_device: String) {
        self.tell_holder(holder, HoldRequest::Release { root, for_device });
    }

    /// Asks a holder to drop a send (answered directly, or gone another way).
    fn cancel_held(self: &Arc<Self>, holder: EndpointId, root: String, for_device: String) {
        (self.outbox).cancel_copy(holder.to_string(), root, for_device);
        self.tell_cancels();
    }

    /// Tells each holder the cancels it hasn't confirmed yet, a few tries
    /// each; the delivery loop calls this again on presence and its timer.
    pub(crate) fn tell_cancels(self: &Arc<Self>) {
        for cancel in self.outbox.untold_cancels() {
            let key = (
                cancel.holder.clone(),
                cancel.root.clone(),
                cancel.for_device.clone(),
            );
            if !lock(&self.outbox.telling).insert(key.clone()) {
                continue;
            }
            let Ok(holder) = net::parse_id(&cancel.holder) else {
                self.outbox
                    .take_cancel(&cancel.holder, &cancel.root, &cancel.for_device);
                lock(&self.outbox.telling).remove(&key);
                continue;
            };
            let inner = self.clone();
            n0_future::task::spawn(async move {
                let request = HoldRequest::Cancel {
                    root: cancel.root.clone(),
                    for_device: cancel.for_device.clone(),
                };
                for wait in [1, 2, 4, 8, 0] {
                    // Refused: it couldn't drop the copy yet, so it is told again.
                    if let Ok(HoldReply::Done | HoldReply::Unsupported) =
                        inner.call_hold(holder, &request).await
                    {
                        inner.outbox.cancel_told(&cancel);
                        break;
                    }
                    n0_future::time::sleep(Duration::from_secs(wait)).await;
                }
                lock(&inner.outbox.telling).remove(&key);
            });
        }
    }

    /// Sends `request` to a holder, trying again a few times (about 15 s in
    /// all): a missed cancel would let it deliver a send that already arrived.
    fn tell_holder(self: &Arc<Self>, holder: EndpointId, request: HoldRequest) {
        let inner = self.clone();
        n0_future::task::spawn(async move {
            for wait in [1, 2, 4, 8] {
                match inner.call_hold(holder, &request).await {
                    Ok(_) => return,
                    Err(e) => log::debug!("a holder missed {request:?}: {e}"),
                }
                n0_future::time::sleep(Duration::from_secs(wait)).await;
            }
            let _ = inner.call_hold(holder, &request).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::KEY;
    use super::super::tests::{item, no_folders, no_history};
    use super::*;
    use crate::DeviceKind;
    use crate::event::EventBus;
    use crate::my_devices::SharedDevice;
    use crate::platform::MemoryStorage;

    fn id() -> ContactId {
        ContactId(iroh::SecretKey::generate().public().to_string())
    }

    /// A contact that is online.
    fn device(name: &str, kind: ContactKind) -> Contact {
        Contact {
            kind,
            online: true,
            ..Contact::new(id(), name, DeviceKind::default())
        }
    }

    /// `of`, as a contact lists it among their My devices.
    fn shared(of: &Contact, holds: bool) -> SharedDevice {
        SharedDevice {
            id: of.id.clone(),
            name: of.name.clone(),
            device_kind: DeviceKind::default(),
            holds,
            at_ms: 0,
        }
    }

    fn says(choice: &Choice) -> String {
        match choice {
            Choice::Keep => "keep".into(),
            Choice::HandOver(holders) => {
                let names: Vec<String> = (holders.iter())
                    .map(|(_, name, own)| format!("{name}{}", if *own { " (own)" } else { "" }))
                    .collect();
                format!("hand over: {}", names.join(", "))
            }
            Choice::CopyAlongside(holder) => format!("copy beside: {}", holder.name),
        }
    }

    #[test]
    fn a_queued_send_is_handed_to_the_recipients_own_then_mine_then_a_contacts() {
        use ContactKind::{MyDevice, Person};
        let me = id();
        // Known only from Sara's list, so it has no presence here.
        let their_pc = device("Their PC", Person);
        let sara = Contact {
            seals: true,
            online: false,
            devices: vec![shared(&their_pc, true)],
            ..device("Sara", Person)
        };
        let my_pc = Contact {
            holds: true,
            ..device("My PC", MyDevice)
        };
        let friend = Contact {
            holds_for_contacts: true,
            ..device("Friend PC", Person)
        };
        let off = |c: &Contact| Contact {
            online: false,
            ..c.clone()
        };
        let blocked = |c: &Contact| Contact {
            blocked: true,
            ..c.clone()
        };
        let lists = |c: &Contact, devices: Vec<SharedDevice>| Contact {
            devices,
            ..c.clone()
        };
        let this = Contact {
            id: me.clone(),
            ..device("This device", Person)
        };
        let not_holding = Contact {
            holds: false,
            holds_for_contacts: true,
            ..my_pc.clone()
        };
        let not_for_contacts = Contact {
            holds: true,
            holds_for_contacts: false,
            ..friend.clone()
        };
        let no_key = Contact {
            id: ContactId("not a device key".into()),
            ..my_pc.clone()
        };
        let all = vec![friend.clone(), sara.clone(), my_pc.clone()];
        // (why, handed by the user, the recipient, everyone known, the choice)
        let table: Vec<(&str, bool, Contact, Vec<Contact>, &str)> = vec![
            (
                "the recipient's own, then mine, then a contact's",
                false,
                sara.clone(),
                all.clone(),
                "hand over: Their PC (own), My PC (own), Friend PC",
            ),
            (
                "handed by the user: my own only",
                true,
                sara.clone(),
                all.clone(),
                "hand over: My PC (own)",
            ),
            (
                "handed by the user while none of mine is online",
                true,
                sara.clone(),
                vec![friend.clone(), sara.clone(), off(&my_pc)],
                "keep",
            ),
            (
                "mine blocked and a contact's offline",
                false,
                sara.clone(),
                vec![off(&friend), sara.clone(), blocked(&my_pc)],
                "hand over: Their PC (own)",
            ),
            (
                "desktops whose holding is off",
                false,
                lists(&sara, vec![shared(&their_pc, false)]),
                vec![
                    not_for_contacts,
                    lists(&sara, vec![shared(&their_pc, false)]),
                    not_holding,
                ],
                "keep",
            ),
            (
                "never the recipient itself",
                false,
                my_pc.clone(),
                vec![friend.clone(), my_pc.clone()],
                "hand over: Friend PC",
            ),
            (
                "never this device",
                false,
                lists(&sara, vec![shared(&this, true)]),
                vec![lists(&sara, vec![shared(&this, true)])],
                "keep",
            ),
            (
                "the recipient's own that is my contact too: once, as theirs",
                false,
                lists(&sara, vec![shared(&friend, true)]),
                vec![
                    lists(&friend, vec![shared(&sara, false)]),
                    lists(&sara, vec![shared(&friend, true)]),
                ],
                "hand over: Friend PC (own)",
            ),
            (
                "an id that is no device key",
                false,
                lists(&sara, Vec::new()),
                vec![lists(&sara, Vec::new()), no_key],
                "keep",
            ),
            (
                "nobody holds",
                false,
                lists(&sara, Vec::new()),
                vec![lists(&sara, Vec::new())],
                "keep",
            ),
        ];
        for (why, own_only, to, contacts, want) in table {
            let choice = choose(Waits::Queued { own_only }, &to, &contacts, &me.0);
            assert_eq!(says(&choice), want, "{why}");
        }
    }

    #[test]
    fn a_waiting_offer_is_copied_only_to_my_own_holder_on_this_network() {
        use ContactKind::{MyDevice, Person};
        let me = id();
        let sara = Contact {
            seals: true,
            ..device("Sara", Person)
        };
        let my_pc = Contact {
            holds: true,
            holds_now: true,
            seals: true,
            route: Some(Route::Local),
            ..device("My PC", MyDevice)
        };
        let my_laptop = Contact {
            name: "My laptop".into(),
            id: id(),
            ..my_pc.clone()
        };
        let friend = Contact {
            kind: Person,
            holds_for_contacts: true,
            name: "Friend PC".into(),
            ..my_pc.clone()
        };
        let pc = |edit: fn(&mut Contact)| {
            let mut pc = my_pc.clone();
            edit(&mut pc);
            vec![pc]
        };
        let to = |edit: fn(&mut Contact)| {
            let mut to = sara.clone();
            edit(&mut to);
            to
        };
        // (why, the recipient, everyone known, the choice)
        let table: Vec<(&str, Contact, Vec<Contact>, &str)> = vec![
            (
                "one of mine on this network that takes sends right away",
                sara.clone(),
                vec![my_pc.clone()],
                "copy beside: My PC",
            ),
            (
                "two of them: the first",
                sara.clone(),
                vec![my_pc.clone(), my_laptop],
                "copy beside: My PC",
            ),
            (
                "reached over a relay",
                sara.clone(),
                pc(|c| c.route = Some(Route::Relay)),
                "keep",
            ),
            (
                "its switch is off",
                sara.clone(),
                pc(|c| c.holds_now = false),
                "keep",
            ),
            (
                "it doesn't hold",
                sara.clone(),
                pc(|c| c.holds = false),
                "keep",
            ),
            (
                "it is offline",
                sara.clone(),
                pc(|c| c.online = false),
                "keep",
            ),
            (
                "it is blocked",
                sara.clone(),
                pc(|c| c.blocked = true),
                "keep",
            ),
            ("a contact's desktop", sara.clone(), vec![friend], "keep"),
            (
                "a recipient that can't open sealed sends",
                to(|c| c.seals = false),
                vec![my_pc.clone()],
                "keep",
            ),
            (
                "a blocked recipient",
                to(|c| c.blocked = true),
                vec![my_pc.clone()],
                "keep",
            ),
            (
                "the offer is to that holder",
                my_pc.clone(),
                vec![my_pc.clone()],
                "keep",
            ),
            ("no holder", sara.clone(), Vec::new(), "keep"),
        ];
        for (why, to, contacts, want) in table {
            let choice = choose(Waits::Offer, &to, &contacts, &me.0);
            assert_eq!(says(&choice), want, "{why}");
        }
    }

    /// The switch and a tap at once make one copy, never seen as queued (which
    /// the delivery loop would offer direct again).
    #[test]
    fn a_send_gets_one_copy_beside_its_offer() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
            no_history(),
        );
        let copying = OutboxState::Copying {
            holder: ContactId("h".into()),
            holder_name: "Office PC".into(),
            done: 0,
            total: 0,
        };
        let add = || {
            let (c, t) = (ContactId("c".into()), TransferId("t".into()));
            outbox
                .add_alongside(c, vec![item()], t, copying.clone())
                .unwrap()
        };
        assert_eq!(add().unwrap().state, copying);
        assert!(add().is_none(), "a second copy");
        assert_eq!(outbox.list().len(), 1);
    }

    /// A holder that is gone for good never answers: past the longest time it
    /// could keep the send, it waits here again (#726).
    #[test]
    fn a_send_stops_waiting_for_a_holder_that_never_answers() {
        let storage = Arc::new(MemoryStorage::default());
        let load = || Outbox::load(storage.clone(), EventBus::new(), no_folders(), no_history());
        let outbox = load();
        let id = (outbox.enqueue(ContactId("c".into()), vec![item()], None))
            .unwrap()
            .id;
        let held = OutboxState::Held {
            holder: ContactId("h".into()),
            holder_name: "Old PC".into(),
            root: "r".into(),
            copies: Vec::new(),
        };
        assert!(outbox.set_held(&id, held.clone(), None));
        let held_for = |ms: u64| {
            let mut entries = outbox.list();
            entries[0].waiting_since_ms = now_ms() - ms;
            save_json(storage.as_ref(), KEY, &entries).unwrap();
            let outbox = load();
            outbox.give_up_on_holders();
            outbox.get(&id).unwrap()
        };
        assert_eq!(held_for(COPY_GONE_MS - 60_000).state, held);
        let entry = held_for(COPY_GONE_MS);
        assert_eq!(entry.state, OutboxState::Queued);
        assert_eq!(entry.note.as_deref(), Some(settle::EXPIRED));
        assert_eq!(entry.past_roots, ["r"], "a late receipt still counts");
    }

    /// Kept twice, a send closes once: when delivered, or when both copies ended.
    #[test]
    fn a_send_kept_twice_ends_once() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
            no_history(),
        );
        let held = || OutboxState::Held {
            holder: ContactId("h1".into()),
            holder_name: "One".into(),
            root: "r".into(),
            copies: vec![HeldCopy {
                holder: ContactId("h2".into()),
                holder_name: "Two".into(),
            }],
        };
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert!(outbox.set_held(&entry.id, held(), None));
        // The first copy expires: the second holder keeps it.
        assert_eq!(
            outbox
                .take_held("h1", "r", "c", false, None, |_| {})
                .unwrap(),
            None
        );
        assert!(matches!(&outbox.list()[0].state,
            OutboxState::Held { holder, copies, .. } if holder.0 == "h2" && copies.is_empty()));
        assert!(
            outbox
                .take_held("h2", "r", "c", false, None, |_| {})
                .unwrap()
                .is_some()
        );
        // Delivered by either: closed at once; the other's word changes nothing.
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert!(outbox.set_held(&entry.id, held(), None));
        assert!(
            outbox
                .take_held("h2", "r", "c", true, None, |_| {})
                .unwrap()
                .is_some()
        );
        assert_eq!(
            outbox
                .take_held("h1", "r", "c", true, None, |_| {})
                .unwrap(),
            None
        );
        assert!(outbox.list().is_empty());
        // The last copy expires: back to the queue, not closed (#321).
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert!(outbox.set_held(&entry.id, held(), None));
        let again = || Some("again".to_owned());
        assert_eq!(
            outbox
                .take_held("h1", "r", "c", false, again(), |_| {})
                .unwrap(),
            None
        );
        assert_eq!(
            outbox
                .take_held("h2", "r", "c", false, again(), |_| {})
                .unwrap(),
            None
        );
        assert_eq!(outbox.list()[0].state, OutboxState::Queued);
        assert_eq!(outbox.list()[0].note, again());
        // The second copy expires first: the first holder still keeps it, so a
        // cancel must still reach that holder.
        assert!(outbox.set_held(&entry.id, held(), None));
        outbox
            .take_held("h2", "r", "c", false, again(), |_| {})
            .unwrap();
        assert!(matches!(&outbox.list()[0].state,
            OutboxState::Held { holder, copies, .. } if holder.0 == "h1" && copies.is_empty()));
    }
}
