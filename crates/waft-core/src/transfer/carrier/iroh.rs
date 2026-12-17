//! The iroh-blobs adapter. Waft devices get an offer over `waft/control/1` and
//! fetch from this device's store behind a per-transfer guest list; link
//! shares serve from a throwaway endpoint so the device key stays out of
//! tickets. Receives fetch a collection, into the store or straight into the
//! browser's page.

use std::collections::HashSet;
use std::time::Duration;

use bao_tree::io::BaoContentItem;
use iroh::endpoint::{Connection, SendStream};
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, EndpointId};
use iroh_blobs::api::TempTag;
use iroh_blobs::format::collection::Collection;
use iroh_blobs::get::fsm::{BlobContentNext, ConnectedNext, EndBlobNext};
use iroh_blobs::provider::events::{
    AbortReason, EventMask, EventSender, ObserveMode, ProviderMessage, RequestMode,
};
use iroh_blobs::ticket::BlobTicket;
use iroh_blobs::{BlobFormat, Hash, HashAndFormat};
use n0_future::StreamExt;
use n0_future::task::AbortOnDropHandle;
use n0_future::time::{Instant, timeout};
use tokio::sync::watch;

use super::{End, Ended, Race, Reporter, Step, cancelled, until_cancelled};
use crate::ContactId;
use crate::Inner;
use crate::control::Dial;
use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::net::{self, BlobDial};
use crate::text::safe_relative_path;
use crate::transfer::kept::StreamedReceive;
use crate::transfer::{
    ANSWER_WAIT, CONNECT_TIMEOUT, Content, Fetch, ItemEnd, ItemSummary, LINK_PREFIX, Landing,
    MAX_LISTING, MAX_META, PROGRESS_EVERY, ReceiveSink, Recipient, Room, SAVE_WAIT, TransferId,
    UNWRITTEN, all, folder_names, parse_request, tally_items, top_level,
};
use crate::wire::{self, HeldOutcome, HoldMsg, OfferMsg, Reply, Request};
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};

/// How long a send to a person waits for its other offers to be withdrawn,
/// and how long a cancel is left to the receiver before its files are cut off.
const WITHDRAW_WAIT: Duration = Duration::from_secs(3);
/// How long a cancelled send waits in all for what its receiver had saved.
const CANCEL_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(15)
};

/// A file this small arrives whole as its last chunk, which a listing reads.
const SMALL_FILE: u64 = 1024;
/// How much of an offer's small files its listing keeps before anyone said
/// yes (64 KiB in tests, so a test needn't send 16,384 files).
const KEEP_BEFORE_CONSENT: u64 = if cfg!(test) { 64 << 10 } else { 16 << 20 };

/// How long a fetch waits for the peer's next bytes (#483): QUIC keep-alives
/// hold a connection open while a peer sends nothing.
pub(crate) const STALL: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(60)
};

/// Waits for `next` from the peer, failing once [`STALL`] passes without it.
async fn within<T>(next: impl Future<Output = T>) -> Result<T> {
    timeout(STALL, next)
        .await
        .map_err(|_| CoreError::network("the sender stopped sending"))
}

/// What a receiver reports when it couldn't write what it got (#590). An
/// older sender reads it as any failure.
pub(in crate::transfer) const NOT_SAVED: &str = "not saved";
/// What a receiver reports when its person cancelled the receive.
pub(in crate::transfer) const RECEIVER_CANCELLED: &str = "cancelled";
/// A holder tells a recipient downloading a held send that its sender
/// cancelled it: the recipient stops, as for a direct send.
pub(in crate::transfer) const SENDER_CANCELLED: &str = "cancelled by the sender";
/// A recipient refuses a held send whose header was sealed before headers
/// named their recipients (#377): a version mismatch, not a person's "no".
pub(in crate::transfer) const SEALED_OUTDATED: &str = "sealed by an older version";

/// Reads a receiver's replies, and on past a cancel: told to stop, it answers
/// with what it had saved by then, and that is how the send ended (#587). Its
/// data stays served meanwhile, or the receiver would see a broken download
/// before it read why (#526).
struct Replies<F: FnOnce()> {
    recv: iroh::endpoint::RecvStream,
    /// Stops serving when dropped.
    serving: Option<Defer<F>>,
    /// When the receiver was told to stop.
    told: Option<Instant>,
}

impl<F: FnOnce()> Replies<F> {
    /// The next reply, due within `wait`. Once `cancelled`, the receiver is
    /// told on `send`, and all its replies are due within [`CANCEL_WAIT`].
    async fn next(
        &mut self,
        send: &mut SendStream,
        wait: Duration,
        cancelled: impl Future<Output = ()>,
    ) -> Result<Reply> {
        // Kept across the cancel: a message half read would be lost.
        let mut read = std::pin::pin!(wire::read_within(&mut self.recv, wait));
        let told = match self.told {
            Some(told) => told,
            None => {
                tokio::select! {
                    reply = &mut read => return reply,
                    () = cancelled => {}
                }
                let _ = wire::write(send, &Reply::failed(SENDER_CANCELLED)).await;
                let _ = send.finish();
                *self.told.insert(Instant::now())
            }
        };
        let left = |wait: Duration| wait.saturating_sub(told.elapsed());
        if let Ok(reply) = timeout(left(WITHDRAW_WAIT), &mut read).await {
            return reply;
        }
        // A version that doesn't listen, or a lost link: cut it off.
        drop(self.serving.take());
        timeout(left(CANCEL_WAIT), read)
            .await
            .unwrap_or_else(|_| Err(receiver_stopped(())))
    }
}

impl Inner {
    /// Offers `content` to a device over `waft/control/1`, then follows the
    /// receiver's progress reports until it is done, or, once cancelled, until
    /// the receiver says what it kept.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::transfer) async fn send_iroh(
        self: &std::sync::Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: &Recipient,
        peer: EndpointId,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
        race: Option<&Race>,
    ) -> Ended {
        let guests = self.node.guests.clone();
        guests.invite(content.root, peer);
        let serving = Defer(Some(move || guests.revoke(content.root, peer)));
        // Another of the person's devices answered: this one says nothing more.
        let decided = || race.is_some_and(|r| r.winner().is_some());
        if !decided() {
            report.report(Step::Connecting);
        }
        #[cfg(test)]
        if crate::platform::lock(&self.cut_off).contains(&peer) {
            return Err(End::Unreachable(CoreError::network(
                "couldn't connect to the device",
            )));
        }
        let offer = Request::Offer(OfferMsg {
            transfer: id.clone(),
            items: content.items.clone(),
            root: content.root.to_string(),
            addr: self.node.endpoint.addr(),
            // A contact has our profile already; only a stranger needs it.
            profile: matches!(
                recipient,
                Recipient::Nearby { .. } | Recipient::Request { .. }
            )
            .then(|| self.profile()),
            sealed: content.sealed.clone().map(Box::new),
            held: false,
            for_device: None,
            drop_folder: content.drop_folder.clone(),
            request: match recipient {
                Recipient::Request { link } => parse_request(link).ok().map(|(_, token)| token),
                _ => None,
            },
            person: race.is_some(),
            receipt: false,
            delivery: content.delivery.clone(),
        });
        // A link lost to a crossed dial under the offer carries it once more
        // on the link kept, instead of waiting in the Outbox (#493, #508, #511).
        let tried = std::sync::Mutex::new(None::<Connection>);
        let sent = self.on_link(peer, Dial::Standard, |conn| {
            *crate::platform::lock(&tried) = Some(conn.clone());
            let offer = &offer;
            async move {
                // Taken while this device was being reached: it is never asked.
                if decided() {
                    return Ok(None);
                }
                let (mut send, recv) = conn.open_bi().await.map_err(receiver_stopped)?;
                wire::write(&mut send, offer).await?;
                Ok(Some((conn, send, recv)))
            }
        });
        // Gone before it answered: the connection closed, not a slow answer.
        let gone = |conn: &Connection, error| match conn.close_reason() {
            Some(_) => End::Unreachable(error),
            None => End::Failed(error),
        };
        // Nobody was asked yet: a cancel just stops.
        let sent = until_cancelled(cancel.clone(), async { Ok(sent.await) });
        let (conn, mut send, recv) = match sent.await? {
            Ok(Some(sent)) => sent,
            Ok(None) => return Err(End::Cancelled),
            Err(e) => match crate::platform::lock(&tried).take() {
                Some(conn) => return Err(gone(&conn, e)),
                None => return Err(End::Unreachable(e)),
            },
        };
        let gone = |error| gone(&conn, error);
        if !decided() {
            report.report(Step::Waiting);
        }
        let mut replies = Replies {
            recv,
            serving: Some(serving),
            told: None,
        };
        let cancel = || {
            let mut cancel = cancel.clone();
            async move { cancelled(&mut cancel).await }
        };
        let answer = replies.next(&mut send, ANSWER_WAIT, cancel());
        let answer = match race {
            None => Some(answer.await),
            Some(race) => tokio::select! {
                answer = answer => Some(answer),
                () = race.decided() => None,
            },
        };
        // Another of the person's devices answered first: this offer is
        // withdrawn, and "done" tells the device not to keep a History row.
        // shortcut: a second Accept in the same instant ends failed on its
        // device (the files stop being served); a two-step accept would fix it.
        let answer = match (answer, race) {
            // No person's answer (busy, or an older version): only this
            // device is out, and the others are still asked.
            (Some(Ok(Reply::Refused)), Some(_)) => return Ok(End::Declined),
            (Some(Ok(answer)), Some(race)) if race.claim(peer) => answer,
            (Some(answer), None) => answer.map_err(|e| gone(receiver_stopped(e)))?,
            (Some(Err(e)), Some(_)) => return Err(gone(receiver_stopped(e))),
            (_, _) => {
                let _ = wire::write(&mut send, &Reply::Done).await;
                let _ = send.finish();
                return Err(End::Cancelled);
            }
        };
        if race.is_some() {
            report.report(Step::Taken {
                by: ContactId(peer.to_string()),
                name: self
                    .contacts
                    .get(&ContactId(peer.to_string()))
                    .map(|c| c.name),
            });
        }
        match answer {
            Reply::Accepted => {
                // It asked its person or took it: it doesn't have it already.
                self.outbox.unsure(id, None);
                self.node.guests.refresh(content.root, peer);
            }
            Reply::Refused => return Ok(End::Declined),
            Reply::LinkExpired => return Err(End::Failed(CoreError::LinkExpired)),
            Reply::Declined => {
                if let Some(tag) = &content.drop_folder
                    && let Err(e) = self.drop_folders.set_declined(&tag.id, true)
                {
                    log::warn!("couldn't pause a declined Drop folder: {e}");
                }
                return Ok(End::Declined);
            }
            other => return Err(receiver_stopped(other).into()),
        }
        if self.only_receives(&ContactId(peer.to_string())) {
            report.report(Step::ReceivedOnly);
        }
        report.report(Step::Transferring);
        let _route = self.follow_route(conn.into(), report.clone());
        let mut wait = ANSWER_WAIT;
        // Every byte reached them, so a lost last reply says nothing either way.
        let mut all_there = content.total == 0;
        loop {
            let reply = replies.next(&mut send, wait, cancel()).await;
            // Cancelled without an answer, it may have saved some of them too.
            let unknown = all_there || replies.told.is_some();
            match reply.map_err(|e| match unknown {
                true => {
                    let device = ContactId(peer.to_string());
                    self.outbox.unsure(id, Some(device));
                    End::Failed(CoreError::Unconfirmed)
                }
                // Gone partway, without a word: the Outbox tries again, and their device
                // carries on from the part it has (#590).
                false => End::Unreachable(receiver_stopped(e)),
            })? {
                Reply::Progress { done } => {
                    // Everything arrived: saving a big file, or a name-clash question
                    // nobody answers yet, may outlast ANSWER_WAIT. A receiver that
                    // dies still ends the read through the connection's idle timeout.
                    if done >= content.total {
                        wait = SAVE_WAIT;
                        all_there = true;
                    }
                    report.report(Step::Progress {
                        done,
                        total: content.total,
                    })
                }
                last => {
                    let ended = ended(last, content.items.len());
                    let device = self.contacts.get(&ContactId(peer.to_string()));
                    // An older version can't tell that it has one of them already.
                    let knows = device.is_none_or(|c| c.protocol >= wire::DELIVERY_PROTOCOL);
                    if let Err(End::Partial(error, ends)) = &ended
                        && *error != CoreError::Cancelled
                        && knows
                        && let Some(left) = self.left_of(content, ends).await
                    {
                        self.history.remember_left(id, recipient.clone(), left);
                    }
                    return ended;
                }
            }
        }
    }

    /// A send to a person (#309): offered on each of their `devices` online,
    /// and on any that comes online while it waits. The first answer decides;
    /// the other offers are withdrawn. Older versions are offered it as any
    /// send, and a withdrawn offer ends there as a sender that gave up.
    pub(in crate::transfer) async fn send_fork(
        self: &std::sync::Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: &Recipient,
        devices: Vec<ContactId>,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended {
        let race = Race::default();
        let mut events = self.events.subscribe();
        let mut offered = HashSet::new();
        // A link dropped mid-offer (one replaced just after pairing) is asked once more.
        let mut redialed = HashSet::new();
        let mut legs = n0_future::FuturesUnordered::new();
        let mut ended: Option<Ended> = None;
        loop {
            if race.winner().is_none() && !*cancel.borrow() {
                for (i, device) in devices.iter().enumerate() {
                    // The device named is offered as a one-device send is.
                    let online = i == 0
                        || (self.contacts.get(device)).is_some_and(|c| c.online && !c.blocked);
                    // shortcut: a device is offered once more at most; one that
                    // failed isn't asked again if it comes back during the send.
                    if !online || !offered.insert(device.clone()) {
                        continue;
                    }
                    let Ok(peer) = net::parse_id(&device.0) else {
                        continue;
                    };
                    self.transfers.add_peer(id, device.0.clone());
                    let race = &race;
                    legs.push(async move {
                        let end = self
                            .send_waft(id, content, recipient, peer, cancel, report, Some(race))
                            .await;
                        (peer, end)
                    });
                }
            }
            if legs.is_empty() {
                return ended.unwrap_or_else(|| {
                    Err(End::Unreachable(CoreError::network(
                        "none of their devices is online",
                    )))
                });
            }
            tokio::select! {
                Some((peer, end)) = legs.next() => {
                    if race.winner() == Some(peer) {
                        // The others withdraw their offers before this ends,
                        // or a device still asked would keep a row.
                        let _ = timeout(WITHDRAW_WAIT, async {
                            while legs.next().await.is_some() {}
                        })
                        .await;
                        return end;
                    }
                    let device = ContactId(peer.to_string());
                    if race.winner().is_none()
                        && matches!(end, Err(End::Unreachable(_)))
                        && (self.contacts.get(&device)).is_some_and(|c| c.online)
                        && redialed.insert(device.clone())
                    {
                        offered.remove(&device);
                        continue;
                    }
                    // Done with this device: blocking it no longer touches the send.
                    self.transfers.remove_peer(id, &peer.to_string());
                    // Without a winner, a failure says most; an unreachable
                    // device next, so the Outbox keeps the send for it, over a
                    // busy device's refusal.
                    let rank = |e: &Ended| match e {
                        Err(End::Failed(_)) => 2,
                        Err(End::Unreachable(_)) => 1,
                        _ => 0,
                    };
                    if race.winner().is_none() && ended.as_ref().is_none_or(|e| rank(&end) >= rank(e)) {
                        ended = Some(end);
                    }
                }
                event = events.recv() => {
                    if matches!(event, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return Err(End::Cancelled);
                    }
                }
            }
        }
    }

    /// Reports each new route `dial` takes until the returned handle drops.
    fn follow_route(&self, dial: BlobDial, report: Reporter) -> AbortOnDropHandle<()> {
        let endpoint = self.node.endpoint.clone();
        let mut last = None;
        AbortOnDropHandle::new(n0_future::task::spawn(async move {
            let Ok(conn) = dial.connection().await else {
                return;
            };
            net::watch_route(&conn, &endpoint, |route| {
                if last != Some(route) {
                    last = Some(route);
                    report.report(Step::Route(route));
                }
            })
            .await;
        }))
    }

    /// Serves `content` on a throwaway endpoint until the transfer is
    /// cancelled or `lifetime` runs out. Done if anyone downloaded it.
    pub(in crate::transfer) async fn share_link(
        &self,
        content: &Content,
        lifetime: Duration,
        mut cancel: watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended {
        let endpoint = net::ephemeral_endpoint().await?;
        // A link opens this share and nothing else in the store: `get` only for
        // its root, no `observe` (it would reveal what else the store holds).
        let mask = EventMask {
            get: RequestMode::InterceptLog,
            get_many: RequestMode::Disabled,
            push: RequestMode::Disabled,
            observe: ObserveMode::Intercept,
            ..EventMask::DEFAULT
        };
        let (events, mut rx) = EventSender::channel(32, mask);
        let router = Router::builder(endpoint.clone())
            .accept(iroh_blobs::ALPN, self.node.blobs.lend(Some(events)))
            .spawn();
        // Never fail because no relay came online: the ticket then carries direct addresses.
        net::wait_for_relay(&endpoint).await;
        let addr = endpoint.addr();
        // A browser has only its relay, and a ticket with no address can't be opened.
        let addr = if addr.addrs.is_empty() || cfg!(target_family = "wasm") {
            net::dialable_addr(&endpoint).await?
        } else {
            addr
        };
        let ticket = BlobTicket::new(addr, content.root, BlobFormat::HashSeq);
        let expires_at_ms = now_ms() + lifetime.as_millis() as u64;
        report.report(Step::LinkReady {
            url: format!("{LINK_PREFIX}{ticket}"),
            expires_at_ms,
        });
        report.report(Step::Waiting);
        // true: a request completed; false: a request ended (completed or not).
        let (done_tx, mut done_rx) = tokio::sync::mpsc::channel::<bool>(4);
        let mut served = false;
        let mut expired = false;
        let mut in_flight = 0usize;
        loop {
            // Past the deadline, downloads already running may finish.
            if expired && in_flight == 0 {
                break;
            }
            // Checked against the wall clock the UI shows, a minute at a time:
            // the monotonic clock stops while the device sleeps.
            let left = Duration::from_millis(expires_at_ms.saturating_sub(now_ms()))
                .min(Duration::from_secs(60));
            tokio::select! {
                () = cancelled(&mut cancel) => break,
                () = n0_future::time::sleep(left), if !expired => {
                    expired = now_ms() >= expires_at_ms;
                }
                Some(completed) = done_rx.recv() => {
                    if !completed {
                        in_flight -= 1;
                        if in_flight == 0 && !served {
                            report.report(Step::Waiting);
                        }
                    } else {
                        served = true;
                        report.report(Step::Served);
                    }
                }
                msg = rx.recv() => match msg {
                    Some(ProviderMessage::ObserveRequestReceived(msg)) => {
                        msg.tx.send(Err(AbortReason::Permission)).await.ok();
                    }
                    Some(ProviderMessage::GetRequestReceived(msg)) => {
                        if expired || msg.request.hash != content.root {
                            msg.tx.send(Err(AbortReason::Permission)).await.ok();
                            continue;
                        }
                        let download = is_download(&msg.request);
                        msg.tx.send(Ok(())).await.ok();
                        in_flight += 1;
                        // Another download doesn't take back the one served.
                        if download && !served {
                            report.report(Step::Transferring);
                        }
                        let mut updates = msg.rx;
                        let done = done_tx.clone();
                        n0_future::task::spawn(async move {
                            while let Ok(Some(update)) = updates.recv().await {
                                if download && matches!(update, iroh_blobs::provider::events::RequestUpdate::Completed(_)) {
                                    let _ = done.send(true).await;
                                }
                            }
                            let _ = done.send(false).await;
                        });
                    }
                    Some(_) => {}
                    None => break,
                },
            }
        }
        let _ = router.shutdown().await;
        endpoint.close().await;
        // A link downloaded before its deadline (or finishing past it) succeeded;
        // only an unserved one expires.
        Ok(if served {
            End::Done
        } else if expired {
            End::Expired
        } else {
            End::Cancelled
        })
    }

    /// The items of a shared collection and their total size, read from what
    /// the sender proves (sizes are verified), fetching only the metadata.
    /// Items are the top-level names, so a sent folder is one item; the names
    /// that are folders come too.
    pub(in crate::transfer) async fn fetch_listing(
        &self,
        conn: &Connection,
        root: Hash,
    ) -> Result<(Vec<ItemSummary>, HashSet<String>, u64, TempTag)> {
        let (files, listing) = self
            .fetch_files(self.node.blobs.inbox(), conn, root)
            .await?;
        let (items, total) = top_level(files.iter().map(|(name, size)| (name.as_str(), *size)))
            .ok_or_else(|| CoreError::invalid("the offer's sizes don't add up"))?;
        let folders = folder_names(files.iter().map(|(name, _)| name.as_str()));
        Ok((items, folders, total, listing))
    }

    /// Every file of a shared collection, with its verified size, and the
    /// temp tag that keeps its listing from the store's GC while it's held: an
    /// offer can wait minutes for its answer, and the GC runs every five.
    pub(crate) async fn fetch_files(
        &self,
        store: &iroh_blobs::api::Store,
        conn: &Connection,
        root: Hash,
    ) -> Result<(Vec<(String, u64)>, TempTag)> {
        let unusable = || CoreError::invalid("this share's list of files is unusable");
        // Tagged before it arrives, so no GC falls between fetching and using it.
        let listing = store
            .tags()
            .temp_tag(HashAndFormat::hash_seq(root))
            .await
            .map_err(CoreError::storage)?;
        // One request on the root (a link only opens requests for its root):
        // the hash sequence and the names whole, then each file's last chunk,
        // which proves its size and, for a small file, is the whole file.
        let request = iroh_blobs::protocol::GetRequest::new(
            root,
            iroh_blobs::protocol::ChunkRangesSeq::from_ranges_infinite([
                ChunkRanges::all(),
                ChunkRanges::all(),
                ChunkRanges::last_chunk(),
            ]),
        );
        let connected =
            within(iroh_blobs::get::fsm::start(conn.clone(), request, Default::default()).next())
                .await?
                .map_err(CoreError::network)?;
        let ConnectedNext::StartRoot(start) = within(connected.next())
            .await?
            .map_err(CoreError::network)?
        else {
            return Err(unusable());
        };
        let (content, size) = within(start.next().next())
            .await?
            .map_err(CoreError::network)?;
        if size > MAX_LISTING {
            return Err(unusable());
        }
        let (end, seq) = within(content.concatenate_into_vec())
            .await?
            .map_err(CoreError::network)?;
        let seq_bytes = bytes::Bytes::from(seq);
        let seq =
            iroh_blobs::hashseq::HashSeq::try_from(seq_bytes.clone()).map_err(|_| unusable())?;
        let meta = seq.get(0).ok_or_else(unusable)?;
        let EndBlobNext::MoreChildren(child) = end.next() else {
            return Err(unusable());
        };
        let (content, size) = within(child.next(meta).next())
            .await?
            .map_err(CoreError::network)?;
        if size > MAX_META {
            return Err(unusable());
        }
        let (mut end, names) = within(content.concatenate_into_vec())
            .await?
            .map_err(CoreError::network)?;
        let mut sizes = Vec::with_capacity(seq.len().saturating_sub(1));
        // Whole small files, kept up to a cap so an offer nobody accepted yet
        // can't fill the disk; the download then skips them.
        let mut small: Vec<Vec<u8>> = Vec::new();
        let mut kept = 0u64;
        let closing = loop {
            let child = match end.next() {
                EndBlobNext::MoreChildren(child) => child,
                EndBlobNext::Closing(closing) => break closing,
            };
            let Some(hash) = seq.get(sizes.len() + 1) else {
                break child.finish();
            };
            let (mut content, size) = within(child.next(hash).next())
                .await?
                .map_err(CoreError::network)?;
            let mut whole = (size <= SMALL_FILE && kept + size <= KEEP_BEFORE_CONSENT)
                .then(|| Vec::with_capacity(size as usize));
            end = loop {
                match within(content.next()).await? {
                    BlobContentNext::More((more, item)) => {
                        content = more;
                        if let BaoContentItem::Leaf(leaf) = item.map_err(CoreError::network)?
                            && let Some(data) = whole.as_mut()
                        {
                            if leaf.offset == data.len() as u64 {
                                data.extend_from_slice(&leaf.data);
                            } else {
                                whole = None;
                            }
                        }
                    }
                    BlobContentNext::Done(end) => break end,
                }
            };
            if let Some(data) = whole.filter(|d| d.len() as u64 == size) {
                kept += size;
                small.push(data);
            }
            sizes.push(size);
        };
        within(closing.next()).await?.map_err(CoreError::network)?;
        // Verified as they streamed; the listing's tag keeps them all.
        let small = small.into_iter().map(bytes::Bytes::from);
        for data in [seq_bytes, names.into()].into_iter().chain(small) {
            let _ = store
                .add_bytes(data)
                .temp_tag()
                .await
                .map_err(CoreError::storage)?;
        }
        let collection = Collection::load(root, store)
            .await
            .map_err(CoreError::network)?;
        // No files, or names and sizes that don't pair up, is a crafted share.
        if collection.is_empty() || collection.len() != sizes.len() {
            return Err(unusable());
        }
        let mut files = Vec::new();
        for ((name, _), size) in collection.iter().zip(sizes) {
            safe_relative_path(name)?;
            files.push((name.clone(), size));
        }
        Ok((files, listing))
    }

    /// A blob connection to the sender at the addresses it sent with the
    /// offer. iroh adds them to what it already knows of the device, so a warm
    /// route still wins, and a cold one never waits on the bare id first (#410).
    pub(crate) async fn blob_conn(
        &self,
        fallback: Option<(EndpointId, EndpointAddr)>,
    ) -> Result<Connection> {
        let (_, addr) = fallback.ok_or_else(|| CoreError::network("no sender address"))?;
        #[cfg(test)]
        (self.blob_dials).fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let endpoint: &Endpoint = &self.node.endpoint;
        timeout(CONNECT_TIMEOUT, endpoint.connect(addr, iroh_blobs::ALPN))
            .await
            .map_err(|_| CoreError::network("the sender didn't answer"))?
            .map_err(|_| CoreError::network("couldn't connect to the sender"))
    }

    /// A new blob connection to the sender, in 0-RTT when a session ticket
    /// allows (see [`BlobDial`]).
    async fn blob_dial(&self, fallback: Option<(EndpointId, EndpointAddr)>) -> Result<BlobDial> {
        let (_, addr) = fallback.ok_or_else(|| CoreError::network("no sender address"))?;
        #[cfg(test)]
        {
            (self.blob_dials).fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let dial = timeout(CONNECT_TIMEOUT, BlobDial::open(&self.node.endpoint, addr))
            .await
            .map_err(|_| CoreError::network("the sender didn't answer"))?
            .map_err(|_| CoreError::network("couldn't connect to the sender"))?;
        #[cfg(test)]
        if matches!(dial, BlobDial::Early(_)) {
            (self.early_dials).fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(dial)
    }

    /// The open connection a receive came with, or a new one to its sender
    /// if that closed (an offer's check connection idles out while the
    /// person takes their time answering).
    async fn fetch_conn(&self, fetch: &Fetch<'_>) -> Result<Connection> {
        match fetch.conn.clone() {
            Some(conn) if conn.close_reason().is_none() => Ok(conn),
            Some(conn) if fetch.fallback.is_none() => Ok(conn),
            _ => self.blob_conn(fetch.fallback.clone()).await,
        }
    }

    /// Fetches a collection into the store, resuming whatever is already
    /// local, once the disks have room for the rest. A file carried on is read
    /// back whole before it may be saved, and fetched again when it's damaged.
    /// `sender` hears progress too, on a receive it offered. Returns the room
    /// the save still holds.
    pub(in crate::transfer) async fn fetch_blobs(
        &self,
        fetch: &Fetch<'_>,
        report: &Reporter,
        mut sender: Option<&mut SendStream>,
    ) -> Result<Room> {
        let carried = self.carried(fetch.root).await?;
        let room = (self.fetch_once(fetch, report, sender.as_deref_mut())).await?;
        if carried.is_empty() || self.node.blobs.drop_damaged(carried.clone()).await {
            return Ok(room);
        }
        drop(room);
        let room = self.fetch_once(fetch, report, sender).await?;
        match self.node.blobs.drop_damaged(carried).await {
            true => Ok(room),
            false => Err(CoreError::storage(UNWRITTEN)),
        }
    }

    /// The files of `root` an earlier try stored at least the start of. Small
    /// ones come with the listing, so they don't count.
    async fn carried(&self, root: Hash) -> Result<Vec<Hash>> {
        let store = self.node.blobs.inbox();
        let seq = store.get_bytes(root).await.map_err(CoreError::storage)?;
        let seq = iroh_blobs::hashseq::HashSeq::try_from(seq).map_err(CoreError::storage)?;
        let mut carried = Vec::new();
        // The first is the list of names.
        for hash in seq.iter().skip(1) {
            let has = store.observe(hash).await.map_err(CoreError::storage)?;
            if has.size() > SMALL_FILE && !has.ranges.is_empty() {
                carried.push(hash);
            }
        }
        Ok(carried)
    }

    async fn fetch_once(
        &self,
        fetch: &Fetch<'_>,
        report: &Reporter,
        mut sender: Option<&mut SendStream>,
    ) -> Result<Room> {
        let store = self.node.blobs.inbox();
        let content = HashAndFormat::hash_seq(fetch.root);
        // A fresh dial may send the request in 0-RTT (#418).
        let mut dial = match fetch.conn.clone() {
            Some(conn) if conn.close_reason().is_none() || fetch.fallback.is_none() => {
                BlobDial::Full(conn)
            }
            _ => self.blob_dial(fetch.fallback.clone()).await?,
        };
        report.report(Step::Transferring);
        let _route = self.follow_route(dial.clone(), report.clone());
        // Scanned once: `fetch` would scan it again.
        let here = store
            .remote()
            .local(content)
            .await
            .map_err(CoreError::storage)?;
        let local = here.local_bytes();
        let missing = fetch.total.saturating_sub(local);
        let mut room =
            self.check_room(&fetch.sink, missing, fetch.total, fetch.opened.is_some())?;
        // Everything is here (small files come with the listing): a link still
        // asks for one chunk of names, so its sender hears it was downloaded.
        let request = match here.is_complete() {
            true if !matches!(fetch.from, Recipient::Link) => {
                tell(report, sender, fetch.total, fetch.total).await?;
                return Ok(room);
            }
            true => iroh_blobs::protocol::GetRequest::builder()
                .root(ChunkRanges::empty())
                .next(ChunkRanges::last_chunk())
                .build(fetch.root),
            false => here.missing(),
        };
        // A resumed download says at once what it already has.
        if local > 0 {
            tell(report, sender.as_deref_mut(), local, fetch.total).await?;
        }
        loop {
            let mut progress = store
                .remote()
                .execute_get(within(dial.stream()).await??, request.clone())
                .stream();
            let mut last = Instant::now();
            let mut stopped = false;
            while let Some(item) = within(progress.next()).await? {
                match item {
                    iroh_blobs::api::remote::GetProgressItem::Progress(n) => {
                        #[cfg(test)]
                        if n > 0
                            && (self.cut_download).swap(false, std::sync::atomic::Ordering::SeqCst)
                        {
                            return Err(CoreError::network("cut off"));
                        }
                        room.left(missing.saturating_sub(n));
                        if last.elapsed() < PROGRESS_EVERY {
                            continue;
                        }
                        last = Instant::now();
                        tell(report, sender.as_deref_mut(), local + n, fetch.total).await?;
                    }
                    iroh_blobs::api::remote::GetProgressItem::Done(_) => break,
                    iroh_blobs::api::remote::GetProgressItem::Error(e) if unwritten(&e) => {
                        log::warn!("a download couldn't be written: {e}");
                        return Err(CoreError::storage(UNWRITTEN));
                    }
                    // The error can quote the sender's reason for closing.
                    iroh_blobs::api::remote::GetProgressItem::Error(_) => {
                        stopped = true;
                        break;
                    }
                }
            }
            if !stopped {
                break;
            }
            // Refused 0-RTT data never reached the sender: ask again, 1-RTT.
            dial = BlobDial::Full(
                dial.refused()
                    .await
                    .ok_or_else(|| CoreError::network("the download stopped"))?,
            );
        }
        room.left(0);
        tell(report, sender, fetch.total, fetch.total).await?;
        Ok(room)
    }

    /// Streams a collection's files from the sender into `into`, each under
    /// the name given with its hash, in one request on the root so a link
    /// share still opens it, holding at most one chunk. Files an earlier try
    /// saved are skipped and the one it cut off carries on from its part. A
    /// file `here` says is already there isn't fetched. A part that turns out
    /// damaged is fetched again from its start. Returns what each written
    /// file's `close` gave.
    pub(in crate::transfer) async fn stream_blobs(
        &self,
        fetch: &Fetch<'_>,
        landing: Landing<'_>,
        into: &mut StreamedReceive<'_>,
        report: &Reporter,
        mut sender: Option<&mut SendStream>,
    ) -> Result<Vec<Option<String>>> {
        loop {
            let ended = self
                .stream_once(fetch, &landing, into, report, sender.as_deref_mut())
                .await;
            // Once: the second round carries nothing on.
            if ended.is_ok() || !into.take_damaged() {
                return ended;
            }
        }
    }

    async fn stream_once(
        &self,
        fetch: &Fetch<'_>,
        landing: &Landing<'_>,
        into: &mut StreamedReceive<'_>,
        report: &Reporter,
        mut sender: Option<&mut SendStream>,
    ) -> Result<Vec<Option<String>>> {
        let Landing {
            files,
            here,
            landed,
            ..
        } = landing;
        let conn = self.fetch_conn(fetch).await?;
        report.report(Step::Transferring);
        let _route = self.follow_route(conn.clone().into(), report.clone());
        let (first, mut done) = into.saved();
        // The cut-off file is reopened first: what it holds decides what to ask for.
        let from = match first < files.len() && here[first].is_none() {
            true => into.reopen(files[first].0.clone()).await?,
            false => None,
        };
        // Child 0 is the list of names (already here); the files follow it.
        let mut request = iroh_blobs::protocol::GetRequest::builder()
            .root(ChunkRanges::empty())
            .next(ChunkRanges::empty());
        for (index, here) in here.iter().enumerate() {
            request = request.next(match (index.cmp(&first), from) {
                _ if here.is_some() => ChunkRanges::empty(),
                (std::cmp::Ordering::Less, _) => ChunkRanges::empty(),
                (std::cmp::Ordering::Equal, Some(from)) => from.ranges(),
                _ => ChunkRanges::all(),
            });
        }
        if let Some(from) = from {
            done += from.blob_from;
        }
        // Once the part is open, as what it holds needs no more room.
        let mut room = match fetch.sink {
            // The browser keeps its own limits.
            ReceiveSink::Browser => None,
            _ => {
                let missing = fetch.total.saturating_sub(done);
                let room = self.check_room_streamed(&fetch.sink, missing);
                if room.is_err() && done == 0 {
                    // Nothing arrived, so nothing is kept to carry on.
                    into.stop(true).await;
                }
                Some(room?)
            }
        };
        if from.is_some() {
            tell(report, sender.as_deref_mut(), done, fetch.total).await?;
        }
        let connected = within(
            iroh_blobs::get::fsm::start(conn, request.build(fetch.root), Default::default()).next(),
        )
        .await?
        .map_err(stopped)?;
        let mut next = within(connected.next()).await?.map_err(stopped)?;
        let mut last = Instant::now();
        let mut saved = Vec::new();
        // The hashes already pin each size; this stops a lie about the offer too.
        let mut budget = Budget::new(fetch.total);
        let closing = loop {
            let child = match next {
                ConnectedNext::StartChild(child) => child,
                ConnectedNext::Closing(closing) => break closing,
                ConnectedNext::StartRoot(_) => return Err(stopped(())),
            };
            // Offset 1 is the names, so the files start at 2.
            let index = usize::try_from(child.offset())
                .ok()
                .and_then(|offset| offset.checked_sub(2))
                .ok_or_else(|| stopped(()))?;
            let (name, hash) = files.get(index).ok_or_else(|| stopped(()))?;
            let (mut content, size) = within(child.next(*hash).next()).await?.map_err(stopped)?;
            into.open(index, name.clone(), size, *hash).await?;
            let end = loop {
                match within(content.next()).await? {
                    BlobContentNext::More((more, item)) => {
                        content = more;
                        if let BaoContentItem::Leaf(leaf) = item.map_err(stopped)? {
                            let data = into.fresh(leaf.offset, &leaf.data);
                            budget.take(data.len() as u64)?;
                            done += data.len() as u64;
                            into.write(data).await?;
                            if let Some(room) = &mut room {
                                room.left(fetch.total.saturating_sub(done));
                            }
                            if last.elapsed() >= PROGRESS_EVERY {
                                last = Instant::now();
                                tell(report, sender.as_deref_mut(), done, fetch.total).await?;
                            }
                        }
                    }
                    BlobContentNext::Done(end) => break end,
                }
            };
            into.flush(index).await?;
            let publishing = landed.publishing().await;
            let free = landing.reserved.settle(landing.target, name).await?;
            if free != *name {
                into.rename(index, free).await?;
            }
            saved.push(into.close(index, done).await?);
            landed.add(index);
            drop(publishing);
            next = match end.next() {
                EndBlobNext::MoreChildren(child) => ConnectedNext::StartChild(child),
                EndBlobNext::Closing(closing) => break closing,
            };
        };
        // Every file is in place: a sender gone by now doesn't undo that.
        let _ = within(closing.next()).await;
        let _ = tell(report, sender, fetch.total, fetch.total).await;
        Ok(saved)
    }
}

/// Reports how much has arrived, and tells the sender on a receive it offered.
async fn tell(
    report: &Reporter,
    sender: Option<&mut SendStream>,
    done: u64,
    total: u64,
) -> Result<()> {
    report.report(Step::Progress { done, total });
    if let Some(send) = sender {
        wire::write(send, &Reply::Progress { done }).await?;
    }
    Ok(())
}

/// Whether a request on a link is a receiver's download, not its listing:
/// every Waft version reads the hash sequence (the root) first and asks for
/// none of it again when it downloads.
fn is_download(request: &iroh_blobs::protocol::GetRequest) -> bool {
    request
        .ranges
        .iter()
        .next()
        .is_some_and(|root| root.is_empty())
}

/// Whether a download ended on this device's side, as on a full disk.
fn unwritten(error: &iroh_blobs::get::GetError) -> bool {
    use iroh_blobs::get::GetError;
    matches!(
        error,
        GetError::LocalFailure { .. } | GetError::IrpcSend { .. }
    )
}

/// Any failure while streaming a download. The error can quote the sender's
/// reason for closing, so none of it is passed on.
fn stopped<E>(_: E) -> CoreError {
    CoreError::network("the download stopped")
}

/// Why a send ended when the receiver's side went wrong. A peer controls its
/// replies, the parse errors they cause and its reason for closing, so none of
/// that reaches the UI or a notification.
fn receiver_stopped<T>(_: T) -> CoreError {
    CoreError::network("the receiving device stopped")
}

pub(in crate::transfer) fn not_saved() -> CoreError {
    CoreError::storage("the receiving device couldn't save it")
}

/// What the receiver's last reply says of a send of `offered` items.
pub(in crate::transfer) fn ended(last: Reply, offered: usize) -> Ended {
    match last {
        Reply::Done => Ok(End::Done),
        // Saved whole after all, if under another name.
        Reply::Failed { items, .. } if all_saved(offered, &items) => Ok(End::Done),
        Reply::Failed { items, reason } if items.iter().any(|i| i.saved) => {
            let error = match reason.as_str() {
                RECEIVER_CANCELLED | SENDER_CANCELLED => CoreError::Cancelled,
                _ => not_saved(),
            };
            Err(End::Partial(error, items))
        }
        // They stopped it on purpose: a "no", which the Outbox doesn't retry.
        Reply::Failed { reason, .. } if reason == RECEIVER_CANCELLED => Ok(End::Declined),
        Reply::Failed { reason, .. } if reason == SENDER_CANCELLED => Err(End::Cancelled),
        Reply::Failed { reason, .. } if reason == NOT_SAVED => Err(not_saved().into()),
        other => Err(receiver_stopped(other).into()),
    }
}

/// Whether the receiver reports every one of `offered` items saved.
fn all_saved(offered: usize, reports: &[ItemEnd]) -> bool {
    let tally = tally_items(offered as u32, &all(offered), reports);
    tally.delivered == tally.total
}

/// What a streamed receive may still take: the total the sender offered.
struct Budget(u64);

impl Budget {
    fn new(offered: u64) -> Self {
        Self(offered)
    }

    /// Spends `n` bytes, or refuses when the sender goes past its offer.
    fn take(&mut self, n: u64) -> Result<()> {
        self.0 = self
            .0
            .checked_sub(n)
            .ok_or_else(|| CoreError::network("the sender sent more than it offered"))?;
        Ok(())
    }
}

/// Runs a closure when dropped.
/// What a holder made of a hand-off (ADR 0013).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandOff {
    Held,
    Full,
    Refused,
}

/// What a sender asks of a holder beside the send itself (ADR 0013).
#[derive(Debug, Clone, Default)]
pub(crate) struct HoldAsk {
    /// The recipient's other devices, which may collect it (decision 8).
    pub(crate) also: Vec<String>,
    /// The recipient's push ID, for the sender's or recipient's own holders.
    pub(crate) push: Option<String>,
    /// Kept beside a direct offer still waiting for its answer.
    pub(crate) standby: bool,
}

/// How long a sender waits for a holder to take or refuse a hold request; it
/// answers at once, so a longer wait is a stalled connection (#164).
const HOLD_ANSWER: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_secs(15)
};

/// Holding (ADR 0013): the three legs a held send travels.
impl Inner {
    /// Asks `holder` to hold sealed `content` for `for_device`; it pulls the
    /// ciphertext from here while this waits, and `copied` hears how much it
    /// has (newer holders say).
    pub(crate) async fn hand_off(
        self: &std::sync::Arc<Self>,
        holder: EndpointId,
        content: &Content,
        for_device: EndpointId,
        ask: HoldAsk,
        copied: impl Fn(u64),
    ) -> Result<HandOff> {
        let sealed = content
            .sealed
            .clone()
            .ok_or_else(|| CoreError::invalid("only a sealed send can be held"))?;
        let held = (content.root, content.total, sealed);
        self.hold_at(holder, held, for_device, ask, copied).await
    }

    /// [`Self::hand_off`] of the sealed send at `root` of `size` bytes, which
    /// a holder also uses to copy a send it keeps to another holder (#322).
    pub(crate) async fn hold_at(
        self: &std::sync::Arc<Self>,
        holder: EndpointId,
        (root, size, sealed): (Hash, u64, crate::seal::Sealed),
        for_device: EndpointId,
        ask: HoldAsk,
        copied: impl Fn(u64),
    ) -> Result<HandOff> {
        let guests = self.node.guests.clone();
        guests.invite(root, holder);
        let _revoke = Defer(Some(move || guests.revoke(root, holder)));
        // One not known to be online (the recipient's own) gets the short dial,
        // so the next holder isn't kept waiting (#416).
        let online = (self.contacts.get(&ContactId(holder.to_string()))).is_some_and(|c| c.online);
        let dial = if online { Dial::Standard } else { Dial::Quick };
        // A holder coming back and this device dial each other and keep one
        // link: a hold on the other goes again on the link kept (#463).
        let (sealed, ask, copied) = (&sealed, &ask, &copied);
        (self.on_link(holder, dial, |conn| async move {
            self.hold_on(
                conn,
                (root, size, sealed.clone()),
                for_device,
                ask.clone(),
                copied,
            )
            .await
        }))
        .await
    }

    /// [`Self::hold_at`] on `conn`.
    async fn hold_on(
        &self,
        conn: Connection,
        (root, size, sealed): (Hash, u64, crate::seal::Sealed),
        for_device: EndpointId,
        ask: HoldAsk,
        copied: impl Fn(u64),
    ) -> Result<HandOff> {
        let holder = conn.remote_id();
        let (mut send, mut recv) = timeout(HOLD_ANSWER, conn.open_bi())
            .await
            .map_err(|_| CoreError::network("the holder didn't answer"))?
            .map_err(receiver_stopped)?;
        let hold = Request::Hold(HoldMsg {
            root: root.to_string(),
            for_device: for_device.to_string(),
            size,
            sealed: Box::new(sealed),
            addr: self.node.endpoint.addr(),
            also: ask.also,
            push: ask.push,
            standby: ask.standby,
            progress: true,
        });
        wire::write(&mut send, &hold).await?;
        match wire::read_within(&mut recv, HOLD_ANSWER)
            .await
            .map_err(receiver_stopped)?
        {
            Reply::Accepted => self.node.guests.refresh(root, holder),
            Reply::Failed { .. } => return Ok(HandOff::Full),
            _ => return Ok(HandOff::Refused),
        }
        // A dead holder still ends the read through the connection's idle timeout.
        loop {
            match wire::read_within(&mut recv, SAVE_WAIT)
                .await
                .map_err(receiver_stopped)?
            {
                Reply::Progress { done } => copied(done),
                Reply::Done => return Ok(HandOff::Held),
                other => return Err(receiver_stopped(other)),
            }
        }
    }

    /// The holder's side: pulls the ciphertext at `root` from its sender,
    /// held as the send `(id, for_device)`, after checking it is the size
    /// admitted, and tells the sender how much it has on `send` when it
    /// reads that.
    pub(crate) async fn pull_held(
        &self,
        from: EndpointId,
        addr: EndpointAddr,
        root: Hash,
        size: u64,
        (id, for_device): (&str, &str),
        mut send: Option<&mut SendStream>,
    ) -> Result<()> {
        let conn = self.blob_conn(Some((from, addr))).await?;
        let blobs = &self.node.blobs;
        // The listing's temp tag guards it until the held tag below takes over.
        let (files, _listing) = self.fetch_files(blobs.serving(), &conn, root).await?;
        if files.iter().map(|(_, s)| *s).sum::<u64>() != size {
            return Err(CoreError::invalid("the send isn't the size it said"));
        }
        blobs.hold(id, for_device, root).await?;
        let content = HashAndFormat::hash_seq(root);
        let mut progress = blobs.serving().remote().fetch(conn, content).stream();
        let mut last = Instant::now();
        while let Some(item) = within(progress.next()).await? {
            match item {
                iroh_blobs::api::remote::GetProgressItem::Progress(done) => {
                    if let Some(send) = send.as_deref_mut()
                        && last.elapsed() >= PROGRESS_EVERY
                    {
                        last = Instant::now();
                        // A lost one costs nothing: the end still comes.
                        let _ = wire::write(send, &Reply::Progress { done }).await;
                    }
                }
                iroh_blobs::api::remote::GetProgressItem::Done(_) => return Ok(()),
                iroh_blobs::api::remote::GetProgressItem::Error(_) => break,
            }
        }
        Err(CoreError::network("the download stopped"))
    }

    /// The holder offers a held send for `held_for` to its recipient and
    /// follows it to the end, with the recipient's receipt when it is
    /// delivered (#321); an error means try again later. A cancel from its
    /// sender during the download stops the recipient.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn offer_held(
        &self,
        conn: Connection,
        root: Hash,
        size: u64,
        header: crate::seal::Sealed,
        held_for: &str,
        for_device: Option<String>,
        withdraw: impl Future<Output = Withdrawn>,
    ) -> Result<(HeldOutcome, Option<wire::Receipt>)> {
        let peer = conn.remote_id();
        let guests = self.node.guests.clone();
        guests.invite(root, peer);
        let serving = Defer(Some(move || guests.revoke(root, peer)));
        // A cancel ends the record that keeps the data: kept here until the
        // recipient heard of it.
        let content = HashAndFormat::hash_seq(root);
        let _data = (self.node.blobs.serving().tags().temp_tag(content))
            .await
            .map_err(CoreError::storage)?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(receiver_stopped)?;
        let offer = Request::Offer(OfferMsg {
            transfer: TransferId::random(),
            items: Vec::new(),
            root: root.to_string(),
            addr: self.node.endpoint.addr(),
            profile: None,
            sealed: Some(Box::new(header)),
            held: true,
            for_device,
            drop_folder: None,
            request: None,
            person: false,
            // v0.10.0 holders (tests: `older`) ask for no receipt.
            receipt: self.signs_receipts(),
            delivery: None,
        });
        wire::write(&mut send, &offer).await?;
        let answer = tokio::select! {
            a = wire::read_within(&mut recv, ANSWER_WAIT) => a.map_err(receiver_stopped)?,
            why = withdraw => {
                // Ends the recipient's prompt; "done" tells it the send was
                // delivered. A cancelled one just ends: nothing was delivered.
                if why == Withdrawn::Delivered {
                    let _ = wire::write(&mut send, &Reply::Done).await;
                }
                let _ = send.finish();
                return Err(CoreError::network("offer withdrawn"));
            }
        };
        // It already has this send, from another holder (decision 7): its
        // receipt, then "done".
        let (answer, mut receipt) = match answer {
            Reply::Receipt(r) => {
                let next = wire::read(&mut recv).await.map_err(receiver_stopped)?;
                (next, Some(r))
            }
            other => (other, None),
        };
        match answer {
            Reply::Accepted => self.node.guests.refresh(root, peer),
            // shortcut: any refusal ends the held send, a busy receiver's too;
            // tell "no" apart from "not now" if that shows up.
            Reply::Refused => return Ok((HeldOutcome::Declined, None)),
            Reply::Done => return Ok((HeldOutcome::Delivered, receipt)),
            // Holders from before this read it as "try later", until it expires.
            Reply::Failed { reason, .. } if reason == SEALED_OUTDATED => {
                return Ok((HeldOutcome::Outdated, None));
            }
            other => return Err(receiver_stopped(other)),
        }
        let mut wait = ANSWER_WAIT;
        let id = root.to_string();
        // A cancel ends the held record, which says so with `Held`.
        let mut events = self.events.subscribe();
        let cancelled = async {
            while !self.held.take_cancelled(&id, held_for) {
                if let Err(tokio::sync::broadcast::error::RecvError::Closed) = events.recv().await {
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::pin!(cancelled);
        let mut replies = Replies {
            recv,
            serving: Some(serving),
            told: None,
        };
        loop {
            let reply = replies.next(&mut send, wait, &mut cancelled).await;
            match reply.map_err(receiver_stopped)? {
                Reply::Progress { done } if done >= size => wait = SAVE_WAIT,
                Reply::Progress { .. } => {}
                Reply::Receipt(r) => receipt = Some(r),
                Reply::Done => return Ok((HeldOutcome::Delivered, receipt)),
                Reply::Failed { reason, .. } if reason == RECEIVER_CANCELLED => {
                    return Ok((HeldOutcome::Declined, None));
                }
                other => return Err(receiver_stopped(other)),
            }
        }
    }
}

/// Why a holder takes back a held offer still waiting for its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Withdrawn {
    /// Delivered elsewhere, by another holder.
    Delivered,
    /// Its sender cancelled it.
    Cancelled,
    /// The device it is for came online, and is offered it instead.
    TargetBack,
}

struct Defer<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for Defer<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sender_that_overruns_its_offer_is_refused() {
        let mut budget = Budget::new(10);
        budget.take(6).unwrap();
        budget.take(4).unwrap();
        assert!(budget.take(1).is_err(), "one byte over the offered total");
        let mut budget = Budget::new(10);
        assert!(budget.take(u64::MAX).is_err(), "no overflow");
    }
}
