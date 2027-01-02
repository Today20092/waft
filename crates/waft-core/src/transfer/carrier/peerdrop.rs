//! The PeerDrop adapter (ADR 0022): files to and from apps that aren't Waft,
//! over the `peerdrop` library (`Today20092/peerdrop`). It speaks v2, and v1
//! to a peer that only has that. The library owns the protocol; this decides
//! who may send or fetch, and turns its reports into Transfer's.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};

use ::iroh::endpoint::Connection;
use ::iroh::protocol::{AcceptError, ProtocolHandler};
use ::iroh::{EndpointAddr, EndpointId};
use n0_future::boxed::BoxFuture;
use n0_future::time::timeout;
use peerdrop::link::{BadLink, Link, Mode};
use peerdrop::state::State;
use peerdrop::token::{Grant, Policy, Secret, Token};
use peerdrop::wire::{DeclineReason, FailReason, Item, ItemKind, ItemResult, Profile, Status};
use peerdrop::{
    Accepted, Answer, Canceller, Destination, Event, Events, FetchOptions, Host, Incoming, Intent,
    ItemWriter, Outgoing, ReceiveReport, SendEnd, SendOptions, SendReport, Session, Source,
    SourceReader, v2,
};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::{mpsc, oneshot, watch};

use super::iroh::not_saved;
use super::{End, Ended, Reporter, Step, cancelled, until_cancelled};
use crate::app_tokens::AppAccess;
use crate::error::{CoreError, Result};
use crate::nearby::peerdrop_id;
use crate::platform::{DeviceKind, FileSink, ItemData, lock};
use crate::settings::Discoverability;
use crate::transfer::content::SourceFile;
use crate::transfer::delivery::{DeliveryCheck, SentDelivery};
use crate::transfer::kept::{Claim, Kept};
use crate::transfer::sent_before::{Notes, Stamp};
use crate::transfer::target::Target;
use crate::transfer::{
    CONNECT_TIMEOUT, Consent, Content, Direction, ItemSource, ItemSummary, ItemTally, OfferSender,
    Receive, ReceiveSink, Recipient, RecipientResult, Room, TransferChange, TransferId,
    TransferOutcome, UNWRITTEN, cut_short, item_of_each, link_expired, numbered, stopped_short,
    top_level,
};
use crate::{Inner, net};

#[cfg(not(target_family = "wasm"))]
mod folder;
mod holding;
mod paused;
mod waft;

#[cfg(not(target_family = "wasm"))]
use folder::WaftFolder;

use paused::{Again, Attempt};

pub(crate) use paused::PausedReceives;
pub(crate) use waft::WAFT_EXPERIMENTS;

/// How Waft names itself to other apps.
pub(crate) const APP: &str = "Waft";

/// A PeerDrop device to dial, and what its link allows.
pub(in crate::transfer) struct Peer {
    addr: EndpointAddr,
    token: Option<Secret>,
    /// It speaks PeerDrop v2; else only v1.
    v2: bool,
}

impl Peer {
    pub(in crate::transfer) fn id(&self) -> EndpointId {
        self.addr.id
    }

    fn of(link: Link, v2: bool) -> Result<Self> {
        let damaged = || CoreError::invalid("that PeerDrop link is damaged");
        let mut addr = EndpointAddr::new(link.peer.parse().map_err(|_| damaged())?);
        for relay in &link.relays {
            addr = addr.with_relay_url(relay.parse().map_err(|_| damaged())?);
        }
        for ip in link.addrs {
            addr = addr.with_ip_addr(ip);
        }
        // shortcut: a v2 link's host names (`h=`) are left out, as Waft never
        // looks names up; resolve them once an app gives out such links.
        Ok(Self {
            addr,
            token: link.token,
            v2,
        })
    }
}

/// Whether `text` is a PeerDrop link, of either direction.
pub(in crate::transfer) fn is_link(text: &str) -> bool {
    text.trim().starts_with("peerdrop://")
}

/// A link of either version, and whether it is v2's.
fn parse_link(text: &str) -> Result<(Link, bool)> {
    let read = match Link::parse(text) {
        Err(BadLink::Version) => v2::link::parse(text).map(|link| (link, true)),
        read => read.map(|link| (link, false)),
    };
    read.map_err(|e| CoreError::invalid(e.to_string()))
}

/// Who the link to send to names.
pub(in crate::transfer) fn push_link(text: &str) -> Result<Peer> {
    match parse_link(text)? {
        (link, v2) if link.mode == Mode::Push => Peer::of(link, v2),
        _ => Err(CoreError::invalid("that link is to receive from")),
    }
}

/// A connection with a PeerDrop app, greeted, in the version they share.
enum Greeted {
    // Boxed: both are large, and far apart in size.
    V1(Box<Session>),
    V2(Box<v2::Session>),
}

impl Greeted {
    async fn send(
        self,
        items: Vec<Outgoing>,
        token: Option<&Secret>,
        options: SendOptions,
    ) -> std::result::Result<SendReport, peerdrop::Error> {
        match self {
            Self::V1(session) => (*session).send(items, token, options).await,
            Self::V2(session) => (*session).send(items, token, options).await,
        }
    }

    async fn check(&mut self, id: &str) -> std::result::Result<Answer, peerdrop::Error> {
        match self {
            Self::V1(session) => session.check(id).await,
            Self::V2(session) => session.check(id).await,
        }
    }

    fn close(self) {
        match self {
            Self::V1(session) => (*session).close(),
            Self::V2(session) => (*session).close(),
        }
    }
}

/// How this device shows itself to PeerDrop peers.
pub(crate) fn profile(inner: &Inner) -> Profile {
    use peerdrop::wire::DeviceKind as Kind;
    Profile {
        app: APP.into(),
        device_name: inner.device_name(),
        device_kind: match inner.platform.device_kind() {
            DeviceKind::Phone => Kind::Phone,
            DeviceKind::Tablet => Kind::Tablet,
            DeviceKind::Browser => Kind::Web,
            DeviceKind::Computer => Kind::Desktop,
        },
    }
}

// Sending

impl Inner {
    pub(in crate::transfer) fn peerdrop_nearby(&self, device_id: &str) -> Result<Peer> {
        let id = peerdrop_id(device_id).ok_or_else(|| CoreError::not_found("nearby device"))?;
        let (addr, v2) = match self.nearby.peerdrop_addr(device_id) {
            Some((addr, v2)) => (addr, v2),
            None => (EndpointAddr::new(net::parse_id(id)?), true),
        };
        Ok(Peer {
            addr,
            token: None,
            v2,
        })
    }

    async fn peerdrop_connect(&self, peer: &Peer) -> Result<Connection> {
        let options = ::iroh::endpoint::ConnectOptions::new()
            .with_transport_config(net::peerdrop_transport());
        let endpoint = &self.node.endpoint;
        let alpn = if peer.v2 { v2::ALPN } else { peerdrop::ALPN };
        let connecting = async {
            endpoint
                .connect_with_opts(peer.addr.clone(), alpn, options)
                .await
                .map_err(CoreError::network)?
                .await
                .map_err(CoreError::network)
        };
        timeout(CONNECT_TIMEOUT, connecting)
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))?
    }

    async fn peerdrop_session(&self, peer: &Peer) -> Result<(Greeted, Connection)> {
        let conn = self.peerdrop_connect(peer).await?;
        let (me, us) = (self.node.device_id(), profile(self));
        let greeted = if peer.v2 {
            let opened = v2::Session::open(conn.clone(), me, Some(&us)).await;
            Greeted::V2(Box::new(opened.map_err(error)?))
        } else {
            let mut session = Session::open(conn.clone(), me).await.map_err(error)?;
            session.greet(&us).await.map_err(error)?;
            Greeted::V1(Box::new(session))
        };
        Ok((greeted, conn))
    }

    /// Sends `content` to a PeerDrop app, streaming each file from where it is.
    pub(in crate::transfer) async fn send_peerdrop(
        self: &Arc<Self>,
        id: &TransferId,
        content: &Content,
        peer: Peer,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended {
        let files = match &content.files {
            Some(files) => files.clone(),
            None => {
                until_cancelled(cancel.clone(), async {
                    Ok(self.list_files(&content.sources).await?)
                })
                .await?
            }
        };
        let (outgoing, items, changed) = self.outgoing_for_send(id, files);
        loop {
            let (session, conn) = self.connect_in_view(&peer, cancel, report).await?;
            report.report(Step::Waiting);
            let canceller = Canceller::default();
            let options = SendOptions {
                // Its attempts share it, so a receiver never saves one twice.
                delivery_id: Some((content.delivery.clone()).unwrap_or_else(|| id.0.clone())),
                cancel: canceller.token(),
                events: events(report.clone(), content.total),
                ..SendOptions::default()
            };
            let sending = session.send(outgoing.clone(), peer.token.as_ref(), options);
            let (result, paused) = self
                .with_route(&conn, report, canceller, cancel, peer.v2, sending)
                .await;
            if paused
                && (matches!(&result, Err(peerdrop::Error::Paused))
                    || result
                        .as_ref()
                        .is_ok_and(|r| r.items.iter().any(|i| i.end == SendEnd::Paused)))
            {
                continue;
            }
            let ended = sent(&result.map_err(error)?.into(), &items, report);
            if changed.load(Ordering::SeqCst) && matches!(ended, Err(End::Failed(_))) {
                return Err(End::Failed(CoreError::invalid(
                    "a file changed while it was being sent — send it again",
                )));
            }
            return ended;
        }
    }

    async fn connect_in_view(
        &self,
        peer: &Peer,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended<(Greeted, Connection)> {
        until_cancelled(cancel.clone(), async {
            if peer.v2 {
                let _ = self.backgrounded.subscribe().wait_for(|away| !*away).await;
            }
            report.report(Step::Connecting);
            Ok(self.peerdrop_session(peer).await?)
        })
        .await
    }

    /// Runs `work` to its end, showing the route; a cancel is passed on, and
    /// what `work` then says still counts.
    async fn with_route<T>(
        &self,
        conn: &Connection,
        report: &Reporter,
        canceller: Canceller,
        cancel: &watch::Receiver<bool>,
        can_resume: bool,
        work: impl Future<Output = T>,
    ) -> (T, bool) {
        let route = net::watch_route(conn, &self.node.endpoint, |route| {
            report.report(Step::Route(route));
        });
        let mut cancel = cancel.clone();
        let mut work = std::pin::pin!(work);
        let mut route = std::pin::pin!(route);
        let (mut stopped, mut routed) = (false, false);
        let mut background = self.backgrounded.subscribe();
        let mut paused = false;
        loop {
            tokio::select! {
                done = &mut work => return (done, paused),
                _ = background.wait_for(|away| *away), if can_resume && !stopped && !paused => {
                    paused = true;
                    canceller.pause(v2::PauseReason::Backgrounded);
                }
                () = &mut route, if !routed => routed = true,
                () = cancelled(&mut cancel), if !stopped => {
                    stopped = true;
                    canceller.cancel();
                }
            }
        }
    }

    fn outgoing(self: &Arc<Self>, files: Vec<SourceFile>) -> Vec<Outgoing> {
        self.outgoing_checked(files).0
    }

    fn outgoing_for_send(
        self: &Arc<Self>,
        id: &TransferId,
        files: Vec<SourceFile>,
    ) -> (Vec<Outgoing>, Vec<u32>, Arc<AtomicBool>) {
        let items = item_of_each(files.iter().map(|f| f.name.as_str()));
        let (outgoing, changed) = self.outgoing_checked(files);
        self.history.remember_files(
            id,
            outgoing
                .iter()
                .zip(&items)
                .map(|(file, item)| (file.item.id.clone(), *item))
                .collect(),
        );
        (outgoing, items, changed)
    }

    fn outgoing_checked(
        self: &Arc<Self>,
        files: Vec<SourceFile>,
    ) -> (Vec<Outgoing>, Arc<AtomicBool>) {
        let changed = Arc::new(AtomicBool::new(false));
        let one = |file: SourceFile| {
            let (inner, source) = (Arc::downgrade(self), file.source);
            #[cfg(not(target_family = "wasm"))]
            let stamp = file.stamp.or_else(|| source_stamp(&source));
            let changed = changed.clone();
            Outgoing {
                item: Item {
                    id: item_id(&file.name),
                    kind: ItemKind::File,
                    path: Some(file.name),
                    size: file.size,
                    mime: None,
                    modified_ms: file.modified_ms,
                    ..Item::default()
                },
                source: Some(Source::new(move || {
                    let (inner, source, changed) = (inner.clone(), source.clone(), changed.clone());
                    #[cfg(not(target_family = "wasm"))]
                    let stamp = stamp;
                    Box::pin(async move {
                        #[cfg(not(target_family = "wasm"))]
                        {
                            read_checked(inner, source, stamp, changed).await
                        }
                        #[cfg(target_family = "wasm")]
                        {
                            let _ = changed;
                            read(inner, source).await
                        }
                    })
                })),
            }
        };
        (files.into_iter().map(one).collect(), changed)
    }

    /// Asks a PeerDrop app how the delivery `sent` ended there.
    pub(in crate::transfer) async fn check_peerdrop(
        &self,
        sent: &SentDelivery,
        peer: Peer,
    ) -> Result<(DeliveryCheck, Option<RecipientResult>)> {
        let (mut session, _conn) = self.peerdrop_session(&peer).await?;
        let answer = session.check(&sent.id).await;
        session.close();
        checked(sent, answer)
    }
}

/// What a device's answer to a delivery check says of `sent`.
fn checked(
    sent: &SentDelivery,
    answer: std::result::Result<Answer, peerdrop::Error>,
) -> Result<(DeliveryCheck, Option<RecipientResult>)> {
    let results = match answer {
        Ok(Answer::Ended(results)) => results,
        Ok(Answer::Active) => return Ok((DeliveryCheck::Saving, None)),
        Err(peerdrop::Error::Unsupported(_)) => {
            return Ok((DeliveryCheck::Unsupported, None));
        }
        // `Unknown`, and whatever a later version says.
        Ok(_) => return Ok((DeliveryCheck::Unknown, None)),
        Err(e) => return Err(error(e)),
    };
    // A retry may have offered a subset. Ignore the other files in the
    // delivery and require an explicit answer for every file in this offer.
    if !sent.offered.is_empty() {
        let mut by_id = HashMap::new();
        for result in results {
            if by_id.insert(result.id.clone(), result).is_some() {
                return Ok((DeliveryCheck::Unknown, None));
            }
        }
        let mut ends = Vec::new();
        let mut items = Vec::new();
        for (id, item) in &sent.offered {
            let Some(result) = by_id.get(id) else {
                return Ok((DeliveryCheck::Unknown, None));
            };
            ends.push(match (result.status, result.reason) {
                (Status::Saved, _) => SendEnd::Saved,
                (Status::Received, _) => SendEnd::Received,
                (Status::Failed, Some(reason)) => SendEnd::Failed(reason),
                _ => return Ok((DeliveryCheck::Unknown, None)),
            });
            items.push(*item);
        }
        let mut got = RecipientResult::from(tally(&ends, &items));
        if got.delivery == crate::Delivery::Delivered && ends.contains(&SendEnd::Received) {
            got.delivery = crate::Delivery::Received;
        }
        return Ok((DeliveryCheck::Settled, Some(got)));
    }
    // Older rows kept only a count, enough to recognize a complete success.
    if sent.files == 0 || results.len() < sent.files || !results.iter().all(ItemResult::arrived) {
        return Ok((DeliveryCheck::Unknown, None));
    }
    let saved = results.iter().all(|r| r.status == Status::Saved);
    let delivery = if saved {
        crate::Delivery::Delivered
    } else {
        crate::Delivery::Received
    };
    Ok((DeliveryCheck::Settled, Some(delivery.into())))
}

#[cfg(not(target_family = "wasm"))]
type FileStamp = (u64, Option<std::time::SystemTime>);

#[cfg(not(target_family = "wasm"))]
fn source_stamp(source: &ItemSource) -> Option<FileStamp> {
    let ItemSource::Path { path } = source else {
        return None;
    };
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

#[cfg(not(target_family = "wasm"))]
fn stamp_matches(path: &std::path::Path, stamp: Option<FileStamp>) -> bool {
    let Some((len, modified)) = stamp else {
        return true;
    };
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        // A file removed after offering fails as missing, not changed mid-send.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => return false,
    };
    meta.len() == len && meta.modified().ok() == modified
}

#[cfg(not(target_family = "wasm"))]
const SMALL_READ_LIMIT: u64 = 256 * 1024;

/// One extra byte detects growth without following a file being appended to.
#[cfg(not(target_family = "wasm"))]
fn read_small(reader: impl std::io::Read, expected: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::with_capacity(expected as usize + 1);
    reader.take(expected + 1).read_to_end(&mut buf)?;
    Ok(buf)
}

#[cfg(not(target_family = "wasm"))]
fn meta_matches(meta: &std::fs::Metadata, stamp: Option<FileStamp>) -> bool {
    let Some((len, modified)) = stamp else {
        return true;
    };
    meta.len() == len && meta.modified().ok() == modified
}

/// Opens what `source` holds, checking that a file on disk did not change while
/// it was being read.
#[cfg(not(target_family = "wasm"))]
async fn read_checked(
    inner: Weak<Inner>,
    source: ItemSource,
    stamp: Option<FileStamp>,
    changed: Arc<AtomicBool>,
) -> std::io::Result<SourceReader> {
    let other = std::io::Error::other::<CoreError>;
    let gone = || std::io::Error::other("Waft is closing");
    let inner = inner.upgrade().ok_or_else(gone)?;
    Ok(match inner.open_item(source).await.map_err(other)? {
        ItemData::Bytes(bytes) => Box::pin(std::io::Cursor::new(bytes)),
        ItemData::Chunks { chunks, .. } => Box::pin(Chunks {
            chunks,
            rest: bytes::Bytes::new(),
        }),
        ItemData::File(file) => Box::pin(tokio::fs::File::from_std(file)),
        ItemData::Path(path) => {
            // Small files: open, verify stamp, read whole, and re-verify in one
            // blocking call so thousands of small files avoid 3x pool hops each.
            if let Some((expected_len, _)) = stamp.filter(|(len, _)| *len <= SMALL_READ_LIMIT) {
                let bytes = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
                    let file = std::fs::File::open(&path)?;
                    let meta = file.metadata()?;
                    if !meta_matches(&meta, stamp) {
                        changed.store(true, Ordering::SeqCst);
                        return Err(std::io::Error::other("file changed"));
                    }
                    let buf = read_small(&file, expected_len)?;
                    let after = file.metadata()?;
                    if buf.len() as u64 != expected_len || !meta_matches(&after, stamp) {
                        changed.store(true, Ordering::SeqCst);
                        return Err(std::io::Error::other("file changed"));
                    }
                    Ok(buf)
                })
                .await
                .map_err(std::io::Error::other)??;
                return Ok(Box::pin(std::io::Cursor::new(bytes)));
            }
            if !stamp_matches(&path, stamp) {
                changed.store(true, Ordering::SeqCst);
                return Err(std::io::Error::other("file changed"));
            }
            let file = tokio::fs::File::open(&path).await?;
            Box::pin(CheckedFile {
                file,
                path,
                stamp,
                changed,
            })
        }
        _ => return Err(std::io::Error::other("not a file")),
    })
}

#[cfg(not(target_family = "wasm"))]
struct CheckedFile {
    file: tokio::fs::File,
    path: std::path::PathBuf,
    stamp: Option<FileStamp>,
    changed: Arc<AtomicBool>,
}

#[cfg(not(target_family = "wasm"))]
impl AsyncRead for CheckedFile {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        match Pin::new(&mut self.file).poll_read(cx, buf) {
            Poll::Ready(Ok(())) if buf.filled().len() == before => {
                if !stamp_matches(&self.path, self.stamp) {
                    self.changed.store(true, Ordering::SeqCst);
                    return Poll::Ready(Err(std::io::Error::other("file changed")));
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

/// Opens what `source` holds, from its start.
#[cfg(target_family = "wasm")]
async fn read(inner: Weak<Inner>, source: ItemSource) -> std::io::Result<SourceReader> {
    let other = std::io::Error::other::<CoreError>;
    let gone = || std::io::Error::other("Waft is closing");
    let inner = inner.upgrade().ok_or_else(gone)?;
    Ok(match inner.open_item(source).await.map_err(other)? {
        ItemData::Bytes(bytes) => Box::pin(std::io::Cursor::new(bytes)),
        ItemData::Chunks { chunks, .. } => Box::pin(Chunks {
            chunks,
            rest: bytes::Bytes::new(),
        }),
        _ => return Err(std::io::Error::other("not a file")),
    })
}

/// A file the platform hands over a piece at a time, as one reader.
struct Chunks {
    chunks: mpsc::Receiver<std::io::Result<Vec<u8>>>,
    rest: bytes::Bytes,
}

impl AsyncRead for Chunks {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        while self.rest.is_empty() {
            match self.chunks.poll_recv(cx) {
                Poll::Ready(Some(chunk)) => self.rest = chunk?.into(),
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
        let len = self.rest.len().min(buf.remaining());
        buf.put_slice(&self.rest.split_to(len));
        Poll::Ready(Ok(()))
    }
}

fn events(report: Reporter, total: u64) -> Events {
    events_after(report, total, 0)
}

/// The same, where an earlier attempt already saved files of `here` bytes.
fn events_after(report: Reporter, total: u64, here: u64) -> Events {
    let resumed = AtomicU64::new(here);
    Events::new(move |event| on_event(&report, total, &resumed, event))
}

fn on_event(report: &Reporter, total: u64, resumed: &AtomicU64, event: Event) {
    match event {
        Event::Accepted => report.report(Step::Transferring),
        Event::Resumed(offset) if offset > 0 => {
            let done = resumed.fetch_add(offset, Ordering::Relaxed) + offset;
            report.report(Step::Progress {
                done,
                total: total.max(done),
            });
        }
        Event::Progress { done, total: of } => {
            let base = resumed.load(Ordering::Relaxed);
            let done = base + done;
            if done == 0 {
                return;
            }
            let total = of.map(|t| base + t).unwrap_or(total).max(done);
            report.report(Step::Progress { done, total });
        }
        _ => {}
    }
}

/// A stored blob to send.
pub(super) fn blob_source(store: &iroh_blobs::api::Store, hash: iroh_blobs::Hash) -> Source {
    let store = store.clone();
    Source::new(move || {
        // Whole chunk groups: `blobs().reader` reads 1 KiB at a time, which
        // held a hand-off to about 5 MiB/s (#325). A short store ends the pipe
        // early and the item fails.
        #[cfg(not(target_family = "wasm"))]
        let reader = {
            use n0_future::StreamExt;
            use tokio::io::AsyncWriteExt;
            let (pipe, mut writer) = tokio::io::duplex(1024 * 1024);
            let chunks = crate::transfer::blob_bytes(&store, hash);
            n0_future::task::spawn(async move {
                let mut chunks = std::pin::pin!(chunks);
                while let Some(Ok(chunk)) = chunks.next().await {
                    if writer.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
            });
            pipe
        };
        // A browser blob reader is local to its task. Only the bounded pipe
        // crosses PeerDrop's Send boundary there.
        #[cfg(target_family = "wasm")]
        let reader = {
            let (pipe, mut writer) = tokio::io::duplex(64 * 1024);
            let mut reader = store.blobs().reader(hash);
            n0_future::task::spawn(async move {
                let _ = tokio::io::copy(&mut reader, &mut writer).await;
            });
            pipe
        };
        Box::pin(async move { Ok(Box::pin(reader) as SourceReader) })
    })
}

/// An item's id: a later attempt at only some of the files names them the same.
fn item_id(name: &str) -> String {
    blake3::hash(name.as_bytes()).to_hex()[..16].to_owned()
}

/// What a send's report says, as [`sent`] reads it. The library makes
/// reports, so tests make this instead.
struct Said {
    declined: Option<DeclineReason>,
    ends: Vec<SendEnd>,
    cancelled: bool,
    error: Option<peerdrop::Error>,
}

impl From<SendReport> for Said {
    fn from(report: SendReport) -> Self {
        Self {
            declined: report.declined,
            ends: report.items.iter().map(|i| i.end).collect(),
            cancelled: report.cancelled,
            error: report.error,
        }
    }
}

/// How a send ended, from what is known of each file. `items` is the item
/// each file belongs to.
fn sent(sent: &Said, items: &[u32], report: &Reporter) -> Ended {
    if let Some(reason) = sent.declined {
        return match reason {
            DeclineReason::UserDeclined => Ok(End::Declined),
            reason => Err(End::Failed(declined(reason))),
        };
    }
    // Neither the person nor their device said a word in time.
    if matches!(sent.error, Some(peerdrop::Error::Timeout)) && !report.accepted() {
        return Err(End::Failed(CoreError::NoAnswer));
    }
    let ends = &sent.ends;
    let items = tally(ends, items);
    if items.delivered == items.total {
        if ends.contains(&SendEnd::Received) {
            report.report(Step::ReceivedOnly);
        }
        return Ok(End::Done);
    }
    if items.skipped == items.total {
        return Ok(End::Declined);
    }
    let failed = ends.iter().find_map(|end| match end {
        SendEnd::Failed(reason) => Some(match reason {
            FailReason::NotReceived => CoreError::network("the files didn't all arrive"),
            FailReason::HashMismatch => CoreError::network("a file arrived damaged"),
            _ => not_saved(),
        }),
        _ => None,
    });
    let why = if sent.cancelled {
        CoreError::Cancelled
    } else if items.unconfirmed > 0 {
        CoreError::Unconfirmed
    } else if let Some(error) = failed {
        error
    } else if let Some(e) = &sent.error {
        error(e.clone())
    } else {
        CoreError::invalid("they took only some of the files")
    };
    if items.delivered + items.skipped > 0 || (sent.cancelled && items.unconfirmed > 0) {
        return Err(End::Tallied(why, items));
    }
    Err(match why {
        CoreError::Cancelled => End::Cancelled,
        why => End::Failed(why),
    })
}

/// Counts items: a folder is one, and ended as the worst of its files did.
fn tally(ends: &[SendEnd], items: &[u32]) -> ItemTally {
    let mut worst: Vec<Option<SendEnd>> = vec![None; items.iter().max().map_or(0, |i| i + 1) as _];
    let rank = |end: SendEnd| match end {
        SendEnd::Saved | SendEnd::Received => 0,
        SendEnd::Skipped => 1,
        // Waft never pauses a send, so a pause there is a stop.
        SendEnd::Cancelled | SendEnd::Paused => 2,
        SendEnd::Unconfirmed => 4,
        // `Failed`, `NotDelivered`, and whatever a later version says.
        _ => 3,
    };
    for (end, item) in ends.iter().zip(items) {
        let so_far = &mut worst[*item as usize];
        if so_far.is_none_or(|s| rank(*end) > rank(s)) {
            *so_far = Some(*end);
        }
    }
    let mut tally = ItemTally {
        total: worst.len() as u32,
        ..ItemTally::default()
    };
    for end in worst.into_iter().flatten() {
        *match end {
            SendEnd::Saved | SendEnd::Received => &mut tally.delivered,
            SendEnd::Skipped => &mut tally.skipped,
            SendEnd::Cancelled | SendEnd::Paused => &mut tally.cancelled,
            SendEnd::Unconfirmed => &mut tally.unconfirmed,
            _ => &mut tally.failed,
        } += 1;
    }
    tally
}

fn declined(reason: DeclineReason) -> CoreError {
    use DeclineReason as R;
    match reason {
        R::UserDeclined => CoreError::Cancelled,
        R::NoAnswer => CoreError::NoAnswer,
        R::Unauthorized => {
            CoreError::invalid("that device takes nothing from you without a link it gave out")
        }
        R::TokenInvalid | R::TokenExpired | R::TokenUsedUp => link_expired(),
        R::DeliveryConflict => CoreError::FilesChanged,
        R::Busy => CoreError::Busy,
        R::TooLarge | R::StorageFull => not_saved(),
        R::Unsupported | R::ManifestInvalid => {
            CoreError::invalid("that app can't take or give these files")
        }
        R::RoutePolicy => CoreError::network("that app takes nothing over this kind of route"),
        R::Internal => CoreError::network("the other app had a problem"),
    }
}

fn error(error: peerdrop::Error) -> CoreError {
    match error {
        peerdrop::Error::Declined(reason) => declined(reason),
        peerdrop::Error::Cancelled => CoreError::Cancelled,
        peerdrop::Error::State(e) => CoreError::storage(e),
        peerdrop::Error::Invalid(reason) => CoreError::invalid(reason),
        peerdrop::Error::DeliveryGone => CoreError::invalid(
            "what this link shares has changed since it was cut off. \
             Receive it again to start over: files you have already may come twice",
        ),
        e => CoreError::network(e),
    }
}

// Receiving

/// Serves the connections other apps open.
#[derive(Debug, Clone)]
pub(crate) struct Handler {
    inner: Weak<Inner>,
    server: peerdrop::Server,
}

impl Handler {
    pub(crate) fn new(inner: Weak<Inner>) -> Self {
        Self {
            inner,
            server: peerdrop::Server::default(),
        }
    }
}

impl ProtocolHandler for Handler {
    async fn accept(&self, conn: Connection) -> std::result::Result<(), AcceptError> {
        let Some(inner) = self.inner.upgrade() else {
            return Ok(());
        };
        if inner.contacts.is_blocked(conn.remote_id()) {
            conn.close(0u32.into(), b"blocked");
            return Ok(());
        }
        let me = inner.node.device_id();
        let serving = Serving::new(inner, conn.clone());
        let server = self.server.clone();
        // A task, because a browser's futures can't move between threads and the
        // router asks for one that can. It ends with this call.
        let task = n0_future::task::spawn(async move {
            if let Err(e) = server.serve(conn, &me, &serving).await {
                log::debug!("a PeerDrop connection ended: {e}");
            }
        });
        let _ = n0_future::task::AbortOnDropHandle::new(task).await;
        Ok(())
    }
}

/// How an offer this device took ended.
type Outcome = std::result::Result<ReceiveReport, DeclineReason>;

/// The destination owns the sender so a dropped operation wakes its waiter
/// even if other operations keep the connection alive.
struct Completion(Mutex<Option<oneshot::Sender<Outcome>>>);

impl Completion {
    fn channel() -> (Arc<Self>, oneshot::Receiver<Outcome>) {
        let (tx, rx) = oneshot::channel();
        (Arc::new(Self(Mutex::new(Some(tx)))), rx)
    }

    fn send(&self, outcome: Outcome) {
        if let Some(tx) = lock(&self.0).take() {
            let _ = tx.send(outcome);
        }
    }
}

/// Host::refused has no delivery id. Capture the error here, where we
/// still know which of the concurrent offers failed to reserve space.
struct Receiving {
    inner: Box<dyn Destination>,
    ended: Arc<Completion>,
}

impl Destination for Receiving {
    fn prepare(&self, items: &[Item]) -> BoxFuture<std::result::Result<(), DeclineReason>> {
        let prepared = self.inner.prepare(items);
        let ended = self.ended.clone();
        Box::pin(async move {
            prepared
                .await
                .inspect_err(|reason| ended.send(Err(*reason)))
        })
    }

    fn partial(&self, item: &Item) -> BoxFuture<Option<(u64, SourceReader)>> {
        self.inner.partial(item)
    }

    fn open(
        &self,
        item: &Item,
        offset: u64,
    ) -> BoxFuture<std::result::Result<Box<dyn ItemWriter>, FailReason>> {
        self.inner.open(item, offset)
    }

    fn parts(&self, item: &Item, keep: bool) -> BoxFuture<Option<peerdrop::Opened>> {
        self.inner.parts(item, keep)
    }

    fn reuse(&self, item: &Item) -> BoxFuture<bool> {
        self.inner.reuse(item)
    }

    fn dir(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.inner.dir(item)
    }

    fn link(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.inner.link(item)
    }

    fn text(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.inner.text(item)
    }

    fn discard_partials(&self) -> BoxFuture<()> {
        self.inner.discard_partials()
    }

    fn finish(&self, whole: bool) -> BoxFuture<std::result::Result<(), FailReason>> {
        self.inner.finish(whole)
    }
}

/// The host of a PeerDrop session this device opened with `conn`.
pub(crate) fn host(inner: Arc<Inner>, conn: Connection) -> Arc<dyn Host> {
    Arc::new(Serving::new(inner, conn))
}

/// One connection's host. Dropped with the connection, which ends the receive.
struct Serving {
    inner: Arc<Inner>,
    state: Arc<State>,
    conn: Connection,
    holds: Mutex<holding::Holds>,
    /// The session, where this device accepted it: a contact's `x-waft-profile`
    /// keeps it as the presence link. Never where this device opened it: the
    /// session holds its host, and would never end.
    session: Mutex<Option<v2::Persistent>>,
    /// Tells each running receive, by its delivery id, how it ended. A v2
    /// connection may carry more than one.
    receiving: Mutex<HashMap<String, Weak<Completion>>>,
    /// What the peer said of its deliveries before their offers.
    told: Arc<Mutex<waft::Told>>,
    /// What a peer pairing over this connection claims to be, once this
    /// device said yes, until PeerDrop stored it.
    pairing: Arc<Mutex<Option<crate::waft_profile::Profile>>>,
    /// Pieces of My devices' messages still to come (#646).
    parts: Mutex<crate::my_devices::x_waft::Parts>,
}

impl Serving {
    fn on_peer_link(&self) -> bool {
        #[cfg(not(target_family = "wasm"))]
        return self.inner.peer_links.joined_on(&self.conn);
        #[cfg(target_family = "wasm")]
        false
    }

    fn new(inner: Arc<Inner>, conn: Connection) -> Self {
        Self {
            state: inner.app_state.clone(),
            holds: Mutex::default(),
            inner,
            conn,
            session: Mutex::default(),
            receiving: Mutex::default(),
            told: Arc::default(),
            pairing: Arc::default(),
            parts: Mutex::default(),
        }
    }
}

impl Host for Serving {
    fn connected(&self, session: v2::Persistent) {
        *lock(&self.session) = Some(session);
    }

    /// A contact's session stays open: it is its presence link.
    fn keeps(&self, peer: &str) -> bool {
        let contact = self.inner.contacts.get(&crate::ContactId(peer.into()));
        contact.is_some_and(|c| !c.blocked)
    }

    fn answer_within(&self) -> std::time::Duration {
        self.inner.transfers.prompt_wait()
    }

    fn experiments(&self) -> Vec<String> {
        WAFT_EXPERIMENTS.map(Into::into).to_vec()
    }

    fn extension(
        &self,
        peer: &str,
        kind: &str,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> BoxFuture<Option<serde_json::Map<String, serde_json::Value>>> {
        if let Some(answer) = lock(&self.holds).extension(&self.inner, peer, kind, &body) {
            return answer;
        }
        let answer = match kind {
            crate::waft_profile::X_WAFT_PROFILE => {
                let session = lock(&self.session).clone();
                self.inner.on_waft_profile(&self.conn, session, body)
            }
            kind if crate::my_devices::x_waft::KINDS.contains(&kind) => {
                self.inner.on_x_waft(peer, kind, body, &self.parts)
            }
            kind if crate::holding::x_hold::KINDS.contains(&kind) => {
                let (inner, peer, kind) = (self.inner.clone(), peer.to_owned(), kind.to_owned());
                return Box::pin(async move { inner.on_x_hold(&peer, &kind, body).await });
            }
            waft::X_WAFT_ATTEMPT => lock(&self.told).attempt(&self.inner, peer, &body),
            kind => (lock(&self.told).hear(kind, &body)).map(|()| serde_json::Map::new()),
        };
        Box::pin(async move { answer })
    }

    fn state(&self) -> &Arc<State> {
        &self.state
    }

    /// Short codes and pairing are on in Waft (ADR 0022).
    fn short_code(&self) -> bool {
        true
    }

    fn pairing_for(&self, peer: &str) -> Option<v2::PairBy> {
        self.inner.pairing_for(peer)
    }

    fn pair(
        &self,
        request: v2::PairRequest,
    ) -> BoxFuture<std::result::Result<(Profile, v2::PairAs), DeclineReason>> {
        let (inner, pairing) = (self.inner.clone(), self.pairing.clone());
        Box::pin(async move {
            let peer = request.peer.clone();
            let claimed = inner.answer_pair(request).await?;
            *lock(&pairing) = Some(claimed);
            // Under its id: two devices with one name stay two contacts.
            let how = v2::PairAs {
                label: Some(peer),
                replace: None,
            };
            Ok((profile(&inner), how))
        })
    }

    fn paired(&self, peer: v2::PairedPeer) {
        if let Some(claimed) = lock(&self.pairing).take() {
            self.inner.paired_by_peerdrop(&peer.peer, &claimed);
        }
    }

    fn allow_paged_stranger(&self, nearby: bool) -> bool {
        nearby || self.on_peer_link()
    }

    fn profile(&self, _peer: &str, nearby: bool) -> Option<Profile> {
        self.inner
            .open_to_strangers(nearby || is_custom_transport(&self.conn))
            .then(|| profile(&self.inner))
    }

    fn incoming(&self, offer: Incoming) -> BoxFuture<std::result::Result<Accepted, DeclineReason>> {
        let hold = lock(&self.holds).take(&offer.delivery_id);
        if let Some(holding::Next::Store(msg)) = hold {
            return holding::store(self.inner.clone(), offer, msg);
        }
        let contact = self.inner.waft_contact(&offer.peer).is_some();
        // A Waft device that isn't a contact offers only while listed in Nearby.
        let unlisted = offer.sender.app == APP
            && !(offer.peer.parse().ok()).is_some_and(|p| self.inner.nearby.lists(p));
        let nearby = offer.is_nearby() || is_custom_transport(&self.conn) || self.on_peer_link();
        let stranger = unlisted || !self.inner.open_to_strangers(nearby);
        if hold.is_none() && !contact && offer.token.is_none() && stranger {
            return Box::pin(async { Err(DeclineReason::Unauthorized) });
        }
        let (answer, mut answered) = mpsc::channel(1);
        let (ended, outcome) = Completion::channel();
        let mut receiving = lock(&self.receiving);
        receiving.retain(|_, ended| ended.strong_count() != 0);
        if receiving.contains_key(&offer.delivery_id) {
            return Box::pin(async { Err(DeclineReason::Busy) });
        }
        receiving.insert(offer.delivery_id.clone(), Arc::downgrade(&ended));
        drop(receiving);
        let mut told = lock(&self.told);
        let (attempt, plain) = told
            .attempts
            .remove(&offer.delivery_id)
            .map(|(attempt, plain)| (Some(attempt), plain))
            .unwrap_or_default();
        let heard = Heard {
            attempt,
            plain,
            texts: (told.texts.remove(&offer.delivery_id)).unwrap_or_default(),
            folder: told.folders.remove(&offer.delivery_id),
            told: self.told.clone(),
        };
        drop(told);
        let inner = self.inner.clone();
        Box::pin(async move {
            n0_future::task::spawn(async move {
                match hold {
                    Some(holding::Next::Receive(msg, receipt)) => {
                        inner
                            .take_held(offer, answer, outcome, heard, msg, receipt)
                            .await
                    }
                    _ => {
                        let attempt = Attempt {
                            offer,
                            answer,
                            outcome,
                            heard,
                        };
                        if let Some(new) = inner.paused_receives.go_on(attempt, contact) {
                            inner.take_peerdrop(new).await;
                        }
                    }
                }
            });
            let mut accepted = answered.recv().await.ok_or(DeclineReason::Busy)??;
            accepted.destination = Box::new(Receiving {
                inner: accepted.destination,
                ended,
            });
            Ok(accepted)
        })
    }

    fn received(&self, report: ReceiveReport) {
        self.inner.paused_receives.ended(&report);
        let ended = lock(&self.receiving).remove(&report.delivery_id);
        if let Some(ended) = ended.and_then(|end| end.upgrade()) {
            ended.send(Ok(report));
        }
    }

    fn share(
        &self,
        _peer: String,
        token: Option<Token>,
    ) -> BoxFuture<std::result::Result<Vec<Outgoing>, DeclineReason>> {
        let Some(Grant::Pull(path)) = token.map(|t| t.grant) else {
            return Box::pin(async { Err(DeclineReason::Unauthorized) });
        };
        let inner = self.inner.clone();
        Box::pin(async move {
            let files = async { inner.list_files(&inner.describe(vec![path]).await?).await };
            match files.await {
                Ok(files) if !files.is_empty() => Ok(inner.outgoing(files)),
                Ok(_) => Err(DeclineReason::Unsupported),
                Err(e) => {
                    log::warn!("an app asked for files that can't be read: {e}");
                    Err(DeclineReason::Internal)
                }
            }
        })
    }

    fn shared(&self, peer: String, report: SendReport) {
        self.inner.record_share(&peer, &report);
    }
}

/// Whether `conn` carries a path over an iroh custom transport (ADR 0018, e.g.
/// offline peer-to-peer Wi-Fi): `peerdrop`'s IP-based local check doesn't
/// count custom transports as nearby.
fn is_custom_transport(conn: &Connection) -> bool {
    conn.paths()
        .iter()
        .any(|p| matches!(p.remote_addr(), ::iroh::TransportAddr::Custom(_)))
}

/// What a receive heard beside its offer.
struct Heard {
    /// An offer with its own standby, distinct from a previous attempt.
    attempt: Option<String>,
    plain: Option<iroh_blobs::Hash>,
    /// The words of its texts, by item id.
    texts: HashMap<String, String>,
    /// The Drop folder it comes from, by its sender's word.
    folder: Option<crate::drop_folder::DropTag>,
    /// What its connection was told, such as that another device took it.
    told: Arc<Mutex<waft::Told>>,
}

/// A Contact's direct offer: its scope, its mark and its key among the sends
/// that a holder may bring too.
type Direct<'a> = (String, crate::transfer::held_receive::Receiving<'a>, String);

/// What stays the same over the attempts of one receive.
struct Part<'a> {
    id: &'a TransferId,
    sink: &'a ReceiveSink,
    offered: &'a [Offered],
    /// The items that were here before the first attempt.
    prior: usize,
    cancel: &'a watch::Receiver<bool>,
    report: &'a Reporter,
}

/// One offered item: its id, and the path it is shown and counted under.
struct Offered {
    id: String,
    path: String,
    size: u64,
}

/// Where `item` goes, as a person may read it: the name it is saved under, so
/// no hidden character can disguise what it is.
fn shown_path(item: &Item) -> String {
    let path = item.path.as_deref().unwrap_or("message.txt");
    let parts: Vec<_> = path.split('/').map(crate::text::safe_name).collect();
    parts.join("/")
}

impl Offered {
    fn of(item: &Item) -> Self {
        Self {
            id: item.id.clone(),
            path: shown_path(item),
            size: item.size.unwrap_or(0),
        }
    }
}

impl Inner {
    /// Whether a device nobody here knows may see this one and offer it files:
    /// only on the same network, while this device is visible to everyone.
    fn open_to_strangers(&self, nearby: bool) -> bool {
        self.settings.get().discoverability == Discoverability::Everyone && nearby
    }

    /// The Contact that the PeerDrop peer `peer` is, unless blocked.
    fn waft_contact(&self, peer: &str) -> Option<crate::Contact> {
        let contact = self.contacts.get(&crate::ContactId(peer.into()))?;
        (!contact.blocked).then_some(contact)
    }

    /// Registers a receive from `from` of `items`, whose texts' words came
    /// ahead in `texts`, by item id.
    fn begin_peerdrop(
        &self,
        from: Recipient,
        name: &str,
        items: &[Item],
        texts: &HashMap<String, String>,
    ) -> Result<(Receive, Vec<Offered>)> {
        let offered: Vec<Offered> = items.iter().map(Offered::of).collect();
        let (mut shown, _) = top_level(offered.iter().map(|o| (o.path.as_str(), o.size)))
            .ok_or_else(|| CoreError::invalid("the sender's sizes don't add up"))?;
        let mut folders = crate::transfer::folder_names(offered.iter().map(|o| o.path.as_str()));
        let at = |path: &str| offered.iter().filter(|o| o.path == path).count();
        for (item, Offered { path, .. }) in items.iter().zip(&offered) {
            if item.kind == ItemKind::Dir && !path.contains('/') {
                folders.insert(path.clone());
            }
            let text = match item.kind {
                ItemKind::Text => item.text.as_ref(),
                // Its words, only where they are the file.
                _ => texts
                    .get(&item.id)
                    .filter(|t| Some(t.len() as u64) == item.size),
            };
            // A text in a file's place would hide that file's name.
            if let Some(text) = text
                && at(path) == 1
                && let Some(summary) = shown.iter_mut().find(|s| s.name == *path)
            {
                summary.text = Some(text.clone());
            }
        }
        let receive = self.begin_receive(from, shown, folders)?;
        if !name.is_empty() {
            self.history
                .remember_peer_name(&receive.id, name.to_owned());
        }
        Ok((receive, offered))
    }

    /// An app offers files. Asks the person, unless its token says otherwise,
    /// answers on `answer`, and follows the receive to its `outcome`.
    /// Dropping `answer`'s receiver means the sender gave up.
    /// A Contact's offer is treated by its rules.
    async fn take_peerdrop(self: Arc<Self>, attempt: Attempt) {
        let Attempt {
            offer,
            answer,
            outcome,
            heard,
        } = attempt;
        let refuse = |reason| {
            let _ = answer.try_send(Err(reason));
        };
        if offer.conn.iroh().is_none() {
            return refuse(DeclineReason::Unsupported);
        }
        let contact = self.waft_contact(&offer.peer);
        // A Waft device is listed under its own id, any other app under its own.
        let waft = (offer.peer.parse().ok()).is_some_and(|p| self.nearby.lists(p));
        let from = match &contact {
            Some(_) => offer.peer.clone(),
            None if waft => offer.peer.clone(),
            None => crate::nearby::peerdrop_device(&offer.peer),
        };
        let Some(slot) = self.transfers.reserve_offer(&from) else {
            return refuse(DeclineReason::Busy);
        };
        // With a token, the owner's own word for it; else what the app claims.
        let label = offer.token.as_ref().and_then(|t| t.label.clone());
        let claims = [&offer.sender.device_name, &offer.sender.app];
        let mut claims = claims.into_iter().map(|c| crate::text::clean_name(c));
        let name = label.or_else(|| claims.find(|c| !c.is_empty()));
        let name = name.unwrap_or_default();
        let recipient = match &contact {
            Some(c) => Recipient::Contact { id: c.id.clone() },
            None => Recipient::Nearby { device_id: from },
        };
        // History names a Contact by its own name.
        let named = if contact.is_some() { "" } else { name.as_str() };
        let begun = self.begin_peerdrop(recipient.clone(), named, &offer.items, &heard.texts);
        let Ok((receive, offered)) = begun else {
            return refuse(DeclineReason::Busy);
        };
        let direct = self.direct(contact.as_ref(), &offer, &heard);
        // What a no is kept under, so that it covers a holder's copy too.
        let no = &direct.as_ref().map(|(scope, ..)| {
            let attempt = heard.attempt.as_ref().unwrap_or(&offer.delivery_id);
            (scope.clone(), attempt.clone())
        });
        let id = &receive.id.clone();
        // A token opens one folder, whoever says yes.
        let folder = offer.token.as_ref().map(|t| match &t.grant {
            Grant::Push(folder) if !folder.is_empty() => ReceiveSink::Directory {
                path: folder.clone(),
            },
            _ => crate::transfer::default_sink(),
        });
        // The Drop folder a yes approves, and whether it saves where one chose.
        let (mut approving, mut drop_folder) = (None, false);
        // Few receives at once go unasked (#483).
        let auto = (offer.token.as_ref())
            .filter(|t| t.policy == Policy::AutoAccept)
            .and_then(|_| self.transfers.auto_slot());
        let consent = match (&offer.token, &folder) {
            (None, _) if let Some(c) = &contact => {
                let sender = OfferSender {
                    name: c.name.clone(),
                    photo: c.photo.clone(),
                    known: true,
                    app: None,
                };
                let tag = heard.folder.clone();
                let (consent, approves, _) =
                    self.consent(slot, Some(c), false, tag, Some(sender), None);
                drop_folder = matches!(consent, Consent::Given(_)) || approves.is_some();
                approving = approves;
                consent
            }
            (Some(_), Some(folder)) if auto.is_some() => {
                drop(slot);
                Consent::Given(folder.clone())
            }
            _ => Consent::Ask {
                slot,
                sender: (!name.is_empty()).then_some(OfferSender {
                    name,
                    photo: None,
                    known: false,
                    // A request link's token is no app's.
                    app: (offer.token.as_ref())
                        .filter(|t| !crate::app_tokens::is_request(t))
                        .map(|t| AppAccess::from(&t.grant)),
                }),
                instead_of: None,
                drop_folder: None,
            },
        };
        let (inner, answer, recipient) = (&self, &answer, &recipient);
        let (offer, offered, contact, told) = (&offer, &offered, &contact, &heard.told);
        let carry = |sink: crate::transfer::OfferAnswer, cancel: watch::Receiver<bool>| async move {
            let sink = match sink {
                Ok(sink) => sink,
                Err(declined) => {
                    if declined
                        && let Some((scope, attempt)) = no
                        && let Err(e) = inner.sync_decline(scope, attempt).await
                    {
                        let _ = answer.try_send(Err(DeclineReason::Internal));
                        return End::Failed(e);
                    }
                    // Another of my person's devices took it (#309): no row here.
                    if lock(told).taken.contains(&offer.delivery_id) {
                        inner.history.forget(id);
                    }
                    let _ = answer.try_send(Err(DeclineReason::UserDeclined));
                    return End::Cancelled;
                }
            };
            if let (Some(tag), Some(c)) = (approving, contact) {
                inner.accept_drop_folder(&c.id, tag, sink.clone());
            }
            let sink = folder.unwrap_or(sink);
            let sink = match contact {
                Some(c) => inner.sender_sink(Some(c), sink, drop_folder).await,
                None => sink,
            };
            let leg = |report: Reporter| async move {
                let mut following = inner.paused_receives.follow(offer, contact.is_some());
                let part = Part {
                    id,
                    sink: &sink,
                    offered,
                    prior: offer.already_here,
                    cancel: &cancel,
                    report: &report,
                };
                let mut stop = cancel.clone();
                let mut taken = inner
                    .take_part(&part, offer, answer, outcome, direct)
                    .await?;
                while let Some((place, mut stopped)) = taken {
                    report.report(Step::Waiting);
                    let again = tokio::select! {
                        biased;
                        () = cancelled(&mut stop) => {
                            following.stop();
                            if let Some((scope, attempt)) = no
                                && let Err(e) = inner.sync_decline(scope, attempt).await
                            {
                                log::warn!("could not keep a cancel for a holder's copy: {e}");
                            }
                            place.destination().discard_partials().await;
                            stopped.cancelled = true;
                            None
                        }
                        again = following.next() => Some(again),
                        // As long as an offer waits for a person here.
                        () = n0_future::time::sleep(inner.transfers.prompt_wait()) => None,
                    };
                    let attempt = match again {
                        Some(Again::Offer(attempt)) => *attempt,
                        Some(Again::Saved) => {
                            // The other one has the row.
                            inner.history.forget(id);
                            return Err(End::Cancelled);
                        }
                        None => {
                            let prior = offer.already_here;
                            return inner
                                .ended(id, &place, stopped, offered, prior, &report)
                                .await;
                        }
                    };
                    let Attempt {
                        offer,
                        answer,
                        outcome,
                        heard,
                    } = attempt;
                    let direct = inner.direct(contact.as_ref(), &offer, &heard);
                    taken = inner
                        .take_part(&part, &offer, &answer, outcome, direct)
                        .await?;
                }
                Ok(End::Done)
            };
            inner.transfers.run_leg(id, recipient, leg).await
        };
        self.transfers
            .run_receive(receive, consent, answer.closed(), carry)
            .await;
        drop(auto);
    }

    /// Marks a Contact's own offer as being received, so a holder's copy of it
    /// is not taken beside it.
    fn direct(
        &self,
        contact: Option<&crate::Contact>,
        offer: &Incoming,
        heard: &Heard,
    ) -> Option<Direct<'_>> {
        use crate::transfer::held_receive::{delivery_key, scope};
        let contact = contact.filter(|_| offer.token.is_none())?;
        let scope = scope(contact, &self.node.device_id());
        let key = delivery_key(&scope, &offer.delivery_id, heard.plain);
        Some((scope, self.held_receives.mark(&key), key))
    }

    /// Takes the files of `offer` that aren't here yet. `Some`: its sender
    /// paused, and the transfer waits for it with what this returns. No mark
    /// is kept meanwhile, so a holder can bring the files.
    async fn take_part(
        self: &Arc<Self>,
        part: &Part<'_>,
        offer: &Incoming,
        answer: &mpsc::Sender<std::result::Result<Accepted, DeclineReason>>,
        outcome: oneshot::Receiver<Outcome>,
        direct: Option<Direct<'_>>,
    ) -> Ended<Option<(Place, ReceiveReport)>> {
        let Part {
            id,
            sink,
            offered,
            prior,
            cancel,
            report,
        } = *part;
        let Some(conn) = offer.conn.iroh() else {
            let _ = answer.try_send(Err(DeclineReason::Unsupported));
            return Err(CoreError::network("the sender left").into());
        };
        // A holder can bring the same send at this very moment.
        let saving = match &direct {
            Some((_, _, key)) => {
                let claim = async { Ok(self.held_receives.save_direct(key).await) };
                let saving = until_cancelled(cancel.clone(), claim).await?;
                if saving.is_none() {
                    // The other one has the row.
                    self.history.forget(id);
                    let _ = answer.try_send(Err(DeclineReason::DeliveryConflict));
                    return Err(End::Cancelled);
                }
                saving
            }
            None => None,
        };
        let contact = self.waft_contact(&offer.peer).is_some() && offer.token.is_none();
        let place = self.place(
            sink,
            &offer.peer,
            &offer.delivery_id,
            offer.items.len(),
            contact,
        );
        let place = match place.await {
            Ok(place) => place,
            Err(e) => {
                let _ = answer.try_send(Err(DeclineReason::Internal));
                return Err(e.into());
            }
        };
        if matches!(place, Place::Host(_)) {
            // One file is written at a time: the others that are on
            // their way must not fill the connection meanwhile.
            conn.set_receive_window(net::ALL_STREAMS.into());
        }
        let canceller = Canceller::default();
        let total: u64 = offered.iter().map(|o| o.size).sum();
        let left: u64 = offer.items.iter().filter_map(|i| i.size).sum();
        let mut accepted = Accepted::new(place.destination(), canceller.token());
        accepted.events = events_after(report.clone(), total, total.saturating_sub(left));
        if answer.try_send(Ok(accepted)).is_err() {
            return Err(End::Cancelled);
        }
        // Only an offer's sender can restart it. Keep receiving with
        // the Android service rather than stranding an incoming push.
        let (outcome, _) = self
            .with_route(conn, report, canceller, cancel, false, outcome)
            .await;
        let received = match outcome {
            Ok(Ok(received)) => received,
            Ok(Err(reason)) => {
                let e = place.room_error().unwrap_or_else(|| no_room(reason));
                return Err(e.into());
            }
            Err(_) => return Err(CoreError::network("the sender left").into()),
        };
        if paused::is_paused(&received) {
            return Ok(Some((place, received)));
        }
        self.ended(id, &place, received, offered, prior, report)
            .await?;
        if let Some((_, guard, _)) = &direct {
            self.sync_save(guard.got_direct()?).await;
        }
        drop(saving);
        Ok(None)
    }

    /// Fetches what a PeerDrop link shares. Opening it is the consent.
    pub(in crate::transfer) async fn receive_peerdrop(
        self: &Arc<Self>,
        link: &str,
        sink: ReceiveSink,
    ) -> Result<TransferId> {
        let (link, v2) = parse_link(link)?;
        if link.mode != Mode::Pull {
            return Err(CoreError::invalid(
                "that link is to send to: pick your files first, then open it",
            ));
        }
        let peer = Peer::of(link, v2)?;
        let (session, conn) = self.peerdrop_session(&peer).await?;
        // The sender's list starts the receive; until then this call waits.
        let (started, start) = oneshot::channel();
        let inner = self.clone();
        n0_future::task::spawn(async move {
            inner
                .fetch_peerdrop(session, conn, peer, sink, started)
                .await;
        });
        start
            .await
            .map_err(|_| CoreError::network("the sender left"))?
    }

    async fn fetch_peerdrop(
        self: Arc<Self>,
        session: Greeted,
        conn: Connection,
        peer: Peer,
        sink: ReceiveSink,
        started: oneshot::Sender<Result<TransferId>>,
    ) {
        let inner = &self;
        let canceller = Canceller::default();
        let (reporter, mut steps) = Reporter::new();
        let (begun, beginning) = oneshot::channel();
        let (this, from) = (self.clone(), peer.id().to_string());
        // The sender's name, the delivery, and the items it offers.
        let choose = move |name: String, delivery: String, items: Vec<Item>| async move {
            let internal = |_| DeclineReason::Internal;
            let begin = this.begin_peerdrop(Recipient::Link, &name, &items, &HashMap::new());
            let (receive, offered) = begin.map_err(internal)?;
            let place = this
                .place(&sink, &from, &delivery, items.len(), false)
                .await;
            let destination = place.as_ref().map(Place::destination).ok();
            let _ = begun.send((receive, offered, place, delivery));
            Ok((items, destination.ok_or(DeclineReason::Internal)?))
        };
        let options = FetchOptions {
            carry_on: true,
            cancel: canceller.token(),
            events: events(reporter.clone(), 0),
            ..Default::default()
        };
        let (state, token) = (inner.app_state.clone(), peer.token.clone());
        let mut fetching: BoxFuture<std::result::Result<ReceiveReport, peerdrop::Error>> =
            match session {
                Greeted::V1(session) => Box::pin(async move {
                    let choose = async |offer: &peerdrop::wire::Offer, items| {
                        let sender = offer.sender.clone().unwrap_or_default().cleaned();
                        choose(sender.device_name, offer.delivery().into(), items).await
                    };
                    (*session)
                        .fetch(&state, token.as_ref(), options, choose)
                        .await
                }),
                Greeted::V2(session) => Box::pin(async move {
                    let choose = move |offer: Incoming| -> BoxFuture<v2::Chosen> {
                        let name = offer.sender.device_name;
                        Box::pin(choose(name, offer.delivery_id, offer.items))
                    };
                    (*session)
                        .fetch(&state, token.as_ref(), options, choose)
                        .await
                }),
            };
        let mut beginning = std::pin::pin!(beginning);
        // Until the sender's list is here there is no transfer to show.
        let mut early = None;
        let begun = tokio::select! {
            biased;
            begun = &mut beginning => begun.ok(),
            fetched = &mut fetching => {
                early = Some(fetched);
                beginning.await.ok()
            }
        };
        let Some((receive, offered, place, delivery)) = begun else {
            let e = match early {
                Some(Err(e)) => error(e),
                // It had it all already, from an earlier try.
                _ => CoreError::invalid("these files are here already, from an earlier try"),
            };
            let _ = started.send(Err(e));
            return;
        };
        let id = &receive.id.clone();
        let _ = started.send(Ok(id.clone()));
        let offered = &offered;
        let carry = |_, cancel: watch::Receiver<bool>| async move {
            let leg = |report: Reporter| async move {
                let place = place?;
                let work = async {
                    if let Some(fetched) = early {
                        return fetched;
                    }
                    loop {
                        tokio::select! {
                            biased;
                            Some(step) = steps.recv() => report.report(step),
                            fetched = &mut fetching => return fetched,
                        }
                    }
                };
                let mut attempt = inner
                    .with_route(&conn, &report, canceller, &cancel, peer.v2, work)
                    .await;
                loop {
                    let (result, paused) = attempt;
                    let resume = paused
                        && (matches!(&result, Err(peerdrop::Error::Paused))
                            || result.as_ref().is_ok_and(|r| {
                                r.items.iter().any(|i| i.result.status == Status::Paused)
                            }));
                    if !resume {
                        return inner
                            .ended(id, &place, result.map_err(error)?, offered, 0, &report)
                            .await;
                    }
                    let (session, conn) = inner.connect_in_view(&peer, &cancel, &report).await?;
                    let Greeted::V2(session) = session else {
                        unreachable!()
                    };
                    let canceller = Canceller::default();
                    let options = FetchOptions {
                        delivery_id: Some(delivery.clone()),
                        cancel: canceller.token(),
                        events: events(report.clone(), 0),
                        ..Default::default()
                    };
                    let destination = place.destination();
                    let choose = move |offer: Incoming| -> BoxFuture<v2::Chosen> {
                        Box::pin(async move { Ok((offer.items, destination)) })
                    };
                    let work =
                        (*session).fetch(&inner.app_state, peer.token.as_ref(), options, choose);
                    attempt = inner
                        .with_route(&conn, &report, canceller, &cancel, true, work)
                        .await;
                }
            };
            inner.transfers.run_leg(id, &Recipient::Link, leg).await
        };
        // Where it goes was chosen before the fetch, so `sink` is moot here.
        let given = Consent::Given(crate::transfer::default_sink());
        let gone = std::future::pending::<()>();
        inner
            .transfers
            .run_receive(receive, given, gone, carry)
            .await;
    }

    /// How a receive ended here, from the results its sender hears.
    async fn ended(
        &self,
        id: &TransferId,
        place: &Place,
        received: ReceiveReport,
        offered: &[Offered],
        prior: usize,
        report: &Reporter,
    ) -> Ended {
        let results: HashMap<_, _> = (received.items.iter())
            .map(|r| (r.result.id.as_str(), &r.result))
            .collect();
        let of = |o: &Offered| results.get(o.id.as_str()).copied();
        let items = item_of_each(offered.iter().map(|o| o.path.as_str()));
        let arrived: Vec<usize> = (offered.iter().enumerate())
            // An empty folder a page can't make is nothing lost.
            .filter(|(_, o)| of(o).is_some_and(|r| r.arrived() || r.status == Status::Skipped))
            .map(|(index, _)| index)
            .collect();
        if arrived.len() == offered.len() {
            if !offered.is_empty() && place.all_already_here(offered) {
                self.history.mark_already_here(id);
            }
            let saved = place.saved(id, offered, prior).await;
            // Only handed to a browser's downloads: nothing says it was kept (#586).
            if saved.is_none() && results.values().any(|r| r.status == Status::Received) {
                report.report(Step::ReceivedOnly);
            }
            report.report(Step::Saved(saved));
            return Ok(End::Done);
        }
        if received.cancelled {
            return Err(stopped_short(&items, &arrived));
        }
        let failed = offered.iter().filter_map(of).find_map(|r| r.reason);
        let why = match (received.error, failed) {
            (_, Some(FailReason::HashMismatch)) => CoreError::network("a file arrived damaged"),
            (Some(e), _) => error(e),
            (None, Some(FailReason::NotReceived) | None) => {
                CoreError::network("the files didn't all arrive")
            }
            (None, Some(_)) => CoreError::storage(UNWRITTEN),
        };
        Err(cut_short(why, &items, &arrived))
    }

    /// Where a delivery of `files` items goes. What a `contact` sent here
    /// before isn't received again (#400).
    #[cfg_attr(target_family = "wasm", allow(unused_variables))]
    async fn place(
        self: &Arc<Self>,
        into: &ReceiveSink,
        peer: &str,
        delivery: &str,
        files: usize,
        contact: bool,
    ) -> Result<Place> {
        let notes = |folder: &str| contact.then(|| self.sent_before.by(peer, folder));
        match self.target(into, files).await? {
            #[cfg(not(target_family = "wasm"))]
            Target::Folder(folder) => {
                let at = folder.clone();
                let opened = tokio::task::spawn_blocking(move || {
                    peerdrop::Folder::open(&at, peerdrop::FolderOptions::default())
                });
                let opened = opened.await.map_err(CoreError::platform)?;
                let opened = opened.map_err(CoreError::storage)?;
                let notes = notes(&opened.root().to_string_lossy());
                Ok(Place::Folder(WaftFolder::new(
                    &opened,
                    folder,
                    peer,
                    delivery,
                    notes,
                    self.intent_batcher.clone(),
                )))
            }
            Target::Host { sink, folder } => Ok(Place::Host(ToHost(Arc::new(Hosted {
                inner: Arc::downgrade(self),
                delivery: format!("peerdrop/{peer}/{delivery}/"),
                room: Mutex::default(),
                room_error: Mutex::default(),
                check_room: {
                    let (inner, into) = (Arc::downgrade(self), into.clone());
                    Box::new(move |bytes| {
                        let inner = inner
                            .upgrade()
                            .ok_or_else(|| CoreError::storage(UNWRITTEN))?;
                        inner.check_room_streamed(&into, bytes)
                    })
                },
                keeps: sink.can_resume(),
                notes: notes(folder.as_deref().unwrap_or_default()),
                sink,
                folder,
                turn: Arc::default(),
                keys: Mutex::default(),
                names: Mutex::default(),
                places: Mutex::default(),
                same: Mutex::default(),
                already_here: Mutex::default(),
                open: AtomicUsize::new(0),
            })))),
            #[cfg(target_family = "wasm")]
            Target::Folder(_) => Err(CoreError::unimplemented("folders in the browser")),
        }
    }

    /// An app fetched a share: History gets its row, as a send to that device.
    fn record_share(&self, peer: &str, report: &SendReport) {
        // It stopped before taking anything: nothing left this device.
        if report.declined.is_some() || report.items.is_empty() {
            return;
        }
        let names = (report.items.iter()).map(|i| i.path.as_deref().unwrap_or_default());
        let items = item_of_each(names.clone());
        let ends: Vec<SendEnd> = report.items.iter().map(|i| i.end).collect();
        let tally = tally(&ends, &items);
        let id = TransferId::random();
        let to = Recipient::Nearby {
            device_id: crate::nearby::peerdrop_device(peer),
        };
        let mut shown: Vec<ItemSummary> = Vec::new();
        let sizes = names.clone().map(|name| (name, 0));
        if let Some((items, _)) = top_level(sizes) {
            shown = items;
        }
        (self.transfers).remember_folders(&id, crate::transfer::folder_names(names));
        self.remember_peer_name(&id, std::slice::from_ref(&to));
        if ends.contains(&SendEnd::Received) {
            self.history.mark_received_only(&id, to.clone());
        }
        self.transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Send,
                items: shown,
                recipients: vec![to],
            },
        );
        let outcome = if tally.delivered + tally.skipped == tally.total {
            TransferOutcome::Completed
        } else if report.cancelled {
            TransferOutcome::Cancelled
        } else {
            let error = match &report.error {
                _ if tally.unconfirmed > 0 => CoreError::Unconfirmed,
                Some(e) => error(e.clone()),
                None => not_saved(),
            };
            TransferOutcome::Failed { error }
        };
        self.transfers
            .change(&id, TransferChange::Finished { outcome });
    }
}

fn no_room(reason: DeclineReason) -> CoreError {
    match reason {
        DeclineReason::StorageFull | DeclineReason::TooLarge => CoreError::storage(UNWRITTEN),
        reason => declined(reason),
    }
}

/// Where one delivery goes: a folder the crate writes, or the platform's.
enum Place {
    #[cfg(not(target_family = "wasm"))]
    Folder(WaftFolder),
    Host(ToHost),
}

impl Place {
    fn destination(&self) -> Box<dyn Destination> {
        match self {
            #[cfg(not(target_family = "wasm"))]
            Self::Folder(folder) => Box::new(folder.clone()),
            Self::Host(to) => Box::new(to.clone()),
        }
    }

    fn room_error(&self) -> Option<CoreError> {
        match self {
            #[cfg(not(target_family = "wasm"))]
            Self::Folder(_) => None,
            Self::Host(to) => lock(&to.0.room_error).take(),
        }
    }

    fn all_already_here(&self, offered: &[Offered]) -> bool {
        match self {
            #[cfg(not(target_family = "wasm"))]
            Self::Folder(folder) => folder.all_already_here(offered.iter().map(|o| o.id.as_str())),
            Self::Host(to) => {
                let here = lock(&to.0.already_here);
                offered.iter().all(|o| here.contains_key(&o.id))
            }
        }
    }

    /// What History can show: the one file, or the folder they are in. `None`
    /// when nothing says the page's browser kept them.
    async fn saved(&self, id: &TransferId, offered: &[Offered], prior: usize) -> Option<String> {
        match self {
            #[cfg(not(target_family = "wasm"))]
            Self::Folder(folder) => {
                let at = match (offered, prior) {
                    ([one], 0) => folder.saved_single(&one.id),
                    _ => None,
                };
                let at = at.unwrap_or_else(|| folder.folder().to_path_buf());
                Some(plain(&at.to_string_lossy()).to_owned())
            }
            Self::Host(to) => {
                let landed = to.0.sink.landed(id).await;
                let mut places = std::mem::take(&mut *lock(&to.0.places));
                match (offered, prior) {
                    ([_], 0) if places.len() == 1 => places.pop(),
                    _ => to.0.folder.clone(),
                }
                .or(landed)
            }
        }
    }
}

/// `path` as people write it, without the prefix Windows' full paths carry.
#[cfg(not(target_family = "wasm"))]
fn plain(path: &str) -> &str {
    match path.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest,
        _ => path,
    }
}

type CheckRoom = Box<dyn Fn(u64) -> Result<Room> + Send + Sync>;

/// Files for a destination the platform writes: the page, an Android folder.
/// It takes one file at a time, so the others wait their turn.
#[derive(Clone)]
struct ToHost(Arc<Hosted>);

struct Hosted {
    inner: Weak<Inner>,
    delivery: String,
    sink: Arc<dyn FileSink>,
    /// A folder the platform named; `None` for a page.
    folder: Option<String>,
    /// Each file it closes stays. A page hands them over together, at the end.
    keeps: bool,
    /// What this Contact sent here before; `None` for anyone else (#400).
    notes: Option<Arc<Notes>>,
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Kept keys opened for this delivery, so cancel drops their parts.
    keys: Mutex<Vec<iroh_blobs::Hash>>,
    /// The name each item gets, free when the receive started.
    names: Mutex<HashMap<String, String>>,
    places: Mutex<Vec<String>>,
    /// Files of this delivery that the Contact sent before, unchanged since.
    same: Mutex<HashMap<String, String>>,
    /// Items confirmed byte-for-byte identical to a file already in place.
    already_here: Mutex<HashMap<String, String>>,
    open: AtomicUsize,
    /// Finds room on the disk, and holds it until dropped.
    check_room: CheckRoom,
    /// The room this delivery holds, and the bytes still to come.
    room: Mutex<Option<(Room, u64)>>,
    /// The exact storage error when `check_room` refused this delivery.
    room_error: Mutex<Option<CoreError>>,
}

impl Hosted {
    fn key(&self, item: &Item) -> iroh_blobs::Hash {
        iroh_blobs::Hash::new(format!("{}{}", self.delivery, item.id).as_bytes())
    }

    fn forget(&self, key: iroh_blobs::Hash) {
        if self.keeps
            && let Some(inner) = self.inner.upgrade()
        {
            inner.kept.remove(key, self.folder.as_deref());
        }
    }

    fn name(&self, item: &Item) -> std::result::Result<String, FailReason> {
        (lock(&self.names).get(&item.id).cloned()).ok_or(FailReason::NotSaved)
    }

    async fn write_whole(&self, name: String, bytes: Vec<u8>) -> Result<()> {
        let _turn = self.turn.lock().await;
        self.begin(name).await?;
        let written = async {
            self.sink.write_chunk(bytes).await?;
            self.close().await
        };
        let written = written.await;
        if written.is_err() {
            let _ = self.sink.abort().await;
        }
        written
    }

    async fn begin(&self, name: String) -> Result<()> {
        if self.keeps {
            self.sink.resume(name, None).await.map(drop)
        } else {
            self.sink.open(name).await
        }
    }

    async fn close(&self) -> Result<()> {
        let at = self.sink.close().await?;
        lock(&self.places).extend(at);
        Ok(())
    }

    fn arrived(&self) -> Status {
        // Only a folder says the file is there for good.
        if self.keeps {
            Status::Saved
        } else {
            Status::Received
        }
    }
}

impl ToHost {
    /// Makes the writer of `item` note the file, once it got its own name.
    fn noting(
        &self,
        item: &Item,
        offset: u64,
    ) -> impl FnOnce(Box<dyn ItemWriter>) -> Box<dyn ItemWriter> + Send + use<> {
        let to = self.0.clone();
        let notes = (to.notes.clone().filter(|_| to.keeps)).map(|n| (n, shown_path(item)));
        Noting::around(offset, notes, move |notes, path, digest| {
            Box::pin(async move {
                if let Ok(Some(there)) = to.sink.existing(path.clone()).await
                    && lock(&to.places).contains(&there.at)
                    && let Some(stamp) = Stamp::of(there.len, there.modified)
                {
                    notes.add(&path, digest, stamp);
                }
            })
        })
    }
}

impl Destination for ToHost {
    fn prepare(&self, items: &[Item]) -> BoxFuture<std::result::Result<(), DeclineReason>> {
        let (to, items) = (self.0.clone(), items.to_vec());
        Box::pin(async move {
            let inner = to.inner.upgrade();
            let mut needed = 0u64;
            for item in &items {
                let size = item.size.unwrap_or(0);
                let held = if to.keeps
                    && let Some(inner) = inner.as_ref()
                    && let Some(old) = inner.kept.find(to.key(item), to.folder.as_deref())
                {
                    if old.saved_bytes > 0 {
                        old.saved_bytes.min(size)
                    } else if let (Some(name), Some(part)) = (old.names.first(), old.part.as_ref())
                    {
                        let _turn = to.turn.lock().await;
                        match to.sink.resume(name.clone(), Some(part.clone())).await {
                            Ok((held, uri)) if held > 0 && uri == *part => {
                                let _ = to.sink.keep().await;
                                held.min(size)
                            }
                            Ok(_) => {
                                let _ = to.sink.abort().await;
                                0
                            }
                            Err(_) => 0,
                        }
                    } else {
                        0
                    }
                } else {
                    0
                };
                needed = needed
                    .checked_add(size - held)
                    .ok_or(DeclineReason::TooLarge)?;
            }
            let room = match (to.check_room)(needed) {
                Ok(room) => room,
                Err(e) => {
                    *lock(&to.room_error) = Some(e);
                    return Err(DeclineReason::StorageFull);
                }
            };
            *lock(&to.room) = Some((room, needed));
            let mut taken = std::collections::HashSet::new();
            for item in items.iter().filter(|i| i.kind != ItemKind::Dir) {
                lock(&to.keys).push(to.key(item));
                let path = shown_path(item);
                let (mut name, mut n) = (path.clone(), 2);
                let there = |name: String| {
                    let sink = &to.sink;
                    async move { sink.exists(name).await.unwrap_or(false) }
                };
                while taken.contains(&name.to_lowercase()) || there(name.clone()).await {
                    name = numbered(&path, n);
                    n += 1;
                }
                taken.insert(name.to_lowercase());
                lock(&to.names).insert(item.id.clone(), name);
            }
            Ok(())
        })
    }

    fn reuse(&self, item: &Item) -> BoxFuture<bool> {
        #[cfg(target_family = "wasm")]
        return {
            let _ = item;
            Box::pin(async { false })
        };
        #[cfg(not(target_family = "wasm"))]
        {
            let (to, item) = (self.0.clone(), item.clone());
            Box::pin(async move {
                let (Some(notes), Some(size), true) = (to.notes.clone(), item.size, to.keeps)
                else {
                    return false;
                };
                let path = shown_path(&item);
                if item.kind != ItemKind::File || size == 0 || !notes.has(&path, size) {
                    return false;
                }
                let key = to.key(&item);
                if let Some(inner) = to.inner.upgrade()
                    && inner.kept.find(key, to.folder.as_deref()).is_some()
                {
                    return false;
                }
                let Ok(Some(there)) = to.sink.existing(path.clone()).await else {
                    return false;
                };
                let stamp = Stamp::of(there.len, there.modified);
                let same =
                    tokio::task::spawn_blocking(move || notes.unchanged(&path, stamp, there.bytes));
                if !same.await.unwrap_or(false) {
                    return false;
                }
                lock(&to.same).insert(item.id, there.at);
                true
            })
        }
    }

    fn partial(&self, item: &Item) -> BoxFuture<Option<(u64, SourceReader)>> {
        #[cfg(target_family = "wasm")]
        return {
            let _ = item;
            Box::pin(async { None })
        };
        #[cfg(not(target_family = "wasm"))]
        {
            let (to, item) = (self.0.clone(), item.clone());
            let key = to.key(&item);
            Box::pin(async move {
                if !to.keeps {
                    return None;
                }
                let _turn = to.turn.lock().await;
                let inner = to.inner.upgrade()?;
                if let Some(old) = inner.kept.find(key, to.folder.as_deref()) {
                    let _claim = inner.kept.claim(key, to.folder.clone())?;
                    let (held, uri) = to
                        .sink
                        .resume(old.names.first()?.clone(), Some(old.part.clone()?))
                        .await
                        .ok()?;
                    if held == 0 || old.part.as_ref() != Some(&uri) {
                        let _ = to.sink.abort().await;
                        to.forget(key);
                        return None;
                    }
                    let reader = to.sink.written().await;
                    to.sink.keep().await.ok()?;
                    let reader = reader.ok()?;
                    return Some((held, stream_sync_reader(reader)));
                }
                if lock(&to.same).contains_key(&item.id) {
                    let existing = to.sink.existing(shown_path(&item)).await.ok()??;
                    return Some((existing.len, stream_sync_reader(existing.bytes)));
                }
                None
            })
        }
    }

    fn open(
        &self,
        item: &Item,
        offset: u64,
    ) -> BoxFuture<std::result::Result<Box<dyn ItemWriter>, FailReason>> {
        if offset > 0
            && item.size == Some(offset)
            && let Some(at) = lock(&self.0.same).get(&item.id).cloned()
        {
            let writer: Box<dyn ItemWriter> = Box::new(HostExistingWriter {
                id: item.id.clone(),
                at,
                to: self.0.clone(),
            });
            return Box::pin(async move { Ok(writer) });
        }
        lock(&self.0.same).remove(&item.id);
        let (to, name) = (self.0.clone(), self.0.name(item));
        let noting = self.noting(item, offset);
        let key = to.key(item);
        let sized = item.size.is_some();
        Box::pin(async move {
            let name = name?;
            let turn = to.turn.clone().lock_owned().await;
            let claim = if to.keeps {
                let inner = to.inner.upgrade().ok_or(FailReason::NotSaved)?;
                let claim = inner
                    .kept
                    .claim(key, to.folder.clone())
                    .ok_or(FailReason::NotSaved)?;
                let mut part = inner
                    .kept
                    .find(key, to.folder.as_deref())
                    .and_then(|old| old.part);
                if offset == 0
                    && let Some(stale) = part.take()
                {
                    to.sink
                        .discard(stale)
                        .await
                        .map_err(|_| FailReason::NotSaved)?;
                    to.forget(key);
                }
                let (held, uri) = to
                    .sink
                    .resume(name.clone(), part)
                    .await
                    .map_err(|_| FailReason::NotSaved)?;
                if held != offset {
                    let _ = to.sink.abort().await;
                    to.forget(key);
                    return Err(FailReason::NotSaved);
                }
                let mut kept = Kept::new(key, to.folder.clone(), vec![name.clone()]);
                kept.part = Some(uri);
                kept.saved_bytes = offset;
                inner.kept.put(&kept);
                Some(claim)
            } else {
                to.begin(name.clone())
                    .await
                    .map_err(|_| FailReason::NotSaved)?;
                None
            };
            to.open.fetch_add(1, Ordering::Relaxed);
            let writer: Box<dyn ItemWriter> = Box::new(HostWriter {
                key,
                name,
                written: Arc::new(AtomicU64::new(offset)),
                _claim: claim,
                to,
                sized,
                _turn: turn,
            });
            Ok(noting(writer))
        })
    }

    fn dir(&self, item: &Item) -> BoxFuture<ItemResult> {
        // A sink makes the folders its files are in, and no others.
        let result = ItemResult::new(&item.id, Status::Skipped);
        Box::pin(async move { result })
    }

    fn text(&self, item: &Item) -> BoxFuture<ItemResult> {
        let (to, item) = (self.0.clone(), item.clone());
        Box::pin(async move {
            let written = match to.name(&item) {
                Ok(name) => {
                    let text = item.text.unwrap_or_default().into_bytes();
                    to.write_whole(name, text).await.is_ok()
                }
                Err(_) => false,
            };
            if written {
                ItemResult::new(&item.id, to.arrived())
            } else {
                ItemResult::failed(&item.id, FailReason::NotSaved)
            }
        })
    }

    fn discard_partials(&self) -> BoxFuture<()> {
        let to = self.0.clone();
        Box::pin(async move {
            if !to.keeps {
                return;
            }
            let Some(inner) = to.inner.upgrade() else {
                return;
            };
            let _turn = to.turn.lock().await;
            let keys = std::mem::take(&mut *lock(&to.keys));
            for key in keys {
                if let Some(old) = inner.kept.find(key, to.folder.as_deref()) {
                    if let Some(part) = old.part {
                        let _ = to.sink.discard(part).await;
                    }
                    to.forget(key);
                }
            }
        })
    }

    fn finish(&self, whole: bool) -> BoxFuture<std::result::Result<(), FailReason>> {
        let to = self.0.clone();
        Box::pin(async move {
            if !whole && !to.keeps {
                let _ = to.sink.abort().await;
                return Err(FailReason::NotReceived);
            }
            if whole && to.sink.finish().await.is_err() {
                return Err(FailReason::NotSaved);
            }
            Ok(())
        })
    }
}

#[cfg(not(target_family = "wasm"))]
fn stream_sync_reader(mut reader: Box<dyn std::io::Read + Send>) -> SourceReader {
    let (send, chunks) = mpsc::channel(2);
    tokio::task::spawn_blocking(move || {
        loop {
            let mut bytes = vec![0; 256 * 1024];
            match reader.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    bytes.truncate(n);
                    if send.blocking_send(Ok(bytes)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = send.blocking_send(Err(error));
                    break;
                }
            }
        }
    });
    Box::pin(Chunks {
        chunks,
        rest: bytes::Bytes::new(),
    })
}

type Note = Box<dyn FnOnce(blake3::Hash) -> BoxFuture<()> + Send>;

/// Passes a file on to `inner`, and tells its digest to `note` once it is saved.
///
/// shortcut: PeerDrop has this digest already; drop the second hashing when
/// `Intent` tells it, and note files that carried on from a part as well.
struct Noting {
    inner: Box<dyn ItemWriter>,
    hasher: blake3::Hasher,
    note: Note,
}

impl Noting {
    fn around(
        offset: u64,
        notes: Option<(Arc<Notes>, String)>,
        note: impl FnOnce(Arc<Notes>, String, blake3::Hash) -> BoxFuture<()> + Send + 'static,
    ) -> impl FnOnce(Box<dyn ItemWriter>) -> Box<dyn ItemWriter> + Send {
        move |inner| match notes.filter(|_| offset == 0) {
            Some((notes, path)) => Box::new(Self {
                inner,
                hasher: blake3::Hasher::new(),
                note: Box::new(move |digest| note(notes, path, digest)),
            }),
            None => inner,
        }
    }
}

impl ItemWriter for Noting {
    fn write(&mut self, bytes: bytes::Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        self.hasher.update(&bytes);
        self.inner.write(bytes)
    }

    fn commit(self: Box<Self>, intent: Intent) -> BoxFuture<ItemResult> {
        Box::pin(async move {
            let ended = self.inner.commit(intent).await;
            if ended.status == Status::Saved {
                (self.note)(self.hasher.finalize()).await;
            }
            ended
        })
    }

    fn keep(self: Box<Self>) -> BoxFuture<()> {
        self.inner.keep()
    }

    fn discard(self: Box<Self>) -> BoxFuture<()> {
        self.inner.discard()
    }
}

struct HostExistingWriter {
    id: String,
    at: String,
    to: Arc<Hosted>,
}

impl ItemWriter for HostExistingWriter {
    fn write(&mut self, bytes: bytes::Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        let ok = bytes.is_empty();
        Box::pin(async move { ok.then_some(()).ok_or(FailReason::NotSaved) })
    }

    fn commit(self: Box<Self>, _intent: Intent) -> BoxFuture<ItemResult> {
        lock(&self.to.places).push(self.at.clone());
        lock(&self.to.already_here).insert(self.id.clone(), self.at);
        let arrived = self.to.arrived();
        Box::pin(async move { ItemResult::new("", arrived) })
    }

    fn keep(self: Box<Self>) -> BoxFuture<()> {
        Box::pin(async {})
    }

    fn discard(self: Box<Self>) -> BoxFuture<()> {
        Box::pin(async {})
    }
}

struct HostWriter {
    key: iroh_blobs::Hash,
    name: String,
    written: Arc<AtomicU64>,
    _claim: Option<Claim>,
    to: Arc<Hosted>,
    sized: bool,
    _turn: tokio::sync::OwnedMutexGuard<()>,
}

impl HostWriter {
    fn record_kept_bytes(&self) {
        if self.to.keeps
            && let Some(inner) = self.to.inner.upgrade()
            && let Some(mut kept) = inner.kept.find(self.key, self.to.folder.as_deref())
        {
            kept.saved_bytes = self.written.load(Ordering::Relaxed);
            inner.kept.put(&kept);
        }
    }
}

impl ItemWriter for HostWriter {
    fn write(&mut self, bytes: bytes::Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        let (to, sized) = (self.to.clone(), self.sized);
        let len = bytes.len() as u64;
        let written = self.written.clone();
        Box::pin(async move {
            // Room for a file of unknown length is found as it comes (§3.6).
            if !sized && (to.check_room)(len).is_err() {
                return Err(FailReason::StorageFull);
            }
            if sized && let Some((room, left)) = lock(&to.room).as_mut() {
                *left = left.saturating_sub(len);
                room.left(*left);
            }
            match to.sink.write_chunk(bytes.to_vec()).await {
                Ok(()) => {
                    written.fetch_add(len, Ordering::Relaxed);
                    Ok(())
                }
                Err(_) => Err(FailReason::NotSaved),
            }
        })
    }

    // shortcut: the platform's sink can't say which name a file gets before it
    // closes, so `intent` hears nothing and a crash then leaves the file
    // unknown; tell it once a sink can.
    fn commit(self: Box<Self>, _intent: Intent) -> BoxFuture<ItemResult> {
        Box::pin(async move {
            if self.to.keeps
                && self
                    .to
                    .sink
                    .exists(self.name.clone())
                    .await
                    .unwrap_or(false)
            {
                let mut n = 1;
                let mut free = numbered(&self.name, n);
                while self.to.sink.exists(free.clone()).await.unwrap_or(false) {
                    n += 1;
                    free = numbered(&self.name, n);
                }
                if self.to.sink.rename(free).await.is_err() {
                    let _ = self.to.sink.abort().await;
                    self.to.forget(self.key);
                    return ItemResult::failed("", FailReason::NotSaved);
                }
            }
            // The crate fills in the id.
            // A published URI must never be reopened for append or swept as a part.
            self.to.forget(self.key);
            match self.to.close().await {
                Ok(()) => ItemResult::new("", self.to.arrived()),
                Err(_) => {
                    let _ = self.to.sink.abort().await;
                    ItemResult::failed("", FailReason::NotSaved)
                }
            }
        })
    }

    fn keep(self: Box<Self>) -> BoxFuture<()> {
        if !self.to.keeps {
            return self.discard();
        }
        self.record_kept_bytes();
        Box::pin(async move {
            let _ = self.to.sink.keep().await;
        })
    }

    fn discard(self: Box<Self>) -> BoxFuture<()> {
        Box::pin(async move {
            let _ = self.to.sink.abort().await;
            self.to.forget(self.key);
        })
    }
}

#[cfg(test)]
mod loopback;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn small_reads_expose_length_changes_and_stop_at_the_first_extra_byte() {
        assert_eq!(read_small(&b""[..], 0).unwrap(), b"");
        assert_eq!(read_small(&b"abc"[..], 3).unwrap(), b"abc");
        assert_eq!(read_small(&b"ab"[..], 3).unwrap(), b"ab");
        let mut growing = &b"abcdef"[..];
        assert_eq!(read_small(&mut growing, 3).unwrap(), b"abcd");
        assert_eq!(growing, b"ef");
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn refusing_the_first_of_two_receives_does_not_end_the_second() {
        use tokio::sync::oneshot::error::TryRecvError;

        let dir = tempfile::tempdir().unwrap();
        let options = peerdrop::FolderOptions {
            budget: Some(Arc::new(peerdrop::Budget::with_free_space(|_| Some(0)))),
            ..Default::default()
        };
        let folder = peerdrop::Folder::open(dir.path(), options).unwrap();
        let start = |id| {
            let (ended, rx) = Completion::channel();
            let inner = Box::new(folder.delivery("sender", id));
            (Receiving { inner, ended }, rx)
        };
        let (first, mut one) = start("one");
        let (second, mut two) = start("two");
        let item = Item {
            id: "1".into(),
            kind: ItemKind::File,
            path: Some("a".into()),
            size: Some(42),
            ..Default::default()
        };
        assert_eq!(
            first.prepare(&[item]).await,
            Err(DeclineReason::StorageFull)
        );
        assert!(matches!(
            one.try_recv(),
            Ok(Err(DeclineReason::StorageFull))
        ));
        assert!(matches!(two.try_recv(), Err(TryRecvError::Empty)));
        drop(second);
        assert!(matches!(two.try_recv(), Err(TryRecvError::Closed)));
    }

    #[test]
    fn interrupted_sender_needs_an_answer_for_each_offered_file() {
        let sent = SentDelivery {
            replacements: Default::default(),
            id: "delivery".into(),
            root: String::new(),
            files: 2,
            offered: vec![("a".into(), 0), ("b".into(), 1)],
        };
        let saved = ItemResult::new("a", Status::Saved);
        let other = ItemResult::new("earlier", Status::Saved);
        let failed = ItemResult::failed("b", FailReason::NotReceived);
        let check = |results| checked(&sent, Ok(Answer::Ended(results))).unwrap();
        for incomplete in [
            vec![saved.clone(), other.clone()],
            vec![saved.clone(), saved.clone()],
            vec![saved.clone(), ItemResult::new("b", Status::Paused)],
        ] {
            assert_eq!(check(incomplete), (DeliveryCheck::Unknown, None));
        }
        let (check, got) = check(vec![other, failed, saved]);
        assert_eq!(check, DeliveryCheck::Settled);
        let got = got.unwrap();
        assert_eq!(got.delivery, crate::Delivery::Partial);
        let items = got.items.unwrap();
        assert_eq!((items.delivered, items.failed), (1, 1));
    }

    fn report(ends: &[SendEnd]) -> Said {
        Said {
            declined: None,
            ends: ends.to_vec(),
            cancelled: false,
            error: None,
        }
    }

    /// What Waft shows never says more than the other app did.
    #[test]
    fn a_send_ends_as_the_worst_of_its_files() {
        use SendEnd::*;
        let ended = |ends: &[SendEnd], items: &[u32]| {
            sent(&report(ends), items, &Reporter::new().0).unwrap_or_else(|end| end)
        };
        assert_eq!(ended(&[Saved, Received], &[0, 1]), End::Done);
        assert_eq!(ended(&[Skipped, Skipped], &[0, 1]), End::Declined);
        let unconfirmed = End::Failed(CoreError::Unconfirmed);
        assert_eq!(ended(&[Unconfirmed], &[0]), unconfirmed);
        // A folder with one file missing isn't there.
        let full = End::Failed(not_saved());
        assert_eq!(ended(&[Saved, Failed(FailReason::NotSaved)], &[0, 0]), full);
        let End::Tallied(why, items) = ended(&[Saved, Unconfirmed, Skipped], &[0, 1, 2]) else {
            panic!("not tallied");
        };
        assert_eq!(why, CoreError::Unconfirmed);
        let counts = (items.delivered, items.unconfirmed, items.skipped);
        assert_eq!((counts, items.total), ((1, 1, 1), 3));
    }

    #[test]
    fn a_declined_send_says_what_the_person_can_do() {
        let ended = |reason| {
            let mut report = report(&[SendEnd::NotDelivered]);
            report.declined = Some(reason);
            sent(&report, &[0], &Reporter::new().0)
        };
        assert_eq!(ended(DeclineReason::UserDeclined), Ok(End::Declined));
        let expired = Err(End::Failed(CoreError::LinkExpired));
        assert_eq!(ended(DeclineReason::TokenInvalid), expired);
        let changed = Err(End::Failed(CoreError::FilesChanged));
        assert_eq!(ended(DeclineReason::DeliveryConflict), changed);
        let nobody = Err(End::Failed(CoreError::NoAnswer));
        assert_eq!(ended(DeclineReason::NoAnswer), nobody);
    }

    /// Their device never said so itself: this side's own wait ran out (#773).
    #[test]
    fn a_wait_that_ran_out_is_no_answer_only_before_a_yes() {
        let report = Said {
            error: Some(peerdrop::Error::Timeout),
            ..report(&[SendEnd::NotDelivered])
        };
        let (reporter, _steps) = Reporter::new();
        let ended = || sent(&report, &[0], &reporter);
        assert_eq!(ended(), Err(End::Failed(CoreError::NoAnswer)));
        reporter.report(Step::Transferring);
        assert!(matches!(
            ended(),
            Err(End::Failed(CoreError::Network { .. }))
        ));
    }
}
