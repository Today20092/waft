//! Held sends: what this desktop keeps for a device that is off (issue #128).
//!
//! The records persist here; the data lives in the blob store under a
//! `waft-held-<id>` tag, so dropping a record and its tag lets GC remove it.
//! A full holder refuses a new send; it never evicts an older one (decision 3).
//! However a held send ends, [`HeldStore::end`] closes it in one call.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::Notify;

use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::platform::{DeviceKind, Platform, Storage, load_json, lock, save_json};
use crate::wire::{HeldOutcome, Receipt};

const KEY: &str = "held";
const NOTICES: &str = "held_notices";
const COPY_NOTICES: &str = "held_copy_notices";
const RECEIVED: &str = "held_received";
/// How many held sends a recipient remembers having, to answer repeat offers.
const RECEIVED_KEEP: usize = 500;
const HELD_TAG: &str = "waft-held-";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// The most sends a holder keeps at once, however small (#483).
const MAX_HELD: usize = 500;
/// What each held send costs beside its files, against the storage limit: its
/// record and listing, so empty sends can't pile up for free (#483).
pub(crate) const OVERHEAD: u64 = 64 << 10;
/// The most other holders a sender may name for one send.
const MAX_COPIES: usize = 8;

/// Whose send it is: one of the user's own devices, or a contact's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HeldFor {
    MyDevices,
    Contacts,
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

/// A held send and its sealed header, which the recipient needs to open it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    send: HeldSend,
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
}

/// How `received` keeps a held send: by root and the device it was for, so
/// its receipt is never signed for another (#483).
fn received_key(root: &str, for_device: &str) -> String {
    format!("{root} {for_device}")
}

/// The blob store tag that keeps a held send's data.
pub(crate) fn tag(id: &str, for_device: &str) -> String {
    format!("{HELD_TAG}{id}-{for_device}")
}

pub(crate) struct HeldStore {
    storage: Arc<dyn Storage>,
    events: crate::event::EventBus,
    platform: Arc<dyn Platform>,
    /// The store held sends' data lives in.
    blobs: iroh_blobs::api::Store,
    /// Where that store is; `None`: the platform's data dir, or memory.
    dir: Option<PathBuf>,
    /// The chosen held-sends folder isn't there (an unplugged drive).
    pub(crate) missing: bool,
    /// Wakes the holding loop: a send arrived or ended.
    pub(crate) wake: Arc<Notify>,
    items: Mutex<Vec<Record>>,
    notices: Mutex<Vec<Notice>>,
    copy_notices: Mutex<Vec<CopyNotice>>,
    /// Recipient side: held sends this device already has, by root and the
    /// device they were for (a bare root, from before #483: this one).
    received: Mutex<Vec<String>>,
    /// Recipient side: held sends being received now, by root.
    receiving: Mutex<std::collections::HashSet<String>>,
    /// Recipient side: sends received directly a short while ago, so a held
    /// copy whose cancel is late isn't asked again. In memory and short, so a
    /// re-send of the same files later still arrives.
    just_got: Mutex<Vec<(String, n0_future::time::Instant)>>,
    /// Holder side: sends their sender cancelled, by root and device, so an
    /// offer still waiting for its answer is taken back without saying "done".
    /// The holding loop drops those no running offer will take.
    cancelled: Mutex<std::collections::HashSet<(String, String)>>,
    /// A move to another folder runs or is done: new sends are refused until
    /// the restart, since their data would land in the store being left.
    moving: std::sync::atomic::AtomicBool,
}

/// How long a direct receive answers its held copy "done".
const JUST_GOT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

impl HeldStore {
    pub(crate) fn load(
        storage: Arc<dyn Storage>,
        events: crate::event::EventBus,
        platform: Arc<dyn Platform>,
        blobs: iroh_blobs::api::Store,
        dir: Option<PathBuf>,
        missing: bool,
    ) -> Self {
        let items = load_json(storage.as_ref(), KEY);
        let notices = load_json(storage.as_ref(), NOTICES);
        let copy_notices = load_json(storage.as_ref(), COPY_NOTICES);
        let received = load_json(storage.as_ref(), RECEIVED);
        Self {
            storage,
            events,
            platform,
            blobs,
            dir,
            missing,
            wake: Arc::default(),
            items: Mutex::new(items),
            notices: Mutex::new(notices),
            copy_notices: Mutex::new(copy_notices),
            received: Mutex::new(received),
            receiving: Mutex::default(),
            just_got: Mutex::default(),
            cancelled: Mutex::default(),
            moving: Default::default(),
        }
    }

    pub(crate) fn list(&self) -> Vec<HeldSend> {
        lock(&self.items).iter().map(|r| r.send.clone()).collect()
    }

    pub(crate) fn used(&self) -> u64 {
        lock(&self.items).iter().map(|r| r.send.size).sum()
    }

    /// The sealed header of a held send, to offer it with.
    /// Its sender cancelled `id` for `for_device`.
    pub(crate) fn mark_cancelled(&self, id: &str, for_device: &str) {
        lock(&self.cancelled).insert((id.to_owned(), for_device.to_owned()));
    }

    /// Whether its sender cancelled `id`, forgetting it once asked.
    pub(crate) fn take_cancelled(&self, id: &str, for_device: &str) -> bool {
        lock(&self.cancelled).remove(&(id.to_owned(), for_device.to_owned()))
    }

    /// Keeps only the cancels `keep` picks, by root and device.
    pub(crate) fn retain_cancelled(&self, keep: impl Fn(&str, &str) -> bool) {
        lock(&self.cancelled).retain(|(id, to)| keep(id, to));
    }

    pub(crate) fn header(&self, id: &str, for_device: &str) -> Option<crate::seal::Sealed> {
        lock(&self.items)
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
            .and_then(|r| r.header.clone())
    }

    /// The push ID that wakes the device a held send is for, if its sender gave one.
    pub(crate) fn push(&self, id: &str, for_device: &str) -> Option<String> {
        lock(&self.items)
            .iter()
            .find(|r| r.send.id == id && r.send.for_device == for_device)
            .and_then(|r| r.push.clone())
    }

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
        let theirs = self
            .list()
            .iter()
            .any(|h| h.id == id && h.for_device == for_device && h.from_device == from);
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
        let theirs = self
            .list()
            .iter()
            .any(|h| h.id == id && h.for_device == for_device && h.from_device == from);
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

    /// Recipient side: whether this device already has the held send at
    /// `root` for `for_device` (`mine`: this device), or is receiving `root`
    /// now. Otherwise marks it as being received. Asked only once the offer's
    /// sender and signer check out (#483).
    pub(crate) fn begin_receiving(&self, root: &str, for_device: &str, mine: bool) -> Option<bool> {
        let key = received_key(root, for_device);
        // Before #483 a root alone was kept: it stands for this device only.
        let had = lock(&self.received)
            .iter()
            .any(|r| *r == key || (mine && r == root));
        if had {
            return Some(true);
        }
        if !lock(&self.receiving).insert(root.to_owned()) {
            return Some(false);
        }
        None
    }

    /// Recipient side: whether `key` arrived directly a short while ago
    /// (`Some(true)`) or is being received or asked about now (`Some(false)`),
    /// without marking it.
    pub(crate) fn receiving_state(&self, key: &str) -> Option<bool> {
        let mut got = lock(&self.just_got);
        got.retain(|(_, at)| at.elapsed() < JUST_GOT);
        if got.iter().any(|(k, _)| k == key) {
            return Some(true);
        }
        lock(&self.receiving).contains(key).then_some(false)
    }

    /// Recipient side: the direct receive at `key` ended; `had` when it
    /// arrived whole.
    pub(crate) fn end_direct(&self, key: &str, had: bool) {
        lock(&self.receiving).remove(key);
        if had {
            let mut got = lock(&self.just_got);
            got.retain(|(_, at)| at.elapsed() < JUST_GOT);
            got.push((key.to_owned(), n0_future::time::Instant::now()));
        }
    }

    /// Recipient side: marks `key` as being asked about or received now.
    pub(crate) fn mark_receiving(&self, key: &str) {
        lock(&self.receiving).insert(key.to_owned());
    }

    /// Recipient side: the receive at `root` ended; `had_for` names the device
    /// it was for when it arrived whole.
    pub(crate) fn end_receiving(&self, root: &str, had_for: Option<&str>) {
        lock(&self.receiving).remove(root);
        let Some(for_device) = had_for else {
            return;
        };
        let mut received = lock(&self.received);
        let mut next = received.clone();
        next.push(received_key(root, for_device));
        let extra = next.len().saturating_sub(RECEIVED_KEEP);
        next.drain(..extra);
        if save_json(self.storage.as_ref(), RECEIVED, &next).is_ok() {
            *received = next;
        }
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
                    });
                }
            }
        }
        keep_last(&mut next, NOTICES_KEEP);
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
        };
        let mut notices = lock(&self.notices);
        if notices.contains(&notice) {
            return;
        }
        let mut next = notices.clone();
        next.push(notice);
        keep_last(&mut next, NOTICES_KEEP);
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
        next.extend(h.copies.iter().map(|to| Notice {
            to: to.clone(),
            root: h.id.clone(),
            for_device: h.for_device.clone(),
            outcome: HeldOutcome::Removed,
            receipt: None,
        }));
        keep_last(&mut next, NOTICES_KEEP);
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
        let mut items = lock(&self.items);
        if self.moving.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(CoreError::invalid("held sends are moving"));
        }
        if items
            .iter()
            .any(|r| r.send.id == id && r.send.for_device == for_device)
        {
            return Err(CoreError::invalid("this send is already held"));
        }
        let cost = |size: u64, header: Option<&crate::seal::Sealed>| {
            size.saturating_add(OVERHEAD + header.map_or(0, crate::seal::Sealed::len))
        };
        let used: u64 = (items.iter())
            .map(|r| cost(r.send.size, r.header.as_ref()))
            .sum();
        if items.len() >= MAX_HELD || used.saturating_add(cost(size, header.as_ref())) > limit {
            return Err(CoreError::invalid("Desktop is full"));
        }
        // Untrusted: few, so a delivery dials no crowd.
        let also = also
            .into_iter()
            .take(crate::my_devices::MAX_DEVICES)
            .collect();
        let held = HeldSend {
            id,
            from_device,
            for_device,
            size,
            expires_at_ms: now_ms() + u64::from(keep_days) * DAY_MS,
            group,
            copies: Vec::new(),
        };
        let mut next = items.clone();
        next.push(Record {
            send: held.clone(),
            header,
            also,
            push: None,
            standby: false,
        });
        self.commit(&mut items, next)?;
        Ok(held)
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
        let ended = self.close(which, notice, None)?;
        free(&self.blobs, &ended).await;
        Ok(ended)
    }

    /// [`Self::end`] for a delivered send: its notices carry the recipient's
    /// receipt, when it gave one.
    pub(crate) async fn end_delivered(
        &self,
        which: Which<'_>,
        receipt: Option<Receipt>,
    ) -> Result<Vec<HeldSend>> {
        let ended = self.close(which, Some(HeldOutcome::Delivered), receipt.as_ref())?;
        free(&self.blobs, &ended).await;
        Ok(ended)
    }

    /// [`Self::end`] for a caller that can't wait: the data is freed in the
    /// background.
    pub(crate) fn end_soon(&self, which: Which<'_>, notice: Option<HeldOutcome>) {
        match self.close(which, notice, None) {
            Ok(ended) if !ended.is_empty() => {
                let blobs = self.blobs.clone();
                n0_future::task::spawn(async move { free(&blobs, &ended).await });
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("a held send didn't end: {e}"),
        }
    }

    fn close(
        &self,
        which: Which<'_>,
        notice: Option<HeldOutcome>,
        receipt: Option<&Receipt>,
    ) -> Result<Vec<HeldSend>> {
        let ended = match which {
            Which::For(id, d) => self.remove(|h| h.id == id && h.for_device == d),
            Which::Device(d) => self.remove(|h| h.for_device == d || h.from_device == d),
            Which::MyDevices => self.remove(|h| h.group == HeldFor::MyDevices),
            Which::ExpiredBy(now) => self.remove(|h| h.expires_at_ms <= now),
        }?;
        if ended.is_empty() {
            return Ok(ended);
        }
        if let Some(outcome) = notice {
            let except = match which {
                Which::Device(d) => vec![d],
                _ => Vec::new(),
            };
            self.tell(&ended, outcome, &except, receipt);
        }
        self.wake.notify_one();
        Ok(ended)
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

    /// `None` unless this is a desktop; else the storage limit's ceiling: the
    /// free space where held sends live.
    pub(crate) fn max(&self) -> Option<u64> {
        (self.platform.device_kind() == DeviceKind::Computer).then(|| {
            let free = match &self.dir {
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
            folder_missing: self.missing,
        }
    }

    fn remove(&self, gone: impl Fn(&HeldSend) -> bool) -> Result<Vec<HeldSend>> {
        let mut items = lock(&self.items);
        let (removed, kept): (Vec<_>, Vec<_>) = items.iter().cloned().partition(|r| gone(&r.send));
        if !removed.is_empty() {
            self.commit(&mut items, kept)?;
        }
        Ok(removed.into_iter().map(|r| r.send).collect())
    }

    fn commit(&self, items: &mut Vec<Record>, next: Vec<Record>) -> Result<()> {
        save_json(self.storage.as_ref(), KEY, &next)?;
        self.events.emit(crate::event::CoreEvent::Held(
            next.iter().map(|r| r.send.clone()).collect(),
        ));
        *items = next;
        Ok(())
    }
}

impl HeldStore {
    /// Deletes held-send data whose record is gone: a tag delete that failed
    /// or was cut off at shutdown, or a send that ended during a move.
    /// Run at start, before any pull: a record whose pull was cut off (a
    /// crash, a quit) points at incomplete data and goes too, so its sender
    /// holds it again instead of it failing deliveries until it expires.
    pub(crate) async fn sweep_orphans(&self) {
        use n0_future::StreamExt;
        // A missing folder's sends are all incomplete; they are dropped by a move.
        if !self.missing {
            let mut broken = std::collections::HashSet::new();
            for held in self.list() {
                let whole = match held.id.parse() {
                    Ok(root) => is_whole(&self.blobs, root).await,
                    Err(_) => false,
                };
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
        let Ok(tags) = self.blobs.tags().list_prefix(HELD_TAG).await else {
            return;
        };
        let tags: Vec<_> = tags.filter_map(|t| t.ok()).collect().await;
        // Listed before the records are read: a record is saved before its tag.
        let kept: std::collections::HashSet<_> = lock(&self.items)
            .iter()
            .map(|r| tag(&r.send.id, &r.send.for_device))
            .collect();
        for t in tags {
            if !kept.contains(&*String::from_utf8_lossy(t.name.as_ref())) {
                let _ = self.blobs.tags().delete(t.name).await;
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

/// Lets the blob store collect what the removed entries kept.
async fn free(blobs: &iroh_blobs::api::Store, removed: &[HeldSend]) {
    for held in removed {
        // Best effort: [`HeldStore::sweep_orphans`] clears a tag left here.
        let _ = blobs.tags().delete(tag(&held.id, &held.for_device)).await;
    }
}

/// The store a move left behind, deleted once it is no longer the one in use.
const OLD_STORE: &str = "held_old_store";

/// Copies a held send (its hash sequence and every blob in it) into `to`,
/// under `tag`, for a move to another folder.
pub(crate) async fn copy_held(
    from: &iroh_blobs::api::Store,
    to: &iroh_blobs::api::Store,
    root: iroh_blobs::Hash,
    tag: String,
) -> Result<()> {
    let seq = from.get_bytes(root).await.map_err(CoreError::storage)?;
    let seq = iroh_blobs::hashseq::HashSeq::try_from(seq).map_err(CoreError::storage)?;
    for hash in std::iter::once(root).chain(seq.iter()) {
        copy_blob(from, to, hash).await?;
    }
    to.tags()
        .set(tag, iroh_blobs::HashAndFormat::hash_seq(root))
        .await
        .map_err(CoreError::storage)
}

/// Whether the held send at `root` (its hash sequence and every blob in it)
/// is all in `store`.
pub(crate) async fn is_whole(store: &iroh_blobs::api::Store, root: iroh_blobs::Hash) -> bool {
    async fn complete(store: &iroh_blobs::api::Store, hash: iroh_blobs::Hash) -> bool {
        use iroh_blobs::api::proto::BlobStatus;
        let status = store.blobs().status(hash).await;
        matches!(status, Ok(BlobStatus::Complete { .. }))
    }
    if !complete(store, root).await {
        return false;
    }
    let Ok(seq) = store.get_bytes(root).await else {
        return false;
    };
    let Ok(seq) = iroh_blobs::hashseq::HashSeq::try_from(seq) else {
        return false;
    };
    for hash in seq.iter() {
        if !complete(store, hash).await {
            return false;
        }
    }
    true
}

/// Streams one complete blob, verified data and tree, from `from` into `to`.
async fn copy_blob(
    from: &iroh_blobs::api::Store,
    to: &iroh_blobs::api::Store,
    hash: iroh_blobs::Hash,
) -> Result<()> {
    use iroh_blobs::api::blobs::EncodedItem;
    use iroh_blobs::api::proto::BlobStatus;
    use n0_future::StreamExt;
    let size = match from
        .blobs()
        .status(hash)
        .await
        .map_err(CoreError::storage)?
    {
        BlobStatus::Complete { size } => size,
        _ => return Err(CoreError::storage("a held send is incomplete")),
    };
    // The empty blob is always there.
    let Some(size) = std::num::NonZeroU64::new(size) else {
        return Ok(());
    };
    let handle = to
        .import_bao(hash, size, 32)
        .await
        .map_err(CoreError::storage)?;
    let mut items = from.export_bao(hash, bao_tree::ChunkRanges::all()).stream();
    while let Some(item) = items.next().await {
        let item = match item {
            EncodedItem::Parent(parent) => parent.into(),
            EncodedItem::Leaf(leaf) => leaf.into(),
            EncodedItem::Size(_) => continue,
            EncodedItem::Done => break,
            EncodedItem::Error(e) => return Err(CoreError::storage(e)),
        };
        handle.tx.send(item).await.map_err(CoreError::storage)?;
    }
    drop(handle.tx);
    handle
        .rx
        .await
        .map_err(CoreError::storage)?
        .map_err(CoreError::storage)
}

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
                std::path::Path::new(d).join(crate::net::HELD_STORE)
            }
            None => data.join("blobs"),
        };
        if Some(&target) == self.dir.as_ref() {
            return Ok(false);
        }
        let parent = target.parent().unwrap_or(&target);
        if crate::transfer::free_space(parent).is_some_and(|free| free < self.used()) {
            return Err(CoreError::invalid(
                "that drive hasn't room for what is held",
            ));
        }
        use std::sync::atomic::Ordering;
        // Taken under the items lock, so no admit is half done; stays set once
        // moved, until the restart opens the new store.
        {
            let _items = lock(&self.items);
            if self.moving.swap(true, Ordering::SeqCst) {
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
        let (to, keep) = crate::net::open_store(Some(target), None).await?;
        let mut lost = Vec::new();
        for held in self.list() {
            let tag = tag(&held.id, &held.for_device);
            let copied = match held.id.parse() {
                // A missing folder has nothing to copy: its sends are lost.
                Ok(root) if !self.missing => copy_held(&self.blobs, &to, root, tag).await,
                _ => Err(CoreError::storage("not there")),
            };
            if copied.is_err() {
                lost.push(held);
            }
        }
        let synced = to.sync_db().await;
        let _ = to.shutdown().await;
        drop(keep);
        // Unsynced, the copies may not be there after the restart: stay put.
        synced.map_err(CoreError::storage)?;
        for held in &lost {
            let _ = self
                .end(
                    Which::For(&held.id, &held.for_device),
                    Some(HeldOutcome::Removed),
                )
                .await;
        }
        if let Some(old) = &self.dir {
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

    const GB: u64 = 1 << 30;

    /// A desktop, with its data folder when the test moves held sends.
    struct Desktop(Option<PathBuf>);

    impl Platform for Desktop {
        fn data_dir(&self) -> Option<PathBuf> {
            self.0.clone()
        }
        fn default_device_name(&self) -> String {
            String::new()
        }
        fn load_secret(&self, _: &str) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn store_secret(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn notify(&self, _: crate::platform::Notification) {}
        fn keep_alive(&self, _: bool) {}
    }

    fn load(storage: Arc<MemoryStorage>, blobs: &iroh_blobs::store::mem::MemStore) -> HeldStore {
        let events = crate::event::EventBus::new();
        HeldStore::load(
            storage,
            events,
            Arc::new(Desktop(None)),
            (**blobs).clone(),
            None,
            false,
        )
    }

    fn store() -> (HeldStore, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        let blobs = iroh_blobs::store::mem::MemStore::new();
        (load(storage.clone(), &blobs), storage)
    }

    /// A store holding `a` from "phone" for "laptop" and a copy of its data.
    async fn holding_data() -> (HeldStore, iroh_blobs::store::mem::MemStore) {
        let blobs = iroh_blobs::store::mem::MemStore::new();
        let s = load(Arc::new(MemoryStorage::default()), &blobs);
        admit(&s, "a", "laptop", 1).unwrap();
        let data = blobs
            .add_bytes(b"sealed".to_vec())
            .temp_tag()
            .await
            .unwrap();
        let held = iroh_blobs::HashAndFormat::raw(data.hash());
        blobs.tags().set(tag("a", "laptop"), held).await.unwrap();
        (s, blobs)
    }

    async fn tags(blobs: &iroh_blobs::store::mem::MemStore) -> usize {
        use n0_future::StreamExt;
        blobs.tags().list().await.unwrap().count().await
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
    async fn a_held_send_is_whole_only_with_every_blob() {
        let blobs = iroh_blobs::store::mem::MemStore::new();
        let file = blobs
            .add_bytes(b"sealed".to_vec())
            .temp_tag()
            .await
            .unwrap();
        let missing = iroh_blobs::Hash::new(b"never pulled");
        let seq = |hashes: [iroh_blobs::Hash; 1]| {
            let seq: iroh_blobs::hashseq::HashSeq = hashes.into_iter().collect();
            blobs.add_bytes(seq.into_inner()).temp_tag()
        };
        let whole = seq([file.hash()]).await.unwrap();
        let cut = seq([missing]).await.unwrap();
        assert!(is_whole(&blobs, whole.hash()).await);
        assert!(!is_whole(&blobs, cut.hash()).await);
        assert!(!is_whole(&blobs, missing).await);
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
        let again = load(storage, &iroh_blobs::store::mem::MemStore::new());
        assert_eq!(again.list(), vec![held]);
        assert_eq!(again.used(), 5);
    }

    #[tokio::test]
    async fn an_ended_send_leaves_no_data_and_tells_its_sender() {
        for outcome in [
            HeldOutcome::Delivered,
            HeldOutcome::Declined,
            HeldOutcome::Expired,
            HeldOutcome::Removed,
        ] {
            let (s, blobs) = holding_data().await;
            assert_eq!(tags(&blobs).await, 1);
            let woken = s.wake.notified();
            let which = match outcome {
                HeldOutcome::Expired => Which::ExpiredBy(u64::MAX),
                _ => Which::For("a", "laptop"),
            };
            assert_eq!(s.end(which, Some(outcome)).await.unwrap().len(), 1);
            assert!(s.list().is_empty());
            assert_eq!(tags(&blobs).await, 0, "{outcome:?} left its data");
            let notice = Notice {
                to: "phone".into(),
                root: "a".into(),
                for_device: "laptop".into(),
                outcome,
                receipt: None,
            };
            assert_eq!(s.notices(), vec![notice]);
            // The holding loop hears of it.
            tokio::time::timeout(std::time::Duration::from_secs(1), woken)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn an_ending_the_sender_knows_of_tells_nobody() {
        // Cancelled by its sender, or failed to arrive.
        let (s, blobs) = holding_data().await;
        s.end(Which::For("a", "laptop"), None).await.unwrap();
        assert!(s.notices().is_empty());
        assert_eq!(tags(&blobs).await, 0);

        // Its sender was removed: nobody to tell.
        let (s, blobs) = holding_data().await;
        let removed = Some(HeldOutcome::Removed);
        s.end(Which::Device("phone"), removed).await.unwrap();
        assert!(s.notices().is_empty());
        assert_eq!(tags(&blobs).await, 0);
    }

    #[tokio::test]
    async fn a_delivered_send_tells_the_other_holder_too() {
        let (s, _) = holding_data().await;
        let desk = iroh::SecretKey::from_bytes(&[1; 32]).public().to_string();
        assert!(s.set_copies("a", "laptop", "phone", vec![desk.clone()]));
        let delivered = Some(HeldOutcome::Delivered);
        s.end(Which::For("a", "laptop"), delivered).await.unwrap();
        let to: Vec<_> = s.notices().into_iter().map(|n| n.to).collect();
        assert_eq!(to, ["phone".to_owned(), desk]);
    }

    #[tokio::test]
    async fn a_held_send_copies_whole_into_another_store() {
        use iroh_blobs::format::collection::Collection;
        use iroh_blobs::store::mem::MemStore;
        let (from, to) = (MemStore::new(), MemStore::new());
        let big = vec![7u8; 300_000];
        let a = from.add_bytes(big.clone()).temp_tag().await.unwrap();
        let b = from.add_bytes(b"small".to_vec()).temp_tag().await.unwrap();
        let mut collection = Collection::default();
        collection.push("0".into(), a.hash());
        collection.push("1".into(), b.hash());
        let root = collection.store(&from).await.unwrap().hash();

        copy_held(&from, &to, root, "waft-held-x".into())
            .await
            .unwrap();

        let tag = to.tags().get("waft-held-x").await.unwrap().unwrap();
        assert_eq!(tag.hash, root);
        assert_eq!(to.get_bytes(a.hash()).await.unwrap(), big);
        let copied = Collection::load(root, &*to).await.unwrap();
        assert_eq!(copied.len(), 2);
    }

    /// A store on a desktop whose data folder is `dir`, holding one whole
    /// send from "phone" for "laptop". Returns it and the send's id.
    async fn holding_whole(dir: &std::path::Path) -> (HeldStore, String) {
        let blobs = iroh_blobs::store::mem::MemStore::new();
        let s = HeldStore::load(
            Arc::new(MemoryStorage::default()),
            crate::event::EventBus::new(),
            Arc::new(Desktop(Some(dir.into()))),
            (*blobs).clone(),
            None,
            false,
        );
        let mut collection = iroh_blobs::format::collection::Collection::default();
        let data = blobs
            .add_bytes(b"sealed".to_vec())
            .temp_tag()
            .await
            .unwrap();
        collection.push("0".into(), data.hash());
        let root = collection.store(&blobs).await.unwrap().hash();
        let id = root.to_string();
        admit(&s, &id, "laptop", 1).unwrap();
        let seq = iroh_blobs::HashAndFormat::hash_seq(root);
        blobs.tags().set(tag(&id, "laptop"), seq).await.unwrap();
        (s, id)
    }

    #[tokio::test]
    async fn a_send_arriving_during_a_move_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (s, id) = holding_whole(dir.path()).await;
        let folder = dir.path().join("elsewhere");
        let (moved, arrived) = tokio::join!(s.move_to(folder.to_str()), async {
            admit(&s, "b", "laptop", 1)
        });
        assert!(arrived.is_err(), "its data would stay in the old store");
        assert!(moved.unwrap());
        // The old store stays in use until the restart: still refused.
        assert!(admit(&s, "c", "laptop", 1).is_err());
        assert_eq!(s.list().len(), 1);

        let (to, _keep) = crate::net::open_store(Some(folder.join(crate::net::HELD_STORE)), None)
            .await
            .unwrap();
        assert!(to.tags().get(tag(&id, "laptop")).await.unwrap().is_some());
        to.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_failed_move_takes_sends_again() {
        let dir = tempfile::tempdir().unwrap();
        let (s, _) = holding_whole(dir.path()).await;
        let folder = dir.path().join("elsewhere");
        std::fs::create_dir_all(&folder).unwrap();
        // A file where the store would go: it can't open.
        std::fs::write(folder.join(crate::net::HELD_STORE), b"").unwrap();
        assert!(s.move_to(folder.to_str()).await.is_err());
        admit(&s, "b", "laptop", 1).unwrap();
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
    async fn data_with_no_record_is_swept() {
        let dir = tempfile::tempdir().unwrap();
        let (s, id) = holding_whole(dir.path()).await;
        let blobs = s.blobs.clone();
        let data = blobs.add_bytes(b"x".to_vec()).temp_tag().await.unwrap();
        let raw = iroh_blobs::HashAndFormat::raw(data.hash());
        blobs.tags().set(tag("gone", "laptop"), raw).await.unwrap();
        blobs.tags().set("not-held", raw).await.unwrap();
        // A pull cut off by a crash: its record and tag stayed, a blob didn't arrive.
        let seq: iroh_blobs::hashseq::HashSeq =
            std::iter::once(iroh_blobs::Hash::new(b"never pulled")).collect();
        let cut = blobs.add_bytes(seq.into_inner()).temp_tag().await.unwrap();
        let cut_id = cut.hash().to_string();
        admit(&s, &cut_id, "laptop", 1).unwrap();
        let cut_seq = iroh_blobs::HashAndFormat::hash_seq(cut.hash());
        blobs
            .tags()
            .set(tag(&cut_id, "laptop"), cut_seq)
            .await
            .unwrap();
        let count = {
            use n0_future::StreamExt;
            blobs.tags().list().await.unwrap().count().await
        };
        assert_eq!(count, 4);
        s.sweep_orphans().await;
        let left: Vec<_> = {
            use n0_future::StreamExt;
            let list = blobs.tags().list().await.unwrap();
            list.map(|t| t.unwrap().name.to_string()).collect().await
        };
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left.iter().any(|t| t.contains(&tag(&id, "laptop"))));
        assert!(left.iter().any(|t| t.contains("not-held")));
        let ids: Vec<_> = s.list().into_iter().map(|h| h.id).collect();
        assert_eq!(ids, [id], "the cut-off record stayed");
    }

    #[tokio::test]
    async fn the_copies_list_keeps_few_valid_ids() {
        let (s, _) = holding_data().await;
        let ids: Vec<String> = (0..12u8)
            .map(|i| iroh::SecretKey::from_bytes(&[i; 32]).public().to_string())
            .collect();
        let copies = std::iter::once("not an id".to_owned()).chain(ids.clone());
        assert!(s.set_copies("a", "laptop", "phone", copies.collect()));
        assert_eq!(s.list()[0].copies, ids[..MAX_COPIES]);
    }
}
