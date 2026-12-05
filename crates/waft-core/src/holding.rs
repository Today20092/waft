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
use crate::outbox::{OutboxEntry, OutboxState};
use crate::platform::lock;
use crate::transfer::{HandOff, Recipient, TransferOutcome, declined};
use crate::wire::{self, HeldOutcome, HoldMsg, Reply, Request};
use crate::{Inner, net};

/// How often held sends are tried for recipients presence can't vouch for.
const HOLD_TICK: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(60)
};
/// How long a queued send waits before it is sealed and offered to holders again.
const HOLD_RETRY: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(12 * 60)
};

impl Inner {
    /// Whether this desktop holds a send from `from` for `for_device`, and
    /// for which group (decision 2). Strangers never get a yes.
    fn may_hold(&self, from: &str, for_device: &str) -> Option<HeldFor> {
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
        let admitted = self.held.admit(
            msg.root.clone(),
            from,
            msg.for_device.clone(),
            msg.size,
            group,
            settings.hold_keep_days,
            settings.hold_limit_bytes,
            Some(*msg.sealed),
        );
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
        if let Some(entry) = self.outbox.take_held(&holder, &root, &for_device) {
            let outcome = match outcome {
                HeldOutcome::Delivered => TransferOutcome::Completed,
                HeldOutcome::Declined => TransferOutcome::Failed { error: declined() },
                HeldOutcome::Expired => TransferOutcome::Failed {
                    error: CoreError::invalid("Expired: not delivered"),
                },
                HeldOutcome::Removed => TransferOutcome::Failed {
                    error: CoreError::invalid("Not delivered: the holder removed it"),
                },
            };
            let to = Recipient::Contact { id: entry.contact };
            self.record_held_end(entry.items, to, outcome);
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
    async fn deliver_held(&self, held: HeldSend) -> bool {
        let (Ok(peer), Ok(root), Some(header)) = (
            net::parse_id(&held.for_device),
            held.id.parse::<Hash>(),
            self.held.header(&held.id, &held.for_device),
        ) else {
            return false;
        };
        match self.offer_held(peer, root, held.size, header).await {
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
    fn holders_for(&self, to: &Contact) -> Vec<(EndpointId, String)> {
        let me = self.node.device_id();
        let contacts = self.contacts.list();
        let reachable = |c: &Contact| c.online && !c.blocked;
        let theirs = to
            .devices
            .iter()
            .filter(|d| to.kind == ContactKind::Person && d.holds)
            .map(|d| (d.id.0.clone(), d.name.clone()));
        let mine = contacts
            .iter()
            .filter(|c| c.kind == ContactKind::MyDevice && c.holds && reachable(c))
            .map(|c| (c.id.0.clone(), c.name.clone()));
        let others = contacts
            .iter()
            .filter(|c| c.kind == ContactKind::Person && c.holds_for_contacts && reachable(c))
            .map(|c| (c.id.0.clone(), c.name.clone()));
        let mut seen = HashSet::new();
        theirs
            .chain(mine)
            .chain(others)
            .filter(|(id, _)| *id != to.id.0 && *id != me && seen.insert(id.clone()))
            .filter_map(|(id, name)| Some((net::parse_id(&id).ok()?, name)))
            .collect()
    }

    /// Seals a queued send for its offline recipient and hands it to the
    /// first holder that takes it. Nothing to do when there's no holder.
    async fn hold_queued(self: &Arc<Self>, entry: OutboxEntry) -> Result<()> {
        let to = self.usable_contact(&entry.contact)?;
        let holders = self.holders_for(&to);
        if holders.is_empty() {
            return Ok(());
        }
        let for_device = net::parse_id(&to.id.0)?;
        let content = self.import(&entry.items).await?;
        let content = self.seal_content(content, &[for_device]).await?;
        let mut full = None;
        for (holder, name) in holders {
            match self.hand_off(holder, &content, for_device).await {
                Ok(HandOff::Held) => {
                    let state = OutboxState::Held {
                        holder: ContactId(holder.to_string()),
                        holder_name: name,
                        root: content.root.to_string(),
                    };
                    if !self.outbox.set_held(&entry.id, state) {
                        // Cancelled or delivered meanwhile: the copy goes too.
                        self.cancel_held(holder, content.root.to_string(), to.id.0.clone());
                    }
                    return Ok(());
                }
                Ok(HandOff::Full) => full = Some(name),
                Ok(HandOff::Refused) => {}
                Err(e) => log::debug!("a holder didn't take a send: {e}"),
            }
        }
        if let Some(name) = full {
            self.outbox.set_note(
                &entry.id,
                Some(format!("{name} is full, kept on this device instead")),
            );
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
    // When each key may be tried again after a failed try.
    let retry: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    let mut online: Vec<String> = Vec::new();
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
            jobs.push((key, held.for_device.clone(), Job::Deliver(held)));
        }
        for notice in this.held.notices() {
            let key = format!("notice {} {} {}", notice.to, notice.root, notice.for_device);
            jobs.push((key, notice.to.clone(), Job::Notice(notice)));
        }
        for entry in this.outbox.list() {
            let contact = contacts.iter().find(|c| c.id == entry.contact);
            let holdable = entry.state == OutboxState::Queued
                && contact.is_some_and(|c| c.seals && !c.blocked && !c.online);
            if holdable {
                let key = format!("hold {}", entry.id.0);
                jobs.push((key, String::new(), Job::Hold(entry)));
            }
        }
        for (key, device, job) in jobs {
            if !device.is_empty() && offline(&device) {
                continue;
            }
            let came_online = online.contains(&device) && !before.contains(&device);
            if !came_online && lock(&retry).get(&key).is_some_and(|t| *t > now) {
                continue;
            }
            if !lock(&busy).insert(key.clone()) {
                continue;
            }
            let (this, busy, retry) = (this.clone(), busy.clone(), retry.clone());
            n0_future::task::spawn(async move {
                let done = match job {
                    Job::Deliver(held) => this.deliver_held(held).await,
                    Job::Notice(notice) => this.send_notice(notice).await,
                    Job::Hold(entry) => {
                        if let Err(e) = this.hold_queued(entry).await {
                            log::debug!("a queued send wasn't held: {e}");
                        }
                        // Held or not, sealing again waits a while.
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
                    retry.insert(key.clone(), Instant::now() + wait);
                }
                drop(retry);
                lock(&busy).remove(&key);
            });
        }
    }
}

enum Job {
    Deliver(HeldSend),
    Notice(held::Notice),
    Hold(OutboxEntry),
}
