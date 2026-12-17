//! Holding (ADR 0013): a desktop keeps a sealed send for a device that is off
//! and delivers it when that device comes online.
//!
//! - **Sender:** the Outbox hands a queued send to a holder (the recipient's
//!   own, then the sender's own, then a contact's desktop) and marks it held.
//! - **Holder:** checks consent, admits it into the [`HeldStore`], saves the
//!   ciphertext, offers it to the recipient when it is reachable, and tells
//!   the sender how it ended.
//!
//! [`HeldStore`]: crate::held::HeldStore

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

use crate::platform::lock;
use crate::transfer::{HandOff, HoldAsk, Withdrawn};
use crate::wire::{self, HeldOutcome, HoldMsg, Receipt, Reply, Request};
use crate::{Inner, net};

mod schedule;
pub(crate) mod x_hold;
use schedule::{Ended, HolderSchedule, Job};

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
/// How long a held offer retried on the link kept after a crossed dial goes
/// again while the device still answers "busy" (#465), and how often.
const RELINK_WAIT: Duration = Duration::from_secs(2);
const RELINK_PAUSE: Duration = Duration::from_millis(100);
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
    pub(crate) fn may_hold(&self, from: &str, for_device: &str) -> Option<HeldFor> {
        if self.node.blobs.held_missing() {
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

    /// Compatibility for an older sender still asking over `waft/control/1`.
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
            let reason = "full";
            let _ = wire::write(&mut send, &Reply::failed(reason)).await;
            return;
        }
        // Listed before the pull, so this copy is never copied on.
        if relay {
            let copy = vec![peer.to_string()];
            self.held
                .set_copies(&msg.root, &msg.for_device, &from, copy);
        }
        if group == HeldFor::MyDevices
            && let Some(push) = msg.push.clone().filter(|p| wire::valid_push_id(p))
        {
            self.held.set_push(&msg.root, &msg.for_device, push);
        }
        if msg.standby {
            self.held
                .set_standby(&msg.root, &msg.for_device, &from, true);
        }
        let pulled = match wire::write(&mut send, &Reply::Accepted).await {
            Ok(()) => {
                let progress = msg.progress.then_some(&mut send);
                let held = (msg.root.as_str(), msg.for_device.as_str());
                (self.pull_held(peer, msg.addr, root, msg.size, held, progress)).await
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
                if !again || !self.node.blobs.is_whole(root).await {
                    let which = Which::For(&msg.root, &msg.for_device);
                    let _ = self.held.end(which, None).await;
                }
                Reply::failed("failed")
            }
        };
        let _ = wire::write(&mut send, &reply).await;
        let _ = send.finish();
    }

    /// Answers a holding request from `from` once a send is held: a cancel,
    /// a release, its copies or how it ended. `None` for any other request.
    pub(crate) async fn on_hold_request(&self, from: &str, request: Request) -> Option<Reply> {
        Some(match request {
            Request::HoldCancel { root, for_device } => {
                self.on_hold_cancel(from, &root, &for_device).await
            }
            Request::HoldRelease { root, for_device } => {
                if self.held.set_standby(&root, &for_device, from, false) {
                    self.held.wake.notify_one();
                }
                Reply::Done
            }
            Request::HoldCopies {
                root,
                for_device,
                copies,
            } => {
                // To a holder from the sender, or to the sender from its holder (#322).
                let mine = self
                    .held
                    .set_copies(&root, &for_device, from, copies.clone())
                    || self.held_copied(from, &root, &for_device, copies);
                if mine { Reply::Done } else { Reply::Refused }
            }
            Request::HeldEnded {
                root,
                for_device,
                outcome,
                receipt,
                outdated,
            } => {
                let outcome = match outcome {
                    HeldOutcome::Declined if outdated => HeldOutcome::Outdated,
                    other => other,
                };
                (self.on_held_ended(from, root, for_device, outcome, receipt)).await
            }
            _ => return None,
        })
    }

    /// Answers `HoldCancel`: drops the send if its sender asks.
    async fn on_hold_cancel(&self, from: &str, root: &str, for_device: &str) -> Reply {
        if let Some(held) = self.held.find_from(root, for_device, from) {
            self.held.mark_cancelled(root, for_device);
            let _ = self.held.end(Which::For(root, for_device), None).await;
            self.held.tell_copies(&held);
        }
        Reply::Done
    }

    /// Answers `HeldEnded` on the sender: the Outbox entry closes and History
    /// gets its row. From the recipient itself, it carries its receipt (#321).
    async fn on_held_ended(
        &self,
        holder: &str,
        root: String,
        for_device: String,
        outcome: HeldOutcome,
        receipt: Option<Receipt>,
    ) -> Reply {
        // From the other holder of a send kept twice: it ended there (decision 9).
        let copy = self.held.list().into_iter().find(|h| {
            h.id == root && h.for_device == for_device && h.copies.iter().any(|c| c == holder)
        });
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
        if self.settle_held(holder, &root, &for_device, outcome, receipt) {
            Reply::Done
        } else {
            // Any other reply keeps the notice; the holder tells again.
            Reply::failed("not held here yet")
        }
    }

    /// Offers one held send; on its end, drops it and queues the sender's notice.
    /// Tries the device it is for, then the recipient's others (decision 8).
    async fn deliver_held(self: &Arc<Self>, held: HeldSend) -> bool {
        // Its data is on a drive that isn't there: wait for it.
        if self.node.blobs.held_missing() {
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
                let other = device != held.for_device;
                let why = Mutex::new(None);
                let (mut relinked, held, header) = (false, &held, &header);
                // Two devices that dial each other as one comes back keep one
                // link and close the other: an offer on that one goes again on
                // the link kept, not after the holding backoff (#465). There
                // the device answers "busy" until it lets go of the first offer.
                ended = self
                    .on_hold_link(peer, |conn, session| {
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
                                        &session,
                                        root,
                                        held.size,
                                        header.clone(),
                                        &held.for_device,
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

    /// Hands `held`, kept only here, to `to`, another own holder, over
    /// PeerDrop (#322). The sender hears of the copy on its next contact.
    pub(crate) async fn copy_to_holder(
        self: &std::sync::Arc<Self>,
        held: &HeldSend,
        to: EndpointId,
    ) -> Result<HandOff> {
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
            push: self.push_for(held),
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
    async fn send_copy_notice(self: &Arc<Self>, notice: held::CopyNotice) -> bool {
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
            Ok(peer) => match self.call_hold(peer, Dial::Quick, &request).await {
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

    async fn send_notice(self: &Arc<Self>, notice: held::Notice) -> bool {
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
            self.call_hold(peer, Dial::Quick, &request).await,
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
    // Shared with the jobs, which report their end to it.
    let schedule = Arc::new(Mutex::new(HolderSchedule::new(hold_tick)));
    loop {
        let due = lock(&schedule).next(Instant::now());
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
            this.sweep_kept().await;
            this.held.expire(crate::history::now_ms()).await;
        }
        let contacts = this.contacts.list();
        let online: Vec<String> = (contacts.iter())
            .filter(|c| c.online && !c.blocked)
            .map(|c| c.id.0.clone())
            .collect();
        let held = (this.held.list().into_iter())
            .map(|send| schedule::Held {
                standby: this.held.standby(&send.id, &send.for_device),
                wakeable: this.wakeable(&send),
                devices: this.held.devices(&send.id, &send.for_device),
                send,
            })
            .collect();
        let copy_to = (contacts.iter())
            .filter(|c| {
                c.kind == ContactKind::MyDevice
                    && c.holds
                    && c.supports_holder_relay()
                    && online.contains(&c.id.0)
            })
            .map(|c| c.id.0.clone())
            .collect();
        let look = schedule::Look {
            held,
            online,
            contacts: contacts.iter().map(|c| c.id.0.clone()).collect(),
            copy_to,
            notices: this.held.notices(),
            copy_notices: this.held.copy_notices(),
        };
        let actions = {
            let mut schedule = lock(&schedule);
            // A cancel no running offer will take back is forgotten.
            (this.held).retain_cancelled(|id, to| schedule.delivering(id, to));
            schedule.plan(Instant::now(), look)
        };
        for action in actions {
            let (key, device, job) = match action {
                schedule::Action::Release(send) => {
                    let (id, to, from) = (&send.id, &send.for_device, &send.from_device);
                    this.held.set_standby(id, to, from, false);
                    continue;
                }
                schedule::Action::Wake(send) => {
                    if let Some(push) = this.push_for(&send) {
                        this.platform.wake(push);
                    }
                    continue;
                }
                schedule::Action::Start { key, device, job } => (key, device, job),
            };
            let (this, schedule, wake) = (this.clone(), schedule.clone(), wake.clone());
            n0_future::task::spawn(async move {
                let work = HoldWork::start(&this);
                let mut wakes = None;
                let done = |done| if done { Ended::Done } else { Ended::Failed };
                let end = match job {
                    Job::Deliver(held) => {
                        let end = done(this.deliver_held(held.clone()).await);
                        wakes = Some(held).filter(|h| this.wakeable(h));
                        end
                    }
                    Job::Notice(notice) => done(this.send_notice(notice).await),
                    Job::CopyNotice(notice) => done(this.send_copy_notice(notice).await),
                    Job::Copy(held) => {
                        let copied = match net::parse_id(&device) {
                            Ok(to) => this.copy_to_holder(&held, to).await,
                            Err(e) => Err(e),
                        };
                        match copied {
                            Ok(HandOff::Held) => Ended::Done,
                            // Full or refusing: skipped without a note.
                            Ok(_) => Ended::Refused,
                            Err(e) => {
                                log::debug!("a held send wasn't copied: {e}");
                                Ended::Failed
                            }
                        }
                    }
                };
                let failed = matches!(end, Ended::Failed);
                let woke =
                    lock(&schedule).ended(&key, &device, end, wakes.is_some(), Instant::now());
                if let Some(push) = wakes.filter(|_| woke).and_then(|h| this.push_for(&h)) {
                    this.platform.wake(push);
                }
                drop(work);
                // A device that came online while this ran is tried now.
                if failed {
                    wake.notify_one();
                }
            });
        }
    }
}

impl Inner {
    /// The push ID that wakes the device `held` is for: what the hand-off
    /// carried, or what this holder knows of its own device from presence.
    /// `None` when this holder can't wake or the device is blocked.
    fn push_for(&self, held: &HeldSend) -> Option<String> {
        if !self.platform.can_wake() {
            return None;
        }
        let id = ContactId(held.for_device.clone());
        let contact = self.contacts.get(&id);
        if contact.as_ref().is_some_and(|c| c.blocked) {
            return None;
        }
        self.held.push(&held.id, &held.for_device).or_else(|| {
            (held.group == HeldFor::MyDevices && self.group.is_member(&held.for_device))
                .then(|| contact.and_then(|c| c.push_id))
                .flatten()
        })
    }

    /// Whether the device `held` is for may be pushed awake: its push ID is
    /// known, this holder can wake it, and it isn't blocked.
    fn wakeable(&self, held: &HeldSend) -> bool {
        self.push_for(held).is_some()
    }
}
