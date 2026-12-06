//! Holding (ADR 0013): a desktop keeps a sealed send for a device that is off
//! and delivers it when that device comes online.
//!
//! - **Sender:** the Outbox hands a queued send to a holder (the recipient's
//!   own, then the sender's own, then a contact's desktop) and marks it held.
//! - **Holder:** checks consent, admits it into the [`HeldStore`], pulls the
//!   ciphertext, offers it to the recipient when it is reachable, and tells
//!   the sender how it ended.
//!
//! [`HeldStore`]: crate::held::HeldStore

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use iroh::EndpointId;
use iroh::endpoint::{Connection, SendStream};
use iroh_blobs::Hash;
use n0_future::time::Instant;
use tokio::sync::broadcast::error::RecvError;

use crate::contacts::{Contact, ContactId, ContactKind};
use crate::error::{CoreError, Result};
use crate::event::CoreEvent;
use crate::held::{self, HELD_TAG, HeldFor, HeldSend};
use crate::outbox::{HeldCopy, OutboxEntry, OutboxId, OutboxState};
use crate::platform::lock;
use crate::transfer::{Content, HandOff, Recipient, TransferOutcome, Withdrawn, declined};
use crate::wire::{self, HeldOutcome, HoldMsg, Reply, Request};
use crate::{Inner, net};

/// How often held sends are tried for recipients presence can't vouch for.
const HOLD_TICK: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(60)
};
/// How often a held offer waiting for its answer checks whether to withdraw.
const WITHDRAW_CHECK: Duration = Duration::from_secs(1);
/// How long a queued send waits before it is offered to holders again.
const HOLD_RETRY: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(12 * 60)
};

/// Counts one piece of holding work for [`crate::Core::busy`] while it lives.
struct HoldWork(Arc<AtomicUsize>);

impl HoldWork {
    fn start(inner: &Inner) -> Self {
        inner.hold_work.fetch_add(1, Ordering::SeqCst);
        Self(inner.hold_work.clone())
    }
}

impl Drop for HoldWork {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Inner {
    /// Whether this desktop holds a send from `from` for `for_device`, and
    /// for which group (decision 2). Strangers never get a yes.
    fn may_hold(&self, from: &str, for_device: &str) -> Option<HeldFor> {
        if self.node.held_missing {
            return None;
        }
        self.holder_max()?;
        if for_device == self.node.device_id() {
            return None;
        }
        let settings = self.settings.get();
        let contact = self.contacts.get(&ContactId(from.into()));
        if contact.as_ref().is_some_and(|c| c.blocked) {
            return None;
        }
        if settings.hold_for_my_devices
            && (self.group.is_member(from) || self.group.is_member(for_device))
        {
            return Some(HeldFor::MyDevices);
        }
        if settings.hold_for_contacts && contact.is_some_and(|c| c.kind == ContactKind::Person) {
            return Some(HeldFor::Contacts);
        }
        None
    }

    /// Answers `Hold`: admits the send, then pulls it from its sender.
    pub(crate) async fn on_hold(
        self: &Arc<Self>,
        conn: Connection,
        msg: HoldMsg,
        mut send: SendStream,
    ) {
        let _work = HoldWork::start(self);
        let peer = conn.remote_id();
        let from = peer.to_string();
        let group = match (msg.root.parse::<Hash>(), net::parse_id(&msg.for_device)) {
            // Only the sender's own send, from the device it says it is.
            (Ok(_), Ok(_)) if msg.addr.id == peer && msg.sealed.sender() == peer => {
                self.may_hold(&from, &msg.for_device)
            }
            _ => None,
        };
        let (Some(group), Ok(root)) = (group, msg.root.parse::<Hash>()) else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        let settings = self.settings.get();
        // A retry after a lost "Done": already ours, so pull (a no-op) and answer again.
        let again =
            self.held.list().iter().any(|h| {
                h.id == msg.root && h.for_device == msg.for_device && h.from_device == from
            });
        let admitted = if again {
            Ok(())
        } else {
            self.held
                .admit(
                    msg.root.clone(),
                    from,
                    msg.for_device.clone(),
                    msg.size,
                    group,
                    settings.hold_keep_days,
                    settings.hold_limit_bytes,
                    Some(*msg.sealed),
                    msg.also.clone(),
                )
                .map(drop)
        };
        if admitted.is_err() {
            let reason = "full".into();
            let _ = wire::write(&mut send, &Reply::Failed { reason }).await;
            return;
        }
        let tag = format!("{HELD_TAG}{}-{}", msg.root, msg.for_device);
        let pulled = match wire::write(&mut send, &Reply::Accepted).await {
            Ok(()) => self.pull_held(peer, msg.addr, root, msg.size, tag).await,
            Err(e) => Err(e),
        };
        let reply = match pulled {
            Ok(()) => {
                self.hold_wake.notify_one();
                #[cfg(test)]
                if self.lose_hold_done.swap(false, Ordering::SeqCst) {
                    return;
                }
                Reply::Done
            }
            Err(e) => {
                log::warn!("a held send didn't arrive: {e}");
                let removed = self
                    .held
                    .drop_for(&msg.root, &msg.for_device)
                    .unwrap_or_default();
                held::release(&self.node.store, &removed).await;
                Reply::Failed {
                    reason: "failed".into(),
                }
            }
        };
        let _ = wire::write(&mut send, &reply).await;
        let _ = send.finish();
    }

    /// Answers `HoldCancel`: drops the send if its sender asks.
    pub(crate) async fn on_hold_cancel(
        &self,
        conn: Connection,
        root: String,
        for_device: String,
        mut send: SendStream,
    ) {
        let theirs = self.held.list().iter().any(|h| {
            h.id == root
                && h.for_device == for_device
                && h.from_device == conn.remote_id().to_string()
        });
        if theirs {
            let removed = self.held.drop_for(&root, &for_device).unwrap_or_default();
            held::release(&self.node.store, &removed).await;
        }
        let _ = wire::write(&mut send, &Reply::Done).await;
    }

    /// Answers `HeldEnded` on the sender: the Outbox entry closes and History
    /// gets its row.
    pub(crate) async fn on_held_ended(
        &self,
        conn: Connection,
        root: String,
        for_device: String,
        outcome: HeldOutcome,
        mut send: SendStream,
    ) {
        let holder = conn.remote_id().to_string();
        // From the other holder of a send kept twice: it ended there (decision 9).
        let copy = self
            .held
            .list()
            .into_iter()
            .find(|h| h.id == root && h.for_device == for_device && h.copies.contains(&holder));
        if copy.is_some() {
            let removed = self.held.drop_for(&root, &for_device).unwrap_or_default();
            held::release(&self.node.store, &removed).await;
        }
        let last = matches!(outcome, HeldOutcome::Delivered | HeldOutcome::Declined);
        if let Some(entry) = self.outbox.take_held(&holder, &root, &for_device, last) {
            let outcome = match outcome {
                HeldOutcome::Delivered => TransferOutcome::Completed,
                HeldOutcome::Declined => TransferOutcome::Failed { error: declined() },
                HeldOutcome::Expired => TransferOutcome::Expired,
                HeldOutcome::Removed => TransferOutcome::Failed {
                    error: CoreError::invalid("Not delivered: the holder removed it"),
                },
            };
            let to = Recipient::Contact { id: entry.contact };
            self.record_held_end(entry.id, entry.items, to, outcome);
        }
        let _ = wire::write(&mut send, &Reply::Done).await;
    }

    /// Drops what this device holds for or from a removed device or contact;
    /// the other senders hear "removed".
    pub(crate) fn drop_held_device(self: &Arc<Self>, device: &str) {
        let Ok(removed) = self.held.drop_device(device) else {
            return;
        };
        if removed.is_empty() {
            return;
        }
        self.held.tell(&removed, HeldOutcome::Removed, &[device]);
        self.hold_wake.notify_one();
        let inner = self.clone();
        n0_future::task::spawn(async move { held::release(&inner.node.store, &removed).await });
    }

    /// Offers one held send; on its end, drops it and queues the sender's notice.
    /// Tries the device it is for, then the recipient's others (decision 8).
    async fn deliver_held(&self, held: HeldSend) -> bool {
        // Its data is on a drive that isn't there: wait for it.
        if self.node.held_missing {
            return false;
        }
        let (Ok(root), Some(header)) = (
            held.id.parse::<Hash>(),
            self.held.header(&held.id, &held.for_device),
        ) else {
            return false;
        };
        let mut ended = Err(CoreError::network("no device to offer it to"));
        // Again from the top when the device it is for comes back mid-offer.
        let (mut again, mut back) = (true, false);
        while std::mem::take(&mut again) {
            for device in self.held.devices(&held.id, &held.for_device) {
                let Ok(peer) = net::parse_id(&device) else {
                    continue;
                };
                let online = |d: &str| {
                    self.contacts
                        .get(&ContactId(d.to_owned()))
                        .map(|c| c.online)
                };
                // Another device collects it only while the one it is for is away:
                // a busy target is retried later, not routed around (#164).
                if device != held.for_device
                    && (online(&device) == Some(false) || online(&held.for_device) == Some(true))
                {
                    continue;
                }
                let instead = (device != held.for_device).then(|| held.for_device.clone());
                let other = instead.is_some();
                let withdraw = self.withdraw_when(&held, other && !back);
                let mut why = None;
                ended = self
                    .offer_held(peer, root, held.size, header.clone(), instead, async {
                        let w = withdraw.await;
                        why = Some(w);
                        w
                    })
                    .await;
                match why {
                    Some(Withdrawn::Delivered) => return false,
                    // Once only: a target online that can't take it doesn't loop.
                    Some(Withdrawn::TargetBack) => {
                        (again, back) = (true, true);
                        break;
                    }
                    None => {}
                }
                match ended {
                    // "Leave it for my phone": that device isn't asked again.
                    Ok(HeldOutcome::Declined) if other => {
                        self.held.skip_device(&held.id, &held.for_device, &device);
                        ended = Err(CoreError::network("left for the device it is for"));
                    }
                    Ok(_) => break,
                    Err(_) => {}
                }
            }
        }
        match ended {
            Ok(outcome) => {
                let removed = self
                    .held
                    .drop_for(&held.id, &held.for_device)
                    .unwrap_or_default();
                self.held.tell(&removed, outcome, &[]);
                held::release(&self.node.store, &removed).await;
                self.hold_wake.notify_one();
                true
            }
            Err(e) => {
                log::debug!("a held send waits on: {e}");
                false
            }
        }
    }

    /// Resolves when an offer of `held` still waiting for its answer should be
    /// taken back (#164): another holder delivered it, or, for an offer to
    /// another device (`other`), the device it is for came online.
    async fn withdraw_when(&self, held: &HeldSend, other: bool) -> Withdrawn {
        let target = ContactId(held.for_device.clone());
        loop {
            n0_future::time::sleep(WITHDRAW_CHECK).await;
            if self.held.header(&held.id, &held.for_device).is_none() {
                return Withdrawn::Delivered;
            }
            if other && self.contacts.get(&target).is_some_and(|c| c.online) {
                return Withdrawn::TargetBack;
            }
        }
    }

    /// Sends one request and reads its one reply.
    async fn ask(&self, peer: EndpointId, request: &Request) -> Result<Reply> {
        let conn = self.held_dial(peer).await?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(wire::closed)?;
        wire::write(&mut send, request).await?;
        wire::read(&mut recv).await
    }

    async fn send_notice(&self, notice: held::Notice) -> bool {
        let Ok(peer) = net::parse_id(&notice.to) else {
            self.held.told(&notice);
            return true;
        };
        let request = Request::HeldEnded {
            root: notice.root.clone(),
            for_device: notice.for_device.clone(),
            outcome: notice.outcome,
        };
        let heard = matches!(self.ask(peer, &request).await, Ok(Reply::Done));
        if heard {
            self.held.told(&notice);
        }
        heard
    }

    // Sender side

    /// Holders to try for `to`, best first (decision 6): the recipient's own,
    /// the sender's own, then a contact's desktop that offers holding.
    /// Each comes with whether it is one of the sender's or recipient's own.
    fn holders_for(&self, to: &Contact) -> Vec<(EndpointId, String, bool)> {
        let me = self.node.device_id();
        let contacts = self.contacts.list();
        let reachable = |c: &Contact| c.online && !c.blocked;
        let theirs = self
            .person_devices(to)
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
    /// `sealed` between tries, so a retry offers the same root), and hands it
    /// to the first holder that takes it, and, when that is one of the sender's or
    /// recipient's own, to a second own holder (decision 7). Nothing to do
    /// when there's no holder.
    async fn hold_queued(
        self: &Arc<Self>,
        entry: OutboxEntry,
        sealed: &Mutex<HashMap<OutboxId, Arc<Content>>>,
    ) -> Result<()> {
        let to = self.usable_contact(&entry.contact)?;
        let holders = self.holders_for(&to);
        if holders.is_empty() {
            return Ok(());
        }
        let for_device = net::parse_id(&to.id.0)?;
        let also = self.other_devices(&to);
        let cached = lock(sealed).get(&entry.id).cloned();
        let content = match cached {
            Some(content) => content,
            None => {
                let content = self.import(&entry.items).await?;
                let sealed_for: Vec<EndpointId> = std::iter::once(for_device)
                    .chain(also.iter().copied())
                    .collect();
                let content = Arc::new(self.seal_content(content, &sealed_for).await?);
                lock(sealed).insert(entry.id.clone(), content.clone());
                content
            }
        };
        let also: Vec<String> = also.iter().map(ToString::to_string).collect();
        let mut taken: Vec<(EndpointId, String)> = Vec::new();
        let mut full = None;
        for (holder, name, own) in holders {
            // A contact's desktop keeps the only copy; a second one is own.
            if taken.len() == 2 || (!taken.is_empty() && !own) {
                break;
            }
            match self.hand_off(holder, &content, for_device, &also).await {
                Ok(HandOff::Held) => {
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
        let note = to.online.then(|| {
            format!(
                "Couldn't reach {} from this device, so {holder_name} is delivering it",
                to.name
            )
        });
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
                if let Err(e) = self.ask(*h, &request).await {
                    log::debug!("a holder didn't hear of the other copy: {e}");
                }
            }
        }
        Ok(())
    }

    /// Asks a holder to drop a send (cancelled here), best effort.
    // shortcut: an unreachable holder keeps the copy until it expires; queue
    // the cancel like a notice if that matters.
    pub(crate) fn cancel_held(
        self: &Arc<Self>,
        holder: EndpointId,
        root: String,
        for_device: String,
    ) {
        let inner = self.clone();
        n0_future::task::spawn(async move {
            let request = Request::HoldCancel { root, for_device };
            if let Err(e) = inner.ask(holder, &request).await {
                log::debug!("a holder missed a cancel: {e}");
            }
        });
    }
}

/// The holder's loop: expiry, delivery when a recipient is reachable, and
/// notices to senders. Also hands queued Outbox sends to holders.
pub(crate) async fn run_holding(inner: Weak<Inner>) {
    let Some((mut rx, wake)) = inner
        .upgrade()
        .map(|i| (i.events.subscribe(), i.hold_wake.clone()))
    else {
        return;
    };
    let mut tick = n0_future::time::interval(HOLD_TICK);
    let busy: Arc<Mutex<HashSet<String>>> = Arc::default();
    // When each key may be tried again after a failed try, and whether its
    // device was offline then: coming online since skips the wait.
    let retry: Arc<Mutex<HashMap<String, (Instant, bool)>>> = Arc::default();
    let mut online: Vec<String> = Vec::new();
    // Each entry's sealed send, kept in the store until it is held or leaves the
    // Outbox (an unreachable contact's entry goes between queued and delivering).
    // shortcut: in memory, so a restart seals again under a new root; persist
    // the header and a tag if a Done lost just before a restart matters.
    let sealed: Arc<Mutex<HashMap<OutboxId, Arc<Content>>>> = Arc::default();
    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Ok(CoreEvent::Contacts(_)) | Err(RecvError::Lagged(_)) => {}
                Ok(_) => continue,
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => {}
            () = wake.notified() => {}
        }
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        // The first tick fires at once, so these also run at startup.
        crate::transfer::store::sweep_partials(&this.node.inbox).await;
        this.sweep_held().await;
        let contacts = this.contacts.list();
        let online_now: Vec<String> = contacts
            .iter()
            .filter(|c| c.online && !c.blocked)
            .map(|c| c.id.0.clone())
            .collect();
        let before = std::mem::replace(&mut online, online_now);
        // A contact known to be offline isn't dialled; anyone else is tried.
        let offline = |id: &str| {
            contacts
                .iter()
                .any(|c| c.id.0 == id && !online.contains(&c.id.0))
        };
        let now = Instant::now();
        let mut jobs: Vec<(String, String, Job)> = Vec::new();
        for held in this.held.list() {
            let key = format!("deliver {} {}", held.id, held.for_device);
            // The device it is for, or another of the recipient's (decision 8).
            let device = this
                .held
                .devices(&held.id, &held.for_device)
                .into_iter()
                .find(|d| !offline(d))
                .unwrap_or_else(|| held.for_device.clone());
            jobs.push((key, device, Job::Deliver(held)));
        }
        for notice in this.held.notices() {
            let key = format!("notice {} {} {}", notice.to, notice.root, notice.for_device);
            jobs.push((key, notice.to.clone(), Job::Notice(notice)));
        }
        let entries = this.outbox.list();
        lock(&sealed).retain(|id, _| {
            entries
                .iter()
                .any(|e| &e.id == id && !matches!(e.state, OutboxState::Held { .. }))
        });
        for entry in entries {
            let contact = contacts.iter().find(|c| c.id == entry.contact);
            // Offline, or online but out of reach from here (#162).
            let holdable = entry.state == OutboxState::Queued
                && contact.is_some_and(|c| {
                    c.seals && !c.blocked && (!c.online || this.outbox.unreachable(&entry.id))
                });
            if holdable {
                let key = format!("hold {}", entry.id.0);
                jobs.push((key, String::new(), Job::Hold(entry)));
            }
        }
        for (key, device, job) in jobs {
            if !device.is_empty() && offline(&device) {
                continue;
            }
            let is_online = online.contains(&device);
            let came_online = is_online && !before.contains(&device);
            let waits = lock(&retry)
                .get(&key)
                .is_some_and(|(t, was_offline)| *t > now && !(*was_offline && is_online));
            if !came_online && waits {
                continue;
            }
            if !lock(&busy).insert(key.clone()) {
                continue;
            }
            let (this, busy, retry, wake, sealed) = (
                this.clone(),
                busy.clone(),
                retry.clone(),
                wake.clone(),
                sealed.clone(),
            );
            n0_future::task::spawn(async move {
                let work = HoldWork::start(&this);
                let done = match job {
                    Job::Deliver(held) => this.deliver_held(held).await,
                    Job::Notice(notice) => this.send_notice(notice).await,
                    Job::Hold(entry) => {
                        if let Err(e) = this.hold_queued(entry, &sealed).await {
                            log::debug!("a queued send wasn't held: {e}");
                        }
                        // Held or not, offering again waits a while.
                        false
                    }
                };
                let mut retry = lock(&retry);
                if done {
                    retry.remove(&key);
                } else {
                    let wait = if key.starts_with("hold ") {
                        HOLD_RETRY
                    } else {
                        HOLD_TICK
                    };
                    let id = ContactId(device.clone());
                    let was_offline = !this.contacts.get(&id).is_some_and(|c| c.online);
                    retry.insert(key.clone(), (Instant::now() + wait, was_offline));
                }
                drop(retry);
                drop(work);
                lock(&busy).remove(&key);
                // A device that came online while this ran is tried now.
                if !done {
                    wake.notify_one();
                }
            });
        }
    }
}

enum Job {
    Deliver(HeldSend),
    Notice(held::Notice),
    Hold(OutboxEntry),
}
