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
use crate::control::Dial;
use crate::drop_folder::DropFolders;
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{
    Content, HandOff, HoldAsk, Recipient, RecipientState, SendItem, TransferChange, TransferEvent,
    TransferId, TransferOutcome,
};
use crate::wire::{HeldOutcome, Receipt, Request};
use crate::{Inner, my_devices, net};

const KEY: &str = "outbox";
const CANCELS_KEY: &str = "outbox-cancels";
const STALE_AFTER_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// A cancel is kept this long: past the longest time a holder keeps a send
/// (30 days), its copy is gone anyway.
const CANCEL_KEEP_MS: u64 = 31 * 24 * 60 * 60 * 1000;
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
    /// When the current 7-day wait started (creation, or the last "keep").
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
    })
}

pub(crate) struct Outbox {
    storage: Arc<dyn Storage>,
    events: EventBus,
    entries: Mutex<Vec<OutboxEntry>>,
    /// Told of every change, for each folder's status.
    drop_folders: Arc<DropFolders>,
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
    /// Offers that had their automatic copy tried, so a refusal isn't
    /// tried again on every pass.
    copied_beside: Mutex<HashSet<(TransferId, ContactId)>>,
    /// Cancels for holders' copies, saved until their holder confirms them.
    cancels: Mutex<Vec<PendingCancel>>,
    /// Cancels being told now, so each goes once at a time.
    telling: Mutex<HashSet<(String, String, String)>>,
}

impl Outbox {
    pub(crate) fn load(
        storage: Arc<dyn Storage>,
        events: EventBus,
        drop_folders: Arc<DropFolders>,
    ) -> Self {
        let mut entries: Vec<OutboxEntry> = load_json(storage.as_ref(), KEY);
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
            if entry.alongside.take().is_some() && matches!(entry.state, OutboxState::Held { .. }) {
                to_release.push(entry.id.clone());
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
        let mut cancels: Vec<PendingCancel> = load_json(storage.as_ref(), CANCELS_KEY);
        cancels.retain(|c| now_ms().saturating_sub(c.at_ms) < CANCEL_KEEP_MS);
        Self {
            storage,
            events,
            drop_folders,
            entries: Mutex::new(entries),
            misses: Mutex::default(),
            wake: Arc::default(),
            hand_now: Mutex::default(),
            to_release: Mutex::new(to_release),
            copied_beside: Mutex::default(),
            cancels: Mutex::new(cancels),
            telling: Mutex::default(),
        }
    }

    pub(crate) fn change_cancels(&self, f: impl FnOnce(&mut Vec<PendingCancel>)) {
        let mut cancels = lock(&self.cancels);
        f(&mut cancels);
        cancels.retain(|c| now_ms().saturating_sub(c.at_ms) < CANCEL_KEEP_MS);
        // shortcut: a failed write keeps the cancel in memory only, told until
        // a restart; the copy then waits for its holder's expiry.
        let _ = save_json(self.storage.as_ref(), CANCELS_KEY, &*cancels);
    }

    /// Cancels their holders haven't confirmed yet.
    pub(crate) fn untold_cancels(&self) -> Vec<PendingCancel> {
        lock(&self.cancels)
            .iter()
            .filter(|c| !c.told)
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

    pub(crate) fn list(&self) -> Vec<OutboxEntry> {
        lock(&self.entries).clone()
    }

    /// Queues `items` for `contact`, from the Drop folder `drop_folder` if
    /// any. The caller checks the contact exists.
    pub(crate) fn enqueue(
        &self,
        contact: ContactId,
        items: Vec<SendItem>,
        drop_folder: Option<String>,
    ) -> Result<OutboxEntry> {
        let entry = new_entry(contact, items, drop_folder)?;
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
    pub(crate) fn cancel(&self, id: &OutboxId) -> Result<OutboxEntry> {
        let mut removed = None;
        self.change(|entries| {
            let index = entries
                .iter()
                .position(|e| &e.id == id)
                .ok_or_else(|| CoreError::not_found("outbox entry"))?;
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
                e.state = state;
                e.note = note;
                held = true;
            }
            Ok(())
        });
        held
    }

    /// A try to deliver `id` couldn't connect, or the connection broke.
    pub(crate) fn missed(&self, id: &OutboxId) {
        let mut misses = lock(&self.misses);
        let count = misses.entry(id.clone()).or_default();
        *count = count.saturating_add(1);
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
    pub(crate) fn holdable(&self, contacts: &[Contact]) -> Vec<OutboxEntry> {
        self.list()
            .into_iter()
            .filter(|e| {
                e.state == OutboxState::Queued
                    && contacts.iter().any(|c| {
                        c.id == e.contact
                            && c.seals
                            && !c.blocked
                            && (!c.online || self.unreachable(&e.id))
                    })
            })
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
    ) -> Option<OutboxEntry> {
        let mut taken = None;
        let _ = self.change(|entries| {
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
            if !last && h.0 == holder && !copies.is_empty() {
                let next = copies.remove(0);
                *h = next.holder;
                *holder_name = next.holder_name;
            } else if let (false, Some(note)) = (last, requeue) {
                let entry = &mut entries[index];
                entry.state = OutboxState::Queued;
                entry.note = Some(note);
                // A fresh week's wait: the copy may have been kept longer.
                entry.waiting_since_ms = now_ms();
            } else if last || h.0 == holder {
                ending(&entries[index]);
                taken = Some(entries.remove(index));
            }
            Ok(())
        });
        taken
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
            if entry.state == OutboxState::Stale {
                entry.state = OutboxState::Queued;
                // "Files gone" or the like no longer holds once kept.
                entry.note = None;
                entry.files_gone = false;
            }
            Ok(())
        })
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

    /// The queued entries for `online` contacts; call `mark_stale` first.
    fn due(&self, online: &[ContactId]) -> Vec<OutboxEntry> {
        self.list()
            .into_iter()
            .filter(|e| Self::sendable(e) && online.contains(&e.contact))
            .collect()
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

    /// A delivery finished: drop the entry when done, declined or cancelled
    /// (by the user, from History), else queue it again and count a failed
    /// connection as a miss; any other failure starts the count again.
    fn finished(&self, transfer: &TransferId, outcome: &TransferOutcome) {
        // The outcome says it, so a missed event can't turn a "no" into a retry.
        let dropped = matches!(
            outcome,
            TransferOutcome::Declined | TransferOutcome::Cancelled
        );
        let mut requeued = None;
        let _ = self.change(|entries| {
            let delivering =
                |e: &OutboxEntry| matches!(&e.state, OutboxState::Delivering { transfer: t } if t == transfer);
            if *outcome == TransferOutcome::Completed || dropped {
                entries.retain(|e| !delivering(e));
            } else if let Some(e) = entries.iter_mut().find(|e| delivering(e)) {
                e.state = OutboxState::Queued;
                requeued = Some(e.id.clone());
            }
            Ok(())
        });
        let Some(id) = requeued else { return };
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
    /// A holder says a held send ended. The entry closes (or only leaves that
    /// holder, decision 9), and History records its end before the entry
    /// leaves the list, so no screen sees it gone with its end unknown.
    /// False when no entry holds `root` yet but one for `for_device` is
    /// queued or delivering: its hand-off may not have recorded the holder
    /// (a lost "Done", or the notice beat it), so the holder tells again.
    pub(crate) fn settle_held(
        &self,
        holder: &str,
        root: &str,
        for_device: &str,
        outcome: HeldOutcome,
        receipt: Option<Receipt>,
    ) -> bool {
        // Only the recipient's signed receipt proves delivery (#321). An older
        // recipient signs none, and an older holder (v0.10.0) asks for none,
        // so their word stands, marked as such (#443); otherwise a holder's
        // word alone only says its copy is gone.
        let to = self.contacts.get(&ContactId(for_device.to_owned()));
        let proven =
            (receipt.as_ref()).is_some_and(|r| self.signed_by_recipient(r, root, to.as_ref()));
        let older_holder = (self.contacts.get(&ContactId(holder.to_owned())))
            .is_some_and(|c| !c.supports_receipts());
        let mut unverified = false;
        let outcome = match outcome {
            HeldOutcome::Delivered if proven => {
                // It may have closed on an older holder's word already.
                self.history.verify(root);
                outcome
            }
            HeldOutcome::Delivered
                if !older_holder && to.as_ref().is_some_and(Contact::supports_receipts) =>
            {
                HeldOutcome::Removed
            }
            HeldOutcome::Delivered => {
                unverified = true;
                outcome
            }
            other => other,
        };
        // Straight from the recipient: it settles the entry whichever holder
        // keeps it, and is never told again.
        let direct = proven && receipt.as_ref().is_some_and(|r| r.by.to_string() == holder);
        // Cancelled here: it ended at the holder before the cancel arrived.
        if let Some(cancel) = self.outbox.take_cancel(holder, root, for_device) {
            if matches!(outcome, HeldOutcome::Delivered)
                && let Some(entry) = cancel.entry
            {
                self.delivered_before_cancel(&entry, unverified.then_some(root));
            }
            return true;
        }
        let entries = self.outbox.list();
        let ours = || entries.iter().filter(|e| e.contact.0 == for_device);
        let held =
            ours().any(|e| matches!(&e.state, OutboxState::Held { root: r, .. } if r == root));
        let listed = ours().any(|e| {
            matches!(&e.state, OutboxState::Held { root: r, holder: h, copies, .. }
                if r == root && (h.0 == holder || copies.iter().any(|c| c.holder.0 == holder)))
        });
        // A copy another holder made that this device hasn't heard of yet
        // (#322): told again once that holder says, so its end isn't lost.
        // The recipient's own receipt is no holder's word: it settles now.
        if held && !listed && !direct {
            return false;
        }
        let handing_over = ours().any(|e| {
            matches!(
                e.state,
                OutboxState::Queued | OutboxState::Delivering { .. }
            )
        });
        // shortcut: a notice for a cancelled send is told again while another
        // send to the same device waits; harmless, it settles nothing.
        if !held && handing_over && !direct {
            return false;
        }
        let keeper = entries.iter().find_map(|e| match &e.state {
            OutboxState::Held {
                holder: h, root: r, ..
            } if r == root && e.contact.0 == for_device => Some(h.0.clone()),
            _ => None,
        });
        let holder = keeper
            .filter(|_| direct)
            .unwrap_or_else(|| holder.to_owned());
        let last = outcome.is_last();
        // The last copy gone undelivered: it waits here again, to be held
        // again or sent direct (#321).
        let requeue = match outcome {
            HeldOutcome::Expired => Some("The held copy expired, so it waits here again"),
            HeldOutcome::Removed => Some("The holder no longer has it, so it waits here again"),
            _ => None,
        };
        let outcome = match outcome {
            HeldOutcome::Delivered => TransferOutcome::Completed,
            HeldOutcome::Declined => TransferOutcome::Declined,
            // Not a "no": the recipient's Waft can't open what an older one sealed.
            HeldOutcome::Outdated => TransferOutcome::Failed {
                error: CoreError::invalid(
                    "it was sealed by an older version of Waft: update Waft on your devices and send it again",
                ),
            },
            HeldOutcome::Expired => TransferOutcome::HeldExpired,
            HeldOutcome::Removed => TransferOutcome::HeldRemoved,
        };
        let requeue = requeue.map(str::to_owned);
        self.outbox
            .take_held(&holder, root, for_device, last, requeue, |entry| {
                let to = Recipient::Contact {
                    id: entry.contact.clone(),
                };
                let id = TransferId(entry.id.0.clone());
                if unverified {
                    self.history.mark_unverified(&id, root);
                }
                self.record_held_end(entry.id.clone(), entry.items.clone(), to, true, outcome);
            });
        // An entry back in the queue is looked at now.
        self.outbox.wake.notify_one();
        true
    }

    /// Whether `receipt` for `root` is signed by the device it was for, or by
    /// another of the recipient's that may collect it (decision 8), but never
    /// by a device holding a copy: a holder only passes a receipt on.
    fn signed_by_recipient(&self, receipt: &Receipt, root: &str, to: Option<&Contact>) -> bool {
        let Some(to) = to else { return false };
        let by = receipt.by.to_string();
        let holds_it = self.outbox.list().iter().any(|e| {
            matches!(&e.state, OutboxState::Held { holder, root: r, copies, .. }
                if r == root && (holder.0 == by || copies.iter().any(|c| c.holder.0 == by)))
        });
        let theirs = by == to.id.0 || self.other_devices(to).contains(&receipt.by);
        theirs && !holds_it && receipt.checks_out(root, &to.id.0)
    }

    /// Cancels an entry in any state: stops its running delivery, or asks
    /// every holder of it to delete its copy. `by_user`: the user pressed
    /// Cancel, so History gets a row saying the send was cancelled.
    pub(crate) fn cancel_queued(self: &Arc<Self>, id: &OutboxId, by_user: bool) -> Result<()> {
        let entry = self.outbox.cancel(id)?;
        let to = Recipient::Contact {
            id: entry.contact.clone(),
        };
        match entry.state {
            // The running transfer's own end gives History its row.
            OutboxState::Delivering { transfer } => {
                let _ = self.transfers.cancel(&transfer);
                return Ok(());
            }
            OutboxState::Held {
                holder,
                root,
                copies,
                ..
            } => {
                let holders = std::iter::once(holder).chain(copies.into_iter().map(|c| c.holder));
                let row = by_user.then(|| entry.id.clone());
                for holder in holders.filter_map(|h| net::parse_id(&h.0).ok()) {
                    self.cancel_held_for(
                        holder,
                        root.clone(),
                        entry.contact.0.clone(),
                        row.clone(),
                    );
                }
                if by_user {
                    let outcome = TransferOutcome::Cancelled;
                    self.record_held_end(entry.id, entry.items, to, true, outcome);
                }
                return Ok(());
            }
            // The copy's hand-off sees the entry gone and cancels it.
            OutboxState::Queued | OutboxState::Stale | OutboxState::Copying { .. } => {}
        }
        if by_user {
            let outcome = TransferOutcome::Cancelled;
            self.record_held_end(entry.id, entry.items, to, false, outcome);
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
        let Some(to) = row.recipients.into_iter().next() else {
            return;
        };
        if let Some(root) = unverified {
            self.history.mark_unverified(&id, root);
        }
        let outcome = TransferOutcome::Completed;
        self.record_held_end(entry.clone(), row.sources, to, true, outcome);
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
        backoff: &mut Backoff,
        deliveries: &mut HashMap<TransferId, OutboxId>,
        waited: &mut HashSet<OutboxId>,
    ) {
        let now = Instant::now();
        // Gone files made it stale; any other failure backs off.
        let Ok(content) = content else {
            backoff.failed(&entry.id, now);
            return;
        };
        // The read can take minutes: a Cancel or a Drop folder pause during
        // it wins (#353).
        let still_due = (self.outbox.get(&entry.id)).is_some_and(|e| Outbox::sendable(&e))
            && !(entry.drop_folder.as_deref()).is_some_and(|id| self.drop_folders.is_stopped(id));
        if !still_due {
            // Not a failed try: a resumed folder sends without a wait.
            backoff.forget(&entry.id);
            return;
        }
        let to = vec![Recipient::Contact { id: target }];
        match self.send_imported(
            content,
            entry.items.clone(),
            to,
            crate::transfer::IfUnreachable::Retry,
        ) {
            Ok(transfer) => {
                deliveries.insert(transfer.clone(), entry.id.clone());
                (self.outbox).set_state(&entry.id, OutboxState::Delivering { transfer });
                // It went direct: a note about holding is stale.
                waited.remove(&entry.id);
                if entry.note.is_some() {
                    self.outbox.set_note(&entry.id, None);
                }
            }
            Err(_) => backoff.failed(&entry.id, now),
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
                also: also.clone(),
                push,
                standby: false,
            };
            match self
                .hand_off(holder, &content, for_device, ask, copied)
                .await
            {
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
                let request = Request::HoldCopies {
                    root: root.clone(),
                    for_device: to.id.0.clone(),
                    copies,
                };
                if let Err(e) = self.call(*h, Dial::Quick, &request).await {
                    log::debug!("a holder didn't hear of the other copy: {e}");
                }
            }
        }
        Ok(())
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
                    Some(e) if e.alongside.is_some() => drop(this.outbox.cancel(&e.id)),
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
        // shortcut: reads the files again, as the direct offer's content isn't
        // kept where this can reach it; share it if sealing big sends shows.
        let plain = self.import(&entry.items).await?;
        let sealed_for: Vec<EndpointId> = std::iter::once(for_device)
            .chain(also.iter().copied())
            .collect();
        let content = self.seal_content(&plain, &sealed_for).await?;
        let id = &entry.id;
        if !(self.outbox).set_copying(id, Self::copying(holder, name, content.total)) {
            return Ok(());
        }
        let ask = HoldAsk {
            also: also.iter().map(ToString::to_string).collect(),
            push: to.push_id.clone(),
            standby: true,
        };
        let copied = |done| self.outbox.copied(id, done);
        let answer = (self.hand_off(holder, &content, for_device, ask, copied)).await?;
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
        let answered = match &event.change {
            TransferChange::Recipient {
                recipient: Recipient::Contact { id },
                state,
            } => {
                let answered = match state {
                    RecipientState::Waiting => return self.copy_right_away(&event.id, id),
                    RecipientState::Done | RecipientState::Declined => true,
                    RecipientState::Failed { .. } => false,
                    _ => return,
                };
                if let Some(entry) = self.outbox.alongside_of(&event.id, id) {
                    self.end_alongside(entry, answered);
                }
                return;
            }
            TransferChange::Finished { outcome } => matches!(
                outcome,
                TransferOutcome::Completed | TransferOutcome::Declined | TransferOutcome::Cancelled
            ),
            _ => return,
        };
        let beside = |e: &OutboxEntry| e.alongside.as_ref() == Some(&event.id);
        for entry in self.outbox.list().into_iter().filter(beside) {
            self.end_alongside(entry, answered);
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

    pub(crate) fn end_alongside(self: &Arc<Self>, entry: OutboxEntry, answered: bool) {
        if answered {
            let _ = self.cancel_queued(&entry.id, false);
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
        self.tell_holder(holder, Request::HoldRelease { root, for_device });
    }

    /// Asks a holder to drop a send (answered directly, or gone another way).
    pub(crate) fn cancel_held(
        self: &Arc<Self>,
        holder: EndpointId,
        root: String,
        for_device: String,
    ) {
        self.cancel_held_for(holder, root, for_device, None);
    }

    /// Asks a holder to drop a send, `entry` if the user cancelled it. The
    /// cancel is saved and told again until the holder confirms it, also
    /// after a restart: a holder that was away doesn't deliver it later.
    fn cancel_held_for(
        self: &Arc<Self>,
        holder: EndpointId,
        root: String,
        for_device: String,
        entry: Option<OutboxId>,
    ) {
        let cancel = PendingCancel {
            holder: holder.to_string(),
            root,
            for_device,
            entry,
            told: false,
            at_ms: now_ms(),
        };
        self.outbox.change_cancels(|cancels| cancels.push(cancel));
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
                let request = Request::HoldCancel {
                    root: cancel.root.clone(),
                    for_device: cancel.for_device.clone(),
                };
                for wait in [1, 2, 4, 8, 0] {
                    if inner.call(holder, Dial::Quick, &request).await.is_ok() {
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
    fn tell_holder(self: &Arc<Self>, holder: EndpointId, request: Request) {
        let inner = self.clone();
        n0_future::task::spawn(async move {
            for wait in [1, 2, 4, 8] {
                match inner.call(holder, Dial::Quick, &request).await {
                    Ok(_) => return,
                    Err(e) => log::debug!("a holder missed {request:?}: {e}"),
                }
                n0_future::time::sleep(Duration::from_secs(wait)).await;
            }
            let _ = inner.call(holder, Dial::Quick, &request).await;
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
    // Which outbox entry each running delivery belongs to.
    let mut deliveries: HashMap<TransferId, OutboxId> = HashMap::new();
    let cache: Arc<Cache> = Arc::default();
    let mut backoff = Backoff::default();
    // When each entry may be offered to holders again, and the hand-offs running.
    let holds = Arc::new(Mutex::new(Backoff::new(hold_retry, hold_retry)));
    let holding: Arc<Mutex<HashSet<OutboxId>>> = Arc::default();
    // Bumped on each new holder: a hand-off begun before it starts no wait (#463).
    let holder_epoch = Arc::new(std::sync::atomic::AtomicU64::new(0));
    // When each offline Contact with queued or held entries may be woken again.
    let mut wakes: Backoff<ContactId> = Backoff::default();
    // When each of them was first woken since it was last online.
    let mut woken: HashMap<ContactId, Instant> = HashMap::new();
    // Entries whose hand-off waited for a wake, and Contacts such a wait didn't
    // bring online since they were last online: their sends skip the wait.
    let mut waited: HashSet<OutboxId> = HashSet::new();
    let mut unwoken: HashSet<ContactId> = HashSet::new();
    // Entries whose first hand-off try ended: until then the app stays awake.
    let tried: Arc<Mutex<HashSet<OutboxId>>> = Arc::default();
    // Entries whose contact came back while a delivery was running: that
    // delivery may fail on the old connection, and the return still counts.
    let mut returned: HashSet<OutboxId> = HashSet::new();
    // When queued entries were last looked at: a wait ending later needs a look.
    let mut looked = Instant::now();
    // Who was online then, to tell who has come back since.
    let mut online: Vec<ContactId> = Vec::new();
    // Who could hold a send then: whether right away, and whether online
    // (`false`: only listed by a contact as its own holder).
    let mut holders: Vec<(ContactId, bool, bool)> = Vec::new();
    // Imports for direct sends run beside the loop, one per entry, so reading a
    // big send never holds up the others (#416); each comes back here.
    let (imported_tx, mut imported_rx) =
        tokio::sync::mpsc::unbounded_channel::<(OutboxEntry, ContactId, Result<Arc<Content>>)>();
    let mut importing: HashSet<OutboxId> = HashSet::new();
    loop {
        let no_answer = (woken.values().map(|at| *at + WAKE_WAIT)).filter(|t| *t > looked);
        let retry = [
            backoff.next_after(looked),
            lock(&holds).next_after(looked),
            no_answer.min(),
        ]
        .into_iter()
        .flatten()
        .min();
        let (event, lagged) = tokio::select! {
            event = rx.recv() => match event {
                Ok(event) => (Some(event), false),
                Err(RecvError::Lagged(_)) => (None, true),
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => (None, false),
            () = wake.notified() => (None, false),
            () = sleep_until(retry.unwrap_or(looked)), if retry.is_some() => (None, false),
            Some((entry, target, content)) = imported_rx.recv() => {
                let Some(this) = inner.upgrade() else { return };
                importing.remove(&entry.id);
                this.send_queued(&entry, target, content, &mut backoff, &mut deliveries, &mut waited);
                continue;
            }
        };
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        let now = Instant::now();
        if let Some(CoreEvent::Transfer(event)) = &event {
            this.follow_alongside(event);
        }
        // Held copies whose direct offer a restart ended: delivered from now.
        for id in std::mem::take(&mut *lock(&this.outbox.to_release)) {
            if let Some(entry) = this.outbox.get(&id) {
                this.end_alongside(entry, false);
            }
        }
        // A failed delivery whose contact returned meanwhile is looked at now.
        let mut early = false;
        if let Some(CoreEvent::Transfer(event)) = &event
            && let Some(entry) = deliveries.get(&event.id).cloned()
        {
            if let TransferChange::Finished { outcome } = &event.change {
                deliveries.remove(&event.id);
                this.outbox.finished(&event.id, outcome);
                if *outcome == TransferOutcome::Completed {
                    backoff.forget(&entry);
                    returned.remove(&entry);
                } else {
                    backoff.failed(&entry, now);
                    // Out of reach now: a holder may take it at once.
                    early = returned.contains(&entry) || this.outbox.unreachable(&entry);
                }
            }
            if !early {
                continue;
            }
        }
        // A resumed Drop folder's entries go now too.
        let look = matches!(
            event,
            None | Some(CoreEvent::Contacts(_) | CoreEvent::DropFolders(_))
        );
        if !early && !look {
            continue;
        }
        this.tell_cancels();
        // A delivery whose end this loop can't have seen (events skipped while
        // lagging, or not started by it) and that no longer runs: History has
        // its outcome if it finished; otherwise it goes back to the queue.
        for entry in this.outbox.list() {
            if let OutboxState::Delivering { transfer } = &entry.state
                && (lagged || !deliveries.contains_key(transfer))
                && !this.transfers.is_running(transfer)
            {
                deliveries.remove(transfer);
                let outcome = this.history.get(transfer).map(|h| h.outcome);
                match outcome {
                    Some(outcome) => {
                        this.outbox.finished(transfer, &outcome);
                        if outcome == TransferOutcome::Completed {
                            backoff.forget(&entry.id);
                        } else {
                            backoff.failed(&entry.id, now);
                        }
                    }
                    None => {
                        this.outbox.set_state(&entry.id, OutboxState::Queued);
                        backoff.failed(&entry.id, now);
                    }
                }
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
                let answered = this.history.get(transfer).is_some_and(|h| {
                    matches!(
                        h.outcome,
                        TransferOutcome::Completed
                            | TransferOutcome::Declined
                            | TransferOutcome::Cancelled
                    )
                });
                this.end_alongside(entry, answered);
            }
        }
        looked = now;
        let entries = this.outbox.list();
        lock(&cache).retain(|id, _| {
            entries
                .iter()
                .any(|e| &e.id == id && !matches!(e.state, OutboxState::Held { .. }))
        });
        backoff.retain(|id| entries.iter().any(|e| &e.id == id));
        lock(&holds).retain(|id| entries.iter().any(|e| &e.id == id));
        returned.retain(|id| entries.iter().any(|e| &e.id == id));
        waited.retain(|id| entries.iter().any(|e| &e.id == id));
        lock(&tried).retain(|id| entries.iter().any(|e| &e.id == id));
        let contacts = this.contacts.list().into_iter();
        let online_now = contacts.filter(|c| c.online && !c.blocked).map(|c| c.id);
        let online_before = std::mem::replace(&mut online, online_now.collect());
        for entry in &entries {
            let back = online.contains(&entry.contact) && !online_before.contains(&entry.contact);
            if back && matches!(entry.state, OutboxState::Delivering { .. }) {
                returned.insert(entry.id.clone());
            }
        }
        unwoken.retain(|c| !online.contains(c));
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
        // one the send names (#435); none where this device sends no wakes.
        let contacts = this.contacts.list();
        let can_wake = this.platform.can_wake();
        let pushable = |id: &ContactId| {
            (contacts.iter()).any(|c| &c.id == id && c.push_id.is_some() && !c.blocked)
        };
        let wake_reach: HashMap<ContactId, Vec<ContactId>> = (contacts.iter())
            .filter(|c| can_wake && waiting(&c.id))
            .map(|c| {
                let reach = my_devices::person_reach(&contacts, c).into_iter();
                let devices = reach.filter(|d| !online.contains(d) && pushable(d));
                (c.id.clone(), devices.collect::<Vec<_>>())
            })
            .filter(|(_, devices)| !devices.is_empty())
            .collect();
        let wanted = |c: &ContactId| wake_reach.values().any(|d| d.contains(c));
        wakes.retain(wanted);
        woken.retain(|c, _| wanted(c));
        for contact in &contacts {
            let Some(push_id) = contact.push_id.clone() else {
                continue;
            };
            if wanted(&contact.id) && wakes.take(&contact.id, now, false) {
                wakes.failed(&contact.id, now);
                this.platform.wake(push_id);
                woken.entry(contact.id.clone()).or_insert(now);
            }
        }
        // What each waiting send's row says about the wake (#399): from the
        // first of the person's devices woken.
        for e in &entries {
            let first = (wake_reach.get(&e.contact))
                .and_then(|devices| devices.iter().filter_map(|d| woken.get(d)).min());
            let stage = match first {
                None => WakeStage::None,
                Some(at) if now < *at + WAKE_WAIT => WakeStage::Waking,
                Some(_) => WakeStage::NoAnswer,
            };
            if e.wake != stage {
                this.outbox.set_wake(&e.id, stage);
            }
        }
        // A send to a person goes out once one of their devices is online
        // (#129), and is asked on each of them (#309). My own devices are
        // picked on purpose, so theirs stay as named.
        let reach: HashMap<ContactId, ContactId> = (contacts.iter())
            .filter_map(|c| {
                let to = (my_devices::person_reach(&contacts, c).into_iter())
                    .find(|id| online.contains(id))?;
                Some((c.id.clone(), to))
            })
            .collect();
        let reachable: Vec<ContactId> = reach.keys().cloned().collect();
        this.usage.count_stale(this.outbox.mark_stale());
        for entry in this.outbox.due(&reachable) {
            // A no or Pause stopped its Drop folder: kept until it resumes.
            if importing.contains(&entry.id)
                || (entry.drop_folder.as_deref()).is_some_and(|id| this.drop_folders.is_stopped(id))
            {
                continue;
            }
            let Some(target) = reach.get(&entry.contact).cloned() else {
                continue;
            };
            let came_back = !online_before.contains(&target) || returned.contains(&entry.id);
            if !backoff.take(&entry.id, now, came_back) {
                continue;
            }
            returned.remove(&entry.id);
            importing.insert(entry.id.clone());
            let (this, cache, imported) = (this.clone(), cache.clone(), imported_tx.clone());
            n0_future::task::spawn(async move {
                let content = this.entry_content(&entry, &cache).await;
                let _ = imported.send((entry, target, content));
            });
        }
        let contacts = this.contacts.list();
        // Not while another of the person's devices is online to take it direct.
        let holdable: Vec<OutboxEntry> = (this.outbox.holdable(&contacts).into_iter())
            .filter(|e| {
                reach.get(&e.contact).is_none_or(|to| *to == e.contact)
                    || this.outbox.unreachable(&e.id)
            })
            .collect();
        // Kept awake until each send held, went direct or had its first try.
        let fresh = (holdable.iter()).any(|e| !lock(&tried).contains(&e.id));
        this.transfers.keep_awake_for_outbox(fresh);
        // One of my desktops takes sends right away: no wait for the wake.
        // Direct still wins if the recipient answers before the hand-off ends.
        let right_away = contacts.iter().any(|c| {
            c.kind == ContactKind::MyDevice && c.holds && c.holds_now && c.online && !c.blocked
        });
        // A new holder: the sends that waited for one go now, and a wait for
        // a wake too once one takes sends right away (#416). Coming online,
        // turning holding or "right away" on, or a contact sharing its own
        // holder all count (#438).
        let holders_now = (contacts.iter())
            .filter(|c| online.contains(&c.id))
            .filter(|c| c.holds || (c.kind == ContactKind::Person && c.holds_for_contacts))
            .map(|c| (c.id.clone(), c.holds_now, true))
            .chain(
                (contacts.iter().filter(|c| c.kind == ContactKind::Person))
                    .flat_map(|c| c.devices.iter().filter(|d| d.holds))
                    .map(|d| (d.id.clone(), false, false)),
            )
            .collect();
        let holders_before = std::mem::replace(&mut holders, holders_now);
        let new_holder = holders.iter().any(|h| !holders_before.contains(h));
        if new_holder {
            // Under the lock, so a hand-off ending now sees one or the other.
            let mut holds = lock(&holds);
            holds.retain(|id| !right_away && waited.contains(id));
            holder_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        for entry in holdable {
            if lock(&holding).contains(&entry.id) {
                continue;
            }
            let contact = contacts.iter().find(|c| c.id == entry.contact);
            // Handed to my own holder by the user: now, and only to my own.
            let handed = lock(&this.outbox.hand_now).contains(&entry.id);
            // Wake first, then hold: a Contact that can be woken gets a while
            // to come online and take the send direct.
            let wakeable = !right_away
                && !handed
                && wake_reach.contains_key(&entry.contact)
                && !unwoken.contains(&entry.contact);
            if wakeable && !lock(&holds).contains(&entry.id) {
                lock(&holds).wait_until(&entry.id, now + WAKE_WAIT);
                waited.insert(entry.id.clone());
                continue;
            }
            if !handed && !lock(&holds).take(&entry.id, now, false) {
                continue;
            }
            // No holder to try: no try, so no wait; a holder coming online looks again.
            let mine: Vec<ContactId> = this.my_holders().into_iter().map(|c| c.id).collect();
            let any_holder = contact.is_some_and(|to| {
                (this.holders_for(to).iter())
                    .any(|(h, ..)| !handed || mine.contains(&ContactId(h.to_string())))
            });
            if !any_holder {
                lock(&tried).insert(entry.id.clone());
                continue;
            }
            if waited.remove(&entry.id) && !handed {
                unwoken.insert(entry.contact.clone());
            }
            lock(&holding).insert(entry.id.clone());
            let epoch = holder_epoch.load(std::sync::atomic::Ordering::SeqCst);
            let holder_epoch = holder_epoch.clone();
            let (this, cache, holds, holding, wake, tried) = (
                this.clone(),
                cache.clone(),
                holds.clone(),
                holding.clone(),
                wake.clone(),
                tried.clone(),
            );
            n0_future::task::spawn(async move {
                let work = crate::holding::HoldWork::start(&this);
                let id = entry.id.clone();
                if let Err(e) = this.hold_queued(entry, &cache, handed).await {
                    log::debug!("a queued send wasn't held: {e}");
                }
                lock(&this.outbox.hand_now).remove(&id);
                // Held or not, offering again waits a while, unless a holder
                // came online meanwhile: that one is tried at once (#463).
                let mut holds = lock(&holds);
                if holder_epoch.load(std::sync::atomic::Ordering::SeqCst) == epoch {
                    holds.failed(&id, Instant::now());
                }
                drop(holds);
                lock(&tried).insert(id.clone());
                drop(work);
                lock(&holding).remove(&id);
                wake.notify_one();
            });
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
            let entries = outbox.holdable(&contacts).into_iter();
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
        let outbox = Outbox::load(storage.clone(), EventBus::new(), no_folders());
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert_eq!(
            Outbox::load(storage.clone(), EventBus::new(), no_folders()).list(),
            vec![entry.clone()]
        );
        assert_eq!(outbox.cancel(&entry.id).unwrap().state, OutboxState::Queued);
        assert!(outbox.list().is_empty());
        assert!(outbox.cancel(&entry.id).is_err());
    }

    #[test]
    fn an_old_files_gone_note_loads_as_the_flag() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new(), no_folders());
        let mut entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        entry.note = Some("The file was moved or deleted, so this can't be sent again".into());
        save_json(storage.as_ref(), KEY, &vec![entry]).unwrap();
        let loaded = Outbox::load(storage, EventBus::new(), no_folders()).list();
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
        let outbox = Outbox::load(storage, EventBus::new(), folders.clone());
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

    /// Kept twice, a send closes once: when delivered, or when both copies ended.
    #[test]
    fn a_send_kept_twice_ends_once() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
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
        assert_eq!(outbox.take_held("h1", "r", "c", false, None, |_| {}), None);
        assert!(matches!(&outbox.list()[0].state,
            OutboxState::Held { holder, copies, .. } if holder.0 == "h2" && copies.is_empty()));
        assert!(
            outbox
                .take_held("h2", "r", "c", false, None, |_| {})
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
                .is_some()
        );
        assert_eq!(outbox.take_held("h1", "r", "c", true, None, |_| {}), None);
        assert!(outbox.list().is_empty());
        // The last copy expires: back to the queue, not closed (#321).
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert!(outbox.set_held(&entry.id, held(), None));
        let again = || Some("again".to_owned());
        assert_eq!(
            outbox.take_held("h1", "r", "c", false, again(), |_| {}),
            None
        );
        assert_eq!(
            outbox.take_held("h2", "r", "c", false, again(), |_| {}),
            None
        );
        assert_eq!(outbox.list()[0].state, OutboxState::Queued);
        assert_eq!(outbox.list()[0].note, again());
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
        );
        assert!(outbox.enqueue(ContactId("c".into()), vec![], None).is_err());
    }

    #[test]
    fn goes_stale_after_a_week_until_kept() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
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
        assert!(outbox.due(std::slice::from_ref(&c)).is_empty());
        assert_eq!(outbox.list()[0].state, OutboxState::Stale);
        outbox.keep(&entry.id).unwrap();
        assert_eq!(outbox.due(&[c]).len(), 1);
    }

    #[test]
    fn a_declined_or_cancelled_delivery_is_dropped_not_retried() {
        for outcome in [TransferOutcome::Declined, TransferOutcome::Cancelled] {
            let outbox = Outbox::load(
                Arc::new(MemoryStorage::default()),
                EventBus::new(),
                no_folders(),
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
            outbox.finished(&t, &outcome);
            assert!(outbox.list().is_empty(), "{outcome:?}");
        }
    }

    #[test]
    fn a_restart_requeues_deliveries_and_a_failure_retries() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new(), no_folders());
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
        let reloaded = Outbox::load(storage, EventBus::new(), no_folders());
        assert_eq!(reloaded.list()[0].state, OutboxState::Queued);

        let failed = TransferOutcome::Failed {
            error: CoreError::network("x"),
        };
        outbox.finished(&t, &failed);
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
