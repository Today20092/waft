//! Outbox: sends waiting for a contact to come online. The core delivers them,
//! not the UI: when the contact comes online, again after a failure, and after
//! a restart. An entry waiting 7 days goes `stale` and asks the user again.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use n0_future::time::{Instant, sleep_until};

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast::error::RecvError;

use iroh::EndpointId;

use crate::contacts::{Contact, ContactId, ContactKind};
use crate::drop_folder::DropFolders;
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::held::{HeldOutcome, Receipt};
use crate::history::{History, now_ms};
use crate::holding::x_hold::{HoldReply, HoldRequest};
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{
    Content, HandOff, HoldAsk, Recipient, RecipientState, SendItem, TransferChange, TransferEvent,
    TransferId, TransferOutcome,
};
use crate::{Inner, my_devices, net};

mod plan;
mod settle;

const KEY: &str = "outbox";
const CANCELS_KEY: &str = "outbox-cancels";
const STALE_AFTER_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Past the longest time a holder keeps a send (30 days), its copy is gone: a
/// cancel for it is forgotten, and a send still held waits here again.
const COPY_GONE_MS: u64 = 31 * 24 * 60 * 60 * 1000;
/// How often queued entries are looked at for contacts that are online.
/// Shorter in tests: the paused clock advances slowly while iroh runs, and
/// tests that wait for a sweep took ~50 s each on Windows.
const RETRY_TICK: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(60)
};
#[cfg(test)]
thread_local! {
    /// A test's own tick for the Cores it starts (`Core::start` runs on the
    /// test's thread): longer than a check's window proves the tick didn't help.
    pub(crate) static TEST_RETRY_TICK: std::cell::Cell<Duration> =
        const { std::cell::Cell::new(RETRY_TICK) };
}

#[cfg(test)]
thread_local! {
    /// A test's own [`HOLD_RETRY`] for the Cores it starts, as `TEST_RETRY_TICK`.
    pub(crate) static TEST_HOLD_RETRY: std::cell::Cell<Duration> =
        const { std::cell::Cell::new(HOLD_RETRY) };
}

/// The wait between offers to holders a Core starting now uses.
pub(crate) fn hold_retry() -> Duration {
    #[cfg(test)]
    return TEST_HOLD_RETRY.get();
    #[cfg(not(test))]
    HOLD_RETRY
}

/// The tick a Core starting now uses.
pub(crate) fn retry_tick() -> Duration {
    #[cfg(test)]
    return TEST_RETRY_TICK.get();
    #[cfg(not(test))]
    RETRY_TICK
}
/// Backoff after a failed delivery: 1 minute, doubling to 1 hour.
const RETRY_FIRST: Duration = Duration::from_secs(60);
const RETRY_MAX: Duration = Duration::from_secs(60 * 60);
/// Failed connections in a row after which a send to a contact who shows
/// online goes to a holder, as if the contact were offline (#162).
const MISSES_TO_HOLD: u8 = 2;
/// How long a send to an offline Contact that can be woken waits for the wake
/// before it goes to a holder (ADR 0013, "wake first, then hold").
pub(crate) const WAKE_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(8)
} else {
    Duration::from_secs(45)
};
/// How long a queued send waits before it is offered to holders again.
const HOLD_RETRY: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(12 * 60)
};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct OutboxId(pub String);

/// One send to hand to my own holder now (`Core::hand_to_holder`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HandOver {
    /// A queued Outbox entry, waking its recipient or waiting for them.
    Queued { id: OutboxId },
    /// A send's offer to `contact`, still waiting for their answer.
    Waiting {
        transfer: TransferId,
        contact: ContactId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OutboxState {
    /// Waiting for the contact to come online.
    Queued,
    /// A transfer is running for this entry.
    Delivering { transfer: TransferId },
    /// Waited 7 days. Not delivered until the user keeps it (`keep_outbox`) or cancels it.
    Stale,
    /// Being copied to one of my own holders: "Copying to `holder_name`… 40%".
    #[serde(rename_all = "camelCase")]
    Copying {
        holder: ContactId,
        holder_name: String,
        /// Bytes the holder has, of `total`; 0 until a newer holder says.
        done: u64,
        total: u64,
    },
    /// A holder keeps it until the contact is online (ADR 0013): "Held on
    /// `holder_name`: delivers when … is online". Cancelling deletes the copy.
    #[serde(rename_all = "camelCase")]
    Held {
        holder: ContactId,
        holder_name: String,
        /// The sealed send's root, as the holder knows it.
        root: String,
        /// A second holder keeping a copy (decision 7), if one took it.
        #[serde(default)]
        copies: Vec<HeldCopy>,
    },
}

/// Where the wake of an offline Contact stands, for a waiting send's row
/// (ADR 0016, #399).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WakeStage {
    /// Not woken: online, no push ID, or blocked.
    #[default]
    None,
    /// Woken, inside `WAKE_WAIT`.
    Waking,
    /// Woken, and `WAKE_WAIT` passed without it coming online.
    NoAnswer,
}

/// Another holder keeping a copy of a held send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HeldCopy {
    pub holder: ContactId,
    pub holder_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OutboxEntry {
    pub id: OutboxId,
    pub contact: ContactId,
    pub items: Vec<SendItem>,
    pub state: OutboxState,
    pub created_at_ms: u64,
    /// When the current 7-day wait started (creation, or the last "keep"), or
    /// a holder took it.
    #[serde(default)]
    pub waiting_since_ms: u64,
    /// Why it isn't held, when a holder refused: "Desktop is full, kept on
    /// this device instead".
    #[serde(default)]
    pub note: Option<String>,
    /// The id of the Drop folder it comes from, which its offer names (#159).
    #[serde(default)]
    pub drop_folder: Option<String>,
    /// The direct offer still waiting for its answer that this copy waits
    /// beside (ADR 0013, "take sends right away"): an answer there closes the
    /// entry. Cleared on a restart, which ends that offer.
    #[serde(default)]
    pub alongside: Option<TransferId>,
    /// Whether its Contact is being woken, while it waits for them.
    #[serde(default)]
    pub wake: WakeStage,
    /// Its files were moved or deleted, so it can't be sent (#321): stale,
    /// and not tried again until the user keeps it.
    #[serde(default)]
    pub files_gone: bool,
    /// Their device couldn't save it, such as for lack of room (#590): stale,
    /// and not tried again until the user keeps it.
    #[serde(default)]
    pub not_saved: bool,
    /// Roots of held copies that ended without proof of delivery: the
    /// recipient's receipt for one, arriving late, still closes the entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[specta(skip)]
    pub past_roots: Vec<String>,
    /// Holders handed a copy that didn't say whether they kept it, with that
    /// copy's root: a cancel goes to them too (#726).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[specta(skip)]
    pub maybe_held: Vec<(String, String)>,
    /// The delivery its tries are attempts at, when a send before it began
    /// that one (ADR 0020); else its own id names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(skip)]
    pub delivery: Option<String>,
    /// The device that got every byte of the last try but never said how it
    /// ended: only it is tried until it says, and no holder gets a copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(skip)]
    pub unsure: Option<ContactId>,
    /// The daily count hasn't had it yet (`Usage::count_delivery`). False for
    /// one saved by a version that didn't count deliveries: it stays out.
    #[serde(default)]
    #[specta(skip)]
    pub uncounted: bool,
}

impl OutboxEntry {
    /// Whether a holder took it to deliver, now or earlier. A copy beside a
    /// direct offer only stands by.
    fn via_holder(&self) -> bool {
        let held = matches!(self.state, OutboxState::Held { .. }) && self.alongside.is_none();
        held || !self.past_roots.is_empty()
    }

    pub(crate) fn delivery(&self) -> &str {
        self.delivery.as_deref().unwrap_or(&self.id.0)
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

fn new_entry(
    contact: ContactId,
    items: Vec<SendItem>,
    drop_folder: Option<String>,
) -> Result<OutboxEntry> {
    if items.is_empty() {
        return Err(CoreError::invalid("nothing to send"));
    }
    let now = now_ms();
    Ok(OutboxEntry {
        id: OutboxId(TransferId::random().0),
        contact,
        items,
        state: OutboxState::Queued,
        created_at_ms: now,
        waiting_since_ms: now,
        note: None,
        drop_folder,
        alongside: None,
        wake: WakeStage::None,
        files_gone: false,
        not_saved: false,
        past_roots: Vec::new(),
        maybe_held: Vec::new(),
        delivery: None,
        unsure: None,
        uncounted: true,
    })
}

pub(crate) struct Outbox {
    storage: Arc<dyn Storage>,
    events: EventBus,
    entries: Mutex<Vec<OutboxEntry>>,
    /// Told of every change, for each folder's status.
    drop_folders: Arc<DropFolders>,
    /// Told too, for the rows of sends whose recipients wait here.
    history: Arc<History>,
    /// Failed connections in a row per queued entry. Not saved: after a
    /// restart the count starts again.
    misses: Mutex<HashMap<OutboxId, u8>>,
    /// Wakes the delivery loop: an entry was queued for a Contact that may
    /// have come online meanwhile.
    pub(crate) wake: Arc<tokio::sync::Notify>,
    /// Queued entries the user handed to their own holder: no wake wait,
    /// own holders only, on any network.
    pub(crate) hand_now: Mutex<HashSet<OutboxId>>,
    /// Held entries whose direct offer a restart ended: their holders are
    /// told to stop waiting beside it.
    pub(crate) to_release: Mutex<Vec<OutboxId>>,
    /// Entries `load` found ended, with how and when: the delivery loop tells
    /// the daily count.
    ended_before: Mutex<Vec<(OutboxEntry, TransferOutcome, u64)>>,
    /// Offers that had their automatic copy tried, so a refusal isn't
    /// tried again on every pass.
    copied_beside: Mutex<HashSet<(TransferId, ContactId)>>,
    /// Cancels for holders' copies, saved until their holder confirms them.
    cancels: Mutex<Vec<PendingCancel>>,
    /// Simulate a crash after History records an answer, before this loop sees it.
    #[cfg(test)]
    pub(crate) stop_delivery: std::sync::atomic::AtomicBool,
    /// Cancels being told now, so each goes once at a time.
    telling: Mutex<HashSet<(String, String, String)>>,
}

/// Save every withdrawal before forgetting the standby. A second crash
/// between the two writes must neither lose the cancel nor duplicate it.
fn withdraw_copies(entry: &OutboxEntry, cancels: &mut Vec<PendingCancel>, by_user: bool) {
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

/// Nothing tries it again by itself. Someone who was asked and didn't answer
/// counts: another try would ask them again (#773).
fn answered(outcome: Option<&TransferOutcome>) -> bool {
    matches!(
        outcome,
        Some(
            TransferOutcome::Completed
                | TransferOutcome::Declined
                | TransferOutcome::Cancelled
                | TransferOutcome::Failed {
                    error: CoreError::NoAnswer
                }
        )
    )
}

impl Outbox {
    pub(crate) fn load(
        storage: Arc<dyn Storage>,
        events: EventBus,
        drop_folders: Arc<DropFolders>,
        history: Arc<History>,
    ) -> Self {
        let mut entries: Vec<OutboxEntry> = load_json(storage.as_ref(), KEY);
        let mut cancels: Vec<PendingCancel> = load_json(storage.as_ref(), CANCELS_KEY);
        cancels.retain(|c| now_ms().saturating_sub(c.at_ms) < COPY_GONE_MS);
        // History recorded the answer before broadcasting it. A restart can
        // land between those two steps, or before the loop reads the event.
        let mut ended_before = Vec::new();
        entries.retain(|entry| {
            let transfer = match &entry.state {
                OutboxState::Delivering { transfer } => transfer,
                _ => match &entry.alongside {
                    Some(transfer) => transfer,
                    None => return true,
                },
            };
            let outcome = history.outbox_outcome(entry, transfer);
            let Some(outcome) = outcome.filter(|o| answered(Some(o))) else {
                return true;
            };
            let at_ms = history.ended_at(transfer);
            ended_before.push((entry.clone(), outcome, at_ms));
            withdraw_copies(entry, &mut cancels, false);
            if entry.alongside.is_none() {
                history.outbox_ended(entry, transfer);
            }
            false
        });
        let saved = ended_before.is_empty()
            || save_json(storage.as_ref(), CANCELS_KEY, &cancels)
                .and_then(|()| save_json(storage.as_ref(), KEY, &entries))
                .is_ok();
        let mut to_release = Vec::new();
        // A delivery or copy interrupted by a restart goes back to the queue.
        for entry in &mut entries {
            if matches!(
                entry.state,
                OutboxState::Delivering { .. } | OutboxState::Copying { .. }
            ) {
                entry.state = OutboxState::Queued;
            }
            // The direct offer it waited beside ended with the restart.
            if let Some(transfer) = entry.alongside.take() {
                history.recover_alongside(&transfer, entry);
                if matches!(entry.state, OutboxState::Held { .. }) {
                    to_release.push(entry.id.clone());
                }
            }
            if entry.waiting_since_ms == 0 {
                entry.waiting_since_ms = entry.created_at_ms;
            }
            // shortcut: entries saved before 0.13 carried this note instead of
            // the flag; drop it once no install older than 0.13 remains.
            if entry.note.as_deref()
                == Some("The file was moved or deleted, so this can't be sent again")
            {
                entry.files_gone = true;
                entry.note = None;
            }
        }
        drop_folders.outbox_changed(&entries);
        if saved {
            history.outbox_changed(&entries);
        } else {
            log::warn!("could not save recovered Outbox, keeping its declines for next start");
            // Found again, and counted, at the next start.
            ended_before.clear();
        }
        Self {
            storage,
            events,
            drop_folders,
            history,
            entries: Mutex::new(entries),
            misses: Mutex::default(),
            wake: Arc::default(),
            hand_now: Mutex::default(),
            to_release: Mutex::new(to_release),
            ended_before: Mutex::new(ended_before),
            copied_beside: Mutex::default(),
            cancels: Mutex::new(cancels),
            #[cfg(test)]
            stop_delivery: Default::default(),
            telling: Mutex::default(),
        }
    }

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

    pub(crate) fn list(&self) -> Vec<OutboxEntry> {
        lock(&self.entries).clone()
    }

    /// [`Self::enqueue_again`], as a new delivery.
    #[cfg(test)]
    pub(crate) fn enqueue(
        &self,
        contact: ContactId,
        items: Vec<SendItem>,
        drop_folder: Option<String>,
    ) -> Result<OutboxEntry> {
        self.enqueue_again(contact, items, drop_folder, None)
    }

    /// Queues `items` for `contact`, from the Drop folder `drop_folder` if
    /// any, as another attempt at `delivery` if that is under way. The caller
    /// checks the contact exists.
    pub(crate) fn enqueue_again(
        &self,
        contact: ContactId,
        items: Vec<SendItem>,
        drop_folder: Option<String>,
        delivery: Option<String>,
    ) -> Result<OutboxEntry> {
        let entry = OutboxEntry {
            delivery,
            ..new_entry(contact, items, drop_folder)?
        };
        self.change(|entries| {
            entries.push(entry.clone());
            Ok(())
        })?;
        Ok(entry)
    }

    /// An entry for a copy of `transfer`'s send to `contact`, made beside its
    /// direct offer while that waits for its answer. `None` if it has one
    /// already. Added copying in one step: a moment as queued would let the
    /// delivery loop offer it direct a second time.
    pub(crate) fn add_alongside(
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

    pub(crate) fn get(&self, id: &OutboxId) -> Option<OutboxEntry> {
        lock(&self.entries).iter().find(|e| &e.id == id).cloned()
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
    pub(crate) fn detach(&self, id: &OutboxId) -> Option<OutboxEntry> {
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
    pub(crate) fn set_copying(&self, id: &OutboxId, copying: OutboxState) -> bool {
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
    pub(crate) fn copied(&self, id: &OutboxId, bytes: u64) {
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
    pub(crate) fn not_copied(&self, id: &OutboxId) {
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

    /// Removes an entry; returns it (a running delivery or a held copy to stop).
    #[cfg(test)]
    pub(crate) fn cancel(&self, id: &OutboxId) -> Result<OutboxEntry> {
        self.remove(id, |_| Ok(()))
    }

    fn remove(
        &self,
        id: &OutboxId,
        before: impl FnOnce(&OutboxEntry) -> Result<()>,
    ) -> Result<OutboxEntry> {
        let mut removed = None;
        self.change(|entries| {
            let index = entries
                .iter()
                .position(|e| &e.id == id)
                .ok_or_else(|| CoreError::not_found("outbox entry"))?;
            before(&entries[index])?;
            removed = Some(entries.remove(index));
            Ok(())
        })?;
        removed.ok_or_else(|| CoreError::not_found("outbox entry"))
    }

    /// A holder took a queued entry; false if it is no longer queued. `note`
    /// says why it was held when that isn't plain.
    pub(crate) fn set_held(&self, id: &OutboxId, state: OutboxState, note: Option<String>) -> bool {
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
    fn withdraw(&self, entry: &OutboxEntry, by_user: bool) -> Result<()> {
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

    /// A try to deliver `id` couldn't connect, or the connection broke.
    pub(crate) fn missed(&self, id: &OutboxId) {
        let mut misses = lock(&self.misses);
        let count = misses.entry(id.clone()).or_default();
        *count = count.saturating_add(1);
    }

    /// Whether `device` may have all of what `transfer`, a try of an entry,
    /// brings, or (`None`) is known not to.
    pub(crate) fn unsure(&self, transfer: &TransferId, device: Option<ContactId>) {
        // By the try, not its delivery: a send to several shares that (#590).
        let of = |e: &OutboxEntry| {
            e.unsure != device
                && matches!(&e.state, OutboxState::Delivering { transfer: t } if t == transfer)
        };
        if !lock(&self.entries).iter().any(of) {
            return;
        }
        let _ = self.change(|entries| {
            for e in entries.iter_mut().filter(|e| of(e)) {
                e.unsure = device.clone();
            }
            Ok(())
        });
    }

    /// `device` was forgotten or blocked: no send waits for its word.
    pub(crate) fn forget_unsure(&self, device: &ContactId) {
        let of = |e: &OutboxEntry| e.unsure.as_ref() == Some(device);
        if !lock(&self.entries).iter().any(of) {
            return;
        }
        let _ = self.change(|entries| {
            for e in entries.iter_mut().filter(|e| of(e)) {
                e.unsure = None;
            }
            Ok(())
        });
        self.wake.notify_one();
    }

    /// Whether `device` alone is to be offered `delivery`.
    pub(crate) fn only_to(&self, delivery: Option<&str>, device: &ContactId) -> bool {
        (lock(&self.entries).iter())
            .any(|e| Some(e.delivery()) == delivery && e.unsure.as_ref() == Some(device))
    }

    /// Whether `id`'s contact can't be reached from here although it may show
    /// online: a holder may then take it (#162).
    pub(crate) fn unreachable(&self, id: &OutboxId) -> bool {
        lock(&self.misses)
            .get(id)
            .is_some_and(|n| *n >= MISSES_TO_HOLD)
    }

    /// The queued entries a holder may take (ADR 0013): for a Contact that
    /// takes sealed sends and isn't blocked, while it is offline or, after
    /// the usual misses, out of reach from here (#162).
    /// Picked from `entries`, the list the caller acts on: one queued since
    /// would be marked as on its way to a holder and never go.
    pub(crate) fn holdable(
        &self,
        entries: &[OutboxEntry],
        contacts: &[Contact],
    ) -> Vec<OutboxEntry> {
        (entries.iter())
            .filter(|e| {
                e.state == OutboxState::Queued
                    && e.unsure.is_none()
                    && contacts.iter().any(|c| {
                        c.id == e.contact
                            && c.seals
                            && !c.blocked
                            && (!c.online || self.unreachable(&e.id))
                    })
            })
            .cloned()
            .collect()
    }

    /// A queued entry whose files were moved or deleted can't be sent: it goes
    /// stale, marked so, and isn't tried again until the user keeps it (#321).
    pub(crate) fn files_gone(&self, id: &OutboxId) {
        let _ = self.change(|entries| {
            if let Some(e) = entries
                .iter_mut()
                .find(|e| &e.id == id && e.state == OutboxState::Queued)
            {
                e.state = OutboxState::Stale;
                e.files_gone = true;
                e.note = None;
            }
            Ok(())
        });
    }

    fn set_wake(&self, id: &OutboxId, wake: WakeStage) {
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                e.wake = wake;
            }
            Ok(())
        });
    }

    pub(crate) fn set_note(&self, id: &OutboxId, note: Option<String>) {
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                e.note = note;
            }
            Ok(())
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

    /// Keeps waiting for a stale entry: another 7 days.
    pub(crate) fn keep(&self, id: &OutboxId) -> Result<()> {
        self.change(|entries| {
            let entry = entries
                .iter_mut()
                .find(|e| &e.id == id)
                .ok_or_else(|| CoreError::not_found("outbox entry"))?;
            entry.waiting_since_ms = now_ms();
            // The device that may have it never came back: try any of theirs.
            entry.unsure = None;
            if entry.state == OutboxState::Stale {
                entry.state = OutboxState::Queued;
                // "Files gone" or the like no longer holds once kept.
                entry.note = None;
                entry.files_gone = false;
                entry.not_saved = false;
            }
            Ok(())
        })
    }

    /// A holder that is gone for good (wiped, or reinstalled under a new key)
    /// never says how a send ended: once no copy can be left, the send waits
    /// here again (#726).
    fn give_up_on_holders(&self) {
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

    /// Marks entries stale after 7 days; returns how many just went stale.
    fn mark_stale(&self) -> u32 {
        let now = now_ms();
        let mut n = 0;
        let _ = self.change(|entries| {
            for e in entries.iter_mut() {
                if e.state == OutboxState::Queued && now >= e.waiting_since_ms + STALE_AFTER_MS {
                    e.state = OutboxState::Stale;
                    n += 1;
                }
            }
            Ok(())
        });
        n
    }

    /// Entries that just turned 7 days old undelivered, whatever they wait
    /// for: each is returned once, for the daily count.
    fn take_overdue(&self) -> Vec<OutboxEntry> {
        let now = now_ms();
        let mut overdue = Vec::new();
        let saved = self.change(|entries| {
            for e in entries.iter_mut() {
                // From when it was queued: "keep" starts another wait, not another send.
                if e.uncounted && now >= e.created_at_ms + STALE_AFTER_MS {
                    overdue.push(e.clone());
                    e.uncounted = false;
                }
            }
            Ok(())
        });
        // Not saved: still uncounted, so the next look returns them.
        if saved.is_err() {
            overdue.clear();
        }
        overdue
    }

    /// Queued, or a copy still going to a holder: direct wins over that copy.
    fn sendable(e: &OutboxEntry) -> bool {
        let copying = matches!(e.state, OutboxState::Copying { .. }) && e.alongside.is_none();
        e.state == OutboxState::Queued || copying
    }

    pub(crate) fn set_state(&self, id: &OutboxId, state: OutboxState) {
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                e.state = state;
            }
            Ok(())
        });
    }

    /// A delivery finished: drop the entry when done, declined, not answered or
    /// cancelled (by the user, from History), else queue it again and count a failed
    /// connection as a miss; any other failure starts the count again. One
    /// their device couldn't save waits for the user instead (#590). Returns
    /// the entry it dropped.
    fn finished(&self, transfer: &TransferId, outcome: &TransferOutcome) -> Option<OutboxEntry> {
        // The outcome says it, so a missed event can't turn a "no" into a retry.
        let dropped = answered(Some(outcome));
        let not_saved = matches!(
            outcome,
            TransferOutcome::Failed {
                error: CoreError::Storage { .. }
            }
        );
        let (mut requeued, mut closed) = (None, None);
        let saved = self.change(|entries| {
            let delivering =
                |e: &OutboxEntry| matches!(&e.state, OutboxState::Delivering { transfer: t } if t == transfer);
            if dropped {
                for e in entries.iter().filter(|e| delivering(e)) {
                    self.withdraw(e, false)?;
                    self.history.outbox_ended(e, transfer);
                    closed = Some(e.clone());
                }
                entries.retain(|e| !delivering(e));
            } else if let Some(e) = entries.iter_mut().find(|e| delivering(e)) {
                e.not_saved = not_saved;
                e.state = match not_saved {
                    true => OutboxState::Stale,
                    false => OutboxState::Queued,
                };
                requeued = Some(e.id.clone());
            }
            Ok(())
        });
        let Some(id) = requeued else {
            return closed.filter(|_| saved.is_ok());
        };
        // shortcut: every network error counts, including a receiver that
        // failed mid-send for its own reasons; a holder then retries it, which
        // is harmless. Split the error kinds if that ever misleads.
        if matches!(
            outcome,
            TransferOutcome::Failed {
                error: CoreError::Network { .. }
            }
        ) {
            self.missed(&id);
        } else {
            lock(&self.misses).remove(&id);
        }
        None
    }

    fn change(&self, edit: impl FnOnce(&mut Vec<OutboxEntry>) -> Result<()>) -> Result<()> {
        self.change_then(true, edit)
    }

    /// A change shown but left for the next saved change to write.
    fn change_unsaved(&self, edit: impl FnOnce(&mut Vec<OutboxEntry>) -> Result<()>) -> Result<()> {
        self.change_then(false, edit)
    }

    fn change_then(
        &self,
        save: bool,
        edit: impl FnOnce(&mut Vec<OutboxEntry>) -> Result<()>,
    ) -> Result<()> {
        let mut entries = lock(&self.entries);
        let mut next = entries.clone();
        edit(&mut next)?;
        if next == *entries {
            return Ok(());
        }
        if save {
            save_json(self.storage.as_ref(), KEY, &next)?;
        }
        *entries = next.clone();
        // Under the lock, so History never hears an older Outbox last.
        self.history.outbox_changed(&next);
        drop(entries);
        lock(&self.misses).retain(|id, _| next.iter().any(|e| &e.id == id));
        self.drop_folders.outbox_changed(&next);
        self.events.emit(CoreEvent::Outbox(next));
        Ok(())
    }
}

/// When an entry may be tried again: the first try is immediate, then the wait
/// doubles from 1 minute to 1 hour after each failure. The contact coming back
/// cuts a wait short once; again only after a wait has run out.
/// Also paces hand-offs to holders, the wakes of an offline Contact (keyed by
/// its id, ADR 0016) and the holder's own deliveries and notices.
pub(crate) struct Backoff<K = OutboxId> {
    next: HashMap<K, Wait>,
    first: Duration,
    max: Duration,
}

impl<K: Eq + std::hash::Hash + Clone> Default for Backoff<K> {
    fn default() -> Self {
        Self::new(RETRY_FIRST, RETRY_MAX)
    }
}

struct Wait {
    ends: Instant,
    length: Duration,
    cut_short: bool,
}

impl<K: Eq + std::hash::Hash + Clone> Backoff<K> {
    /// Waits from `first`, doubling up to `max`.
    pub(crate) fn new(first: Duration, max: Duration) -> Self {
        Self {
            next: HashMap::new(),
            first,
            max,
        }
    }

    /// Whether to try `id` now. The caller must then try it: saying yes to a
    /// contact that `came_back` uses up its early retry.
    pub(crate) fn take(&mut self, id: &K, now: Instant, came_back: bool) -> bool {
        let Some(wait) = self.next.get_mut(id) else {
            return true;
        };
        if wait.ends <= now {
            wait.cut_short = false;
        } else if came_back && !wait.cut_short {
            wait.cut_short = true;
        } else {
            return false;
        }
        true
    }

    pub(crate) fn failed(&mut self, id: &K, now: Instant) {
        let last = self.next.get(id);
        let length = last.map_or(self.first, |w| (w.length * 2).min(self.max));
        let wait = Wait {
            ends: now + length,
            length,
            cut_short: last.is_some_and(|w| w.cut_short),
        };
        self.next.insert(id.clone(), wait);
    }

    /// The first wait that ends after `time`.
    pub(crate) fn next_after(&self, time: Instant) -> Option<Instant> {
        let ends = self.next.values().map(|w| w.ends);
        ends.filter(|ends| *ends > time).min()
    }

    /// Makes `id` wait until `ends`; a failure after it waits as usual.
    pub(crate) fn wait_until(&mut self, id: &K, ends: Instant) {
        let wait = Wait {
            ends,
            length: self.first,
            cut_short: false,
        };
        self.next.insert(id.clone(), wait);
    }

    /// Whether `id` has a wait, ended or not.
    pub(crate) fn contains(&self, id: &K) -> bool {
        self.next.contains_key(id)
    }

    pub(crate) fn forget(&mut self, id: &K) {
        self.next.remove(id);
    }

    /// Drops entries that left the Outbox.
    pub(crate) fn retain(&mut self, keep: impl Fn(&K) -> bool) {
        self.next.retain(|id, _| keep(id));
    }
}

/// Each entry's content, imported once, and sealed once when a holder may take
/// it, kept between tries until the entry is held or leaves the Outbox (an
/// unreachable contact's entry goes between queued and delivering).
// shortcut: in memory, so a restart seals again under a new root; persist
// the header and a tag if a Done lost just before a restart matters.
type Cache = Mutex<HashMap<OutboxId, Cached>>;

#[derive(Default)]
struct Cached {
    plain: Option<Arc<Content>>,
    sealed: Option<Arc<Content>>,
}

/// The sender's side of holding (ADR 0013): hands a queued send to a holder,
/// settles its end, and cancels any entry.
impl Inner {
    /// An entry ended at `at_ms`, or (`None`) wasn't delivered in time: the
    /// daily count gets it, unless it has it already or someone said no.
    fn count_delivery(&self, entry: &OutboxEntry, outcome: Option<&TransferOutcome>, at_ms: u64) {
        let after_ms = match outcome {
            _ if !entry.uncounted => return,
            Some(TransferOutcome::Declined | TransferOutcome::Cancelled) => return,
            Some(TransferOutcome::Completed) => Some(at_ms.saturating_sub(entry.created_at_ms)),
            _ => None,
        };
        self.usage.count_delivery(after_ms, entry.via_holder());
    }

    /// `transfer`, a try of an entry, finished.
    fn try_finished(&self, transfer: &TransferId, outcome: &TransferOutcome) {
        if let Some(entry) = self.outbox.finished(transfer, outcome) {
            self.count_delivery(&entry, Some(outcome), self.history.ended_at(transfer));
        }
    }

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

    /// Cancels an entry in any state: stops its running delivery, or asks
    /// every holder of it to delete its copy. `by_user`: the user pressed
    /// Cancel, so History gets a row saying the send was cancelled.
    pub(crate) fn cancel_queued(self: &Arc<Self>, id: &OutboxId, by_user: bool) -> Result<()> {
        let entries = self.outbox.list();
        // Being delivered: that transfer's end says what arrived, and closes
        // the entry.
        let ending = entries.into_iter().find(|e| {
            by_user
                && e.id == *id
                && matches!(&e.state, OutboxState::Delivering { transfer } if self.transfers.cancel(transfer).is_ok())
        });
        let entry = match ending {
            Some(entry) => entry,
            None => self
                .outbox
                .remove(id, |entry| self.outbox.withdraw(entry, by_user))?,
        };
        let to = Recipient::Contact {
            id: entry.contact.clone(),
        };
        // A receipt for an ended copy may still turn the row into delivered.
        if by_user && !entry.past_roots.is_empty() {
            self.outbox.change_cancels(|cancels| {
                cancels.extend(entry.past_roots.iter().map(|root| PendingCancel {
                    holder: entry.contact.0.clone(),
                    root: root.clone(),
                    for_device: entry.contact.0.clone(),
                    entry: Some(entry.id.clone()),
                    told: true,
                    at_ms: now_ms(),
                }));
            });
        }
        // It had already failed: clearing it away is no change of mind.
        if by_user && entry.state == OutboxState::Stale {
            self.count_delivery(&entry, None, now_ms());
        }
        self.tell_cancels();
        let delivery = entry.delivery().to_owned();
        match entry.state {
            // The running transfer's own end gives History its row. Asked
            // again, when `by_user` did above, does nothing more.
            OutboxState::Delivering { transfer } => {
                let _ = self.transfers.cancel(&transfer);
                return Ok(());
            }
            OutboxState::Held { .. } => {
                if by_user {
                    let outcome = TransferOutcome::Cancelled;
                    self.record_held_end(entry.id, delivery, entry.items, to, true, outcome);
                }
                return Ok(());
            }
            // The copy's hand-off sees the entry gone and cancels it.
            OutboxState::Queued | OutboxState::Stale | OutboxState::Copying { .. } => {}
        }
        if by_user {
            let outcome = TransferOutcome::Cancelled;
            self.record_held_end(entry.id, delivery, entry.items, to, false, outcome);
        }
        Ok(())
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

    /// Holders to try for `to`, best first (decision 6): the recipient's own,
    /// the sender's own, then a contact's desktop that offers holding.
    /// Each comes with whether it is one of the sender's or recipient's own.
    fn holders_for(&self, to: &Contact) -> Vec<(EndpointId, String, bool)> {
        let me = self.node.device_id();
        let contacts = self.contacts.list();
        let reachable = |c: &Contact| c.online && !c.blocked;
        let theirs = my_devices::person_devices(&contacts, to)
            .into_iter()
            .filter(|d| d.holds)
            .map(|d| (d.id.0, d.name, true));
        let mine = contacts
            .iter()
            .filter(|c| c.kind == ContactKind::MyDevice && c.holds && reachable(c))
            .map(|c| (c.id.0.clone(), c.name.clone(), true));
        let others = contacts
            .iter()
            .filter(|c| c.kind == ContactKind::Person && c.holds_for_contacts && reachable(c))
            .map(|c| (c.id.0.clone(), c.name.clone(), false));
        let mut seen = HashSet::new();
        theirs
            .chain(mine)
            .chain(others)
            .filter(|(id, ..)| *id != to.id.0 && *id != me && seen.insert(id.clone()))
            .filter_map(|(id, name, own)| Some((net::parse_id(&id).ok()?, name, own)))
            .collect()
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

    /// Seals a queued send for its offline recipient, once per entry (kept in
    /// `cache` between tries, so a retry offers the same root), and hands it
    /// to the first holder that takes it, and, when that is one of the sender's or
    /// recipient's own, to a second own holder (decision 7). Nothing to do
    /// when there's no holder.
    /// An entry's imported content: imported once and kept between tries,
    /// for a direct send and for sealing it; read again when a file changed.
    async fn entry_content(&self, entry: &OutboxEntry, cache: &Cache) -> Result<Arc<Content>> {
        let kept = lock(cache).get(&entry.id).and_then(|c| c.plain.clone());
        // A file changed since: its old hash can't be sent, so read it again.
        if let Some(content) = kept.filter(|c| c.changed().is_none()) {
            return Ok(content);
        }
        let mut content = match self.import(&entry.items).await {
            Ok(content) => content,
            Err(e) => {
                // A file moved or deleted since: say so, and stop trying (#321).
                let (_, gone) = self.still_there(entry.items.clone()).await;
                if !gone.is_empty() {
                    self.outbox.files_gone(&entry.id);
                }
                return Err(e);
            }
        };
        content.drop_folder =
            (entry.drop_folder.as_deref()).and_then(|id| self.drop_folders.tag(id));
        content.delivery = Some(entry.delivery().to_owned());
        let content = Arc::new(content);
        lock(cache).entry(entry.id.clone()).or_default().plain = Some(content.clone());
        Ok(content)
    }

    /// Sends a queued entry direct to `target` once its import came back.
    fn send_queued(
        self: &Arc<Self>,
        entry: &OutboxEntry,
        target: ContactId,
        content: Result<Arc<Content>>,
    ) -> plan::Sent {
        // Gone files made it stale; any other failure backs off.
        let Ok(content) = content else {
            return plan::Sent::Failed;
        };
        // The read can take minutes: a Cancel or a Drop folder pause during
        // it wins (#353).
        let still_due = (self.outbox.get(&entry.id)).is_some_and(|e| Outbox::sendable(&e))
            && !(entry.drop_folder.as_deref()).is_some_and(|id| self.drop_folders.is_stopped(id));
        if !still_due {
            // Not a failed try: a resumed folder sends without a wait.
            return plan::Sent::NotDue;
        }
        let to = vec![Recipient::Contact { id: target }];
        match self.send_imported(
            content,
            entry.items.clone(),
            to,
            crate::transfer::IfUnreachable::Retry(&entry.id),
        ) {
            Ok(transfer) => {
                // It went direct: a note about holding is stale.
                if entry.note.is_some() {
                    self.outbox.set_note(&entry.id, None);
                }
                plan::Sent::Started(transfer)
            }
            Err(_) => plan::Sent::Failed,
        }
    }

    /// My own devices that hold sends and are online now, those on the same
    /// network first: where "Hand to …" and "take sends right away" go.
    pub(crate) fn my_holders(&self) -> Vec<Contact> {
        let mut mine: Vec<Contact> = (self.contacts.list().into_iter())
            .filter(|c| c.kind == ContactKind::MyDevice && c.holds && c.online && !c.blocked)
            .collect();
        mine.sort_by_key(|c| c.route != Some(crate::transfer::Route::Local));
        mine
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

    /// `own_only`: the user handed it to their own holder, so a contact's
    /// desktop is never asked (ADR 0013, "take sends right away").
    async fn hold_queued(
        self: &Arc<Self>,
        entry: OutboxEntry,
        cache: &Cache,
        own_only: bool,
    ) -> Result<()> {
        let to = self.usable_contact(&entry.contact)?;
        let mine: Vec<String> = self.my_holders().into_iter().map(|c| c.id.0).collect();
        let mut holders = self.holders_for(&to);
        if own_only {
            holders.retain(|(h, ..)| mine.contains(&h.to_string()));
        }
        if holders.is_empty() {
            return Ok(());
        }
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
    pub(crate) fn follow_alongside(self: &Arc<Self>, event: &TransferEvent) {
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

    fn copy_right_away(self: &Arc<Self>, transfer: &TransferId, contact: &ContactId) {
        // The switch costs a second upload, so only over this network.
        let local = |h: &Contact| h.holds_now && h.route == Some(crate::transfer::Route::Local);
        let Some(holder) = self.my_holders().into_iter().find(local) else {
            return;
        };
        let takes = self
            .contacts
            .get(contact)
            .is_some_and(|c| c.seals && !c.blocked && c.id != holder.id);
        // A receive has no sources: only my own sends get a copy.
        if !takes || self.history.sources(transfer).is_empty() {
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
    pub(crate) fn release_held(
        self: &Arc<Self>,
        holder: EndpointId,
        root: String,
        for_device: String,
    ) {
        self.tell_holder(holder, HoldRequest::Release { root, for_device });
    }

    /// Asks a holder to drop a send (answered directly, or gone another way).
    pub(crate) fn cancel_held(
        self: &Arc<Self>,
        holder: EndpointId,
        root: String,
        for_device: String,
    ) {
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

/// Delivers queued entries: on presence changes, when one is queued and on a
/// timer, with backoff per entry, and follows each delivery's transfer to its
/// end. Hands entries a holder may take to one (ADR 0013).
pub(crate) async fn run_delivery(inner: Weak<Inner>, retry_tick: Duration, hold_retry: Duration) {
    let Some((mut rx, wake)) = inner
        .upgrade()
        .map(|i| (i.events.subscribe(), i.outbox.wake.clone()))
    else {
        return;
    };
    let mut tick = n0_future::time::interval(retry_tick);
    let cache: Arc<Cache> = Arc::default();
    // Shared with the hand-offs, which report their end to it.
    let planner = Arc::new(Mutex::new(plan::Planner::new(hold_retry, Instant::now())));
    // Imports for direct sends run beside the loop, one per entry, so reading a
    // big send never holds up the others (#416); each comes back here.
    let (imported_tx, mut imported_rx) =
        tokio::sync::mpsc::unbounded_channel::<(OutboxEntry, ContactId, Result<Arc<Content>>)>();
    loop {
        let retry = lock(&planner).next();
        let (event, lagged) = tokio::select! {
            event = rx.recv() => match event {
                Ok(event) => (Some(event), false),
                Err(RecvError::Lagged(_)) => (None, true),
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => (None, false),
            () = wake.notified() => (None, false),
            () = sleep_until(retry.unwrap_or_else(Instant::now)), if retry.is_some() => (None, false),
            Some((entry, target, content)) = imported_rx.recv() => {
                let Some(this) = inner.upgrade() else { return };
                let sent = this.send_queued(&entry, target, content);
                lock(&planner).sent(&entry.id, sent, Instant::now());
                continue;
            }
        };
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        #[cfg(test)]
        if this
            .outbox
            .stop_delivery
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let now = Instant::now();
        if let Some(CoreEvent::Transfer(event)) = &event {
            this.follow_alongside(event);
        }
        // Held copies whose direct offer a restart ended: delivered from now.
        for id in std::mem::take(&mut *lock(&this.outbox.to_release)) {
            if let Some(entry) = this.outbox.get(&id) {
                this.end_alongside(entry, None);
            }
        }
        for (entry, outcome, at_ms) in std::mem::take(&mut *lock(&this.outbox.ended_before)) {
            this.count_delivery(&entry, Some(&outcome), at_ms);
        }
        // A failed delivery whose contact returned meanwhile is looked at now.
        // Bound first: a guard in an `if let` lives through its block.
        let ours = match &event {
            Some(CoreEvent::Transfer(event)) => lock(&planner).delivery(&event.id),
            _ => None,
        };
        if let Some(CoreEvent::Transfer(event)) = &event
            && let Some(entry) = ours
        {
            let mut early = false;
            if let TransferChange::Finished { outcome } = &event.change {
                this.try_finished(&event.id, outcome);
                let completed = *outcome == TransferOutcome::Completed;
                let unreachable = this.outbox.unreachable(&entry);
                early = lock(&planner).finished(&event.id, completed, unreachable, now);
            }
            if !early {
                continue;
            }
        } else if !matches!(
            // A resumed Drop folder's entries go now too.
            event,
            None | Some(CoreEvent::Contacts(_) | CoreEvent::DropFolders(_))
        ) {
            continue;
        }
        this.tell_cancels();
        // A delivery whose end this loop can't have seen (events skipped while
        // lagging, or not started by it) and that no longer runs: History has
        // its outcome if it finished; otherwise it goes back to the queue.
        for entry in this.outbox.list() {
            let OutboxState::Delivering { transfer } = &entry.state else {
                continue;
            };
            let unseen = lagged || !lock(&planner).tracks(transfer);
            if unseen && !this.transfers.is_running(transfer) {
                let outcome = this.history.outbox_outcome(&entry, transfer);
                match &outcome {
                    Some(outcome) => this.try_finished(transfer, outcome),
                    None => this.outbox.set_state(&entry.id, OutboxState::Queued),
                }
                let completed = outcome == Some(TransferOutcome::Completed);
                lock(&planner).ended_unseen(transfer, &entry.id, completed, now);
            }
        }
        // Offers waiting for their answer whose "waiting" this loop didn't
        // see (events skipped while lagging) get their automatic copy now.
        for status in this.transfers.statuses() {
            let sending = status.direction == crate::transfer::Direction::Send;
            for recipient in status
                .recipients
                .iter()
                .filter(|_| sending && status.outcome.is_none())
            {
                let key = crate::transfer::recipient_key(recipient);
                if let (Recipient::Contact { id }, Some(RecipientState::Waiting)) =
                    (recipient, status.states.get(&key))
                {
                    this.copy_right_away(&status.id, id);
                }
            }
        }
        lock(&this.outbox.copied_beside).retain(|(t, _)| this.transfers.is_running(t));
        // A handed entry delivered direct or cancelled before its turn.
        lock(&this.outbox.hand_now).retain(|id| this.outbox.get(id).is_some());
        // A copy whose direct offer ended unseen (events skipped while
        // lagging): History says whether it was answered.
        for entry in this.outbox.list() {
            if let Some(transfer) = &entry.alongside
                && !this.transfers.is_running(transfer)
            {
                let outcome = this.history.outbox_outcome(&entry, transfer);
                this.end_alongside(entry, outcome.as_ref());
            }
        }
        this.outbox.give_up_on_holders();
        this.usage.count_stale(this.outbox.mark_stale());
        for entry in this.outbox.take_overdue() {
            this.count_delivery(&entry, None, now_ms());
        }
        let entries = this.outbox.list();
        lock(&cache).retain(|id, _| {
            entries
                .iter()
                .any(|e| &e.id == id && !matches!(e.state, OutboxState::Held { .. }))
        });
        let contacts = this.contacts.list();
        let can_wake = this.platform.can_wake();
        let mine: Vec<ContactId> = this.my_holders().into_iter().map(|c| c.id).collect();
        let holdable = (this.outbox.holdable(&entries, &contacts).into_iter())
            .map(|e| {
                let handed = lock(&this.outbox.hand_now).contains(&e.id);
                let to = contacts.iter().find(|c| c.id == e.contact);
                let any_holder = to.is_some_and(|to| {
                    (this.holders_for(to).iter())
                        .any(|(h, ..)| !handed || mine.contains(&ContactId(h.to_string())))
                });
                plan::Holdable {
                    unreachable: this.outbox.unreachable(&e.id),
                    id: e.id,
                    contact: e.contact,
                    handed,
                    any_holder,
                }
            })
            .collect();
        let online: Vec<ContactId> = (contacts.iter())
            .filter(|c| c.online && !c.blocked)
            .map(|c| c.id.clone())
            .collect();
        let holders = (contacts.iter())
            .filter(|c| online.contains(&c.id))
            .filter(|c| c.holds || (c.kind == ContactKind::Person && c.holds_for_contacts))
            .map(|c| (c.id.clone(), c.holds_now, true))
            .chain(
                (contacts.iter().filter(|c| c.kind == ContactKind::Person))
                    .flat_map(|c| c.devices.iter().filter(|d| d.holds))
                    .map(|d| (d.id.clone(), false, false)),
            )
            .collect();
        let look = plan::Look {
            entries: &entries,
            reach: (contacts.iter())
                .map(|c| (c.id.clone(), my_devices::person_reach(&contacts, c)))
                .collect(),
            pushable: (contacts.iter())
                .filter(|c| can_wake && c.push_id.is_some() && !c.blocked)
                .map(|c| c.id.clone())
                .collect(),
            online,
            holders,
            right_away: contacts.iter().any(|c| {
                c.kind == ContactKind::MyDevice && c.holds && c.holds_now && c.online && !c.blocked
            }),
            paused: (entries.iter())
                .filter(|e| {
                    (e.drop_folder.as_deref()).is_some_and(|id| this.drop_folders.is_stopped(id))
                })
                .map(|e| e.id.clone())
                .collect(),
            holdable,
        };
        let actions = lock(&planner).plan(now, look);
        for action in actions {
            match action {
                plan::Action::Wake(device) => {
                    let push = contacts.iter().find(|c| c.id == device);
                    if let Some(push) = push.and_then(|c| c.push_id.clone()) {
                        this.platform.wake(push);
                    }
                }
                plan::Action::SetWake(id, stage) => this.outbox.set_wake(&id, stage),
                plan::Action::Import { id, target } => {
                    let Some(entry) = entries.iter().find(|e| e.id == id).cloned() else {
                        continue;
                    };
                    let (this, cache, imported) =
                        (this.clone(), cache.clone(), imported_tx.clone());
                    n0_future::task::spawn(async move {
                        let content = this.entry_content(&entry, &cache).await;
                        let _ = imported.send((entry, target, content));
                    });
                }
                plan::Action::KeepAwake(fresh) => this.transfers.keep_awake_for_outbox(fresh),
                plan::Action::HandOff { id, handed, epoch } => {
                    let Some(entry) = entries.iter().find(|e| e.id == id).cloned() else {
                        continue;
                    };
                    let (this, cache, planner, wake) =
                        (this.clone(), cache.clone(), planner.clone(), wake.clone());
                    n0_future::task::spawn(async move {
                        let work = crate::holding::HoldWork::start(&this);
                        if let Err(e) = this.hold_queued(entry, &cache, handed).await {
                            log::debug!("a queued send wasn't held: {e}");
                        }
                        lock(&this.outbox.hand_now).remove(&id);
                        lock(&planner).handed_off(&id, epoch, Instant::now());
                        drop(work);
                        wake.notify_one();
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use n0_future::time::sleep;
    use tokio::sync::broadcast;

    use super::*;
    use crate::platform::{BoxFuture, ItemData, MemoryStorage};
    use crate::transfer::{ItemSource, TransferEvent};
    use crate::{Contact, Core, DeviceKind, Discoverability, Notification, Platform};

    fn no_folders() -> Arc<DropFolders> {
        Arc::new(DropFolders::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
        ))
    }

    fn no_history() -> Arc<History> {
        Arc::new(History::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
        ))
    }

    /// Counts how often the core reads an item, which it does once per import.
    #[derive(Default)]
    struct CountingPlatform {
        reads: AtomicUsize,
        /// When set, a read says it began on the first and waits for the second.
        gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    }

    impl Platform for CountingPlatform {
        fn default_device_name(&self) -> String {
            "Test device".into()
        }

        fn load_secret(&self, _: &str) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn store_secret(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }

        fn notify(&self, _: Notification) {}

        fn keep_alive(&self, _: bool) {}

        fn read_item(&self, _: ItemSource) -> BoxFuture<Result<ItemData>> {
            // Only the first read waits at the gate.
            let first = self.reads.fetch_add(1, Ordering::SeqCst) == 0;
            let gate = self.gate.clone().filter(|_| first);
            Box::pin(async move {
                if let Some((began, release)) = gate {
                    began.notify_one();
                    release.notified().await;
                }
                Ok(ItemData::Bytes(b"x".to_vec()))
            })
        }
    }

    /// A Core with an entry queued for a contact that looks online but can't be
    /// reached, so every delivery fails.
    struct Unreachable {
        core: Core,
        platform: Arc<CountingPlatform>,
        events: broadcast::Receiver<CoreEvent>,
        contact: Contact,
    }

    impl Unreachable {
        async fn start() -> Self {
            Self::start_as(true).await
        }

        /// With `online` false the contact is away, so nothing is delivered yet.
        async fn start_as(online: bool) -> Self {
            let platform = Arc::new(CountingPlatform::default());
            let core = Core::start(platform.clone(), Arc::new(MemoryStorage::default()))
                .await
                .unwrap();
            let events = core.subscribe();
            let contact = Contact {
                online,
                ..Contact::new(
                    ContactId(iroh::SecretKey::generate().public().to_string()),
                    "Away",
                    DeviceKind::default(),
                )
            };
            // Keep the test device off the LAN.
            core.set_discoverability(Discoverability::ContactsOnly)
                .unwrap();
            core.inner.contacts.upsert(contact.clone()).unwrap();
            core.enqueue(contact.id.clone(), vec![item()]).unwrap();
            Self {
                core,
                platform,
                events,
                contact,
            }
        }

        /// Waits for the next delivery to start and returns when it did.
        async fn started(&mut self) -> Instant {
            self.transfer(|c| matches!(c, TransferChange::Started { .. }))
                .await
        }

        /// Waits for the running delivery to end and returns when it did.
        async fn failed(&mut self) -> Instant {
            self.transfer(|c| matches!(c, TransferChange::Finished { .. }))
                .await
        }

        async fn transfer(&mut self, wanted: impl Fn(&TransferChange) -> bool) -> Instant {
            tokio::time::timeout(3 * RETRY_MAX, async {
                loop {
                    if let CoreEvent::Transfer(TransferEvent { change, .. }) =
                        self.events.recv().await.unwrap()
                        && wanted(&change)
                    {
                        return Instant::now();
                    }
                }
            })
            .await
            .expect("a delivery in time")
        }

        /// The contact goes offline and comes back, as presence would report it.
        async fn reconnect(&self) {
            for online in [false, true] {
                let contact = Contact {
                    online,
                    ..self.contact.clone()
                };
                self.core.inner.contacts.upsert(contact).unwrap();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_return_retries_early_once_without_importing_again() {
        let mut t = Unreachable::start().await;
        t.started().await;
        let failed = t.failed().await;

        t.reconnect().await;
        assert!(
            t.started().await - failed < RETRY_FIRST,
            "the return cuts the wait short"
        );
        t.failed().await;

        t.reconnect().await;
        let again = tokio::time::timeout(Duration::from_secs(5), t.started()).await;
        assert!(again.is_err(), "a second return waits its turn");
        assert_eq!(t.platform.reads.load(Ordering::SeqCst), 1);
        t.core.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_send_cancelled_while_its_files_are_read_never_starts() {
        let (began, release) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let platform = Arc::new(CountingPlatform {
            gate: Some((began.clone(), release.clone())),
            ..Default::default()
        });
        let core = Core::start(platform, Arc::new(MemoryStorage::default()))
            .await
            .unwrap();
        let mut events = core.subscribe();
        core.set_discoverability(Discoverability::ContactsOnly)
            .unwrap();
        let contact = Contact {
            online: true,
            ..Contact::new(
                ContactId(iroh::SecretKey::generate().public().to_string()),
                "Online",
                DeviceKind::default(),
            )
        };
        core.inner.contacts.upsert(contact.clone()).unwrap();
        let id = core.enqueue(contact.id, vec![item()]).unwrap().id;

        began.notified().await;
        core.cancel_outbox(&id).unwrap();
        // The Cancelled row's own events.
        while events.try_recv().is_ok() {}
        release.notify_one();

        let started = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::Started { .. },
                    ..
                }) = events.recv().await.unwrap()
                {
                    return;
                }
            }
        })
        .await;
        assert!(started.is_err(), "a cancelled send never starts");
        assert_eq!(core.history().len(), 1, "only the Cancelled row");
        core.shutdown().await;
    }

    /// A big send still being read doesn't hold up another contact's (#416).
    #[tokio::test(start_paused = true)]
    async fn a_slow_import_does_not_block_another_contacts_delivery() {
        let (began, release) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let platform = Arc::new(CountingPlatform {
            gate: Some((began.clone(), release.clone())),
            ..Default::default()
        });
        let core = Core::start(platform, Arc::new(MemoryStorage::default()))
            .await
            .unwrap();
        let mut events = core.subscribe();
        core.set_discoverability(Discoverability::ContactsOnly)
            .unwrap();
        let online = |name: &str| Contact {
            online: true,
            ..Contact::new(
                ContactId(iroh::SecretKey::generate().public().to_string()),
                name,
                DeviceKind::default(),
            )
        };
        let (slow, other) = (online("Slow"), online("Other"));
        core.inner.contacts.upsert(slow.clone()).unwrap();
        core.inner.contacts.upsert(other.clone()).unwrap();
        core.enqueue(slow.id, vec![item()]).unwrap();
        began.notified().await;
        core.enqueue(other.id, vec![item()]).unwrap();

        let started = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::Started { .. },
                    ..
                }) = events.recv().await.unwrap()
                {
                    return;
                }
            }
        })
        .await;
        assert!(started.is_ok(), "the other send started while one was read");
        release.notify_one();
        core.shutdown().await;
    }

    /// A direct send that queues itself as unreachable is tried again at
    /// once, not on the next retry tick (#416).
    #[tokio::test(start_paused = true)]
    async fn an_unreachable_send_that_queues_itself_wakes_delivery() {
        TEST_RETRY_TICK.set(Duration::from_secs(60 * 60));
        let core = Core::start(
            Arc::new(CountingPlatform::default()),
            Arc::new(MemoryStorage::default()),
        )
        .await
        .unwrap();
        let mut events = core.subscribe();
        core.set_discoverability(Discoverability::ContactsOnly)
            .unwrap();
        let contact = Contact {
            online: true,
            ..Contact::new(
                ContactId(iroh::SecretKey::generate().public().to_string()),
                "Cut off",
                DeviceKind::default(),
            )
        };
        core.inner.contacts.upsert(contact.clone()).unwrap();
        let to = Recipient::Contact { id: contact.id };
        core.send(vec![item()], vec![to]).await.unwrap();

        // The direct try, then the queued entry's own, long before the tick.
        let tries = tokio::time::timeout(Duration::from_secs(5 * 60), async {
            let mut started = 0;
            while started < 2 {
                if let CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::Started { .. },
                    ..
                }) = events.recv().await.unwrap()
                {
                    started += 1;
                }
            }
        })
        .await;
        assert!(tries.is_ok(), "the queued entry waited for the tick");
        core.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn queueing_a_send_wakes_delivery_without_a_contacts_event() {
        let mut t = Unreachable::start_as(false).await;
        while t.events.try_recv().is_ok() {}
        let to = Recipient::Contact {
            id: t.contact.id.clone(),
        };
        let sent = t.core.send(vec![item()], vec![to]).await.unwrap();
        assert_eq!(sent.queued.len(), 1);
        sleep(Duration::from_secs(1)).await;
        let mut outbox = false;
        while let Ok(event) = t.events.try_recv() {
            assert!(
                !matches!(event, CoreEvent::Contacts(_)),
                "no Contacts event without a change"
            );
            outbox |= matches!(event, CoreEvent::Outbox(_));
        }
        assert!(outbox, "the UI hears of the queued entry");
        t.core.shutdown().await;
    }

    #[test]
    fn a_holder_may_take_an_entry_only_for_a_contact_that_takes_sealed_sends() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
            no_history(),
        );
        let contact = |id: &str, online, seals, blocked| Contact {
            online,
            seals,
            blocked,
            ..Contact::new(ContactId(id.into()), id, DeviceKind::default())
        };
        let contacts = [
            contact("away", false, true, false),
            contact("unsealed", false, false, false),
            contact("blocked", false, true, true),
            contact("here", true, true, false),
        ];
        for c in &contacts {
            outbox.enqueue(c.id.clone(), vec![item()], None).unwrap();
        }
        let held = || -> Vec<String> {
            let entries = outbox.holdable(&outbox.list(), &contacts).into_iter();
            entries.map(|e| e.contact.0).collect()
        };
        assert_eq!(held(), ["away"]);

        // Online, but out of reach from here after the usual misses (#162).
        let here = outbox.list().into_iter().find(|e| e.contact.0 == "here");
        let here = here.unwrap().id;
        outbox.missed(&here);
        assert_eq!(held(), ["away"], "one miss isn't enough");
        outbox.missed(&here);
        assert_eq!(held(), ["away", "here"]);
    }

    #[test]
    fn one_backoff_paces_hand_offs_and_a_return_cuts_the_wait() {
        let mut holds = Backoff::new(HOLD_RETRY, HOLD_RETRY);
        let (id, start) = (OutboxId("e".into()), Instant::now());
        assert!(holds.take(&id, start, false), "the first try is immediate");
        holds.failed(&id, start);
        let half = start + HOLD_RETRY / 2;
        assert!(!holds.take(&id, half, false));
        assert!(holds.take(&id, half, true), "a return cuts the wait short");
        holds.failed(&id, half);
        // The same wait each time, not doubled.
        assert!(!holds.take(&id, half + HOLD_RETRY / 2, false));
        assert!(holds.take(&id, half + HOLD_RETRY, false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_return_during_a_delivery_still_retries_early_once_it_fails() {
        let mut t = Unreachable::start().await;
        t.started().await;
        t.reconnect().await;
        let failed = t.failed().await;
        assert!(
            t.started().await - failed < RETRY_FIRST,
            "the return was missed while the delivery ran"
        );
        t.core.shutdown().await;
    }

    /// Marks the only entry as delivering `transfer`, as if an event about its
    /// end was missed while the delivery loop lagged.
    fn mid_delivery(t: &Unreachable, transfer: &TransferId) {
        let entry = t.core.inner.outbox.list().remove(0);
        t.core.inner.outbox.set_state(
            &entry.id,
            OutboxState::Delivering {
                transfer: transfer.clone(),
            },
        );
    }

    fn state_of(t: &Unreachable) -> Option<OutboxState> {
        t.core.inner.outbox.list().first().map(|e| e.state.clone())
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_whose_end_was_missed_is_settled_from_history() {
        let t = Unreachable::start_as(false).await;
        let done = TransferId("done".into());
        mid_delivery(&t, &done);
        for change in [
            TransferChange::Started {
                direction: crate::transfer::Direction::Send,
                items: vec![],
                recipients: vec![],
            },
            TransferChange::Finished {
                outcome: TransferOutcome::Completed,
            },
        ] {
            t.core.inner.history.record(&TransferEvent {
                id: done.clone(),
                change,
            });
        }
        sleep(RETRY_TICK + Duration::from_secs(1)).await;
        assert_eq!(state_of(&t), None, "delivered, so not sent again");
        assert_eq!(t.platform.reads.load(Ordering::SeqCst), 0);
        t.core.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_that_vanished_without_a_trace_is_queued_again() {
        let t = Unreachable::start_as(false).await;
        mid_delivery(&t, &TransferId("gone".into()));
        sleep(RETRY_TICK + Duration::from_secs(1)).await;
        assert_eq!(state_of(&t), Some(OutboxState::Queued));
        t.core.shutdown().await;
    }

    fn item() -> SendItem {
        SendItem {
            name: "a.txt".into(),
            size: 1,
            files: None,
            source: ItemSource::Path {
                path: "C:/a.txt".into(),
            },
        }
    }

    #[test]
    fn enqueue_persists_and_cancel_removes() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new(), no_folders(), no_history());
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert_eq!(
            Outbox::load(storage.clone(), EventBus::new(), no_folders(), no_history()).list(),
            vec![entry.clone()]
        );
        assert_eq!(outbox.cancel(&entry.id).unwrap().state, OutboxState::Queued);
        assert!(outbox.list().is_empty());
        assert!(outbox.cancel(&entry.id).is_err());
    }

    #[test]
    fn an_old_files_gone_note_loads_as_the_flag() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new(), no_folders(), no_history());
        let mut entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        entry.note = Some("The file was moved or deleted, so this can't be sent again".into());
        save_json(storage.as_ref(), KEY, &vec![entry]).unwrap();
        let loaded = Outbox::load(storage, EventBus::new(), no_folders(), no_history()).list();
        assert!(loaded[0].files_gone);
        assert_eq!(loaded[0].note, None);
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

    /// A Drop folder says what the Outbox holds for it, and that it is paused.
    #[test]
    fn drop_folder_status_follows_the_outbox() {
        use crate::drop_folder::{DropFolder, DropFolderStatus};
        let storage = Arc::new(MemoryStorage::default());
        let folder = DropFolder {
            id: "f".into(),
            path: "Scans".into(),
            contact: ContactId("c".into()),
            declined: false,
            paused: false,
            status: DropFolderStatus::UpToDate,
        };
        save_json(storage.as_ref(), "drop_folders", &vec![folder]).unwrap();
        let folders = Arc::new(DropFolders::load(storage.clone(), EventBus::new()));
        let status = || folders.list()[0].status;
        let outbox = Outbox::load(storage, EventBus::new(), folders.clone(), no_history());
        assert_eq!(status(), DropFolderStatus::UpToDate);

        let entry = (outbox.enqueue(
            ContactId("c".into()),
            vec![item(), item()],
            Some("f".into()),
        ))
        .unwrap();
        assert_eq!(status(), DropFolderStatus::Holding { count: 2 });
        folders.set_paused("f", true).unwrap();
        assert_eq!(status(), DropFolderStatus::Paused);
        folders.set_paused("f", false).unwrap();
        outbox.cancel(&entry.id).unwrap();
        assert_eq!(status(), DropFolderStatus::UpToDate);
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

    #[tokio::test(start_paused = true)]
    async fn retries_double_from_a_minute_to_an_hour() {
        let mut backoff = Backoff::default();
        let id = OutboxId("e".into());
        assert!(
            backoff.take(&id, Instant::now(), false),
            "the first try is immediate"
        );
        for minutes in [1, 2, 4, 8, 16, 32, 60, 60] {
            let failed = Instant::now();
            backoff.failed(&id, failed);
            let ends = backoff.next_after(failed).unwrap();
            assert_eq!(ends - failed, Duration::from_secs(minutes * 60));
            sleep_until(ends - Duration::from_secs(1)).await;
            assert!(!backoff.take(&id, Instant::now(), false));
            sleep_until(ends).await;
            assert!(backoff.take(&id, Instant::now(), false));
        }
        backoff.forget(&id);
        assert!(backoff.take(&id, Instant::now(), false));
        backoff.failed(&id, Instant::now());
        backoff.retain(|_| false);
        assert!(backoff.next.is_empty(), "entries that left are pruned");
    }

    #[tokio::test(start_paused = true)]
    async fn a_return_cuts_one_wait_short_until_a_wait_runs_out() {
        let mut backoff = Backoff::default();
        let id = OutboxId("e".into());
        backoff.failed(&id, Instant::now());
        assert!(backoff.take(&id, Instant::now(), true));
        backoff.failed(&id, Instant::now());
        assert!(!backoff.take(&id, Instant::now(), true), "not every time");
        sleep_until(backoff.next_after(Instant::now()).unwrap()).await;
        assert!(backoff.take(&id, Instant::now(), false));
        backoff.failed(&id, Instant::now());
        assert!(backoff.take(&id, Instant::now(), true));
    }

    /// Two failed connections in a row make an entry holdable; any other
    /// failure, or a success, starts the count again (#162).
    #[test]
    fn failed_connections_in_a_row_make_an_entry_unreachable() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
            no_history(),
        );
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        let t = TransferId("t".into());
        let fail = |error: CoreError| {
            outbox.set_state(
                &entry.id,
                OutboxState::Delivering {
                    transfer: t.clone(),
                },
            );
            outbox.finished(&t, &TransferOutcome::Failed { error });
        };
        fail(CoreError::network("couldn't connect to the device"));
        assert!(!outbox.unreachable(&entry.id), "one miss isn't enough");
        fail(CoreError::Busy);
        fail(CoreError::network("the device didn't answer"));
        assert!(!outbox.unreachable(&entry.id), "not in a row");
        fail(CoreError::network("the receiving device stopped"));
        assert!(outbox.unreachable(&entry.id));
        outbox.cancel(&entry.id).unwrap();
        assert!(
            lock(&outbox.misses).is_empty(),
            "entries that left are pruned"
        );
    }

    #[test]
    fn rejects_empty_sends() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
            no_history(),
        );
        assert!(outbox.enqueue(ContactId("c".into()), vec![], None).is_err());
    }

    #[test]
    fn goes_stale_after_a_week_until_kept() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
            no_history(),
        );
        let c = ContactId("c".into());
        let entry = outbox.enqueue(c.clone(), vec![item()], None).unwrap();
        outbox
            .change(|e| {
                e[0].waiting_since_ms -= STALE_AFTER_MS;
                Ok(())
            })
            .unwrap();
        assert_eq!(outbox.mark_stale(), 1);
        assert_eq!(outbox.mark_stale(), 0, "counted once");
        assert!(!Outbox::sendable(&outbox.list()[0]));
        assert_eq!(outbox.list()[0].state, OutboxState::Stale);
        outbox.keep(&entry.id).unwrap();
        assert!(Outbox::sendable(&outbox.list()[0]));
    }

    #[test]
    fn a_send_is_overdue_once_a_week_after_it_was_queued() {
        let storage = Arc::new(MemoryStorage::default());
        let load = || Outbox::load(storage.clone(), EventBus::new(), no_folders(), no_history());
        let outbox = load();
        let entry = (outbox.enqueue(ContactId("c".into()), vec![item()], None)).unwrap();
        assert!(outbox.take_overdue().is_empty());
        // Kept since, and held now: still the same send.
        let held = OutboxState::Held {
            holder: ContactId("h".into()),
            holder_name: String::new(),
            root: "r".into(),
            copies: Vec::new(),
        };
        outbox
            .change(|e| {
                e[0].created_at_ms -= STALE_AFTER_MS;
                e[0].state = held;
                Ok(())
            })
            .unwrap();
        let overdue = outbox.take_overdue();
        assert_eq!(overdue.len(), 1);
        assert!(overdue[0].uncounted && overdue[0].via_holder());
        let standby = OutboxEntry {
            alongside: Some(TransferId("t".into())),
            ..overdue[0].clone()
        };
        assert!(!standby.via_holder());
        assert!(!outbox.get(&entry.id).unwrap().uncounted);
        assert!(
            load().take_overdue().is_empty(),
            "once, also over a restart"
        );

        // Saved by a version that didn't count deliveries: stays out.
        let json = serde_json::to_value(&overdue[0]).unwrap();
        let mut json = json.as_object().unwrap().clone();
        json.remove("uncounted");
        let old: OutboxEntry = serde_json::from_value(json.into()).unwrap();
        assert!(!old.uncounted);
    }

    /// A send to two people is one delivery in two entries: not knowing
    /// whether Romeo's tablet has it says nothing about Julia (#590).
    #[test]
    fn being_unsure_of_one_person_never_moves_anothers_send() {
        let storage = Arc::new(MemoryStorage::default());
        let load = || Outbox::load(storage.clone(), EventBus::new(), no_folders(), no_history());
        let c = |id: &str| ContactId(id.into());
        let outbox = load();
        let queue = |to: &str| {
            let delivery = Some("d".to_owned());
            (outbox.enqueue_again(c(to), vec![item()], None, delivery)).unwrap()
        };
        let (romeo, julia) = (queue("romeo"), queue("julia"));
        for (entry, t) in [(&romeo, "1"), (&julia, "2")] {
            let transfer = TransferId(t.into());
            outbox.set_state(&entry.id, OutboxState::Delivering { transfer });
        }
        outbox.unsure(&TransferId("1".into()), Some(c("tablet")));
        // Kept over a restart, which ends the tries.
        let outbox = load();
        assert_eq!(outbox.get(&romeo.id).unwrap().unsure, Some(c("tablet")));
        assert_eq!(outbox.get(&julia.id).unwrap().unsure, None);
        assert!(outbox.only_to(Some("d"), &c("tablet")));
        assert!(!outbox.only_to(Some("d"), &c("julia")));
        // That tablet is forgotten, or the person keeps trying: any of their
        // devices may take it (#595).
        outbox.forget_unsure(&c("phone"));
        assert!(outbox.only_to(Some("d"), &c("tablet")));
        outbox.forget_unsure(&c("tablet"));
        assert_eq!(outbox.get(&romeo.id).unwrap().unsure, None);
    }

    #[test]
    fn a_declined_unanswered_or_cancelled_delivery_is_dropped_not_retried() {
        let no_answer = TransferOutcome::Failed {
            error: CoreError::NoAnswer,
        };
        for outcome in [
            TransferOutcome::Declined,
            no_answer,
            TransferOutcome::Cancelled,
        ] {
            let outbox = Outbox::load(
                Arc::new(MemoryStorage::default()),
                EventBus::new(),
                no_folders(),
                no_history(),
            );
            let entry = outbox
                .enqueue(ContactId("c".into()), vec![item()], None)
                .unwrap();
            let t = TransferId("t".into());
            outbox.set_state(
                &entry.id,
                OutboxState::Delivering {
                    transfer: t.clone(),
                },
            );
            let dropped = outbox.finished(&t, &outcome).map(|e| e.id);
            assert_eq!(dropped, Some(entry.id));
            assert!(outbox.list().is_empty(), "{outcome:?}");
        }
    }

    #[test]
    fn a_restart_requeues_deliveries_and_a_failure_retries() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new(), no_folders(), no_history());
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        let t = TransferId("t".into());
        outbox.set_state(
            &entry.id,
            OutboxState::Delivering {
                transfer: t.clone(),
            },
        );
        let reloaded = Outbox::load(storage, EventBus::new(), no_folders(), no_history());
        assert_eq!(reloaded.list()[0].state, OutboxState::Queued);

        let failed = TransferOutcome::Failed {
            error: CoreError::network("x"),
        };
        assert_eq!(outbox.finished(&t, &failed), None, "still waiting");
        assert_eq!(outbox.list()[0].state, OutboxState::Queued);
        outbox.set_state(
            &entry.id,
            OutboxState::Delivering {
                transfer: t.clone(),
            },
        );
        outbox.finished(&t, &TransferOutcome::Completed);
        assert!(outbox.list().is_empty());
    }
}
