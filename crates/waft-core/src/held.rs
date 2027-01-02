//! Held sends: what this desktop keeps for a device that is off (issue #128).
//!
//! Each held send is stored as numbered ciphertext files. Pre-PeerDrop-v2
//! holds in the blob store are migrated to files on first launch (ADR 0022).
//! A full holder refuses a new send; it never evicts an older one (decision 3).
//! However a held send ends, [`HeldStore::end`] closes it in one call.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::Notify;

use crate::blobs::Blobs;
use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::platform::{DeviceKind, Platform, Storage, load_json, lock, save_json};

mod files;
mod volunteer;
pub(crate) use files::Files;
pub(crate) use volunteer::{Delivery, Passage, Volunteers};
pub use volunteer::{Volunteer, VolunteerState, Volunteering};

/// A recipient's signed word that it has a held send (#321): its device key
/// signs the send's root and the device it was for. The sender closes a held
/// send only on one that checks out, whoever passes it on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Receipt {
    /// The device that has it: the one it was for, or another of the
    /// recipient's that collected it (decision 8).
    pub by: iroh::EndpointId,
    pub sig: Vec<u8>,
}

const RECEIPT: &[u8] = b"waft/receipt/1\0";

fn receipt_bytes(root: &str, for_device: &str) -> Vec<u8> {
    [RECEIPT, root.as_bytes(), b"\0", for_device.as_bytes()].concat()
}

impl Receipt {
    pub(crate) fn sign(me: &iroh::SecretKey, root: &str, for_device: &str) -> Self {
        let sig = me.sign(&receipt_bytes(root, for_device));
        Self {
            by: me.public(),
            sig: sig.to_bytes().to_vec(),
        }
    }

    /// Whether `by` signed this for `root` and `for_device`.
    pub(crate) fn checks_out(&self, root: &str, for_device: &str) -> bool {
        let Ok(sig) = <[u8; iroh::Signature::LENGTH]>::try_from(self.sig.as_slice()) else {
            return false;
        };
        let sig = iroh::Signature::from_bytes(&sig);
        self.by
            .verify(&receipt_bytes(root, for_device), &sig)
            .is_ok()
    }
}

/// What a held send takes of a limit: its files, record and header.
fn cost(size: u64, header: Option<&crate::seal::Sealed>) -> u64 {
    size.saturating_add(OVERHEAD + header.map_or(0, crate::seal::Sealed::len))
}

/// How a held send ended, as its holder tells the sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum HeldOutcome {
    Delivered,
    Declined,
    Expired,
    /// The holder dropped it, or removed the sender or recipient.
    Removed,
    /// The recipient was asked and didn't answer in time (#773): not offered
    /// again, which would ask them again.
    NoAnswer,
    /// The recipient can't open its header: sealed by a Waft from before #377.
    Outdated,
}

impl HeldOutcome {
    /// It ended for every holder of the send, not only this one (decision 9).
    pub(crate) fn is_last(self) -> bool {
        matches!(
            self,
            Self::Delivered | Self::Declined | Self::NoAnswer | Self::Outdated
        )
    }
}

const KEY: &str = "held";
const NOTICES: &str = "held_notices";
const COPY_NOTICES: &str = "held_copy_notices";
const LAST_DELIVERY: &str = "held_last_delivery";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The outer deadline shared by all copies, even on different holders.
pub(crate) fn hold_limit(now: u64) -> u64 {
    now.saturating_add(u64::from(*crate::settings::KEEP_DAYS.end()) * DAY_MS)
}

/// The most sends a holder keeps at once, however small (#483).
#[cfg(not(target_family = "wasm"))]
const MAX_HELD: u64 = 500;
/// What each held send costs beside its files, against the storage limit: its
/// record and listing, so empty sends can't pile up for free (#483).
pub(crate) const OVERHEAD: u64 = 64 << 10;
/// One contact's sends take at most this part (a half) of a holder's space
/// and count, so there is room left for others (#726).
#[cfg(not(target_family = "wasm"))]
const CONTACT_SHARE: u64 = 2;
/// A stranger's sealed header may be this long, as every record is saved with
/// its header whenever one changes.
#[cfg(not(target_family = "wasm"))]
const STRANGER_HEADER: u64 = 64 << 10;
/// Free disk space strangers never use, on top of what trusted sends may
/// still need.
const DISK_SPARE: u64 = 1 << 30;
/// The most other holders a sender may name for one send.
const MAX_COPIES: usize = 8;

/// Whose send it is: one of the user's own devices, a contact's, or, in
/// volunteer mode, a stranger's (#298).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HeldFor {
    MyDevices,
    Contacts,
    Strangers,
}

/// One send this device holds. It never knows file names or contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HeldSend {
    /// The send's root hash.
    pub id: String,
    /// Device ids.
    pub from_device: String,
    pub for_device: String,
    pub size: u64,
    pub expires_at_ms: u64,
    pub group: HeldFor,
    /// The other holders keeping a copy (decision 7): valid device ids, at
    /// most [`MAX_COPIES`].
    #[serde(default)]
    pub copies: Vec<String>,
}

/// What the holder settings show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Holding {
    /// `false` on phones, tablets and the browser: only desktops hold.
    pub available: bool,
    pub items: Vec<HeldSend>,
    pub used_bytes: u64,
    /// The highest storage limit allowed: free disk space. `None` when unknown.
    pub max_limit_bytes: Option<u64>,
    /// The chosen held-sends folder isn't there (an unplugged drive): holding
    /// is paused until it is back. Its sends are kept.
    pub folder_missing: bool,
}

/// What [`crate::Core::prune_held`] deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pruned {
    pub sends: usize,
    pub bytes: u64,
    /// Data folders on disk that belonged to no held send.
    pub leftovers: usize,
}

/// A held send and its sealed header, which the recipient needs to open it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    send: HeldSend,
    /// All copies share this deadline. The local keep setting may end
    /// this one sooner, but cannot tell when another copy will be gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deadline_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files: Option<Files>,
    #[serde(default)]
    header: Option<crate::seal::Sealed>,
    /// The recipient's other devices, which may collect it (decision 8).
    #[serde(default)]
    also: Vec<String>,
    /// The recipient's push ID, to wake it (ADR 0013, "wake first, then hold").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    push: Option<String>,
    /// Kept beside the sender's direct offer: not offered while the sender is
    /// online, until it releases it (ADR 0013, "take sends right away").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    standby: bool,
}

/// How a held send ended, for its sender, kept until the sender hears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Notice {
    pub to: String,
    pub root: String,
    pub for_device: String,
    pub outcome: HeldOutcome,
    /// The recipient's receipt for a delivered send, passed on (#321).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Receipt>,
    /// For a stranger's send: these never push out the others.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stranger: bool,
}

/// A second copy this holder made (#322), kept until the send's sender hears
/// of it, so it can cancel and close the send on either holder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CopyNotice {
    pub to: String,
    pub root: String,
    pub for_device: String,
    pub copy: String,
}

/// Which held sends [`HeldStore::end`] ends.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Which<'a> {
    /// One send held for one device.
    For(&'a str, &'a str),
    /// Everything held for or from a removed device or contact (decision 9).
    /// That device hears nothing.
    Device(&'a str),
    /// Everything held for My devices: this device left the group.
    MyDevices,
    /// Everything past its expiry at this time, in ms.
    ExpiredBy(u64),
    /// Everything, also what is still arriving.
    All,
}

/// Metadata reserved along with the ciphertext. None of it may lag behind
/// publishing the files, or a standby copy might be offered immediately.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct HandOff {
    pub expires_at_ms: Option<u64>,
    pub files: Files,
    pub standby: bool,
    pub relay: Option<String>,
    pub push: Option<String>,
    /// The devices of the contact it is from, which share one
    /// [`CONTACT_SHARE`]; `None` from one of my own devices.
    pub contact: Option<Vec<String>>,
}

pub(crate) struct HeldStore {
    storage: Arc<dyn Storage>,
    events: crate::event::EventBus,
    platform: Arc<dyn Platform>,
    /// Where held sends' data lives.
    blobs: Blobs,
    /// Wakes the holding loop: a send arrived or ended.
    pub(crate) wake: Arc<Notify>,
    items: Mutex<Vec<Record>>,
    notices: Mutex<Vec<Notice>>,
    copy_notices: Mutex<Vec<CopyNotice>>,
    /// When this holder last delivered a held send, in ms.
    last_delivery: Mutex<Option<u64>>,
    /// Holder side: sends their sender cancelled, by root and device, so an
    /// offer still waiting for its answer is taken back without saying "done".
    /// The holding loop drops those no running offer will take.
    cancelled: Mutex<std::collections::HashSet<(String, String)>>,
    /// What strangers may use, and did.
    pub(crate) volunteers: Arc<Volunteers>,
    /// A move to another folder runs or is done: new sends are refused until
    /// the restart, since their data would land in the store being left.
    moving: std::sync::atomic::AtomicBool,
}

impl HeldStore {
    pub(crate) fn load(
        storage: Arc<dyn Storage>,
        events: crate::event::EventBus,
        platform: Arc<dyn Platform>,
        blobs: Blobs,
    ) -> Self {
        let items = load_json(storage.as_ref(), KEY);
        let notices = load_json(storage.as_ref(), NOTICES);
        let copy_notices = load_json(storage.as_ref(), COPY_NOTICES);
        let last_delivery = load_json(storage.as_ref(), LAST_DELIVERY);
        Self {
            volunteers: Volunteers::load(storage.clone()),
            storage,
            events,
            platform,
            blobs,
            wake: Arc::default(),
            items: Mutex::new(items),
            notices: Mutex::new(notices),
            copy_notices: Mutex::new(copy_notices),
            last_delivery: Mutex::new(last_delivery),
            cancelled: Mutex::default(),
            moving: Default::default(),
        }
    }

    pub(crate) fn list(&self) -> Vec<HeldSend> {
        lock(&self.items)
            .iter()
            .filter(|r| r.ready())
            .map(|r| r.send.clone())
            .collect()
    }

    /// Without strangers' sends, which have a limit of their own.
    pub(crate) fn used(&self) -> u64 {
        (lock(&self.items).iter().map(|r| &r.send))
            .filter(|h| h.group != HeldFor::Strangers)
            .map(|h| h.size)
            .sum()
    }

    /// What strangers use of what this volunteer gives.
    /// `limit`: the space trusted sends may take.
    pub(crate) fn volunteering(&self, limit: u64) -> Volunteering {
        let items = lock(&self.items);
        let held: Vec<u64> = (items.iter())
            .filter(|r| r.send.group == HeldFor::Strangers)
            .map(|r| cost(r.send.size, r.header.as_ref()))
            .collect();
        let mut now = self.volunteers.now(&held, now_ms());
        let dir = self.volunteers.limits().dir;
        if now.state == VolunteerState::Taking
            && !self.disk_has_room(&items, dir.as_deref(), OVERHEAD, limit)
        {
            now.state = VolunteerState::Full;
        }
        now
    }

    /// The delivery of a send held for a stranger; `None` for any other.
    pub(crate) fn delivery(&self, id: &str, for_device: &str) -> Option<Arc<Delivery>> {
        let items = lock(&self.items);
        let theirs = |h: &&HeldSend| h.id == id && h.for_device == for_device;
        let send = items.iter().map(|r| &r.send).find(theirs)?;
        (send.group == HeldFor::Strangers)
            .then(|| Delivery::new(self.volunteers.clone(), send.size))
    }

    /// A cancellation or expiry withdrew this offer without delivery.
    pub(crate) fn mark_cancelled(&self, id: &str, for_device: &str) {
        lock(&self.cancelled).insert((id.to_owned(), for_device.to_owned()));
    }

    /// Whether the offer was withdrawn without delivery, forgetting it once asked.
    pub(crate) fn take_cancelled(&self, id: &str, for_device: &str) -> bool {
        lock(&self.cancelled).remove(&(id.to_owned(), for_device.to_owned()))
    }

    /// Keeps only the cancels `keep` picks, by root and device.
    pub(crate) fn retain_cancelled(&self, keep: impl Fn(&str, &str) -> bool) {
        lock(&self.cancelled).retain(|(id, to)| keep(id, to));
    }

    /// Includes a hand-off in progress. Its sender may cancel or release
    /// the copy before it is ready for delivery.
    pub(crate) fn find_from(&self, id: &str, target: &str, sender: &str) -> Option<HeldSend> {
        lock(&self.items)
            .iter()
            .map(|r| &r.send)
            .find(|h| h.id == id && h.for_device == target && h.from_device == sender)
            .cloned()
    }

    /// Local expiry and the shared deadline. A pre-upgrade record already
    /// has a local expiry, so a restart doesn't buy it another hold period.
    pub(crate) fn deadlines(&self, id: &str, target: &str) -> Option<(u64, u64)> {
        let items = lock(&self.items);
        let r = items
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == target)?;
        let local = r.send.expires_at_ms;
        Some((local, r.deadline_ms.unwrap_or(local)))
    }

    #[cfg(test)]
    pub(crate) fn set_deadline(&self, send: &HeldSend, at: u64) {
        assert!(self.edit(&send.id, &send.for_device, |r| {
            r.send.expires_at_ms = at;
            r.deadline_ms = Some(at);
        }));
    }

    /// The sealed header of a held send, to offer it with.
    pub(crate) fn header(&self, id: &str, for_device: &str) -> Option<crate::seal::Sealed> {
        lock(&self.items)
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
            .filter(|r| r.ready())
            .and_then(|r| r.header.clone())
    }

    /// The push ID that wakes the device a held send is for, if its sender gave one.
    pub(crate) fn push(&self, id: &str, for_device: &str) -> Option<String> {
        lock(&self.items)
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
            .and_then(|r| r.push.clone())
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn set_push(&self, id: &str, for_device: &str, push: String) {
        self.edit(id, for_device, |r| r.push = Some(push));
    }

    /// Whether a held send waits beside its sender's direct offer.
    pub(crate) fn standby(&self, id: &str, for_device: &str) -> bool {
        lock(&self.items)
            .iter()
            .any(|r| r.send.id == id && r.send.for_device == for_device && r.standby)
    }

    /// Sets whether a send from `from` waits beside its direct offer; false
    /// when it isn't held here for them.
    pub(crate) fn set_standby(&self, id: &str, for_device: &str, from: &str, on: bool) -> bool {
        let theirs = self.find_from(id, for_device, from).is_some();
        theirs && self.edit(id, for_device, |r| r.standby = on)
    }

    /// The devices a held send may go to: its own first, then the recipient's
    /// others.
    pub(crate) fn devices(&self, id: &str, for_device: &str) -> Vec<String> {
        let items = lock(&self.items);
        let Some(r) = items
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
        else {
            return Vec::new();
        };
        std::iter::once(r.send.for_device.clone())
            .chain(r.also.iter().filter(|d| **d != r.send.for_device).cloned())
            .collect()
    }

    /// Another of the recipient's devices said no: it isn't asked again.
    pub(crate) fn skip_device(&self, id: &str, for_device: &str, device: &str) {
        self.edit(id, for_device, |r| r.also.retain(|d| d != device));
    }

    /// The sender names the other holders of a send from it; false if none here.
    pub(crate) fn set_copies(
        &self,
        id: &str,
        for_device: &str,
        from: &str,
        copies: Vec<String>,
    ) -> bool {
        // A volunteer keeps the only copy, and dials nobody a stranger names.
        let theirs =
            (self.find_from(id, for_device, from)).is_some_and(|h| h.group != HeldFor::Strangers);
        // Untrusted: only device ids, and few, so the holder dials no crowd.
        let copies = copies
            .into_iter()
            .filter(|c| crate::net::parse_id(c).is_ok())
            .take(MAX_COPIES)
            .collect();
        theirs && self.edit(id, for_device, |r| r.send.copies = copies)
    }

    fn edit(&self, id: &str, for_device: &str, change: impl FnOnce(&mut Record)) -> bool {
        let mut items = lock(&self.items);
        let mut next = items.clone();
        let Some(r) = next
            .iter_mut()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
        else {
            return false;
        };
        change(r);
        self.commit(&mut items, next).is_ok()
    }

    /// Endings senders haven't heard yet.
    pub(crate) fn notices(&self) -> Vec<Notice> {
        lock(&self.notices).clone()
    }

    /// Keeps one notice for each of `removed`'s senders, unless one of
    /// `except` is the sender (it was removed).
    fn tell(
        &self,
        removed: &[HeldSend],
        outcome: HeldOutcome,
        except: &[&str],
        receipt: Option<&Receipt>,
    ) {
        let mut notices = lock(&self.notices);
        let mut next = notices.clone();
        // Delivered or declined, the other copy goes too (decision 9).
        let ended = outcome.is_last();
        for h in removed {
            let copies = h.copies.iter().filter(|_| ended);
            for to in std::iter::once(&h.from_device).chain(copies) {
                if !except.contains(&to.as_str()) {
                    next.push(Notice {
                        to: to.clone(),
                        root: h.id.clone(),
                        for_device: h.for_device.clone(),
                        outcome,
                        receipt: receipt.cloned(),
                        stranger: h.group == HeldFor::Strangers,
                    });
                }
            }
        }
        keep_notices(&mut next);
        if save_json(self.storage.as_ref(), NOTICES, &next).is_ok() {
            *notices = next;
        }
    }

    /// Recipient side: `to`, the sender of a held send this device got,
    /// hears its receipt directly too (#321), until it answers.
    pub(crate) fn queue_receipt(
        &self,
        to: String,
        root: String,
        for_device: String,
        receipt: Receipt,
    ) {
        let notice = Notice {
            to,
            root,
            for_device,
            outcome: HeldOutcome::Delivered,
            receipt: Some(receipt),
            stranger: false,
        };
        let mut notices = lock(&self.notices);
        if notices.contains(&notice) {
            return;
        }
        let mut next = notices.clone();
        next.push(notice);
        keep_notices(&mut next);
        if save_json(self.storage.as_ref(), NOTICES, &next).is_ok() {
            *notices = next;
        }
        drop(notices);
        self.wake.notify_one();
    }

    /// Tells `h`'s other holders it was cancelled here, so their copy goes
    /// too: one the sender didn't know of hears no cancel of its own (#322).
    pub(crate) fn tell_copies(&self, h: &HeldSend) {
        let mut notices = lock(&self.notices);
        let mut next = notices.clone();
        for to in &h.copies {
            let notice = Notice {
                to: to.clone(),
                root: h.id.clone(),
                for_device: h.for_device.clone(),
                outcome: HeldOutcome::Removed,
                receipt: None,
                stranger: h.group == HeldFor::Strangers,
            };
            // A cancel told again adds nothing.
            if !next.contains(&notice) {
                next.push(notice);
            }
        }
        keep_notices(&mut next);
        if save_json(self.storage.as_ref(), NOTICES, &next).is_ok() {
            *notices = next;
        }
    }

    /// This holder copied `id` to `copy` (#322): it lists that copy, and its
    /// sender hears of it on its next contact. False if it isn't held here.
    pub(crate) fn copied(&self, id: &str, for_device: &str, copy: String) -> bool {
        let Some(from) = (self.list().into_iter())
            .find(|h| h.id == id && h.for_device == for_device)
            .map(|h| h.from_device)
        else {
            return false;
        };
        if !self.edit(id, for_device, |r| r.send.copies = vec![copy.clone()]) {
            return false;
        }
        let notice = CopyNotice {
            to: from,
            root: id.to_owned(),
            for_device: for_device.to_owned(),
            copy,
        };
        self.change_copy_notices(|n| n.push(notice));
        true
    }

    /// Copies whose sender hasn't heard of them yet.
    pub(crate) fn copy_notices(&self) -> Vec<CopyNotice> {
        lock(&self.copy_notices).clone()
    }

    /// Whether the sender of `id` hasn't heard of this holder's copy yet.
    pub(crate) fn has_copy_notice(&self, id: &str, for_device: &str) -> bool {
        (lock(&self.copy_notices).iter()).any(|c| c.root == id && c.for_device == for_device)
    }

    /// Drops the copy notice for `id` and returns whether there was one.
    pub(crate) fn take_copy_notice(&self, id: &str, for_device: &str) -> bool {
        let mut found = false;
        self.change_copy_notices(|n| {
            n.retain(|c| {
                let this = c.root == id && c.for_device == for_device;
                found |= this;
                !this
            });
        });
        found
    }

    fn change_copy_notices(&self, change: impl FnOnce(&mut Vec<CopyNotice>)) {
        let mut notices = lock(&self.copy_notices);
        let mut next = notices.clone();
        change(&mut next);
        keep_last(&mut next, NOTICES_KEEP);
        if save_json(self.storage.as_ref(), COPY_NOTICES, &next).is_ok() {
            *notices = next;
        }
    }

    /// The sender heard `notice`.
    pub(crate) fn told(&self, notice: &Notice) {
        let mut notices = lock(&self.notices);
        let next: Vec<_> = notices.iter().filter(|n| *n != notice).cloned().collect();
        if save_json(self.storage.as_ref(), NOTICES, &next).is_ok() {
            *notices = next;
        }
    }

    /// Records a send to hold for `keep_days`, or refuses it when it would pass
    /// `limit` bytes. Nothing already held is ever dropped to make room.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn admit(
        &self,
        id: String,
        from_device: String,
        for_device: String,
        size: u64,
        group: HeldFor,
        keep_days: u32,
        limit: u64,
        header: Option<crate::seal::Sealed>,
        also: Vec<String>,
    ) -> Result<HeldSend> {
        self.admit_record(
            id,
            from_device,
            for_device,
            size,
            group,
            keep_days,
            limit,
            header,
            also,
            None,
        )
    }

    #[cfg(not(target_family = "wasm"))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn admit_record(
        &self,
        id: String,
        from_device: String,
        for_device: String,
        size: u64,
        group: HeldFor,
        keep_days: u32,
        limit: u64,
        header: Option<crate::seal::Sealed>,
        also: Vec<String>,
        incoming: Option<HandOff>,
    ) -> Result<HeldSend> {
        let mut items = lock(&self.items);
        if self.moving.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(CoreError::invalid("held sends are moving"));
        }
        let stranger = group == HeldFor::Strangers;
        let same = |r: &Record| r.send.id == id && r.send.for_device == for_device;
        // A stranger who took this send's id first doesn't keep a trusted one out.
        let gives_way = |r: &Record| !stranger && r.send.group == HeldFor::Strangers && same(r);
        if items.iter().any(|r| same(r) && !gives_way(r)) {
            return Err(CoreError::invalid("this send is already held"));
        }
        let new = cost(size, header.as_ref());
        // Whether the sends `of` picks leave no room for this one. Strangers'
        // and trusted sends never count against each other.
        let full = |limit: u64, count: u64, of: &dyn Fn(&HeldSend) -> bool| {
            let costs: Vec<u64> = (items.iter())
                .filter(|r| (r.send.group == HeldFor::Strangers) == stranger && of(&r.send))
                .map(|r| cost(r.send.size, r.header.as_ref()))
                .collect();
            costs.len() as u64 >= count || costs.iter().sum::<u64>().saturating_add(new) > limit
        };
        let volunteer = self.volunteers.limits();
        let is_full = if stranger {
            let count = u64::from(volunteer.max_sends);
            header.as_ref().map_or(0, crate::seal::Sealed::len) > STRANGER_HEADER
                || full(volunteer.limit_bytes, count, &|_| true)
                || full(volunteer.sender_bytes, count, &|h| {
                    h.from_device == from_device
                })
                || !self.disk_has_room(&items, volunteer.dir.as_deref(), new, limit)
        } else {
            let contact = incoming.as_ref().and_then(|h| h.contact.as_ref());
            full(limit, MAX_HELD, &|_| true)
                || contact.is_some_and(|c| {
                    let (limit, count) = (limit / CONTACT_SHARE, MAX_HELD / CONTACT_SHARE);
                    full(limit, count, &|h| c.contains(&h.from_device))
                })
        };
        if is_full {
            return Err(CoreError::invalid("Desktop is full"));
        }
        // Untrusted: few, so a delivery dials no crowd.
        let also = also
            .into_iter()
            .take(crate::my_devices::MAX_DEVICES)
            .collect();
        // A shorter local policy may drop a copy early. Neither a relay nor
        // a clock far in the future can extend the previous holder's date.
        let now = now_ms();
        let keep_ms = match stranger {
            true => u64::from(volunteer.keep_hours) * (DAY_MS / 24),
            false => u64::from(keep_days) * DAY_MS,
        };
        let local = now.saturating_add(keep_ms);
        let deadline_ms = incoming
            .as_ref()
            .and_then(|h| h.expires_at_ms)
            .unwrap_or_else(|| hold_limit(now))
            .min(hold_limit(now));
        let expires_at_ms = deadline_ms.min(local);
        if expires_at_ms <= now {
            return Err(CoreError::invalid("this send has expired"));
        }
        let (files, standby, copies, push) = match incoming {
            Some(h) => (
                Some(h.files),
                h.standby,
                h.relay.into_iter().collect(),
                h.push,
            ),
            None => (None, false, Vec::new(), None),
        };
        let (gone, mut next): (Vec<_>, Vec<_>) = items.iter().cloned().partition(gives_way);
        let held = HeldSend {
            id,
            from_device,
            for_device,
            size,
            expires_at_ms,
            group,
            copies,
        };
        next.push(Record {
            send: held.clone(),
            deadline_ms: Some(deadline_ms),
            files,
            header,
            also,
            push,
            standby,
        });
        self.commit(&mut items, next)?;
        for files in gone.iter().filter_map(|r| r.files.as_ref()) {
            self.delete_files(files);
        }
        Ok(held)
    }

    /// Whether the disk strangers' sends go to has room for `new` more bytes,
    /// after every send still arriving and all that trusted sends may still
    /// take there: up to `limit`.
    fn disk_has_room(
        &self,
        items: &[Record],
        dir: Option<&std::path::Path>,
        new: u64,
        limit: u64,
    ) -> bool {
        if volunteer::missing(dir) {
            return false;
        }
        let trusted_dir = self.blobs.held_dir();
        let Some(free) = (match dir.or(trusted_dir) {
            Some(dir) => crate::transfer::free_space(dir),
            None => self.platform.free_space(),
        }) else {
            return true;
        };
        let shared = dir.is_none_or(|d| trusted_dir.is_none_or(|t| files::same_disk(d, t)));
        let sum = |of: &dyn Fn(&Record) -> bool| -> u64 {
            (items.iter().filter(|r| of(r)))
                .map(|r| cost(r.send.size, r.header.as_ref()))
                .sum()
        };
        let trusted = |r: &Record| r.send.group != HeldFor::Strangers;
        let arriving = sum(&|r| !r.ready() && (shared || !trusted(r)));
        let kept_free = if shared {
            limit.saturating_sub(sum(&trusted))
        } else {
            0
        };
        let needed = [arriving, kept_free, DISK_SPARE];
        needed.into_iter().fold(new, u64::saturating_add) <= free
    }

    /// Ends the held sends `which` picks, whatever the reason: drops their
    /// records, queues their senders' notice of `notice` (`None`: the sender
    /// knows already, or there is nobody to tell), wakes the holding loop and
    /// frees their data. Returns what ended.
    pub(crate) async fn end(
        &self,
        which: Which<'_>,
        notice: Option<HeldOutcome>,
    ) -> Result<Vec<HeldSend>> {
        self.close(which, notice, None)
    }

    /// [`Self::end`] for a delivered send: its notices carry the recipient's
    /// receipt, when it gave one.
    pub(crate) async fn end_delivered(
        &self,
        which: Which<'_>,
        receipt: Option<Receipt>,
    ) -> Result<Vec<HeldSend>> {
        self.close(which, Some(HeldOutcome::Delivered), receipt.as_ref())
    }

    /// [`Self::end`] for a caller that can't wait.
    pub(crate) fn end_soon(&self, which: Which<'_>, notice: Option<HeldOutcome>) {
        if let Err(e) = self.close(which, notice, None) {
            tracing::warn!("a held send didn't end: {e}");
        }
    }

    fn close(
        &self,
        which: Which<'_>,
        notice: Option<HeldOutcome>,
        receipt: Option<&Receipt>,
    ) -> Result<Vec<HeldSend>> {
        let removed = match which {
            Which::For(id, d) => self.remove(|h| h.id == id && h.for_device == d),
            Which::Device(d) => self.remove(|h| h.for_device == d || h.from_device == d),
            Which::MyDevices => self.remove(|h| h.group == HeldFor::MyDevices),
            Which::ExpiredBy(_) | Which::All => self.remove(|h| {
                let expired = match which {
                    Which::ExpiredBy(now) => h.expires_at_ms <= now,
                    _ => true,
                };
                if expired {
                    // Mark before removal wakes an open offer. Expiry
                    // withdraws the question without claiming delivery.
                    self.mark_cancelled(&h.id, &h.for_device);
                }
                expired
            }),
        }?;
        if removed.is_empty() {
            return Ok(Vec::new());
        }
        // The sender of one still arriving sees its hand-off fail. A notice
        // would wait for it, and then end the copy it hands over next.
        let arrived: Vec<_> = (removed.iter().filter(|r| r.ready()))
            .map(|r| r.send.clone())
            .collect();
        if let Some(outcome) = notice {
            let except = match which {
                Which::Device(d) => vec![d],
                _ => Vec::new(),
            };
            self.tell(&arrived, outcome, &except, receipt);
        }
        self.wake.notify_one();
        Ok(removed.into_iter().map(|r| r.send).collect())
    }

    /// Drops what expired by `now`; its senders hear "Expired: not delivered".
    pub(crate) async fn expire(&self, now: u64) {
        if let Err(e) = self
            .end(Which::ExpiredBy(now), Some(HeldOutcome::Expired))
            .await
        {
            tracing::warn!("held sweep: {e}");
        }
    }

    /// Deletes what expired, or everything with `all`, and the data folders
    /// that belong to no held send. Safe beside running holds and deliveries.
    pub(crate) async fn prune(&self, all: bool) -> Result<Pruned> {
        // Its records are all that is known of the sends on that drive.
        if all && self.blobs.held_missing() {
            return Err(CoreError::invalid("the held sends folder is missing"));
        }
        let (which, outcome) = match all {
            true => (Which::All, HeldOutcome::Removed),
            false => (Which::ExpiredBy(now_ms()), HeldOutcome::Expired),
        };
        let gone = self.end(which, Some(outcome)).await?;
        Ok(Pruned {
            sends: gone.len(),
            bytes: gone.iter().map(|h| h.size).sum(),
            leftovers: self.sweep_files(),
        })
    }

    /// When this holder last delivered a held send, in ms.
    pub(crate) fn last_delivery(&self) -> Option<u64> {
        *lock(&self.last_delivery)
    }

    pub(crate) fn delivered_now(&self) {
        // Locked while it saves: sends to several devices end at once.
        let mut last = lock(&self.last_delivery);
        *last = Some(now_ms());
        if let Err(e) = save_json(self.storage.as_ref(), LAST_DELIVERY, &*last) {
            tracing::warn!("the last delivery's time wasn't saved: {e}");
        }
    }

    /// `None` unless this is a desktop; else the storage limit's ceiling: the
    /// free space where held sends live.
    pub(crate) fn max(&self) -> Option<u64> {
        (self.platform.device_kind() == DeviceKind::Computer).then(|| {
            let free = match self.blobs.held_dir() {
                Some(dir) => crate::transfer::free_space(dir),
                None => self.platform.free_space(),
            };
            free.unwrap_or(u64::MAX)
        })
    }

    /// What the holder settings show, after dropping what expired.
    pub(crate) async fn holding(&self) -> Holding {
        self.expire(now_ms()).await;
        let max = self.max();
        Holding {
            available: max.is_some(),
            items: self.list(),
            used_bytes: self.used(),
            max_limit_bytes: max.filter(|m| *m != u64::MAX),
            folder_missing: self.blobs.held_missing(),
        }
    }

    fn remove(&self, gone: impl Fn(&HeldSend) -> bool) -> Result<Vec<Record>> {
        let mut items = lock(&self.items);
        let (removed, kept): (Vec<_>, Vec<_>) = items.iter().cloned().partition(|r| gone(&r.send));
        if !removed.is_empty() {
            self.commit(&mut items, kept)?;
        }
        drop(items);
        for files in removed.iter().filter_map(|r| r.files.as_ref()) {
            self.delete_files(files);
        }
        Ok(removed)
    }

    fn commit(&self, items: &mut Vec<Record>, next: Vec<Record>) -> Result<()> {
        save_json(self.storage.as_ref(), KEY, &next)?;
        self.events.emit(crate::event::CoreEvent::Held(
            next.iter()
                .filter(|r| r.ready())
                .map(|r| r.send.clone())
                .collect(),
        ));
        *items = next;
        Ok(())
    }
}

impl HeldStore {
    /// Migrates pre-PeerDrop-v2 held sends from the blob store into numbered
    /// files, then deletes orphaned directories and records whose files are
    /// incomplete (a pull cut off by a crash or quit).
    pub(crate) async fn sweep_orphans(&self) {
        self.migrate_legacy(&self.blobs).await;
        // A missing folder's sends are all incomplete; they are dropped by a move.
        if !self.blobs.held_missing() {
            let mut broken = std::collections::HashSet::new();
            self.sweep_files();
            let records = lock(&self.items).clone();
            for record in records {
                // On a strangers' drive that isn't there: it may come back.
                let away = (record.files.as_ref()).is_some_and(|f| f.away() && record.ready());
                let held = record.send.clone();
                let whole = away || record.files.as_ref().is_some_and(|f| self.whole(f));
                if !whole {
                    broken.insert((held.id, held.for_device));
                }
            }
            if !broken.is_empty() {
                let gone = |h: &HeldSend| broken.contains(&(h.id.clone(), h.for_device.clone()));
                if let Err(e) = self.remove(gone) {
                    tracing::warn!("cut-off held sends weren't dropped: {e}");
                }
            }
        }
    }
}

/// The most notices of each kind kept for senders not heard from: one gone
/// for good would otherwise keep its notices forever.
const NOTICES_KEEP: usize = 500;

/// Drops the oldest of `list` past `max`.
fn keep_last<T>(list: &mut Vec<T>, max: usize) {
    let extra = list.len().saturating_sub(max);
    list.drain(..extra);
}

/// Keeps the newest notices. Those of strangers' sends have fewer places of
/// their own, so they never push out one of a trusted send.
fn keep_notices(list: &mut Vec<Notice>) {
    let (mut strangers, mut trusted): (Vec<_>, Vec<_>) = list.drain(..).partition(|n| n.stranger);
    keep_last(&mut trusted, NOTICES_KEEP);
    keep_last(&mut strangers, NOTICES_KEEP / 5);
    trusted.append(&mut strangers);
    *list = trusted;
}

/// The store a move left behind, deleted once it is no longer the one in use.
const OLD_STORE: &str = "held_old_store";

impl HeldStore {
    /// Copies held sends into a store in `dir` (`None`: the app's own folder)
    /// and remembers this store to delete on a later start. Refused when the
    /// drive lacks room for what is held. A send that can't be copied ends as
    /// removed. Returns `false` when `dir` is the store in use already; the
    /// caller records the folder.
    pub(crate) async fn move_to(&self, dir: Option<&str>) -> Result<bool> {
        if self.max().is_none() {
            return Err(CoreError::invalid("only desktops can hold sends"));
        }
        let data = self
            .platform
            .data_dir()
            .ok_or_else(|| CoreError::unimplemented("held sends in another folder"))?;
        let target = match dir {
            Some(d) if d.trim().is_empty() => {
                return Err(CoreError::invalid("the folder is empty"));
            }
            Some(d) => {
                std::fs::create_dir_all(d).map_err(CoreError::storage)?;
                std::path::Path::new(d).join(crate::blobs::HELD_STORE)
            }
            None => data.join("blobs"),
        };
        if Some(target.as_path()) == self.blobs.held_dir() {
            return Ok(false);
        }
        let parent = target.parent().unwrap_or(&target);
        if crate::transfer::free_space(parent).is_some_and(|free| free < self.to_move()) {
            return Err(CoreError::invalid(
                "that drive hasn't room for what is held",
            ));
        }
        use std::sync::atomic::Ordering;
        // Taken under the items lock, so no admit is half done; stays set once
        // moved, until the restart opens the new store.
        {
            let _items = lock(&self.items);
            if _items.iter().any(|r| !r.ready()) || self.moving.swap(true, Ordering::SeqCst) {
                return Err(CoreError::invalid("held sends are moving already"));
            }
        }
        let fresh = !target.exists();
        let moved = self.copy_to(target.clone()).await;
        if moved.is_err() {
            // A half-made copy would only take up room; one that was there stays.
            if fresh {
                let _ = std::fs::remove_dir_all(&target);
            }
            self.moving.store(false, Ordering::SeqCst);
        }
        moved
    }

    async fn copy_to(&self, target: PathBuf) -> Result<bool> {
        let records = lock(&self.items).clone();
        let mut lost = Vec::new();
        self.copy_files(records, target, &mut lost).await?;
        for (id, for_device) in &lost {
            let which = Which::For(id, for_device);
            let _ = self.end(which, Some(HeldOutcome::Removed)).await;
        }
        if let Some(old) = self.blobs.held_dir() {
            save_json(self.storage.as_ref(), OLD_STORE, &old.to_string_lossy())?;
        }
        Ok(true)
    }
}

/// Deletes the store a move left, unless it is `current` again.
// shortcut: one on a drive unplugged at this start is forgotten, not deleted; track it if that leaks space.
pub(crate) fn forget_old_store(storage: &dyn Storage, current: Option<&std::path::Path>) {
    let old: String = load_json(storage, OLD_STORE);
    if old.is_empty() {
        return;
    }
    let old = std::path::PathBuf::from(old);
    let gone =
        Some(old.as_path()) == current || !old.exists() || std::fs::remove_dir_all(&old).is_ok();
    if gone {
        let _ = save_json(storage, OLD_STORE, &String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::CoreEvent;
    use crate::platform::MemoryStorage;
    use crate::platform::test_double::PlainPlatform;

    const GB: u64 = 1 << 30;

    fn load(storage: Arc<MemoryStorage>, blobs: Blobs) -> HeldStore {
        let events = crate::event::EventBus::new();
        HeldStore::load(storage, events, Arc::new(PlainPlatform::default()), blobs)
    }

    fn store() -> (HeldStore, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        (load(storage.clone(), Blobs::memory()), storage)
    }

    /// A store on a desktop whose data folder is `dir`, holding `a` from
    /// "phone" for "laptop" with a file on disk.
    async fn holding_data(dir: &std::path::Path) -> (HeldStore, PathBuf) {
        let blobs = Blobs::open(Some(dir.to_path_buf()), None).await.unwrap();
        let s = HeldStore::load(
            Arc::new(MemoryStorage::default()),
            crate::event::EventBus::new(),
            Arc::new(PlainPlatform::in_dir(dir)),
            blobs,
        );
        let files = Files::new();
        let file_dir = s.directory(&files).unwrap();
        std::fs::create_dir_all(&file_dir).unwrap();
        std::fs::write(file_dir.join("0"), b"sealed").unwrap();
        s.admit_record(
            "a".into(),
            "phone".into(),
            "laptop".into(),
            6,
            HeldFor::MyDevices,
            7,
            10 * GB,
            None,
            Vec::new(),
            Some(HandOff {
                expires_at_ms: None,
                files: files.clone(),
                standby: false,
                relay: None,
                push: None,
                contact: None,
            }),
        )
        .unwrap();
        s.publish(&files, vec![6]).unwrap();
        (s, file_dir)
    }

    fn admit(s: &HeldStore, id: &str, for_device: &str, size: u64) -> Result<HeldSend> {
        s.admit(
            id.into(),
            "phone".into(),
            for_device.into(),
            size,
            HeldFor::MyDevices,
            7,
            10 * GB,
            None,
            Vec::new(),
        )
    }

    #[tokio::test]
    async fn refuses_when_full_and_keeps_what_it_holds() {
        let (s, _) = store();
        admit(&s, "a", "laptop", 6 * GB).unwrap();
        assert!(admit(&s, "b", "laptop", 5 * GB).is_err());
        assert_eq!(s.list().len(), 1);
        // Each send costs a little beside its files (#483).
        assert!(admit(&s, "c", "laptop", 4 * GB).is_err());
        admit(&s, "c", "laptop", 4 * GB - 2 * OVERHEAD).unwrap();
        assert_eq!(s.used(), 10 * GB - 2 * OVERHEAD);
    }

    /// One contact fills half of it at most, however many devices they send
    /// from, so others' sends and my own still fit (#726).
    #[tokio::test]
    async fn one_contact_leaves_room_for_others() {
        fn admit(s: &HeldStore, id: &str, from: &str, contact: &[&str], size: u64) -> bool {
            let contact = (!contact.is_empty())
                .then(|| contact.iter().map(|d| d.to_string()).collect::<Vec<_>>());
            s.admit_record(
                id.into(),
                from.into(),
                "laptop".into(),
                size,
                HeldFor::Contacts,
                7,
                10 * GB,
                None,
                Vec::new(),
                Some(HandOff {
                    expires_at_ms: None,
                    files: Files::new(),
                    standby: false,
                    relay: None,
                    push: None,
                    contact,
                }),
            )
            .is_ok()
        }
        let (s, _) = store();
        let sam = &["sam-phone", "sam-pc"];
        assert!(!admit(&s, "a", "sam-phone", sam, 5 * GB));
        assert!(admit(&s, "a", "sam-phone", sam, 4 * GB));
        assert!(!admit(&s, "b", "sam-pc", sam, GB));
        assert!(admit(&s, "c", "kim", &["kim"], 3 * GB));
        // My own device: only the whole limit.
        assert!(!admit(&s, "d", "mine", &[], 3 * GB));
        assert!(admit(&s, "d", "mine", &[], 2 * GB));

        let (s, _) = store();
        for i in 0..MAX_HELD / CONTACT_SHARE {
            assert!(admit(&s, &i.to_string(), "sam-pc", sam, 0));
        }
        assert!(!admit(&s, "one more", "sam-phone", sam, 0));
        assert!(admit(&s, "one more", "kim", &["kim"], 0));
    }

    /// Strangers and trusted sends never take each other's room, one stranger
    /// has a share, and a notice for a stranger pushes out no other (#298).
    #[tokio::test]
    async fn strangers_have_room_of_their_own() {
        let (s, _) = store();
        let set = |change: &dyn Fn(&mut Volunteer)| {
            let mut limits = Volunteer {
                on: true,
                ..Volunteer::default()
            };
            change(&mut limits);
            s.volunteers.set(limits).unwrap();
        };
        let take = |id: &str, from: &str, size: u64, group| {
            s.admit(
                id.into(),
                from.into(),
                "to".into(),
                size,
                group,
                7,
                GB,
                None,
                Vec::new(),
            )
        };
        let (strange, mine) = (HeldFor::Strangers, HeldFor::MyDevices);
        set(&|l| {
            l.limit_bytes = 10 * OVERHEAD;
            l.sender_bytes = 4 * OVERHEAD;
            l.keep_hours = 2;
        });
        let first = take("a", "sam", 3 * OVERHEAD, strange).unwrap();
        let hours = (first.expires_at_ms - now_ms()) / (60 * 60 * 1000);
        assert!((1..=2).contains(&hours));
        assert!(take("b", "sam", 0, strange).is_err(), "sam's share");
        // New identities get past the share, never past the total.
        assert!(take("b", "sam2", 3 * OVERHEAD, strange).is_ok());
        assert!(take("c", "sam3", 2 * OVERHEAD, strange).is_err());
        assert!(take("d", "phone", GB - OVERHEAD, mine).is_ok(), "all of it");
        assert!(take("e", "phone", 0, mine).is_err());
        assert_eq!(s.used(), GB - OVERHEAD);
        assert_eq!(s.to_move(), GB + 5 * OVERHEAD, "strangers' go along");
        // The owner's being full changes nothing for strangers, nor back.
        assert!(take("e", "sam3", OVERHEAD, strange).is_ok());
        assert_eq!(s.volunteering(GB).state, VolunteerState::Full);
        s.end(Which::For("d", "to"), None).await.unwrap();
        // A stranger that took a send's id first gives way to a trusted one.
        assert!(take("a", "phone", 1, mine).is_ok());
        let a: Vec<_> = s.list().into_iter().filter(|h| h.id == "a").collect();
        assert_eq!((a.len(), a[0].group), (1, mine));
        assert!(take("a", "sam4", 1, strange).is_err());
        // Nobody a stranger names is dialled.
        let copy = iroh::SecretKey::generate().public().to_string();
        assert!(!s.set_copies("b", "to", "sam2", vec![copy.clone()]));
        assert!(s.set_copies("a", "to", "phone", vec![copy]));

        s.end(Which::For("a", "to"), Some(HeldOutcome::Expired))
            .await
            .unwrap();
        let strangers = HeldSend {
            group: strange,
            ..first
        };
        for _ in 0..NOTICES_KEEP + 1 {
            s.tell(
                std::slice::from_ref(&strangers),
                HeldOutcome::Expired,
                &[],
                None,
            );
        }
        let trusted = s.notices().iter().filter(|n| n.to == "phone").count();
        assert_eq!(trusted, 1);
        assert_eq!(s.notices().len(), 1 + NOTICES_KEEP / 5);
    }

    #[tokio::test]
    async fn a_held_send_in_the_main_folder_can_go_away_and_return() {
        let dir = tempfile::tempdir().unwrap();
        let (s, files) = holding_data(dir.path()).await;
        let away = dir.path().join("away");
        std::fs::rename(&files, &away).unwrap();
        assert!(s.away("a", "laptop"));
        std::fs::rename(&away, &files).unwrap();
        assert!(!s.away("a", "laptop"));
        s.blobs.shutdown().await;
    }

    /// A strangers' folder of its own, its drive away and back.
    #[tokio::test]
    async fn strangers_sends_can_live_in_another_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (s, _) = holding_data(&dir.path().join("data")).await;
        let drive = dir.path().join("drive");
        s.volunteers
            .set(Volunteer {
                on: true,
                dir: Some(drive.clone()),
                ..Volunteer::default()
            })
            .unwrap();
        let mut files = Files::new_in(Some(drive.clone()));
        let at = s.directory(&files).unwrap();
        assert!(at.starts_with(&drive));
        let hand_off = |files: &Files| HandOff {
            expires_at_ms: None,
            files: files.clone(),
            standby: false,
            relay: None,
            push: None,
            contact: None,
        };
        let take = |id: &str, files: &Files| {
            let (id, from, to) = (id.into(), "sam".into(), "to".into());
            let (group, incoming) = (HeldFor::Strangers, Some(hand_off(files)));
            s.admit_record(id, from, to, 6, group, 7, GB, None, Vec::new(), incoming)
        };
        take("x", &files).unwrap();
        assert_eq!(s.to_move(), 6, "only the phone's send: this one stays");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("0"), b"sealed").unwrap();
        s.publish(&files, vec![6]).unwrap();
        std::fs::create_dir_all(drive.join("held").join("ab".repeat(16))).unwrap();
        s.sweep_orphans().await;
        assert!(at.exists());
        assert!(!drive.join("held").join("ab".repeat(16)).exists());

        let away = dir.path().join("away");
        std::fs::rename(&drive, &away).unwrap();
        assert!(s.away("x", "to"));
        s.sweep_orphans().await;
        assert!(s.list().iter().any(|h| h.id == "x"), "it may come back");
        files = Files::new_in(Some(drive.clone()));
        assert!(take("y", &files).is_err(), "never on another disk instead");
        std::fs::rename(&away, &drive).unwrap();
        assert!(!s.away("x", "to"));
        s.end(Which::For("x", "to"), None).await.unwrap();
        assert!(!at.exists());
    }

    /// Empty sends still count against the limit, and against a cap on how
    /// many it keeps (#483).
    #[tokio::test]
    async fn empty_sends_cant_pile_up() {
        let (s, _) = store();
        for i in 0..MAX_HELD {
            admit(&s, &i.to_string(), "laptop", 0).unwrap();
        }
        assert!(admit(&s, "one more", "laptop", 0).is_err());
        let (small, _) = store();
        let fits = |i: u64| {
            small.admit(
                i.to_string(),
                "phone".into(),
                "laptop".into(),
                0,
                HeldFor::MyDevices,
                7,
                3 * OVERHEAD,
                None,
                Vec::new(),
            )
        };
        assert!((0..3).all(|i| fits(i).is_ok()));
        assert!(fits(3).is_err());
    }

    #[tokio::test]
    async fn sweep_drops_only_expired() {
        let (s, _) = store();
        let held = admit(&s, "a", "laptop", 1).unwrap();
        assert!(held.expires_at_ms >= now_ms() + 7 * DAY_MS - 1000);
        let expired = |now| s.end(Which::ExpiredBy(now), Some(HeldOutcome::Expired));
        assert!(expired(now_ms()).await.unwrap().is_empty());
        assert!(s.notices().is_empty());
        let gone = expired(held.expires_at_ms).await.unwrap();
        assert_eq!(gone, vec![held]);
        assert!(s.list().is_empty());
    }

    #[tokio::test]
    async fn drops_one_and_by_device() {
        let (s, _) = store();
        admit(&s, "a", "laptop", 1).unwrap();
        admit(&s, "b", "laptop", 1).unwrap();
        // The same send held for another device stays (#438).
        admit(&s, "a", "tablet", 1).unwrap();
        let one = || s.end(Which::For("a", "laptop"), None);
        assert_eq!(one().await.unwrap().len(), 1);
        assert!(one().await.unwrap().is_empty());
        let device = s.end(Which::Device("laptop"), None).await.unwrap();
        assert_eq!(device.len(), 1);
        assert_eq!(s.list()[0].for_device, "tablet");
    }

    #[tokio::test]
    async fn every_change_tells_the_ui() {
        let (s, _) = store();
        let mut rx = s.events.subscribe();
        let held = admit(&s, "a", "laptop", 1).unwrap();
        assert_eq!(rx.try_recv().unwrap(), CoreEvent::Held(vec![held]));
        s.end(Which::For("a", "laptop"), None).await.unwrap();
        assert_eq!(rx.try_recv().unwrap(), CoreEvent::Held(vec![]));
    }

    #[tokio::test]
    async fn persists() {
        let (s, storage) = store();
        let held = admit(&s, "a", "laptop", 5).unwrap();
        let again = load(storage, Blobs::memory());
        assert_eq!(again.list(), vec![held]);
        assert_eq!(again.used(), 5);
    }

    #[tokio::test]
    async fn an_ended_send_leaves_no_data_and_tells_its_sender() {
        for outcome in [
            HeldOutcome::Delivered,
            HeldOutcome::Declined,
            HeldOutcome::NoAnswer,
            HeldOutcome::Expired,
            HeldOutcome::Removed,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (s, file_dir) = holding_data(dir.path()).await;
            assert!(file_dir.exists());
            let woken = s.wake.notified();
            let which = match outcome {
                HeldOutcome::Expired => Which::ExpiredBy(u64::MAX),
                _ => Which::For("a", "laptop"),
            };
            assert_eq!(s.end(which, Some(outcome)).await.unwrap().len(), 1);
            assert!(s.list().is_empty());
            assert!(!file_dir.exists(), "{outcome:?} left its data");
            let notice = Notice {
                to: "phone".into(),
                root: "a".into(),
                for_device: "laptop".into(),
                outcome,
                receipt: None,
                stranger: false,
            };
            assert_eq!(s.notices(), vec![notice]);
            // The holding loop hears of it.
            tokio::time::timeout(std::time::Duration::from_secs(1), woken)
                .await
                .unwrap();
            s.blobs.shutdown().await;
        }
    }

    #[tokio::test]
    async fn prune_spares_what_is_live_unless_told_to_delete_all() {
        let dir = tempfile::tempdir().unwrap();
        let (s, whole) = holding_data(dir.path()).await;
        // A second send is still arriving, and an old one left its folder behind.
        let files = Files::new();
        let arriving = s.directory(&files).unwrap();
        let hand_off = HandOff {
            expires_at_ms: None,
            files: files.clone(),
            standby: false,
            relay: None,
            push: None,
            contact: None,
        };
        s.admit_record(
            "b".into(),
            "phone".into(),
            "laptop".into(),
            4,
            HeldFor::MyDevices,
            7,
            10 * GB,
            None,
            Vec::new(),
            Some(hand_off),
        )
        .unwrap();
        let orphan = s.directory(&Files::new()).unwrap();
        for dir in [&arriving, &orphan] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("0"), b"part").unwrap();
        }

        let leftovers = Pruned {
            leftovers: 1,
            ..Pruned::default()
        };
        assert_eq!(s.prune(false).await.unwrap(), leftovers);
        assert!(whole.exists() && arriving.exists() && !orphan.exists());
        assert_eq!(s.used(), 10);

        let held = s.list().remove(0);
        s.set_deadline(&held, now_ms());
        let expired = s.prune(false).await.unwrap();
        assert_eq!((expired.sends, expired.bytes, expired.leftovers), (1, 6, 0));
        assert!(!whole.exists() && arriving.exists());

        admit(&s, "c", "laptop", 5).unwrap();
        let all = s.prune(true).await.unwrap();
        assert_eq!((all.sends, all.bytes, all.leftovers), (2, 9, 0));
        assert!(!arriving.exists());
        // The send that was arriving can't come back.
        assert!(s.publish(&files, vec![4]).is_err());
        // Its sender hears nothing: a late notice would end its next hand-off.
        let told: Vec<_> = (s.notices().into_iter())
            .map(|n| (n.root, n.outcome))
            .collect();
        let ended = [("a", HeldOutcome::Expired), ("c", HeldOutcome::Removed)];
        assert_eq!(told, ended.map(|(root, end)| (root.to_owned(), end)));
        s.blobs.shutdown().await;
    }

    /// Notes a save that starts while another runs: both would write the same
    /// temporary file.
    #[derive(Default)]
    struct OneSaveAtATime {
        busy: Mutex<()>,
        clashed: std::sync::atomic::AtomicBool,
    }

    impl Storage for OneSaveAtATime {
        fn load(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }

        fn save(&self, _: &str, _: &str) -> Result<()> {
            let free = self.busy.try_lock();
            if free.is_err() {
                (self.clashed).store(true, std::sync::atomic::Ordering::SeqCst);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            Ok(())
        }
    }

    #[tokio::test]
    async fn deliveries_that_end_at_once_save_their_time_in_turn() {
        let storage = Arc::new(OneSaveAtATime::default());
        let events = crate::event::EventBus::new();
        let platform = Arc::new(PlainPlatform::default());
        let s = HeldStore::load(storage.clone(), events, platform, Blobs::memory());
        assert_eq!(s.last_delivery(), None);
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    s.delivered_now();
                });
            }
        });
        assert!(s.last_delivery().is_some());
        assert!(!storage.clashed.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn an_ending_the_sender_knows_of_tells_nobody() {
        // Cancelled by its sender, or failed to arrive.
        let dir = tempfile::tempdir().unwrap();
        let (s, file_dir) = holding_data(dir.path()).await;
        s.end(Which::For("a", "laptop"), None).await.unwrap();
        assert!(s.notices().is_empty());
        assert!(!file_dir.exists());
        s.blobs.shutdown().await;

        // Its sender was removed: nobody to tell.
        let dir = tempfile::tempdir().unwrap();
        let (s, file_dir) = holding_data(dir.path()).await;
        let removed = Some(HeldOutcome::Removed);
        s.end(Which::Device("phone"), removed).await.unwrap();
        assert!(s.notices().is_empty());
        assert!(!file_dir.exists());
        s.blobs.shutdown().await;
    }

    #[tokio::test]
    async fn a_delivered_send_tells_the_other_holder_too() {
        let dir = tempfile::tempdir().unwrap();
        let (s, _) = holding_data(dir.path()).await;
        let desk = iroh::SecretKey::from_bytes(&[1; 32]).public().to_string();
        assert!(s.set_copies("a", "laptop", "phone", vec![desk.clone()]));
        let delivered = Some(HeldOutcome::Delivered);
        s.end(Which::For("a", "laptop"), delivered).await.unwrap();
        let to: Vec<_> = s.notices().into_iter().map(|n| n.to).collect();
        assert_eq!(to, ["phone".to_owned(), desk]);
        s.blobs.shutdown().await;
    }

    /// A store on a desktop whose data folder is `dir`, holding one whole
    /// file-backed send from "phone" for "laptop". Returns it, its storage, and its id.
    async fn holding_whole(dir: &std::path::Path) -> (HeldStore, Arc<MemoryStorage>, String) {
        let storage = Arc::new(MemoryStorage::default());
        let blobs = Blobs::open(Some(dir.to_path_buf()), None).await.unwrap();
        let s = HeldStore::load(
            storage.clone(),
            crate::event::EventBus::new(),
            Arc::new(PlainPlatform::in_dir(dir)),
            blobs,
        );
        let id = iroh_blobs::Hash::new(b"sealed").to_string();
        let files = Files::new();
        let file_dir = s.directory(&files).unwrap();
        std::fs::create_dir_all(&file_dir).unwrap();
        std::fs::write(file_dir.join("0"), b"sealed").unwrap();
        s.admit_record(
            id.clone(),
            "phone".into(),
            "laptop".into(),
            6,
            HeldFor::MyDevices,
            7,
            10 * GB,
            None,
            Vec::new(),
            Some(HandOff {
                expires_at_ms: None,
                files: files.clone(),
                standby: false,
                relay: None,
                push: None,
                contact: None,
            }),
        )
        .unwrap();
        s.publish(&files, vec![6]).unwrap();
        (s, storage, id)
    }

    #[tokio::test]
    async fn a_send_arriving_during_a_move_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (s, storage, id) = holding_whole(dir.path()).await;
        let folder = dir.path().join("elsewhere");
        let (moved, arrived) = tokio::join!(s.move_to(folder.to_str()), async {
            admit(&s, "b", "laptop", 1)
        });
        assert!(arrived.is_err(), "its data would stay in the old store");
        assert!(moved.unwrap());
        // The old store stays in use until the restart: still refused.
        assert!(admit(&s, "c", "laptop", 1).is_err());
        assert_eq!(s.list().len(), 1);
        s.blobs.shutdown().await;

        let data = Some(dir.path().join("data"));
        let to = Blobs::open(data, folder.to_str()).await.unwrap();
        let reloaded = HeldStore::load(
            storage,
            crate::event::EventBus::new(),
            Arc::new(PlainPlatform::in_dir(dir.path())),
            to.clone(),
        );
        let (moved_dir, sizes) = reloaded.files(&id, "laptop").unwrap();
        assert_eq!(sizes, vec![6]);
        assert_eq!(std::fs::read(moved_dir.join("0")).unwrap(), b"sealed");
        to.shutdown().await;
    }

    #[tokio::test]
    async fn a_failed_move_takes_sends_again() {
        let dir = tempfile::tempdir().unwrap();
        let (s, _, _) = holding_whole(dir.path()).await;
        let folder = dir.path().join("elsewhere");
        std::fs::create_dir_all(&folder).unwrap();
        // A file where the store would go: it can't open.
        std::fs::write(folder.join(crate::blobs::HELD_STORE), b"").unwrap();
        assert!(s.move_to(folder.to_str()).await.is_err());
        admit(&s, "b", "laptop", 1).unwrap();
        s.blobs.shutdown().await;
    }

    #[tokio::test]
    async fn notices_for_senders_never_heard_from_are_capped() {
        let (s, storage) = store();
        for i in 0..NOTICES_KEEP + 20 {
            let notice = CopyNotice {
                to: "gone".into(),
                root: i.to_string(),
                for_device: "laptop".into(),
                copy: "other".into(),
            };
            s.change_copy_notices(|n| n.push(notice));
        }
        let kept = s.copy_notices();
        assert_eq!(kept.len(), NOTICES_KEEP);
        assert_eq!(kept[0].root, "20", "the oldest go first");
        let saved: Vec<CopyNotice> = load_json(storage.as_ref(), COPY_NOTICES);
        assert_eq!(saved.len(), NOTICES_KEEP);
    }

    #[tokio::test]
    async fn legacy_held_sends_migrate_to_files_and_broken_ones_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(Some(dir.path().to_path_buf()), None)
            .await
            .unwrap();
        let store = blobs.serving();
        // A whole pre-PeerDrop-v2 held send in the blob store.
        let mut collection = iroh_blobs::format::collection::Collection::default();
        let data = store
            .add_bytes(b"legacy ciphertext".to_vec())
            .temp_tag()
            .await
            .unwrap();
        collection.push("0".into(), data.hash());
        let root = collection.store(store).await.unwrap().hash();
        let id = root.to_string();
        store
            .tags()
            .set(
                format!("waft-held-{id}-laptop"),
                iroh_blobs::HashAndFormat::hash_seq(root),
            )
            .await
            .unwrap();
        // An unrelated tag stays untouched.
        store
            .tags()
            .set("not-held", iroh_blobs::HashAndFormat::raw(data.hash()))
            .await
            .unwrap();
        // A legacy pull cut off by a crash: its blob never arrived.
        let seq: iroh_blobs::hashseq::HashSeq =
            std::iter::once(iroh_blobs::Hash::new(b"never pulled")).collect();
        let cut = store.add_bytes(seq.into_inner()).temp_tag().await.unwrap();
        let cut_id = cut.hash().to_string();
        store
            .tags()
            .set(
                format!("waft-held-{cut_id}-laptop"),
                iroh_blobs::HashAndFormat::hash_seq(cut.hash()),
            )
            .await
            .unwrap();

        let storage = Arc::new(MemoryStorage::default());
        let s = HeldStore::load(
            storage,
            crate::event::EventBus::new(),
            Arc::new(PlainPlatform::in_dir(dir.path())),
            blobs.clone(),
        );
        admit(&s, &id, "laptop", 17).unwrap();
        admit(&s, &cut_id, "laptop", 1).unwrap();

        s.sweep_orphans().await;

        let left: Vec<_> = {
            use n0_future::StreamExt;
            let list = store.tags().list().await.unwrap();
            list.map(|t| String::from_utf8_lossy(t.unwrap().name.as_ref()).into_owned())
                .collect()
                .await
        };
        assert_eq!(left, ["not-held"], "all legacy waft-held-* tags cleared");
        let ids: Vec<_> = s.list().into_iter().map(|h| h.id).collect();
        assert_eq!(
            ids,
            std::slice::from_ref(&id),
            "only the whole legacy send carried over"
        );
        let (migrated_dir, sizes) = s.files(&id, "laptop").expect("migrated to files");
        assert_eq!(sizes, vec![17]);
        assert_eq!(
            std::fs::read(migrated_dir.join("0")).unwrap(),
            b"legacy ciphertext"
        );
        blobs.shutdown().await;
    }

    #[tokio::test]
    async fn the_copies_list_keeps_few_valid_ids() {
        let dir = tempfile::tempdir().unwrap();
        let (s, _) = holding_data(dir.path()).await;
        let ids: Vec<String> = (0..12u8)
            .map(|i| iroh::SecretKey::from_bytes(&[i; 32]).public().to_string())
            .collect();
        let copies = std::iter::once("not an id".to_owned()).chain(ids.clone());
        assert!(s.set_copies("a", "laptop", "phone", copies.collect()));
        assert_eq!(s.list()[0].copies, ids[..MAX_COPIES]);
        s.blobs.shutdown().await;
    }

    #[test]
    fn a_receipt_checks_out_only_for_what_it_signed() {
        let phone = iroh::SecretKey::generate();
        let receipt = Receipt::sign(&phone, "root", "phone");
        assert!(receipt.checks_out("root", "phone"));
        assert!(!receipt.checks_out("other", "phone"));
        assert!(!receipt.checks_out("root", "laptop"));
        let forged = Receipt {
            by: iroh::SecretKey::generate().public(),
            ..receipt.clone()
        };
        assert!(!forged.checks_out("root", "phone"));
        let cut = Receipt {
            sig: receipt.sig[1..].to_vec(),
            ..receipt
        };
        assert!(!cut.checks_out("root", "phone"));
    }
}
