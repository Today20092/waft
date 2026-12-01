//! Transfer: send items to recipients, receive an offer into a sink, cancel,
//! and a typed event stream with progress, per-recipient state and route.
//!
//! How bytes move is private to this module, one adapter per protocol (see
//! [`Carrier`]); per-recipient states, progress, conflicts, cancel and History
//! are the same for all of them:
//!
//! - Contacts and Waft devices in Nearby get an offer over `waft/control/1` and
//!   fetch the items from this device's blob store (iroh-blobs), behind a
//!   per-transfer guest list.
//! - LocalSend devices in Nearby get the items over LocalSend's upload API, and
//!   push theirs to its server (`Pushed`).
//!
//! Link shares serve from a throwaway endpoint so the device key stays out of tickets.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, SendStream};
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, EndpointId};
use iroh_blobs::api::TempTag;
use iroh_blobs::format::collection::Collection;
use iroh_blobs::provider::events::{
    AbortReason, EventMask, EventSender, ObserveMode, ProviderMessage, RequestMode,
};
use iroh_blobs::ticket::BlobTicket;
use iroh_blobs::{BlobFormat, Hash, HashAndFormat};
use n0_future::StreamExt;
use n0_future::task::AbortOnDropHandle;
use n0_future::time::{Instant, timeout};
use serde::{Deserialize, Serialize};
use specta::Type;
#[cfg(not(target_family = "wasm"))]
use tokio::sync::mpsc;
use tokio::sync::{oneshot, watch};

use crate::Inner;
use crate::contacts::{Contact, ContactId, ContactKind};
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::{History, now_ms};
use crate::nearby::is_localsend;
use crate::net::{self, CONTROL_ALPN};
use crate::platform::{ItemData, Platform, lock};
use crate::settings::{Discoverability, DownloadDir};
use crate::text::safe_relative_path;
use crate::wire::{self, OfferMsg, Reply, Request};

/// Link and QR shares: `waft://receive#<ticket>`. A web host can use the same fragment.
// TODO(waft): an https fallback host for browsers once the domain exists.
const LINK_PREFIX: &str = "waft://receive#";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// Partial downloads are tagged `waft-recv-<started ms>-<root>` and kept a week.
const PARTIAL_TAG: &str = "waft-recv-";
const PARTIAL_KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Offers waiting for the user, in all and from one device.
const MAX_OFFERS_WAITING: usize = 8;
const MAX_OFFERS_PER_DEVICE: usize = 2;
/// A LocalSend sender that stops sending this long fails the receive.
#[cfg(not(target_family = "wasm"))]
const PUSH_IDLE: Duration = Duration::from_secs(60);
/// Caps on a share's metadata: 32 768 files, 4 MiB of names.
const MAX_LISTING: u64 = 32 * 32 * 1024;
const MAX_META: u64 = 4 << 20;

/// Identifies one transfer for its whole life, in events and in History.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct TransferId(pub String);

impl TransferId {
    pub(crate) fn random() -> Self {
        let mut bytes = [0u8; 12];
        getrandom::fill(&mut bytes).expect("the OS random source is available");
        Self(data_encoding::BASE32_NOPAD.encode(&bytes).to_lowercase())
    }
}

/// Who a send goes to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Recipient {
    /// A paired contact: one of my devices or another person.
    Contact { id: ContactId },
    /// An unpaired device seen in Nearby.
    Nearby {
        #[serde(rename = "deviceId")]
        device_id: String,
    },
    /// Anyone with the link or QR code.
    Link,
}

/// One file or folder to send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SendItem {
    pub name: String,
    pub size: u64,
    pub source: ItemSource,
}

/// Where the platform adapter reads an item from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ItemSource {
    /// A filesystem path (desktop) or content URI (Android).
    Path { path: String },
    /// A browser `File` registered with the web adapter under this handle.
    Browser { handle: u32 },
}

/// A link or QR ticket to receive from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Offer {
    pub ticket: String,
}

/// Where received items go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ReceiveSink {
    /// The Download folder from Settings.
    DownloadDir,
    Directory {
        path: String,
    },
    /// The browser's download mechanism.
    Browser,
}

/// How bytes travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Route {
    /// Same local network.
    Local,
    /// A direct, hole-punched path across networks.
    Direct,
    /// Through a relay that only sees encrypted traffic.
    Relay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Send,
    Receive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RecipientState {
    Waiting,
    Connecting,
    Transferring,
    Done,
    Declined,
    Failed { error: CoreError },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TransferOutcome {
    Completed,
    Cancelled,
    Failed { error: CoreError },
}

/// A device wants to send; answer with `respond_to_offer`. The transfer has
/// already emitted `Started`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct IncomingOffer {
    pub id: TransferId,
    /// The sender: a contact, or for a Nearby device its device id.
    pub from: ContactId,
    pub items: Vec<ItemSummary>,
}

/// A receive would write over files that already exist; answer with
/// `resolve_conflict` (replace, or keep both as "name (1).ext").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ReceiveConflict {
    pub transfer: TransferId,
    pub names: Vec<String>,
}

/// Name and size of one item, as shown in progress and History.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ItemSummary {
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TransferEvent {
    pub id: TransferId,
    pub change: TransferChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TransferChange {
    Started {
        direction: Direction,
        items: Vec<ItemSummary>,
        recipients: Vec<Recipient>,
    },
    /// Bytes moved for one recipient (for a receive: the sender).
    Progress {
        recipient: Recipient,
        done: u64,
        total: u64,
    },
    Recipient {
        recipient: Recipient,
        state: RecipientState,
    },
    Route {
        recipient: Recipient,
        route: Route,
    },
    /// A Link send is ready: anyone with `url` can receive.
    LinkReady {
        url: String,
    },
    Finished {
        outcome: TransferOutcome,
    },
}

/// A transfer in flight: how to cancel it and what it may be waiting on.
struct Running {
    cancel: watch::Sender<bool>,
    /// Device ids, as recipients name them.
    peers: Vec<String>,
    answer: Option<oneshot::Sender<Option<ReceiveSink>>>,
    conflict: Option<oneshot::Sender<bool>>,
}

pub(crate) struct Transfers {
    events: EventBus,
    history: Arc<History>,
    platform: Arc<dyn Platform>,
    running: Mutex<HashMap<TransferId, Running>>,
    /// Offers being checked (fetching their listing) before they can wait for
    /// an answer, per device; they count against the offer caps.
    checking: Mutex<HashMap<String, usize>>,
}

/// A place among the offers allowed to wait; freed when dropped.
pub(crate) struct OfferSlot<'a> {
    transfers: &'a Transfers,
    peer: String,
}

impl Drop for OfferSlot<'_> {
    fn drop(&mut self) {
        let mut checking = lock(&self.transfers.checking);
        if let Some(count) = checking.get_mut(&self.peer) {
            *count -= 1;
            if *count == 0 {
                checking.remove(&self.peer);
            }
        }
    }
}

impl Transfers {
    pub(crate) fn new(
        events: EventBus,
        history: Arc<History>,
        platform: Arc<dyn Platform>,
    ) -> Self {
        Self {
            events,
            history,
            platform,
            running: Mutex::new(HashMap::new()),
            checking: Mutex::new(HashMap::new()),
        }
    }

    /// Registers a transfer before its `Started` event; the receiver fires on cancel.
    fn begin(&self, id: &TransferId, peers: Vec<String>) -> Result<watch::Receiver<bool>> {
        let (cancel, rx) = watch::channel(false);
        let mut running = lock(&self.running);
        if running.contains_key(id) {
            return Err(CoreError::invalid("this transfer is already running"));
        }
        if running.is_empty() {
            self.platform.keep_alive(true);
        }
        running.insert(
            id.clone(),
            Running {
                cancel,
                peers,
                answer: None,
                conflict: None,
            },
        );
        Ok(rx)
    }

    pub(crate) fn cancel(&self, id: &TransferId) -> Result<()> {
        let mut running = lock(&self.running);
        let entry = running
            .get_mut(id)
            .ok_or_else(|| CoreError::not_found("transfer"))?;
        if let Some(answer) = entry.answer.take() {
            let _ = answer.send(None);
        }
        entry.cancel.send_replace(true);
        Ok(())
    }

    /// Cancels every transfer with `peer` (block, forget).
    pub(crate) fn cancel_with(&self, peer: EndpointId) {
        let peer = peer.to_string();
        let ids: Vec<_> = lock(&self.running)
            .iter()
            .filter(|(_, r)| r.peers.contains(&peer))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            let _ = self.cancel(&id);
        }
    }

    pub(crate) fn resolve_conflict(&self, id: &TransferId, replace: bool) -> Result<()> {
        let waiting = lock(&self.running)
            .get_mut(id)
            .and_then(|r| r.conflict.take())
            .ok_or_else(|| CoreError::not_found("conflict"))?;
        let _ = waiting.send(replace);
        Ok(())
    }

    /// Accepts (into the default place) or declines a pending incoming offer.
    pub(crate) fn respond(&self, id: &TransferId, accept: bool) -> Result<()> {
        let answer = lock(&self.running)
            .get_mut(id)
            .and_then(|r| r.answer.take())
            .ok_or_else(|| CoreError::not_found("offer"))?;
        let _ = answer.send(accept.then(default_sink));
        Ok(())
    }

    pub(crate) fn is_running(&self, id: &TransferId) -> bool {
        lock(&self.running).contains_key(id)
    }

    /// Reserves a place for an offer from `peer` before it is checked, so
    /// offers arriving together can't all pass the caps while each fetches its
    /// listing. Counts offers being checked and offers waiting for an answer.
    pub(crate) fn reserve_offer(&self, peer: &str) -> Option<OfferSlot<'_>> {
        let running = lock(&self.running);
        let mut checking = lock(&self.checking);
        let waiting = running.values().filter(|r| r.answer.is_some());
        let waiting_from_peer = waiting
            .clone()
            .filter(|r| r.peers.iter().any(|p| p == peer))
            .count();
        let total = waiting.count() + checking.values().sum::<usize>();
        let from_peer = waiting_from_peer + checking.get(peer).copied().unwrap_or(0);
        if total >= MAX_OFFERS_WAITING || from_peer >= MAX_OFFERS_PER_DEVICE {
            return None;
        }
        *checking.entry(peer.to_owned()).or_insert(0) += 1;
        Some(OfferSlot {
            transfers: self,
            peer: peer.to_owned(),
        })
    }

    fn wait_answer(&self, id: &TransferId) -> oneshot::Receiver<Option<ReceiveSink>> {
        let (tx, rx) = oneshot::channel();
        if let Some(r) = lock(&self.running).get_mut(id) {
            r.answer = Some(tx);
        }
        rx
    }

    fn wait_conflict(&self, id: &TransferId) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        if let Some(r) = lock(&self.running).get_mut(id) {
            r.conflict = Some(tx);
        }
        rx
    }

    /// The only way transfer events leave this module: History records each one
    /// before the UI hears about it.
    pub(crate) fn emit(&self, event: TransferEvent) {
        if let TransferChange::Finished { .. } = &event.change {
            let mut running = lock(&self.running);
            if running.remove(&event.id).is_some() && running.is_empty() {
                self.platform.keep_alive(false);
            }
        }
        self.history.record(&event);
        self.events.emit(CoreEvent::Transfer(event));
    }

    fn change(&self, id: &TransferId, change: TransferChange) {
        self.emit(TransferEvent {
            id: id.clone(),
            change,
        });
    }

    fn state(&self, id: &TransferId, recipient: &Recipient, state: RecipientState) {
        self.change(
            id,
            TransferChange::Recipient {
                recipient: recipient.clone(),
                state,
            },
        );
    }
}

/// Imported items, protected from garbage collection while this lives.
pub(crate) struct Content {
    pub(crate) root: Hash,
    pub(crate) items: Vec<ItemSummary>,
    total: u64,
    _tags: Vec<TempTag>,
}

/// Waits until `cancel` fires.
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    if cancel.wait_for(|c| *c).await.is_err() {
        // The transfer was dropped without cancelling; never fire.
        std::future::pending::<()>().await;
    }
}

impl Inner {
    pub(crate) async fn send(
        self: &Arc<Self>,
        items: Vec<SendItem>,
        to: Vec<Recipient>,
    ) -> Result<TransferId> {
        if items.is_empty() {
            return Err(CoreError::invalid("nothing to send"));
        }
        self.peers_of(&to)?;
        let content = Arc::new(self.import(&items).await?);
        self.send_imported(content, items, to)
    }

    /// Starts sending content already imported (the Outbox keeps it between tries).
    pub(crate) fn send_imported(
        self: &Arc<Self>,
        content: Arc<Content>,
        items: Vec<SendItem>,
        to: Vec<Recipient>,
    ) -> Result<TransferId> {
        let peers = self.peers_of(&to)?;
        let id = TransferId::random();
        let cancel = self.transfers.begin(&id, peers)?;
        self.history.remember_sources(&id, items);
        self.remember_peer_name(&id, &to);
        self.transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Send,
                items: content.items.clone(),
                recipients: to.clone(),
            },
        );
        let inner = self.clone();
        let task_id = id.clone();
        n0_future::task::spawn(async move {
            let results = n0_future::join_all(to.iter().map(|recipient| {
                inner.deliver(&task_id, &content, recipient.clone(), cancel.clone())
            }))
            .await;
            // A link share ends when the user stops it; it succeeded if anyone downloaded.
            let served_link = to
                .iter()
                .zip(&results)
                .any(|(t, r)| *t == Recipient::Link && *r == RecipientState::Done);
            let cancelled = *cancel.borrow();
            let outcome = if served_link || (!cancelled && results.contains(&RecipientState::Done))
            {
                TransferOutcome::Completed
            } else if cancelled {
                TransferOutcome::Cancelled
            } else {
                let error = results
                    .into_iter()
                    .find_map(|r| match r {
                        RecipientState::Failed { error } => Some(error),
                        _ => None,
                    })
                    .unwrap_or_else(|| CoreError::invalid("the recipient declined"));
                TransferOutcome::Failed { error }
            };
            inner
                .transfers
                .change(&task_id, TransferChange::Finished { outcome });
        });
        Ok(id)
    }

    /// The devices `to` names, after checking the list makes sense and that
    /// each one can be reached.
    fn peers_of(&self, to: &[Recipient]) -> Result<Vec<String>> {
        if to.is_empty() {
            return Err(CoreError::invalid("nobody to send to"));
        }
        if to.len() > 1 && to.contains(&Recipient::Link) {
            return Err(CoreError::invalid("a link share goes on its own"));
        }
        let mut peers = Vec::new();
        for recipient in to {
            if let Some((peer, _)) = self.carrier(recipient)? {
                peers.push(peer);
            }
        }
        Ok(peers)
    }

    /// Which protocol reaches `recipient`, with its device id; `None` for a link.
    fn carrier(&self, recipient: &Recipient) -> Result<Option<(String, Carrier)>> {
        Ok(Some(match recipient {
            Recipient::Link => return Ok(None),
            Recipient::Contact { id } => {
                self.usable_contact(id)?;
                (id.0.clone(), Carrier::Iroh(net::parse_id(&id.0)?))
            }
            Recipient::Nearby { device_id } if is_localsend(device_id) => {
                (device_id.clone(), self.localsend_carrier(device_id)?)
            }
            Recipient::Nearby { device_id } => {
                (device_id.clone(), Carrier::Iroh(net::parse_id(device_id)?))
            }
        }))
    }

    #[cfg(not(target_family = "wasm"))]
    fn localsend_carrier(&self, device_id: &str) -> Result<Carrier> {
        self.nearby
            .localsend_peer(device_id)
            .map(Carrier::LocalSend)
            .ok_or_else(|| CoreError::not_found("nearby device"))
    }

    #[cfg(target_family = "wasm")]
    fn localsend_carrier(&self, _: &str) -> Result<Carrier> {
        // TODO(waft): LocalSend needs a listening port and multicast, which
        // browsers don't have (ADR 0005).
        Err(CoreError::unimplemented("LocalSend in the browser"))
    }

    /// Reads every item through the Platform seam into the blob store.
    pub(crate) async fn import(&self, items: &[SendItem]) -> Result<Content> {
        let store = &self.node.store;
        let mut collection = Collection::default();
        let mut tags = Vec::new();
        let mut summaries = Vec::new();
        let mut total = 0;
        for item in items {
            let name = item.name.trim();
            if name.is_empty() || name.contains(['/', '\\']) {
                return Err(CoreError::invalid("an item needs a plain name"));
            }
            let mut size = 0;
            match self.platform.read_item(item.source.clone()).await? {
                ItemData::Bytes(bytes) => {
                    size = bytes.len() as u64;
                    let tag = store
                        .add_bytes(bytes)
                        .temp_tag()
                        .await
                        .map_err(CoreError::storage)?;
                    collection.push(name.to_owned(), tag.hash());
                    tags.push(tag);
                }
                #[cfg(not(target_family = "wasm"))]
                ItemData::File(file) => {
                    size = file.metadata().map_err(CoreError::platform)?.len();
                    let tag = add_open_file(store, file).await?;
                    collection.push(name.to_owned(), tag.hash());
                    tags.push(tag);
                }
                ItemData::Path(path) => {
                    for (rel, file, len) in files_in(name, &path)? {
                        let tag = add_file(store, file).await?;
                        size += len;
                        collection.push(rel, tag.hash());
                        tags.push(tag);
                    }
                }
            }
            total += size;
            summaries.push(ItemSummary {
                name: name.to_owned(),
                size,
            });
        }
        let root = collection.store(store).await.map_err(CoreError::storage)?;
        let root_hash = root.hash();
        tags.push(root);
        Ok(Content {
            root: root_hash,
            items: summaries,
            total,
            _tags: tags,
        })
    }

    async fn deliver(
        self: &Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: Recipient,
        mut cancel: watch::Receiver<bool>,
    ) -> RecipientState {
        if recipient == Recipient::Link {
            // A link share stops itself on cancel and reports whether it was used.
            let state = self
                .share_link(id, content, &recipient, cancel)
                .await
                .unwrap_or_else(|error| RecipientState::Failed { error });
            self.transfers.state(id, &recipient, state.clone());
            return state;
        }
        let work = async {
            match self.carrier(&recipient)? {
                None => unreachable!("links are handled above"),
                Some((_, Carrier::Iroh(peer))) => self.offer(id, content, &recipient, peer).await,
                #[cfg(not(target_family = "wasm"))]
                Some((_, Carrier::LocalSend(peer))) => {
                    self.offer_localsend(id, content, &recipient, peer).await
                }
            }
        };
        let state = tokio::select! {
            r = work => r.unwrap_or_else(|error| RecipientState::Failed { error }),
            () = cancelled(&mut cancel) => return RecipientState::Failed {
                error: CoreError::invalid("cancelled"),
            },
        };
        self.transfers.state(id, &recipient, state.clone());
        state
    }

    /// Offers `content` to a device over `waft/control/1`, then follows the
    /// receiver's progress reports until it is done.
    async fn offer(
        self: &Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: &Recipient,
        peer: EndpointId,
    ) -> Result<RecipientState> {
        let guests = self.node.guests.clone();
        guests.invite(content.root, peer);
        let _revoke = Defer(Some(move || guests.revoke(content.root, peer)));
        self.transfers
            .state(id, recipient, RecipientState::Connecting);
        let conn = self.control_conn(peer).await?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(CoreError::network)?;
        let offer = Request::Offer(OfferMsg {
            transfer: id.clone(),
            items: content.items.clone(),
            root: content.root.to_string(),
            addr: self.node.endpoint.addr(),
        });
        wire::write(&mut send, &offer).await?;
        self.transfers.state(id, recipient, RecipientState::Waiting);
        match wire::read(&mut recv).await? {
            Reply::Accepted => self.node.guests.refresh(content.root, peer),
            Reply::Refused => return Ok(RecipientState::Declined),
            other => return Err(unexpected(&other)),
        }
        self.transfers
            .state(id, recipient, RecipientState::Transferring);
        let _route = self.follow_route(id, recipient, conn);
        loop {
            match wire::read(&mut recv).await? {
                Reply::Progress { done } => self.transfers.change(
                    id,
                    TransferChange::Progress {
                        recipient: recipient.clone(),
                        done,
                        total: content.total,
                    },
                ),
                Reply::Done => return Ok(RecipientState::Done),
                // The receiver's own words stay out of the UI and notifications.
                Reply::Failed { .. } => {
                    return Err(CoreError::network("the receiving device stopped"));
                }
                other => return Err(unexpected(&other)),
            }
        }
    }

    /// Sends `content` to a LocalSend device with its upload API.
    #[cfg(not(target_family = "wasm"))]
    async fn offer_localsend(
        self: &Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: &Recipient,
        peer: crate::localsend::Peer,
    ) -> Result<RecipientState> {
        use crate::localsend::{OutFile, Step};
        use iroh_blobs::api::proto::BlobStatus;
        self.transfers
            .state(id, recipient, RecipientState::Connecting);
        let store = &self.node.store;
        let collection = Collection::load(content.root, store)
            .await
            .map_err(CoreError::storage)?;
        let mut files = Vec::new();
        for (name, hash) in collection.iter() {
            let BlobStatus::Complete { size } =
                store.status(*hash).await.map_err(CoreError::storage)?
            else {
                return Err(CoreError::storage("an item is missing from the store"));
            };
            files.push(OutFile {
                name: name.clone(),
                hash: *hash,
                size,
            });
        }
        let me = self.localsend_info(None);
        let delivered = self
            .localsend
            .upload(&me, &peer, store, files, |step| match step {
                Step::Waiting => self.transfers.state(id, recipient, RecipientState::Waiting),
                Step::Sending => {
                    self.transfers
                        .state(id, recipient, RecipientState::Transferring);
                    let (recipient, route) = (recipient.clone(), Route::Local);
                    self.transfers
                        .change(id, TransferChange::Route { recipient, route });
                }
                Step::Progress { done, total } => self.transfers.change(
                    id,
                    TransferChange::Progress {
                        recipient: recipient.clone(),
                        done,
                        total,
                    },
                ),
            })
            .await?;
        Ok(if delivered {
            RecipientState::Done
        } else {
            RecipientState::Declined
        })
    }

    /// The live presence connection to `peer`, or a new one.
    pub(crate) async fn control_conn(&self, peer: EndpointId) -> Result<Connection> {
        if let Some(conn) = self.contacts.link(peer) {
            return Ok(conn);
        }
        timeout(
            CONNECT_TIMEOUT,
            self.node.endpoint.connect(peer, CONTROL_ALPN),
        )
        .await
        .map_err(|_| CoreError::network("the device didn't answer"))?
        .map_err(CoreError::network)
    }

    /// Emits `Route` events for `conn` until the returned handle drops.
    fn follow_route(
        self: &Arc<Self>,
        id: &TransferId,
        recipient: &Recipient,
        conn: Connection,
    ) -> AbortOnDropHandle<()> {
        let (inner, id, recipient) = (self.clone(), id.clone(), recipient.clone());
        let mut last = None;
        AbortOnDropHandle::new(n0_future::task::spawn(async move {
            let ours = net::own_ips(&inner.node.endpoint);
            net::watch_route(&conn, &ours, |route| {
                if last != Some(route) {
                    last = Some(route);
                    inner.transfers.change(
                        &id,
                        TransferChange::Route {
                            recipient: recipient.clone(),
                            route,
                        },
                    );
                }
            })
            .await;
        }))
    }

    /// Serves `content` on a throwaway endpoint until the transfer is cancelled.
    async fn share_link(
        &self,
        id: &TransferId,
        content: &Content,
        recipient: &Recipient,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<RecipientState> {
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
            .accept(
                iroh_blobs::ALPN,
                iroh_blobs::BlobsProtocol::new(&self.node.store, Some(events)),
            )
            .spawn();
        // Never fail because no relay came online: the ticket then carries direct addresses.
        net::wait_for_relay(&endpoint).await;
        let ticket = BlobTicket::new(endpoint.addr(), content.root, BlobFormat::HashSeq);
        self.transfers.change(
            id,
            TransferChange::LinkReady {
                url: format!("{LINK_PREFIX}{ticket}"),
            },
        );
        self.transfers.state(id, recipient, RecipientState::Waiting);
        let (done_tx, mut done_rx) = tokio::sync::mpsc::channel::<()>(4);
        let mut served = false;
        loop {
            tokio::select! {
                () = cancelled(&mut cancel) => break,
                Some(()) = done_rx.recv() => {
                    served = true;
                    self.transfers.state(id, recipient, RecipientState::Done);
                }
                msg = rx.recv() => match msg {
                    Some(ProviderMessage::ObserveRequestReceived(msg)) => {
                        msg.tx.send(Err(AbortReason::Permission)).await.ok();
                    }
                    Some(ProviderMessage::GetRequestReceived(msg)) => {
                        if msg.request.hash != content.root {
                            msg.tx.send(Err(AbortReason::Permission)).await.ok();
                            continue;
                        }
                        msg.tx.send(Ok(())).await.ok();
                        self.transfers.state(id, recipient, RecipientState::Transferring);
                        // shortcut: any completed request counts as a download, including a
                        // receiver's metadata request; count bytes if this misleads.
                        let mut updates = msg.rx;
                        let done = done_tx.clone();
                        n0_future::task::spawn(async move {
                            while let Ok(Some(update)) = updates.recv().await {
                                if matches!(update, iroh_blobs::provider::events::RequestUpdate::Completed(_)) {
                                    let _ = done.send(()).await;
                                }
                            }
                        });
                    }
                    Some(_) => {}
                    None => break,
                },
            }
        }
        let _ = router.shutdown().await;
        endpoint.close().await;
        Ok(if served {
            RecipientState::Done
        } else {
            RecipientState::Failed {
                error: CoreError::invalid("cancelled"),
            }
        })
    }

    pub(crate) async fn receive(
        self: &Arc<Self>,
        offer: Offer,
        sink: ReceiveSink,
    ) -> Result<TransferId> {
        let ticket = offer.ticket.trim();
        if ticket.is_empty() {
            return Err(CoreError::invalid("the link or code is empty"));
        }
        let ticket = parse_link(ticket)?;
        let endpoint = net::ephemeral_endpoint().await?;
        let conn = timeout(
            CONNECT_TIMEOUT,
            endpoint.connect(ticket.addr().clone(), iroh_blobs::ALPN),
        )
        .await
        .map_err(|_| CoreError::network("the sender didn't answer"))?
        .map_err(CoreError::network)?;
        let (items, total) = self.fetch_listing(&conn, ticket.hash()).await?;
        let id = TransferId::random();
        let mut cancel = self.transfers.begin(&id, Vec::new())?;
        self.transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Receive,
                items,
                recipients: vec![Recipient::Link],
            },
        );
        let (inner, task_id) = (self.clone(), id.clone());
        n0_future::task::spawn(async move {
            let fetch = Fetch {
                id: &task_id,
                from: Recipient::Link,
                root: ticket.hash(),
                total,
                conn: Some(conn),
                fallback: None,
            };
            let outcome = inner.fetch_and_save(fetch, sink, &mut cancel, None).await;
            endpoint.close().await;
            inner
                .transfers
                .change(&task_id, TransferChange::Finished { outcome });
        });
        Ok(id)
    }

    /// The items of a shared collection and their total size, read from what
    /// the sender proves (sizes are verified), fetching only the metadata.
    /// Items are the top-level names, so a sent folder is one item.
    async fn fetch_listing(
        &self,
        conn: &Connection,
        root: Hash,
    ) -> Result<(Vec<ItemSummary>, u64)> {
        let store = &self.node.store;
        let (seq, sizes) =
            iroh_blobs::get::request::get_hash_seq_and_sizes(conn, &root, MAX_LISTING, None)
                .await
                .map_err(CoreError::network)?;
        if seq.get(0).is_none() || sizes[0] > MAX_META {
            return Err(CoreError::invalid("this share's list of files is unusable"));
        }
        // The hash sequence and its first child, the names, in one request on the
        // root: a link only opens requests for its root.
        let request = iroh_blobs::protocol::GetRequest::builder()
            .root(iroh_blobs::protocol::ChunkRanges::all())
            .next(iroh_blobs::protocol::ChunkRanges::all())
            .build(root);
        store
            .remote()
            .execute_get(conn.clone(), request)
            .complete()
            .await
            .map_err(CoreError::network)?;
        let collection = Collection::load(root, store)
            .await
            .map_err(CoreError::network)?;
        let mut files = Vec::new();
        for ((name, _), size) in collection.iter().zip(sizes.iter().skip(1)) {
            safe_relative_path(name)?;
            files.push((name.as_str(), *size));
        }
        top_level(files).ok_or_else(|| CoreError::invalid("the offer's sizes don't add up"))
    }

    /// Decides whether to consider an offer at all, and what it really holds.
    /// Contacts may offer; a stranger only while this device is visible to
    /// everyone and lists it in Nearby. Pending offers are capped. The items
    /// shown are read from the sender's collection (sizes verified), and an
    /// offer whose own list disagrees is refused.
    async fn check_offer(
        self: &Arc<Self>,
        peer: EndpointId,
        offer: OfferMsg,
    ) -> Option<CheckedOffer> {
        let contact = self.contacts.get(&ContactId(peer.to_string()));
        let visible = self.settings.get().discoverability == Discoverability::Everyone;
        let from = match &contact {
            Some(c) if !c.blocked => Recipient::Contact { id: c.id.clone() },
            None if visible && self.nearby.lists(peer) => Recipient::Nearby {
                device_id: peer.to_string(),
            },
            _ => return None,
        };
        // The fallback address must be the device we're talking to.
        if offer.addr.id != peer {
            return None;
        }
        let root = offer.root.parse::<Hash>().ok()?;
        let named_safely = offer
            .items
            .iter()
            .all(|i| !i.name.contains('/') && safe_relative_path(&i.name).is_ok());
        if offer.items.is_empty() || !named_safely {
            return None;
        }
        let conn = self
            .blob_conn(Some((peer, offer.addr.clone())))
            .await
            .ok()?;
        let (items, total) = self.fetch_listing(&conn, root).await.ok()?;
        if items != offer.items {
            return None;
        }
        Some(CheckedOffer {
            from,
            contact,
            root,
            items,
            total,
            addr: offer.addr,
        })
    }

    /// Handles an `Offer` from `conn`'s device.
    pub(crate) async fn on_offer(
        self: &Arc<Self>,
        conn: Connection,
        offer: OfferMsg,
        mut send: SendStream,
        mut recv: iroh::endpoint::RecvStream,
    ) {
        let peer = conn.remote_id();
        let Some(slot) = self.transfers.reserve_offer(&peer.to_string()) else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        let Some(CheckedOffer {
            from,
            contact,
            root,
            items,
            total,
            addr,
        }) = self.check_offer(peer, offer).await
        else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        // A local id: the sender's id names its own transfer, not this one.
        let id = TransferId::random();
        let Ok(mut cancel) = self.transfers.begin(&id, vec![peer.to_string()]) else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        let offered = items.clone();
        self.remember_peer_name(&id, std::slice::from_ref(&from));
        self.transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Receive,
                items,
                recipients: vec![from.clone()],
            },
        );
        let settings = self.settings.get();
        let auto = contact.as_ref().is_some_and(|c| {
            c.trusted || (c.kind == ContactKind::MyDevice && settings.auto_accept_from_my_devices)
        });
        let sink = if auto {
            drop(slot);
            Some(default_sink())
        } else {
            // The sender gives up by cancelling or going away.
            let gone = wire::read::<Reply>(&mut recv);
            self.ask(&id, &peer.to_string(), offered, slot, gone, &mut cancel)
                .await
        };
        let Some(sink) = sink else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            self.transfers.change(
                &id,
                TransferChange::Finished {
                    outcome: TransferOutcome::Cancelled,
                },
            );
            return;
        };
        let outcome = match wire::write(&mut send, &Reply::Accepted).await {
            Ok(()) => {
                let fetch = Fetch {
                    id: &id,
                    from,
                    root,
                    total,
                    conn: None,
                    fallback: Some((peer, addr)),
                };
                self.fetch_and_save(fetch, sink, &mut cancel, Some(&mut send))
                    .await
            }
            Err(error) => TransferOutcome::Failed { error },
        };
        let reply = match &outcome {
            TransferOutcome::Completed => Reply::Done,
            // Fixed words: the error may name local paths or the user.
            TransferOutcome::Failed { .. } => Reply::Failed {
                reason: "failed".into(),
            },
            TransferOutcome::Cancelled => Reply::Failed {
                reason: "cancelled".into(),
            },
        };
        let _ = wire::write(&mut send, &reply).await;
        let _ = send.finish();
        self.transfers
            .change(&id, TransferChange::Finished { outcome });
    }

    /// Tells History who a one-device transfer is with, by name, while the
    /// name is at hand: a Nearby device may be gone by the time it ends.
    fn remember_peer_name(&self, id: &TransferId, with: &[Recipient]) {
        let name = match with {
            [Recipient::Contact { id }] => self.contacts.get(id).map(|c| c.name),
            [Recipient::Nearby { device_id }] => self
                .nearby
                .list()
                .into_iter()
                .find(|d| &d.id == device_id)
                .map(|d| d.name),
            _ => None,
        };
        if let Some(name) = name {
            self.history.remember_peer_name(id, name);
        }
    }

    /// Asks the user about an offer from device `from` (`IncomingOffer`).
    /// `None`: declined, cancelled, or the sender gave up first (`gone`).
    async fn ask(
        &self,
        id: &TransferId,
        from: &str,
        items: Vec<ItemSummary>,
        slot: OfferSlot<'_>,
        gone: impl Future,
        cancel: &mut watch::Receiver<bool>,
    ) -> Option<ReceiveSink> {
        let answer = self.transfers.wait_answer(id);
        // Now counted as waiting for an answer.
        drop(slot);
        self.events.emit(CoreEvent::IncomingOffer(IncomingOffer {
            id: id.clone(),
            from: ContactId(from.to_owned()),
            items,
        }));
        tokio::select! {
            a = answer => a.ok().flatten(),
            _ = gone => None,
            () = cancelled(cancel) => None,
        }
    }

    /// An offer a LocalSend device pushes. Asks the user (always: a LocalSend
    /// device can't be a contact), answers on `answer`, then saves the files
    /// the adapter receives like any other receive. Dropping `answer`'s
    /// receiver means the sender gave up.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn receive_pushed(
        self: &Arc<Self>,
        from: String,
        files: Vec<(String, u64)>,
        answer: oneshot::Sender<bool>,
        pushed: mpsc::Receiver<Pushed>,
    ) {
        let inner = self.clone();
        n0_future::task::spawn(async move { inner.run_pushed(from, files, answer, pushed).await });
    }

    #[cfg(not(target_family = "wasm"))]
    async fn run_pushed(
        self: Arc<Self>,
        from: String,
        files: Vec<(String, u64)>,
        mut answer: oneshot::Sender<bool>,
        mut pushed: mpsc::Receiver<Pushed>,
    ) {
        // The server refuses sizes that overflow; this only double-checks.
        let Some((items, total)) =
            top_level(files.iter().map(|(name, size)| (name.as_str(), *size)))
        else {
            let _ = answer.send(false);
            return;
        };
        let Some(slot) = self.transfers.reserve_offer(&from) else {
            let _ = answer.send(false);
            return;
        };
        let id = TransferId::random();
        let Ok(mut cancel) = self.transfers.begin(&id, vec![from.clone()]) else {
            let _ = answer.send(false);
            return;
        };
        let recipient = Recipient::Nearby {
            device_id: from.clone(),
        };
        self.remember_peer_name(&id, std::slice::from_ref(&recipient));
        self.transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Receive,
                items: items.clone(),
                recipients: vec![recipient.clone()],
            },
        );
        let sink = self
            .ask(&id, &from, items, slot, answer.closed(), &mut cancel)
            .await;
        let outcome = match sink {
            Some(sink) => match answer.send(true) {
                Ok(()) => {
                    let expected = (total, files.len());
                    self.save_pushed(&id, &recipient, expected, &mut pushed, sink, &mut cancel)
                        .await
                }
                Err(_) => TransferOutcome::Cancelled,
            },
            None => {
                let _ = answer.send(false);
                TransferOutcome::Cancelled
            }
        };
        self.transfers
            .change(&id, TransferChange::Finished { outcome });
    }

    /// Collects `count` pushed files into the store, then saves them.
    #[cfg(not(target_family = "wasm"))]
    async fn save_pushed(
        self: &Arc<Self>,
        id: &TransferId,
        from: &Recipient,
        (total, count): (u64, usize),
        pushed: &mut mpsc::Receiver<Pushed>,
        sink: ReceiveSink,
        cancel: &mut watch::Receiver<bool>,
    ) -> TransferOutcome {
        self.transfers.state(id, from, RecipientState::Transferring);
        let (recipient, route) = (from.clone(), Route::Local);
        self.transfers
            .change(id, TransferChange::Route { recipient, route });
        let save_cancel = cancel.clone();
        let progress = |done| {
            let recipient = from.clone();
            self.transfers.change(
                id,
                TransferChange::Progress {
                    recipient,
                    done,
                    total,
                },
            );
        };
        let work = async {
            let mut collection = Collection::default();
            let mut tags = Vec::new();
            let (mut done, mut last) = (0, Instant::now());
            while tags.len() < count {
                let next = timeout(PUSH_IDLE, pushed.recv())
                    .await
                    .map_err(|_| CoreError::network("the sending device stopped"))?;
                match next {
                    Some(Pushed::Bytes(n)) => {
                        done += n;
                        if last.elapsed() >= PROGRESS_EVERY {
                            last = Instant::now();
                            progress(done);
                        }
                    }
                    Some(Pushed::File { name, tag }) => {
                        collection.push(name, tag.hash());
                        tags.push(tag);
                    }
                    Some(Pushed::Failed(error)) => return Err(error),
                    // The sender cancelled.
                    Some(Pushed::Stopped) | None => return Ok(false),
                }
            }
            progress(total);
            let store = &self.node.store;
            let root = collection.store(store).await.map_err(CoreError::storage)?;
            let saved = self.save(id, root.hash(), sink, save_cancel).await?;
            drop((root, tags));
            self.history.remember_saved(id, saved);
            Ok(true)
        };
        let result = tokio::select! {
            r = work => r,
            () = cancelled(cancel) => return TransferOutcome::Cancelled,
        };
        match result {
            Ok(true) => {
                self.transfers.state(id, from, RecipientState::Done);
                TransferOutcome::Completed
            }
            Ok(false) => TransferOutcome::Cancelled,
            Err(error) => {
                let state = RecipientState::Failed {
                    error: error.clone(),
                };
                self.transfers.state(id, from, state);
                TransferOutcome::Failed { error }
            }
        }
    }

    /// Fetches a collection (resuming whatever is already local), then saves it.
    async fn fetch_and_save(
        self: &Arc<Self>,
        fetch: Fetch<'_>,
        sink: ReceiveSink,
        cancel: &mut watch::Receiver<bool>,
        mut report: Option<&mut SendStream>,
    ) -> TransferOutcome {
        let store = &self.node.store;
        let content = HashAndFormat::hash_seq(fetch.root);
        // A named tag keeps partial data through restarts, so a retry resumes;
        // its name carries the time, so a startup sweep can drop old ones.
        let tag = format!("{PARTIAL_TAG}{}-{}", now_ms(), fetch.root);
        let save_cancel = cancel.clone();
        let work = async {
            self.drop_partial_tags(|_, root| root == fetch.root).await;
            store
                .tags()
                .set(&tag, content)
                .await
                .map_err(CoreError::storage)?;
            let conn = match fetch.conn.clone() {
                Some(conn) => conn,
                None => self.blob_conn(fetch.fallback.clone()).await?,
            };
            self.transfers
                .state(fetch.id, &fetch.from, RecipientState::Transferring);
            let _route = self.follow_route(fetch.id, &fetch.from, conn.clone());
            let local = store
                .remote()
                .local(content)
                .await
                .map_err(CoreError::storage)?
                .local_bytes();
            let mut progress = store.remote().fetch(conn, content).stream();
            let mut last = Instant::now();
            while let Some(item) = progress.next().await {
                match item {
                    iroh_blobs::api::remote::GetProgressItem::Progress(n) => {
                        if last.elapsed() < PROGRESS_EVERY {
                            continue;
                        }
                        last = Instant::now();
                        let done = local + n;
                        self.transfers.change(
                            fetch.id,
                            TransferChange::Progress {
                                recipient: fetch.from.clone(),
                                done,
                                total: fetch.total,
                            },
                        );
                        if let Some(send) = report.as_deref_mut() {
                            wire::write(send, &Reply::Progress { done }).await?;
                        }
                    }
                    iroh_blobs::api::remote::GetProgressItem::Done(_) => break,
                    iroh_blobs::api::remote::GetProgressItem::Error(e) => {
                        return Err(CoreError::network(e));
                    }
                }
            }
            self.transfers.change(
                fetch.id,
                TransferChange::Progress {
                    recipient: fetch.from.clone(),
                    done: fetch.total,
                    total: fetch.total,
                },
            );
            let saved = self.save(fetch.id, fetch.root, sink, save_cancel).await?;
            let _ = store.tags().delete(&tag).await;
            self.history.remember_saved(fetch.id, saved);
            Ok(())
        };
        let result = tokio::select! {
            r = work => r,
            () = cancelled(cancel) => {
                // Cancelled on purpose: nothing to resume, let the data go.
                let _ = store.tags().delete(&tag).await;
                return TransferOutcome::Cancelled;
            }
        };
        match result {
            Ok(()) => {
                self.transfers
                    .state(fetch.id, &fetch.from, RecipientState::Done);
                TransferOutcome::Completed
            }
            Err(error) => {
                self.transfers.state(
                    fetch.id,
                    &fetch.from,
                    RecipientState::Failed {
                        error: error.clone(),
                    },
                );
                TransferOutcome::Failed { error }
            }
        }
    }

    /// Deletes partial-download tags for which `drop(started_ms, root)` holds.
    async fn drop_partial_tags(&self, drop: impl Fn(u64, Hash) -> bool) {
        let tags = &self.node.store.tags();
        let Ok(list) = tags.list_prefix(PARTIAL_TAG).await else {
            return;
        };
        let names: Vec<_> = list
            .filter_map(|info| info.ok())
            .map(|info| String::from_utf8_lossy(info.name.as_ref()).into_owned())
            .collect()
            .await;
        for name in names {
            let parsed = name
                .strip_prefix(PARTIAL_TAG)
                .and_then(|rest| rest.split_once('-'))
                .and_then(|(ms, root)| Some((ms.parse().ok()?, root.parse().ok()?)));
            // Unreadable names are ours too (the prefix says so): drop them.
            if parsed.is_none_or(|(ms, root)| drop(ms, root)) {
                let _ = tags.delete(&name).await;
            }
        }
    }

    /// Drops partial downloads nobody resumed within a week.
    pub(crate) async fn sweep_partials(&self) {
        let cutoff = now_ms().saturating_sub(PARTIAL_KEEP_MS);
        self.drop_partial_tags(|started, _| started < cutoff).await;
    }

    /// A blob connection to the sender over the warm route, falling back to the
    /// addresses it sent with the offer.
    async fn blob_conn(&self, fallback: Option<(EndpointId, EndpointAddr)>) -> Result<Connection> {
        let (peer, addr) = fallback.ok_or_else(|| CoreError::network("no sender address"))?;
        let endpoint: &Endpoint = &self.node.endpoint;
        match timeout(CONNECT_TIMEOUT, endpoint.connect(peer, iroh_blobs::ALPN)).await {
            Ok(Ok(conn)) => Ok(conn),
            _ => timeout(CONNECT_TIMEOUT, endpoint.connect(addr, iroh_blobs::ALPN))
                .await
                .map_err(|_| CoreError::network("the sender didn't answer"))?
                .map_err(CoreError::network),
        }
    }

    /// Writes a fetched collection into `sink`; returns where it landed.
    async fn save(
        &self,
        id: &TransferId,
        root: Hash,
        sink: ReceiveSink,
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<String>> {
        let store = &self.node.store;
        let collection = Collection::load(root, store)
            .await
            .map_err(CoreError::storage)?;
        let mut files = Vec::new();
        for (name, hash) in collection.iter() {
            safe_relative_path(name)?;
            files.push((name.clone(), *hash));
        }
        let dir = match sink {
            ReceiveSink::Browser => {
                let out = self.platform.create_sink().await?;
                let mut taken = Vec::new();
                for (name, _) in &files {
                    if out.exists(name.clone()).await? {
                        taken.push(name.clone());
                    }
                }
                let replace = self.ask_conflict(id, &taken, cancel).await?;
                for (mut name, hash) in files {
                    if !replace && taken.contains(&name) {
                        let mut n = 1;
                        while out.exists(numbered(&name, n)).await? {
                            n += 1;
                        }
                        name = numbered(&name, n);
                    }
                    let bytes = store.get_bytes(hash).await.map_err(CoreError::storage)?;
                    out.write(name, bytes.to_vec()).await?;
                }
                out.finish().await?;
                return Ok(None);
            }
            ReceiveSink::Directory { path } => std::path::PathBuf::from(path),
            ReceiveSink::DownloadDir => match self.settings.get().download_dir {
                DownloadDir::Path { path } => path.into(),
                DownloadDir::Default => self
                    .platform
                    .download_dir()
                    .ok_or_else(|| CoreError::platform("no download folder"))?,
            },
        };
        self.export(id, &dir, files, cancel).await
    }

    /// Asks keep-both-or-replace when `taken` isn't empty; `true` means replace.
    async fn ask_conflict(
        &self,
        id: &TransferId,
        taken: &[String],
        mut cancel: watch::Receiver<bool>,
    ) -> Result<bool> {
        if taken.is_empty() {
            return Ok(true);
        }
        let answer = self.transfers.wait_conflict(id);
        self.events
            .emit(CoreEvent::ReceiveConflict(ReceiveConflict {
                transfer: id.clone(),
                names: taken.to_vec(),
            }));
        tokio::select! {
            a = answer => a.map_err(|_| CoreError::invalid("cancelled")),
            () = cancelled(&mut cancel) => Err(CoreError::invalid("cancelled")),
        }
    }

    #[cfg(target_family = "wasm")]
    async fn export(
        &self,
        _: &TransferId,
        _: &std::path::Path,
        _: Vec<(String, Hash)>,
        _: watch::Receiver<bool>,
    ) -> Result<Option<String>> {
        Err(CoreError::unimplemented(
            "saving to a folder in the browser",
        ))
    }

    #[cfg(not(target_family = "wasm"))]
    async fn export(
        &self,
        id: &TransferId,
        dir: &std::path::Path,
        files: Vec<(String, Hash)>,
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<String>> {
        let folder = dir.to_string_lossy().into_owned();
        if folder.starts_with("content://") {
            return self.export_via_platform(&folder, files).await;
        }
        let dir = std::path::absolute(dir).map_err(CoreError::storage)?;
        let at = |name: &str| {
            let rel = safe_relative_path(name)?;
            if through_link(&dir, &rel) {
                return Err(CoreError::invalid(format!(
                    "{name:?} would be saved through a link in the download folder"
                )));
            }
            Ok(dir.join(rel))
        };
        let mut taken = Vec::new();
        for (name, _) in &files {
            if at(name)?.exists() {
                taken.push(name.clone());
            }
        }
        let replace = self.ask_conflict(id, &taken, cancel).await?;
        let mut saved = Vec::new();
        for (name, hash) in &files {
            let mut target = at(name)?;
            if target.exists() {
                if replace {
                    std::fs::remove_file(&target).map_err(CoreError::storage)?;
                } else {
                    let mut n = 1;
                    while at(&numbered(name, n))?.exists() {
                        n += 1;
                    }
                    target = at(&numbered(name, n))?;
                }
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(CoreError::storage)?;
            }
            self.node
                .store
                .export(*hash, &target)
                .finish()
                .await
                .map_err(CoreError::storage)?;
            saved.push(target);
        }
        // One file: reveal the file itself; several: the folder they went to.
        let shown = match saved.as_slice() {
            [one] => one.clone(),
            _ => dir,
        };
        Ok(Some(shown.to_string_lossy().into_owned()))
    }

    /// For a folder only the platform can write (an Android tree URI): stage
    /// each file in app storage, then hand it over. The platform names
    /// duplicates, so there is no conflict question.
    #[cfg(not(target_family = "wasm"))]
    async fn export_via_platform(
        &self,
        folder: &str,
        files: Vec<(String, Hash)>,
    ) -> Result<Option<String>> {
        let staging = self
            .platform
            .data_dir()
            .or_else(|| self.platform.download_dir())
            .ok_or_else(|| CoreError::platform("no place to stage received files"))?
            .join("received");
        let staging = std::path::absolute(staging).map_err(CoreError::storage)?;
        for (name, hash) in files {
            let target = staging.join(safe_relative_path(&name)?);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(CoreError::storage)?;
            }
            let _ = std::fs::remove_file(&target);
            self.node
                .store
                .export(hash, &target)
                .finish()
                .await
                .map_err(CoreError::storage)?;
            self.platform.save_received(target, &name, folder)?;
        }
        Ok(Some(folder.to_owned()))
    }
}

/// Where offers go when accepted without choosing: the Download folder, or
/// the browser's download.
fn default_sink() -> ReceiveSink {
    if cfg!(target_family = "wasm") {
        ReceiveSink::Browser
    } else {
        ReceiveSink::DownloadDir
    }
}

/// `"dir/a.txt", 2` gives `"dir/a (2).txt"`.
fn numbered(name: &str, n: u32) -> String {
    let (dir, file) = name.rsplit_once('/').unwrap_or(("", name));
    let (stem, ext) = match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (file, String::new()),
    };
    let file = format!("{stem} ({n}){ext}");
    if dir.is_empty() {
        file
    } else {
        format!("{dir}/{file}")
    }
}

/// How one recipient's bytes travel: Transfer's private seam, one adapter per
/// protocol. The rest of a transfer doesn't depend on which.
enum Carrier {
    /// Waft devices: an offer over `waft/control/1`, then iroh-blobs.
    Iroh(EndpointId),
    /// LocalSend devices: their HTTPS upload API.
    #[cfg(not(target_family = "wasm"))]
    LocalSend(crate::localsend::Peer),
}

/// What LocalSend's server hands a receive once the user accepted.
#[cfg(not(target_family = "wasm"))]
pub(crate) enum Pushed {
    /// Bytes arrived, for progress.
    Bytes(u64),
    /// One whole file is in the store.
    File { name: String, tag: TempTag },
    /// A file arrived damaged: the receive fails.
    Failed(CoreError),
    /// The sender cancelled.
    Stopped,
}

/// The top-level items of a file list, with summed sizes, and the total: a
/// folder's files ("folder/a.txt") make one item. `None` when the sizes (the
/// sender's word) overflow.
fn top_level<'a>(
    files: impl IntoIterator<Item = (&'a str, u64)>,
) -> Option<(Vec<ItemSummary>, u64)> {
    let mut items: Vec<ItemSummary> = Vec::new();
    let mut total = 0u64;
    for (name, size) in files {
        total = total.checked_add(size)?;
        let top = name.split('/').next().unwrap_or(name);
        match items.iter_mut().find(|i| i.name == top) {
            // Can't overflow: no item is bigger than the total.
            Some(item) => item.size += size,
            None => items.push(ItemSummary {
                name: top.to_owned(),
                size,
            }),
        }
    }
    Some((items, total))
}

/// An offer worth asking about, with what its collection really holds.
struct CheckedOffer {
    from: Recipient,
    contact: Option<Contact>,
    root: Hash,
    items: Vec<ItemSummary>,
    total: u64,
    addr: EndpointAddr,
}

/// Where a receive fetches from.
struct Fetch<'a> {
    id: &'a TransferId,
    from: Recipient,
    root: Hash,
    total: u64,
    /// An open blob connection (link receives).
    conn: Option<Connection>,
    /// Who to dial otherwise, and the addresses to fall back on.
    fallback: Option<(EndpointId, EndpointAddr)>,
}

/// Runs a closure when dropped.
struct Defer<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for Defer<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

fn unexpected(reply: &Reply) -> CoreError {
    CoreError::network(format!("unexpected reply {reply:?}"))
}

/// Accepts `waft://receive#<ticket>`, any URL ending in `/receive#<ticket>`, or a bare ticket.
fn parse_link(link: &str) -> Result<BlobTicket> {
    let raw = link
        .rsplit_once("receive#")
        .map_or(link, |(_, ticket)| ticket);
    let ticket: BlobTicket = raw
        .parse()
        .map_err(|_| CoreError::invalid("this isn't a Waft link"))?;
    if ticket.format() != BlobFormat::HashSeq {
        return Err(CoreError::invalid("this isn't a Waft link"));
    }
    Ok(ticket)
}

/// Whether `rel` under `dir` passes through a symbolic link or junction, which
/// could send a received file somewhere outside the download folder.
#[cfg(not(target_family = "wasm"))]
fn through_link(dir: &std::path::Path, rel: &std::path::Path) -> bool {
    let mut path = dir.to_path_buf();
    rel.components().any(|part| {
        path.push(part);
        std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
    })
}

/// Every file under `path` as (collection name, path, size). A file gives one
/// entry named `name`; a folder gives `name/sub/file` entries.
#[cfg(not(target_family = "wasm"))]
fn files_in(name: &str, path: &std::path::Path) -> Result<Vec<(String, std::path::PathBuf, u64)>> {
    let meta = std::fs::metadata(path).map_err(CoreError::platform)?;
    if meta.is_file() {
        return Ok(vec![(name.to_owned(), path.to_owned(), meta.len())]);
    }
    let mut out = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(path)
        .map_err(CoreError::platform)?
        .collect::<std::io::Result<_>>()
        .map_err(CoreError::platform)?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        // Links inside a sent folder are skipped, not followed: a link back up
        // the tree would loop, and one elsewhere would send files nobody picked.
        // The item the user picked is followed even if it is a link.
        if entry.file_type().map_err(CoreError::platform)?.is_symlink() {
            continue;
        }
        let child = format!("{name}/{}", entry.file_name().to_string_lossy());
        out.extend(files_in(&child, &entry.path())?);
    }
    Ok(out)
}

#[cfg(target_family = "wasm")]
fn files_in(_: &str, _: &std::path::Path) -> Result<Vec<(String, std::path::PathBuf, u64)>> {
    Err(CoreError::unimplemented("files by path in the browser"))
}

/// Adds a file without copying it where the store allows.
#[cfg(not(target_family = "wasm"))]
async fn add_file(store: &iroh_blobs::api::Store, path: std::path::PathBuf) -> Result<TempTag> {
    use iroh_blobs::api::blobs::{AddPathOptions, ImportMode};
    let path = std::path::absolute(path).map_err(CoreError::platform)?;
    store
        .add_path_with_opts(AddPathOptions {
            path,
            format: BlobFormat::Raw,
            mode: ImportMode::TryReference,
        })
        .temp_tag()
        .await
        .map_err(CoreError::storage)
}

/// Copies an open file into the store, reading it off the async threads.
#[cfg(not(target_family = "wasm"))]
async fn add_open_file(store: &iroh_blobs::api::Store, mut file: std::fs::File) -> Result<TempTag> {
    use std::io::Read;
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<bytes::Bytes>>(4);
    tokio::task::spawn_blocking(move || {
        let mut buf = vec![0; 256 * 1024];
        loop {
            let chunk = match file.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => Ok(bytes::Bytes::copy_from_slice(&buf[..n])),
                Err(e) => Err(e),
            };
            let failed = chunk.is_err();
            if tx.blocking_send(chunk).is_err() || failed {
                return;
            }
        }
    });
    let chunks = n0_future::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|chunk| (chunk, rx))
    });
    store
        .add_stream(chunks)
        .await
        .temp_tag()
        .await
        .map_err(CoreError::storage)
}

#[cfg(target_family = "wasm")]
async fn add_file(_: &iroh_blobs::api::Store, _: std::path::PathBuf) -> Result<TempTag> {
    Err(CoreError::unimplemented("files by path in the browser"))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoPlatform;

    impl Platform for NoPlatform {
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

    #[test]
    fn offers_being_checked_count_against_the_caps() {
        let events = EventBus::new();
        let history = Arc::new(History::load(
            Arc::new(crate::platform::MemoryStorage::default()),
            events.clone(),
        ));
        let transfers = Transfers::new(events, history, Arc::new(NoPlatform));
        let peer = || iroh::SecretKey::generate().public().to_string();
        let one = peer();
        let first = transfers.reserve_offer(&one).unwrap();
        let _second = transfers.reserve_offer(&one).unwrap();
        assert!(transfers.reserve_offer(&one).is_none(), "per device");
        drop(first);
        let _again = transfers.reserve_offer(&one).unwrap();
        let others: Vec<_> = (0..MAX_OFFERS_WAITING - MAX_OFFERS_PER_DEVICE)
            .map(|_| transfers.reserve_offer(&peer()).unwrap())
            .collect();
        assert!(transfers.reserve_offer(&peer()).is_none(), "in all");
        drop(others);
        assert!(transfers.reserve_offer(&peer()).is_some());
    }

    #[test]
    fn ids_are_unique() {
        assert_ne!(TransferId::random(), TransferId::random());
    }

    #[cfg(unix)]
    #[test]
    fn exports_do_not_follow_links() {
        let outside = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), downloads.path().join("docs")).unwrap();
        let rel = std::path::Path::new("docs/a.txt");
        assert!(through_link(downloads.path(), rel));
        assert!(!through_link(
            downloads.path(),
            std::path::Path::new("other/a.txt")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn sent_folders_skip_links_inside() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pics");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.jpg"), b"a").unwrap();
        std::os::unix::fs::symlink(&folder, folder.join("loop")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", folder.join("elsewhere")).unwrap();
        let files = files_in("pics", &folder).unwrap();
        let names: Vec<_> = files.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(names, ["pics/a.jpg"]);
    }

    #[test]
    fn links_parse_with_or_without_prefix() {
        assert!(parse_link("https://example.com").is_err());
        assert!(parse_link("waft://receive#nope").is_err());
    }

    #[test]
    fn keep_both_numbers_the_file_name() {
        assert_eq!(numbered("a.txt", 1), "a (1).txt");
        assert_eq!(numbered("dir/a.tar.gz", 2), "dir/a.tar (2).gz");
        assert_eq!(numbered(".env", 1), ".env (1)");
        assert_eq!(numbered("dir.d/README", 3), "dir.d/README (3)");
    }
}
