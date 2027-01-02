//! The iroh-blobs adapter for link shares and `sendme` tickets. Link shares
//! serve from a throwaway endpoint so the device key stays out of tickets.
//! Receives fetch a collection into the store or straight into the host's sink.

use std::collections::HashSet;
use std::time::Duration;

use bao_tree::io::BaoContentItem;
use iroh::endpoint::Connection;
use iroh::protocol::Router;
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

use super::{End, Ended, Race, Reporter, Step, cancelled};
use crate::ContactId;
use crate::Inner;
use crate::blobs::{Blobs, Lease, Partial, fits_listing};
use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::net;
use crate::text::safe_relative_path;
use crate::transfer::kept::StreamedReceive;
use crate::transfer::{
    CONNECT_TIMEOUT, Consent, Content, Fetch, ItemSummary, LINK_PREFIX, Landing, Listing,
    MAX_LISTING, MAX_META, OfferAnswer, PROGRESS_EVERY, RESUME_FROM, ReceiveSink, Recipient, Room,
    TransferId, UNWRITTEN, folder_names, top_level,
};
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt, ChunkRangesSeq, GetRequest};

/// How long a send to a person waits for its other offers to be withdrawn.
const WITHDRAW_WAIT: Duration = Duration::from_secs(3);

/// How long a fetch waits for the peer's next bytes (#483): QUIC keep-alives
/// hold a connection open while a peer sends nothing.
const STALL: Duration = Duration::from_secs(60);
#[cfg(test)]
thread_local! {
    /// A test's own [`STALL`] for the fetches it awaits itself.
    pub(crate) static TEST_STALL: std::cell::Cell<Duration> =
        const { std::cell::Cell::new(STALL) };
}

fn stall() -> Duration {
    #[cfg(test)]
    return TEST_STALL.get();
    #[cfg(not(test))]
    STALL
}

/// Waits for `next` from the peer, failing once [`STALL`] passes without it.
async fn within<T>(next: impl Future<Output = T>) -> Result<T> {
    timeout(stall(), next)
        .await
        .map_err(|_| CoreError::network("the sender stopped sending"))
}

/// Links and bare tickets both require a collection with a verified listing.
pub(in crate::transfer) fn collection_ticket(raw: &str) -> Result<BlobTicket> {
    let invalid = || CoreError::invalid("this isn't a Waft link, a ticket or a Wormhole code");
    let ticket: BlobTicket = raw.parse().map_err(|_| invalid())?;
    if ticket.format() != BlobFormat::HashSeq {
        return Err(invalid());
    }
    Ok(ticket)
}

impl Inner {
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
                    // Without a winner, a person who was asked and didn't
                    // answer says most, so the Outbox doesn't ask again (#773),
                    // then a failure; an unreachable
                    // device next, so the Outbox keeps the send for it, over a
                    // busy device's refusal.
                    let rank = |e: &Ended| match e {
                        Err(End::Failed(CoreError::NoAnswer)) => 3,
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

    /// Reports each new route `conn` takes until the returned handle drops.
    fn follow_route(&self, conn: Connection, report: Reporter) -> AbortOnDropHandle<()> {
        let endpoint = self.node.endpoint.clone();
        let mut last = None;
        AbortOnDropHandle::new(n0_future::task::spawn(async move {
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
        // A browser has no direct ones: `dialable_addr` does all its waiting.
        if !cfg!(target_family = "wasm") {
            net::wait_for_relay(&endpoint).await;
        }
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

    pub(in crate::transfer) async fn receive_collection(
        self: &std::sync::Arc<Self>,
        ticket: BlobTicket,
        sink: ReceiveSink,
    ) -> Result<TransferId> {
        let endpoint = net::ephemeral_endpoint().await?;
        let conn = timeout(
            CONNECT_TIMEOUT,
            endpoint.connect(ticket.addr().clone(), iroh_blobs::ALPN),
        )
        .await
        .map_err(|_| CoreError::network("the sender didn't answer"))?
        .map_err(CoreError::network)?;
        let (items, folders, total, listing) = self.fetch_listing(&conn, ticket.hash()).await?;
        let receive = self.begin_receive(Recipient::Link, items, folders)?;
        let id = receive.id.clone();
        let (inner, task_id) = (self.clone(), id.clone());
        n0_future::task::spawn(async move {
            let (inner, id) = (&inner, &task_id);
            let carry = |sink: OfferAnswer, cancel| async move {
                let Ok(sink) = sink else {
                    return End::Cancelled;
                };
                let fetch = Fetch {
                    id,
                    from: Recipient::Link,
                    root: ticket.hash(),
                    listing,
                    total,
                    conn,
                    sink,
                };
                let end = inner.receive_blobs(fetch, &cancel).await;
                endpoint.close().await;
                end
            };
            let given = Consent::Given(sink);
            let gone = std::future::pending::<()>();
            inner
                .transfers
                .run_receive(receive, given, gone, carry)
                .await;
        });
        Ok(id)
    }

    /// The items of a shared collection and their total size, read from what
    /// the sender proves (sizes are verified), fetching only the metadata.
    /// Items are the top-level names, so a sent folder is one item; the names
    /// that are folders come too.
    async fn fetch_listing(
        &self,
        conn: &Connection,
        root: Hash,
    ) -> Result<(Vec<ItemSummary>, HashSet<String>, u64, Listing)> {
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
    ) -> Result<(Vec<(String, u64)>, Listing)> {
        let unusable = || CoreError::invalid("this share's list of files is unusable");
        // Tagged before it arrives, so no GC falls between fetching and using it.
        let tag = store
            .tags()
            .temp_tag(HashAndFormat::hash_seq(root))
            .await
            .map_err(CoreError::storage)?;
        // One request on the root (a link only opens requests for its root):
        // the hash sequence and the names whole, then each file's last chunk,
        // which proves its size and, for a small file, is the whole file.
        let request = GetRequest::new(
            root,
            ChunkRangesSeq::from_ranges_infinite([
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
        let mut listing = Listing {
            _tag: tag,
            whole: Vec::with_capacity(sizes.capacity()),
        };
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
            let mut whole = fits_listing(size, kept).then(|| Vec::with_capacity(size as usize));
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
            let whole = whole.filter(|d| d.len() as u64 == size);
            listing.whole.push(whole.is_some());
            if let Some(data) = whole {
                kept += size;
                small.push(data);
            }
            sizes.push(size);
        };
        within(closing.next()).await?.map_err(CoreError::network)?;
        // Verified as they streamed; the listing's tag keeps them all.
        let small = small.into_iter().map(bytes::Bytes::from);
        let listed: Vec<_> = [seq_bytes, names.into()].into_iter().chain(small).collect();
        let hashes: Vec<_> = listed.iter().map(Hash::new).collect();
        let _planning = self.node.blobs.disown(&hashes).await?;
        for data in listed {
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

    /// Check carried files before saving. After damage, plan once more with
    /// the bad entries gone and any intervening receives taken into account.
    pub(in crate::transfer) async fn fetch_blobs(
        &self,
        fetch: &Fetch<'_>,
        lease: &Lease,
        partial: &Partial,
        report: &Reporter,
    ) -> Result<Room> {
        let blobs = &self.node.blobs;
        let keep = fetch.total >= RESUME_FROM;
        let plan = || wanted(blobs, lease, partial, fetch.root, keep);
        let (request, local, carried) = plan().await?;
        let room = self.fetch_once(fetch, request, local, report).await?;
        if carried.is_empty() || blobs.drop_damaged(carried.clone()).await? {
            return Ok(room);
        }
        drop(room);
        let (request, local, _) = plan().await?;
        let room = self.fetch_once(fetch, request, local, report).await?;
        match blobs.drop_damaged(carried).await? {
            true => Ok(room),
            false => Err(CoreError::storage(UNWRITTEN)),
        }
    }

    async fn fetch_once(
        &self,
        fetch: &Fetch<'_>,
        request: GetRequest,
        local: u64,
        report: &Reporter,
    ) -> Result<Room> {
        let store = self.node.blobs.inbox();
        let conn = fetch.conn.clone();
        report.report(Step::Transferring);
        let _route = self.follow_route(conn.clone(), report.clone());
        let missing = fetch.total.saturating_sub(local);
        let mut room = self.check_room(&fetch.sink, missing, fetch.total, false)?;
        // A resumed download says at once what it already has.
        if local > 0 {
            report.report(Step::Progress {
                done: local,
                total: fetch.total,
            });
        }
        let mut progress = store.remote().execute_get(conn, request).stream();
        let mut last = Instant::now();
        while let Some(item) = within(progress.next()).await? {
            match item {
                iroh_blobs::api::remote::GetProgressItem::Progress(n) => {
                    #[cfg(test)]
                    if n > 0 && (self.cut_download).swap(false, std::sync::atomic::Ordering::SeqCst)
                    {
                        return Err(CoreError::network("cut off"));
                    }
                    room.left(missing.saturating_sub(n));
                    if last.elapsed() < PROGRESS_EVERY {
                        continue;
                    }
                    last = Instant::now();
                    report.report(Step::Progress {
                        done: local + n,
                        total: fetch.total,
                    });
                }
                iroh_blobs::api::remote::GetProgressItem::Done(_) => break,
                iroh_blobs::api::remote::GetProgressItem::Error(e) if unwritten(&e) => {
                    log::warn!("a download couldn't be written: {e}");
                    return Err(CoreError::storage(UNWRITTEN));
                }
                // The error can quote the sender's reason for closing.
                iroh_blobs::api::remote::GetProgressItem::Error(_) => {
                    return Err(CoreError::network("the download stopped"));
                }
            }
        }
        room.left(0);
        report.report(Step::Progress {
            done: fetch.total,
            total: fetch.total,
        });
        Ok(room)
    }

    /// Streams a collection's files from the sender into `into`, each under
    /// the name given with its hash, in one request on the root so a link
    /// share still opens it, holding at most one chunk. Files an earlier try
    /// saved are skipped and the one it cut off carries on from its part. A
    /// part that turns out damaged is fetched again from its start. Returns
    /// what each written file's `close` gave.
    pub(in crate::transfer) async fn stream_blobs(
        &self,
        fetch: &Fetch<'_>,
        landing: Landing<'_>,
        into: &mut StreamedReceive<'_>,
        report: &Reporter,
    ) -> Result<Vec<Option<String>>> {
        loop {
            let ended = self.stream_once(fetch, &landing, into, report).await;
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
    ) -> Result<Vec<Option<String>>> {
        let Landing { files, landed, .. } = landing;
        let conn = fetch.conn.clone();
        report.report(Step::Transferring);
        let _route = self.follow_route(conn.clone(), report.clone());
        let (first, mut done) = into.saved();
        // The cut-off file is reopened first: what it holds decides what to ask for.
        let from = match first < files.len() {
            true => into.reopen(files[first].0.clone()).await?,
            false => None,
        };
        // Child 0 is the list of names (already here); the files follow it.
        let mut request = GetRequest::builder()
            .root(ChunkRanges::empty())
            .next(ChunkRanges::empty());
        for index in 0..files.len() {
            request = request.next(match (index.cmp(&first), from) {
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
            report.report(Step::Progress {
                done,
                total: fetch.total,
            });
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
                                report.report(Step::Progress {
                                    done,
                                    total: fetch.total,
                                });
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
            let replace = landing.reserved.replaces(name);
            saved.push(into.close(index, done, replace).await?);
            landed.add(index);
            drop(publishing);
            next = match end.next() {
                EndBlobNext::MoreChildren(child) => ConnectedNext::StartChild(child),
                EndBlobNext::Closing(closing) => break closing,
            };
        };
        // Every file is in place: a sender gone by now doesn't undo that.
        let _ = within(closing.next()).await;
        report.report(Step::Progress {
            done: fetch.total,
            total: fetch.total,
        });
        Ok(saved)
    }
}

/// Plan from one snapshot. A new link skips only what its listing brought.
async fn wanted(
    blobs: &Blobs,
    lease: &Lease,
    partial: &Partial,
    root: Hash,
    keep: bool,
) -> Result<(GetRequest, u64, Vec<Hash>)> {
    let mut kept = blobs.planning_partial().await;
    let mut files = Vec::with_capacity(lease.children().len());
    let (mut fetched, mut carried) = (Vec::new(), Vec::new());
    let mut local = 0;
    for (&hash, listed) in lease.children().iter().zip(partial.listed()) {
        let has = blobs
            .inbox()
            .observe(hash)
            .await
            .map_err(CoreError::storage)?;
        let listed = listed && has.is_complete();
        if listed {
            local += has.size();
        } else {
            fetched.push(hash);
            if !has.ranges.is_empty() {
                carried.push(hash);
            }
        }
        files.push((listed, has));
    }
    let flags = (!carried.is_empty(), keep);
    let own = partial.prepare(&mut kept, lease, &fetched, flags).await?;
    // The root and names came with the listing.
    let mut ranges = vec![ChunkRanges::empty(), ChunkRanges::empty()];
    for (listed, has) in files {
        ranges.push(if listed {
            ChunkRanges::empty()
        } else if own {
            local += has.total_bytes();
            ChunkRanges::all().difference(&has.ranges)
        } else {
            ChunkRanges::all()
        });
    }
    // Even a complete download asks for names so its sender hears it was taken.
    if ranges.iter().all(|range| range.is_empty()) {
        ranges[1] = ChunkRanges::last_chunk();
    }
    let request = GetRequest::new(root, ChunkRangesSeq::from_ranges(ranges));
    Ok((request, local, carried))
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

pub(in crate::transfer) fn not_saved() -> CoreError {
    CoreError::storage("the receiving device couldn't save it")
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
    /// Absolute deadline for this send, including any further copies.
    pub(crate) expires_at_ms: Option<u64>,
    /// The recipient's other devices, which may collect it (decision 8).
    pub(crate) also: Vec<String>,
    /// The recipient's push ID, for the sender's or recipient's own holders.
    pub(crate) push: Option<String>,
    /// Kept beside a direct offer still waiting for its answer.
    pub(crate) standby: bool,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blobs::{KEEP_BEFORE_CONSENT, SMALL_FILE};
    use iroh_blobs::api::TempTag;

    /// Takes `data` in as LocalSend and Wormhole do.
    async fn take_in(blobs: &Blobs, data: Vec<u8>) -> TempTag {
        let (chunks, rx) = tokio::sync::mpsc::channel(1);
        chunks.send(Ok(data.into())).await.unwrap();
        drop(chunks);
        blobs.take_in(rx).await.unwrap()
    }

    async fn link_partial(blobs: &Blobs, link: u8, files: &[Hash]) -> (GetRequest, u64) {
        let collection: Collection = files
            .iter()
            .enumerate()
            .map(|(i, hash)| (i.to_string(), *hash))
            .collect();
        let tag = collection.store(blobs.inbox()).await.unwrap();
        let root = tag.hash();
        let mut lease = blobs.receive_lease();
        lease.add_seq(tag, files.iter().copied());
        // Simulate the listing that precedes a download.
        let mut listed = Vec::new();
        let mut kept = 0;
        for &hash in files {
            let has = blobs.inbox().observe(hash).await.unwrap();
            let whole = has.is_complete() && fits_listing(has.size(), kept);
            listed.push(whole);
            if whole {
                kept += has.size();
            }
        }
        let partial = blobs.partial(Hash::new([link]), root).with_listing(&listed);
        let (request, local, _) = wanted(blobs, &lease, &partial, root, true).await.unwrap();
        (request, local)
    }

    #[tokio::test]
    async fn link_partial_cannot_claim_a_file_it_never_reached() {
        let blobs = Blobs::in_memory(false, None);
        let first = vec![1; 2048];
        let second = vec![2; 2048];
        let folder = [Hash::new(&first), Hash::new(&second)];
        let other = link_partial(&blobs, 3, &[Hash::new(b"unrelated")]).await.0;
        let (whole, _) = link_partial(&blobs, 1, &folder).await;
        let _first = blobs.inbox().add_bytes(first).temp_tag().await.unwrap();
        let (rest, have) = link_partial(&blobs, 1, &folder).await;
        assert_eq!(have, 2048);
        assert_ne!(rest, whole);
        link_partial(&blobs, 2, &folder[1..]).await;
        let _second = blobs.inbox().add_bytes(second).temp_tag().await.unwrap();
        assert_eq!(link_partial(&blobs, 1, &folder).await, (whole, 0));
        assert_eq!(
            blobs.partials().await,
            [HashAndFormat::hash_seq(other.hash)]
        );
    }

    #[tokio::test]
    async fn link_partial_lets_go_of_a_file_that_came_another_way() {
        let blobs = Blobs::in_memory(false, None);
        let (first, second) = (vec![1; 2048], vec![2; 2048]);
        let folder = [Hash::new(&first), Hash::new(&second)];
        let (whole, _) = link_partial(&blobs, 1, &folder).await;
        let _first = blobs.inbox().add_bytes(first).temp_tag().await.unwrap();
        drop(take_in(&blobs, vec![3; 2048]).await);
        assert_eq!(link_partial(&blobs, 1, &folder).await.1, 2048);
        let _second = take_in(&blobs, second).await;
        assert_eq!(link_partial(&blobs, 1, &folder).await, (whole, 0));
        assert!(blobs.partials().await.is_empty());
    }

    #[tokio::test]
    async fn link_partial_cannot_see_an_import_while_planning() {
        let blobs = Blobs::in_memory(false, None);
        let data = vec![7; 2048];
        let hash = Hash::new(&data);
        link_partial(&blobs, 1, &[hash]).await;
        let planning = blobs.planning_partial().await;
        let adding = take_in(&blobs, data);
        tokio::pin!(adding);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut adding)
                .await
                .is_err()
        );
        assert!(!blobs.inbox().blobs().has(hash).await.unwrap());
        drop(planning);
        assert_eq!(adding.await.hash(), hash);
        assert!(blobs.partials().await.is_empty());
    }

    #[tokio::test]
    async fn link_partial_remembers_the_listing_after_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Blobs::open(Some(dir.path().to_owned()), None);
        let blobs = open().await.unwrap();
        let tiny = vec![9; SMALL_FILE as usize];
        let first = take_in(&blobs, tiny.clone()).await.hash();
        let big = vec![1; 2048];
        let folder = [first, Hash::new(&big)];
        link_partial(&blobs, 1, &folder).await;
        drop(blobs.inbox().add_bytes(big).temp_tag().await.unwrap());
        let retiring = blobs.retiring();
        retiring.add(first);
        retiring.finish().await;
        blobs.shutdown().await;
        drop(blobs);
        let blobs = open().await.unwrap();
        // A retry checks ownership before it writes the listing back.
        drop(blobs.disown(&[first]).await.unwrap());
        let _first = blobs.inbox().add_bytes(tiny).temp_tag().await.unwrap();
        assert_eq!(link_partial(&blobs, 1, &folder).await.1, SMALL_FILE + 2048);
        blobs.shutdown().await;
    }

    #[tokio::test]
    async fn link_partial_keeps_the_listing_limit_after_a_save() {
        let blobs = Blobs::in_memory(false, None);
        let first = take_in(&blobs, vec![9; SMALL_FILE as usize]).await.hash();
        let mut folder = vec![first; (KEEP_BEFORE_CONSENT / SMALL_FILE) as usize];
        folder.push(Hash::new([2]));
        link_partial(&blobs, 1, &folder).await;
        let retiring = blobs.retiring();
        retiring.add(first);
        retiring.finish().await;
        let _extra = take_in(&blobs, vec![2]).await;
        assert!(blobs.partials().await.is_empty());
    }

    #[tokio::test]
    async fn link_partial_outlives_a_tiny_file_that_others_share() {
        let blobs = Blobs::in_memory(false, None);
        let tiny = take_in(&blobs, vec![9; 10]).await.hash();
        let big = vec![1; 2048];
        let folder = [tiny, Hash::new(&big)];
        link_partial(&blobs, 1, &folder).await;
        let _big = blobs.inbox().add_bytes(big).temp_tag().await.unwrap();
        // From another link, which is still at it, and by another way.
        link_partial(&blobs, 2, &[tiny, Hash::new(b"other")]).await;
        let mut writer = blobs.receive_lease();
        writer.add(take_in(&blobs, vec![9; 10]).await);
        assert_eq!(link_partial(&blobs, 1, &folder).await.1, 10 + 2048);
    }

    #[tokio::test]
    async fn link_partial_is_not_kept_with_one_store() {
        let blobs = Blobs::memory();
        let files = [Hash::new(vec![1; 2048])];
        let (whole, _) = link_partial(&blobs, 1, &files).await;
        assert!(blobs.partials().await.is_empty());
        let sent = blobs.serving().add_bytes(vec![1; 2048]);
        let _sent = sent.temp_tag().await.unwrap();
        assert_eq!(link_partial(&blobs, 1, &files).await, (whole, 0));
    }

    #[tokio::test]
    async fn link_partial_needs_the_same_link_and_no_other_writer() {
        let blobs = Blobs::in_memory(false, None);
        let data = vec![1; 2048];
        let files = [Hash::new(&data); 2];
        let (whole, _) = link_partial(&blobs, 1, &files).await;
        let file = blobs.inbox().add_bytes(data).temp_tag().await.unwrap();
        // Two names in one download are still one writer.
        let (done, have) = link_partial(&blobs, 1, &files).await;
        assert_eq!(have, 4096);
        assert!(is_download(&done));
        assert_eq!(link_partial(&blobs, 2, &files).await, (whole.clone(), 0));
        assert!(blobs.partials().await.is_empty());

        let mut writer = blobs.receive_lease();
        writer.add(file);
        blobs
            .partial(Hash::new([1]), whole.hash)
            .keep()
            .await
            .unwrap();
        assert_eq!(link_partial(&blobs, 1, &files).await, (whole, 0));
        assert!(blobs.partials().await.is_empty());
    }

    #[tokio::test]
    async fn link_partial_skips_only_small_files_that_fit_the_listing() {
        let blobs = Blobs::in_memory(false, None);
        let file = blobs
            .inbox()
            .add_bytes(vec![1; 1024])
            .temp_tag()
            .await
            .unwrap();
        let extra = blobs
            .inbox()
            .add_bytes(vec![2; 1])
            .temp_tag()
            .await
            .unwrap();
        let mut files = vec![file.hash(); (KEEP_BEFORE_CONSENT / SMALL_FILE) as usize];
        files.push(extra.hash());
        let (request, have) = link_partial(&blobs, 1, &files).await;
        assert_eq!(have, KEEP_BEFORE_CONSENT);
        assert_eq!(
            request.ranges.iter_non_empty_infinite().next(),
            Some((files.len() as u64 + 1, &ChunkRanges::all()))
        );
    }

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
