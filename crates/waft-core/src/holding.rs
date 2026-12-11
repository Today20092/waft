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

use crate::contacts::{ContactId, ContactKind};
use crate::control::Dial;
use crate::error::{CoreError, Result};
use crate::event::CoreEvent;
use crate::held::{self, HeldFor, HeldSend, Which};
use crate::outbox::Backoff;
use crate::platform::lock;
use crate::transfer::{HandOff, HoldAsk, Withdrawn};
use crate::wire::{self, HeldOutcome, HoldMsg, Receipt, Reply, Request};
use crate::{Inner, net};

/// How often held sends are tried for recipients presence can't vouch for.
const HOLD_TICK: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(60)
};
#[cfg(test)]
thread_local! {
    /// A test's own [`HOLD_TICK`] for the Cores it starts, as `TEST_RETRY_TICK`.
    pub(crate) static TEST_HOLD_TICK: std::cell::Cell<Duration> =
        const { std::cell::Cell::new(HOLD_TICK) };
}

/// The holding tick a Core starting now uses.
pub(crate) fn hold_tick() -> Duration {
    #[cfg(test)]
    return TEST_HOLD_TICK.get();
    #[cfg(not(test))]
    HOLD_TICK
}
/// After a push wake, a held send is tried again this long after it, inside
/// the couple of minutes the phone stays awake (ADR 0016), then as usual.
const WAKE_FOLLOW_UPS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
];
/// How long a held offer retried on the link kept after a crossed dial goes
/// again while the device still answers "busy" (#465), and how often.
const RELINK_WAIT: Duration = Duration::from_secs(2);
const RELINK_PAUSE: Duration = Duration::from_millis(100);
/// How long a phone stays awake after a push wake (ADR 0016).
const WAKE_AWAKE: Duration = Duration::from_secs(120);
/// The holder's first wake of a held send's device, a minute after it took
/// the send (the sender woke it just before), doubling to an hour.
const WAKE_FIRST: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(60)
};
const WAKE_MAX: Duration = Duration::from_secs(60 * 60);
/// Counts one piece of holding work for [`crate::Core::busy`] while it lives.
pub(crate) struct HoldWork(Arc<AtomicUsize>);

impl HoldWork {
    pub(crate) fn start(inner: &Inner) -> Self {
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
        self.held.max()?;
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
        // The send's sender, also when another own holder hands it on (#322).
        let sender = msg.sealed.sender();
        let from = sender.to_string();
        let relay = sender != peer;
        let group = match (msg.root.parse::<Hash>(), net::parse_id(&msg.for_device)) {
            // Only the sender's own send, from the device it says it is.
            (Ok(_), Ok(_)) if msg.addr.id == peer && !relay => {
                self.may_hold(&from, &msg.for_device)
            }
            // Or the copy an own holder makes of a send for this group; a
            // contact's desktop never gets one.
            (Ok(_), Ok(_)) if msg.addr.id == peer && self.group.is_member(&peer.to_string()) => {
                (self.may_hold(&from, &msg.for_device)).filter(|g| *g == HeldFor::MyDevices)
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
                    from.clone(),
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
        // Listed before the pull, so this copy is never copied on.
        if relay {
            let copy = vec![peer.to_string()];
            self.held
                .set_copies(&msg.root, &msg.for_device, &from, copy);
        }
        if let Some(push) = msg.push.clone().filter(|p| wire::valid_push_id(p)) {
            self.held.set_push(&msg.root, &msg.for_device, push);
        }
        if msg.standby {
            self.held
                .set_standby(&msg.root, &msg.for_device, &from, true);
        }
        let tag = held::tag(&msg.root, &msg.for_device);
        let pulled = match wire::write(&mut send, &Reply::Accepted).await {
            Ok(()) => {
                let progress = msg.progress.then_some(&mut send);
                (self.pull_held(peer, msg.addr, root, msg.size, tag, progress)).await
            }
            Err(e) => Err(e),
        };
        #[cfg(test)]
        let pulled = match pulled {
            Ok(()) if again && self.fail_hold_retry.swap(false, Ordering::SeqCst) => {
                Err(CoreError::network("the test failed this pull"))
            }
            pulled => pulled,
        };
        let reply = match pulled {
            Ok(()) => {
                self.held.wake.notify_one();
                #[cfg(test)]
                if self.lose_hold_done.swap(false, Ordering::SeqCst) {
                    return;
                }
                Reply::Done
            }
            Err(e) => {
                log::warn!("a held send didn't arrive: {e}");
                // A retry's copy that arrived whole the first time stays; one
                // cut off then (the holder quit mid-pull) goes.
                if !again || !held::is_whole(&self.node.store, root).await {
                    let which = Which::For(&msg.root, &msg.for_device);
                    let _ = self.held.end(which, None).await;
                }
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
        let theirs = self.held.list().into_iter().find(|h| {
            h.id == root
                && h.for_device == for_device
                && h.from_device == conn.remote_id().to_string()
        });
        if let Some(held) = theirs {
            self.held.mark_cancelled(&root, &for_device);
            let _ = self.held.end(Which::For(&root, &for_device), None).await;
            self.held.tell_copies(&held);
        }
        let _ = wire::write(&mut send, &Reply::Done).await;
    }

    /// Answers `HoldRelease`: a standby copy is offered from now on.
    pub(crate) async fn on_hold_release(
        &self,
        conn: Connection,
        root: String,
        for_device: String,
        mut send: SendStream,
    ) {
        let from = conn.remote_id().to_string();
        if self.held.set_standby(&root, &for_device, &from, false) {
            self.held.wake.notify_one();
        }
        let _ = wire::write(&mut send, &Reply::Done).await;
    }

    /// Answers `HeldEnded` on the sender: the Outbox entry closes and History
    /// gets its row. From the recipient itself, it carries its receipt (#321).
    pub(crate) async fn on_held_ended(
        &self,
        conn: Connection,
        root: String,
        for_device: String,
        outcome: HeldOutcome,
        receipt: Option<Receipt>,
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
            let which = Which::For(&root, &for_device);
            // Only a cancel makes a copy say "removed" (#322): end it quietly.
            if outcome == HeldOutcome::Removed {
                self.held.mark_cancelled(&root, &for_device);
            }
            // A copy this holder made that its sender hasn't heard of yet:
            // the sender can't close the send on the other holder's word, so
            // this holder tells it the end.
            let last = outcome.is_last();
            let tell = last && self.held.take_copy_notice(&root, &for_device); // The sender settles "delivered" only on the recipient's receipt (#321).
            let _ = if tell && outcome == HeldOutcome::Delivered {
                self.held.end_delivered(which, receipt.clone()).await
            } else {
                self.held.end(which, tell.then_some(outcome)).await
            };
        }
        let reply = if self.settle_held(&holder, &root, &for_device, outcome, receipt) {
            Reply::Done
        } else {
            // Any other reply keeps the notice; the holder tells again.
            Reply::Failed {
                reason: "not held here yet".into(),
            }
        };
        let _ = wire::write(&mut send, &reply).await;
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
                // Blocked here: never offered, also while it is awake (#435).
                if self
                    .contacts
                    .get(&ContactId(device.clone()))
                    .is_some_and(|c| c.blocked)
                {
                    continue;
                }
                // Cancelled or delivered meanwhile: no other device is offered it.
                if self.held.header(&held.id, &held.for_device).is_none() {
                    return false;
                }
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
                let why = Mutex::new(None);
                let (mut relinked, held, header, instead) = (false, &held, &header, &instead);
                // Two devices that dial each other as one comes back keep one
                // link and close the other: an offer on that one goes again on
                // the link kept, not after the holding backoff (#465). There
                // the device answers "busy" until it lets go of the first offer.
                ended = self
                    .on_link(peer, Dial::Quick, |conn| {
                        let (why, again) = (&why, std::mem::replace(&mut relinked, true));
                        async move {
                            let until = Instant::now() + RELINK_WAIT;
                            loop {
                                // Delivered, cancelled or its target back: not offered again.
                                if lock(why).is_some() {
                                    return Err(CoreError::network("offer withdrawn"));
                                }
                                let withdraw = self.withdraw_when(held, other && !back);
                                let offered = self
                                    .offer_held(
                                        conn.clone(),
                                        root,
                                        held.size,
                                        header.clone(),
                                        &held.for_device,
                                        instead.clone(),
                                        async move {
                                            let w = withdraw.await;
                                            *lock(why) = Some(w);
                                            w
                                        },
                                    )
                                    .await;
                                if offered.is_ok()
                                    || !again
                                    || conn.close_reason().is_some()
                                    || Instant::now() >= until
                                {
                                    return offered;
                                }
                                n0_future::time::sleep(RELINK_PAUSE).await;
                            }
                        }
                    })
                    .await;
                let why = *lock(&why);
                match why {
                    Some(Withdrawn::Delivered | Withdrawn::Cancelled) => return false,
                    // Once only: a target online that can't take it doesn't loop.
                    Some(Withdrawn::TargetBack) => {
                        (again, back) = (true, true);
                        break;
                    }
                    None => {}
                }
                match ended {
                    // "Leave it for my phone": that device isn't asked again.
                    Ok((HeldOutcome::Declined, _)) if other => {
                        self.held.skip_device(&held.id, &held.for_device, &device);
                        ended = Err(CoreError::network("left for the device it is for"));
                    }
                    Ok(_) => break,
                    Err(_) => {}
                }
            }
        }
        match ended {
            Ok((outcome, receipt)) => {
                let which = Which::For(&held.id, &held.for_device);
                let _ = match outcome {
                    HeldOutcome::Delivered => self.held.end_delivered(which, receipt).await,
                    _ => self.held.end(which, Some(outcome)).await,
                };
                true
            }
            Err(e) => {
                log::debug!("a held send waits on: {e}");
                false
            }
        }
    }

    /// Resolves when an offer of `held` still waiting for its answer should be
    /// taken back (#164): its sender cancelled it, another holder delivered
    /// it, or, for an offer to another device (`other`), the device it is for
    /// came online.
    async fn withdraw_when(&self, held: &HeldSend, other: bool) -> Withdrawn {
        let target = ContactId(held.for_device.clone());
        // Subscribed before the first look, so no change slips between.
        let mut rx = self.events.subscribe();
        loop {
            if self.held.header(&held.id, &held.for_device).is_none() {
                if self.held.take_cancelled(&held.id, &held.for_device) {
                    return Withdrawn::Cancelled;
                }
                return Withdrawn::Delivered;
            }
            if other && self.contacts.get(&target).is_some_and(|c| c.online) {
                return Withdrawn::TargetBack;
            }
            // A cancel or delivery ends the record (`Held`); a return is `Contacts`.
            loop {
                match rx.recv().await {
                    Ok(CoreEvent::Held(_) | CoreEvent::Contacts(_)) | Err(RecvError::Lagged(_)) => {
                        break;
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => std::future::pending::<()>().await,
                }
            }
        }
    }

    /// Hands `held`, kept only here, to `to`, another own holder, which pulls
    /// it from here (#322). The sender hears of the copy on its next contact.
    pub(crate) async fn copy_to_holder(&self, held: &HeldSend, to: EndpointId) -> Result<HandOff> {
        let (id, for_device) = (&held.id, &held.for_device);
        let (Ok(root), Some(sealed)) = (id.parse::<Hash>(), self.held.header(id, for_device))
        else {
            return Ok(HandOff::Refused);
        };
        let ask = HoldAsk {
            also: self
                .held
                .devices(id, for_device)
                .into_iter()
                .skip(1)
                .collect(),
            push: self.held.push(id, for_device),
            standby: false,
        };
        let target = net::parse_id(for_device)?;
        let answer = (self.hold_at(to, (root, held.size, sealed), target, ask, |_| {})).await?;
        // Cancelled or delivered here during the copy: the new copy goes too.
        if answer == HandOff::Held && !self.held.copied(id, for_device, to.to_string()) {
            let copies = vec![to.to_string()];
            self.held.tell_copies(&HeldSend {
                copies,
                ..held.clone()
            });
        }
        Ok(answer)
    }

    /// Tells a send's sender of the copy this holder made; done once it takes
    /// it or can't read it, as with [`Self::send_notice`] (#428).
    async fn send_copy_notice(&self, notice: held::CopyNotice) -> bool {
        let request = Request::HoldCopies {
            root: notice.root.clone(),
            for_device: notice.for_device.clone(),
            copies: vec![notice.copy.clone()],
        };
        let older = (self.contacts.get(&ContactId(notice.to.clone())))
            .is_some_and(|c| !c.supports_holder_relay());
        let heard = match net::parse_id(&notice.to) {
            // An older sender can't take it: nothing to tell.
            Ok(_) if older => true,
            // A refusal while the send is still held here may be the sender
            // not done recording its own hand-off: told again. Once it ended,
            // a refusal is final, so its end notice can go.
            Ok(peer) => match self.call(peer, Dial::Quick, &request).await {
                Ok(Reply::Done | Reply::Unsupported) => true,
                Ok(_) => (self.held.header(&notice.root, &notice.for_device)).is_none(),
                Err(_) => false,
            },
            Err(_) => true,
        };
        if heard {
            self.held.take_copy_notice(&notice.root, &notice.for_device);
        }
        heard
    }

    async fn send_notice(&self, notice: held::Notice) -> bool {
        #[cfg(test)]
        if self.mute_notices.load(Ordering::SeqCst) {
            return false;
        }
        let Ok(peer) = net::parse_id(&notice.to) else {
            self.held.told(&notice);
            return true;
        };
        let request = Request::HeldEnded {
            root: notice.root.clone(),
            for_device: notice.for_device.clone(),
            outcome: match notice.outcome {
                HeldOutcome::Outdated => HeldOutcome::Declined,
                other => other,
            },
            receipt: notice.receipt.clone(),
            outdated: notice.outcome == HeldOutcome::Outdated,
        };
        // A peer that can't read it never will: told, as far as it can be.
        let heard = matches!(
            self.call(peer, Dial::Quick, &request).await,
            Ok(Reply::Done | Reply::Unsupported)
        );
        if heard {
            self.held.told(&notice);
        }
        heard
    }
}

/// The holder's loop: expiry, delivery when a recipient is reachable, and
/// notices to senders.
pub(crate) async fn run_holding(inner: Weak<Inner>, hold_tick: Duration) {
    let Some((mut rx, wake)) = inner
        .upgrade()
        .map(|i| (i.events.subscribe(), i.held.wake.clone()))
    else {
        return;
    };
    let mut tick = n0_future::time::interval(hold_tick);
    let busy: Arc<Mutex<HashSet<String>>> = Arc::default();
    // When each key may be tried again after a failed try: its device coming
    // online skips the wait.
    let retry = Arc::new(Mutex::new(Backoff::new(hold_tick, hold_tick)));
    // When each held send's device may be woken again (ADR 0013, "wake first,
    // then hold"); a failed offer wakes it once early.
    let wakes: Arc<Mutex<Backoff<String>>> =
        Arc::new(Mutex::new(Backoff::new(WAKE_FIRST, WAKE_MAX)));
    let mut online: Vec<String> = Vec::new();
    // Holders that were full or refused a copy of a send, by its copy key, and
    // when: asked again a tick later or once back online, since a refusal can
    // be a group sync or store move still under way (#428).
    let skipped: Arc<Mutex<HashMap<(String, String), Instant>>> = Arc::default();
    // When each held send's device was last pushed awake, for the follow-ups.
    let pushed: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    // When this loop first saw each held send: about when it arrived, or when
    // this holder started (#428, #404).
    let mut arrived: HashMap<(String, String), Instant> = HashMap::new();
    loop {
        // A retry that is due wakes the loop itself, not the next tick (#416).
        let now = Instant::now();
        let due = [lock(&retry).next_after(now), lock(&wakes).next_after(now)];
        let due = due.into_iter().flatten().min();
        let swept = tokio::select! {
            event = rx.recv() => match event {
                Ok(CoreEvent::Contacts(_)) | Err(RecvError::Lagged(_)) => false,
                Ok(_) => continue,
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => true,
            () = wake.notified() => false,
            () = n0_future::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => false,
        };
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        // Only on ticks, off the delivery path; the first fires at once, so
        // these also run at startup.
        if swept {
            crate::transfer::store::sweep_partials(&this.node.inbox).await;
            this.sweep_kept().await;
            this.held.expire(crate::history::now_ms()).await;
        }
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
        let list = this.held.list();
        lock(&skipped).retain(|(key, device), at| {
            now < *at + hold_tick
                && !(online.contains(device) && !before.contains(device))
                && (list.iter()).any(|h| *key == format!("copy {} {}", h.id, h.for_device))
        });
        arrived.retain(|(id, to), _| list.iter().any(|h| h.id == *id && h.for_device == *to));
        // A cancel no running offer will take back is forgotten.
        let offering = lock(&busy).clone();
        (this.held).retain_cancelled(|id, to| offering.contains(&format!("deliver {id} {to}")));
        for held in list {
            let since = *(arrived.entry((held.id.clone(), held.for_device.clone()))).or_insert(now);
            // Beside a direct offer: it waits while its sender is online, and
            // is offered once the sender has gone (closed Waft, out of reach):
            // seen going, or not seen for a tick, since presence may lag.
            if this.held.standby(&held.id, &held.for_device) {
                let gone = before.contains(&held.from_device) || now >= since + hold_tick;
                if online.contains(&held.from_device) || !gone {
                    continue;
                }
                let (id, to, from) = (&held.id, &held.for_device, &held.from_device);
                this.held.set_standby(id, to, from, false);
            }
            let key = format!("deliver {} {}", held.id, held.for_device);
            if !online.contains(&held.for_device)
                && wake_held(&this, &wakes, &key, &held, now, false)
            {
                lock(&pushed).insert(key.clone(), now);
                if !lock(&busy).contains(&key) {
                    lock(&retry).wait_until(&key, now + WAKE_FOLLOW_UPS[0]);
                }
            }
            // The device it is for, or another of the recipient's (decision 8).
            let device = this
                .held
                .devices(&held.id, &held.for_device)
                .into_iter()
                .find(|d| !offline(d))
                .unwrap_or_else(|| held.for_device.clone());
            jobs.push((key, device, Job::Deliver(held.clone())));
            // Kept only here for its own group: one more own holder gets a
            // copy (#322). A contact's desktop never copies.
            let key = format!("copy {} {}", held.id, held.for_device);
            let other = contacts.iter().find(|c| {
                c.kind == ContactKind::MyDevice
                    && c.holds
                    && c.supports_holder_relay()
                    && online.contains(&c.id.0)
                    && ![&held.from_device, &held.for_device].contains(&&c.id.0)
                    && !lock(&skipped).contains_key(&(key.clone(), c.id.0.clone()))
            });
            if held.group == HeldFor::MyDevices
                && held.copies.is_empty()
                && let Some(other) = other
            {
                jobs.push((key, other.id.0.clone(), Job::Copy(held, since)));
            }
        }
        let copy_notices = this.held.copy_notices();
        for notice in this.held.notices() {
            // The sender hears of a copy before an end it would close on.
            let same = |c: &held::CopyNotice| {
                c.to == notice.to && c.root == notice.root && c.for_device == notice.for_device
            };
            if copy_notices.iter().any(same) {
                continue;
            }
            let key = format!("notice {} {} {}", notice.to, notice.root, notice.for_device);
            jobs.push((key, notice.to.clone(), Job::Notice(notice)));
        }
        for notice in copy_notices {
            let key = format!("copied {} {}", notice.root, notice.for_device);
            jobs.push((key, notice.to.clone(), Job::CopyNotice(notice)));
        }
        lock(&retry).retain(|key| jobs.iter().any(|(k, ..)| k == key));
        lock(&wakes).retain(|key| jobs.iter().any(|(k, ..)| k == key));
        lock(&pushed).retain(|key, _| jobs.iter().any(|(k, ..)| k == key));
        for (key, device, job) in jobs {
            // Pushed awake a moment ago: dialled while it is awake, though
            // presence still has it offline (#435).
            let awake = (lock(&pushed).get(&key)).is_some_and(|at| now < *at + WAKE_AWAKE);
            if (offline(&device) && !awake) || lock(&busy).contains(&key) {
                continue;
            }
            let mut retry_at = lock(&retry);
            // Its device coming online always skips the wait, not only once.
            if online.contains(&device) && !before.contains(&device) {
                retry_at.forget(&key);
            }
            // A copy waits one tick after the send arrived, so it doesn't
            // race the sender's own second copy; a holder coming online later
            // doesn't start that wait again (#428).
            if let Job::Copy(_, since) = &job
                && now < *since + hold_tick
            {
                retry_at.wait_until(&key, *since + hold_tick);
                continue;
            }
            if !retry_at.take(&key, now, false) {
                continue;
            }
            drop(retry_at);
            lock(&busy).insert(key.clone());
            let (this, busy, retry, wake, wakes, skipped, pushed) = (
                this.clone(),
                busy.clone(),
                retry.clone(),
                wake.clone(),
                wakes.clone(),
                skipped.clone(),
                pushed.clone(),
            );
            n0_future::task::spawn(async move {
                let work = HoldWork::start(&this);
                let done = match job {
                    Job::Deliver(held) => {
                        let done = this.deliver_held(held.clone()).await;
                        let now = Instant::now();
                        if !done && wake_held(&this, &wakes, &key, &held, now, true) {
                            lock(&pushed).insert(key.clone(), now);
                        }
                        done
                    }
                    Job::Notice(notice) => this.send_notice(notice).await,
                    Job::CopyNotice(notice) => this.send_copy_notice(notice).await,
                    Job::Copy(held, _) => {
                        let copied = match net::parse_id(&device) {
                            Ok(to) => this.copy_to_holder(&held, to).await,
                            Err(e) => Err(e),
                        };
                        match copied {
                            Ok(HandOff::Held) => true,
                            // Full or refusing: skipped without a note.
                            Ok(_) => {
                                let skip = (key.clone(), device.clone());
                                lock(&skipped).insert(skip, Instant::now());
                                true
                            }
                            Err(e) => {
                                log::debug!("a held send wasn't copied: {e}");
                                false
                            }
                        }
                    }
                };
                let now = Instant::now();
                // Pushed awake a moment ago: tried again soon, while it is awake.
                let follow_up = (lock(&pushed).get(&key))
                    .and_then(|at| WAKE_FOLLOW_UPS.iter().map(|d| *at + *d).find(|t| *t > now));
                let mut retry = lock(&retry);
                match follow_up {
                    _ if done => retry.forget(&key),
                    Some(at) => retry.wait_until(&key, at),
                    None => retry.failed(&key, now),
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

/// Wakes the device `held` is for when its sender gave its push ID and the
/// wait allows: first a minute after the send was taken, then doubling, and
/// once early after a failed offer. Says whether it woke it.
fn wake_held(
    this: &Inner,
    wakes: &Mutex<Backoff<String>>,
    key: &str,
    held: &HeldSend,
    now: Instant,
    failed_offer: bool,
) -> bool {
    let Some(push) = this.held.push(&held.id, &held.for_device) else {
        return false;
    };
    let id = ContactId(held.for_device.clone());
    if this.contacts.get(&id).is_some_and(|c| c.blocked) {
        return false;
    }
    let mut wakes = lock(wakes);
    let key = key.to_string();
    if !wakes.contains(&key) {
        wakes.failed(&key, now);
    } else if wakes.take(&key, now, failed_offer) {
        wakes.failed(&key, now);
        drop(wakes);
        this.platform.wake(push);
        return true;
    }
    false
}

enum Job {
    Deliver(HeldSend),
    Notice(held::Notice),
    /// With when the send arrived.
    Copy(HeldSend, Instant),
    CopyNotice(held::CopyNotice),
}
