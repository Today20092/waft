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
use crate::platform::{FileSink, ItemData, Platform, lock, random_bytes};
use crate::settings::{Discoverability, DownloadDir};
use crate::text::{display_name, safe_relative_path};
use crate::wire::{self, OfferMsg, Reply, Request};

/// Link and QR shares. The site serves the web app at this path, so a browser
/// without Waft can open it; the fragment never reaches the server. Android
/// opens it in the app (App Links); `waft://receive#` links still parse.
const LINK_PREFIX: &str = "https://usewaft.app/receive#";
/// How long a link share serves before it stops by itself.
pub(crate) const LINK_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// The most a browser sends at once: about 1.5 GB.
const BROWSER_SEND_MAX: u64 = 1_500_000_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// How much of a browser receive is handed to the page at a time.
const SINK_CHUNK: usize = 1 << 20;
/// Partial downloads are tagged `waft-recv-<started ms>-<root>` and kept a week.
const PARTIAL_TAG: &str = "waft-recv-";
const PARTIAL_KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Offers waiting for the user, in all and from one device.
const MAX_OFFERS_WAITING: usize = 8;
/// How long a send waits on a person at the other end (to answer an offer, or
/// a question about a file that is already there) before giving up.
const ANSWER_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(10 * 60)
};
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
        Self(
            data_encoding::BASE32_NOPAD
                .encode(&random_bytes::<12>())
                .to_lowercase(),
        )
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
    /// Whoever types the Wormhole code, in any Magic Wormhole app. The code
    /// arrives in a `wormholeCodeReady` change.
    Wormhole,
}

/// One file or folder to send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SendItem {
    pub name: String,
    pub size: u64,
    /// How many files a folder holds, when its path was described. `None` for a file.
    pub files: Option<u32>,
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
    /// A link share reached its time limit and stopped serving.
    Expired,
    Failed {
        error: CoreError,
    },
}

/// A device wants to send; answer with `respond_to_offer`. The transfer has
/// already emitted `Started`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct IncomingOffer {
    pub id: TransferId,
    /// The sender: a contact, or for a Nearby device its device id.
    pub from: ContactId,
    pub items: Vec<ItemSummary>,
    /// Who is asking; `None` for a stranger that didn't say.
    pub sender: Option<OfferSender>,
}

/// The sender as shown to the person asked. A contact is shown by the name and
/// photo saved here, whatever the offer says; a stranger by what it claims,
/// cleaned, with `known` false so the screen can say it is unverified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct OfferSender {
    pub name: String,
    pub photo: Option<String>,
    pub known: bool,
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
        /// When the link stops working (milliseconds since the Unix epoch).
        #[serde(rename = "expiresAtMs")]
        expires_at_ms: u64,
    },
    /// A Wormhole send is ready: whoever types `code` receives. It works once.
    WormholeCodeReady {
        code: String,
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
    /// Descriptors the store reads through `/proc/self/fd/N`, per hash.
    #[cfg(not(target_family = "wasm"))]
    descriptors: Descriptors,
    /// Tests shorten a link's lifetime here instead of waiting a day.
    #[cfg(test)]
    pub(crate) link_lifetime: Mutex<Duration>,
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
            #[cfg(not(target_family = "wasm"))]
            descriptors: Descriptors::default(),
            #[cfg(test)]
            link_lifetime: Mutex::new(LINK_LIFETIME),
        }
    }

    fn link_lifetime(&self) -> Duration {
        #[cfg(test)]
        return *lock(&self.link_lifetime);
        #[cfg(not(test))]
        LINK_LIFETIME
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
    /// before the UI hears about it. A transfer is in History before it stops
    /// running, so no one sees it as neither (the Outbox would send it again).
    pub(crate) fn emit(&self, event: TransferEvent) {
        self.history.record(&event);
        if let TransferChange::Finished { .. } = &event.change {
            let mut running = lock(&self.running);
            if running.remove(&event.id).is_some() && running.is_empty() {
                self.platform.keep_alive(false);
            }
        }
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
    /// Files the store reads in place, as they were when imported.
    referenced: Vec<Referenced>,
    /// Entries read through descriptors held in `descriptors`: dropped with
    /// them, since the numbers get reused and would then point at some other file.
    #[cfg(not(target_family = "wasm"))]
    by_descriptor: Vec<Hash>,
    #[cfg(not(target_family = "wasm"))]
    descriptors: Descriptors,
    #[cfg(not(target_family = "wasm"))]
    store: iroh_blobs::api::Store,
}

#[cfg(not(target_family = "wasm"))]
impl Drop for Content {
    fn drop(&mut self) {
        let hashes = std::mem::take(&mut self.by_descriptor);
        if hashes.is_empty() {
            return;
        }
        // Release ours first, so `forget` sees only other holders' tags.
        self._tags.clear();
        let hashes: Vec<Hash> = hashes
            .into_iter()
            .filter(|hash| self.descriptors.release(hash))
            .collect();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let store = self.store.clone();
            rt.spawn(async move { forget(&store, hashes).await });
        }
    }
}

/// Open descriptors per hash. Sends of one file share one store entry, which
/// reads the first send's `/proc/self/fd/N`, so every descriptor stays open
/// until the last send of that hash ends.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Default)]
pub(crate) struct Descriptors(Arc<Mutex<HashMap<Hash, Vec<std::fs::File>>>>);

#[cfg(not(target_family = "wasm"))]
impl Descriptors {
    fn hold(&self, hash: Hash, file: std::fs::File) {
        lock(&self.0).entry(hash).or_default().push(file);
    }

    /// Lets go of one send's hold; true when it was the last.
    fn release(&self, hash: &Hash) -> bool {
        let mut map = lock(&self.0);
        let Some(files) = map.get_mut(hash) else {
            return true;
        };
        // Pop from the end: the first descriptor is the one the entry reads.
        files.pop();
        if files.is_empty() {
            map.remove(hash);
            return true;
        }
        false
    }
}

/// A file sent from where it lies, and how it looked when imported.
struct Referenced {
    name: String,
    path: std::path::PathBuf,
    stamp: Option<(u64, std::time::SystemTime)>,
}

/// A file's length and last change, if it can still be read.
fn stamp(path: &std::path::Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

impl Content {
    /// The first sent file that changed or vanished since it was imported.
    /// Its bytes no longer match the hash, so no receiver can finish it.
    pub(crate) fn changed(&self) -> Option<&str> {
        self.referenced
            .iter()
            .find(|f| stamp(&f.path) != f.stamp)
            .map(|f| f.name.as_str())
    }
}

/// Waits until `cancel` fires.
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    if cancel.wait_for(|c| *c).await.is_err() {
        // The transfer was dropped without cancelling; never fire.
        std::future::pending::<()>().await;
    }
}

impl Inner {
    /// Sends to `to` whatever their presence: tests dial Contacts before
    /// presence reports them online.
    #[cfg(test)]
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

    /// [`Self::send`] to the Recipients reachable now; each offline Contact
    /// gets an Outbox entry instead. Nothing is queued if the send can't start.
    pub(crate) async fn send_or_queue(
        self: &Arc<Self>,
        items: Vec<SendItem>,
        to: Vec<Recipient>,
    ) -> Result<crate::Sent> {
        if items.is_empty() {
            return Err(CoreError::invalid("nothing to send"));
        }
        if to.is_empty() {
            return Err(CoreError::invalid("nobody to send to"));
        }
        let mut offline = Vec::new();
        let mut now = Vec::new();
        for recipient in to {
            match &recipient {
                Recipient::Contact { id } if !self.usable_contact(id)?.online => {
                    offline.push(id.clone())
                }
                _ => now.push(recipient),
            }
        }
        let content = if now.is_empty() {
            None
        } else {
            self.peers_of(&now)?;
            Some(Arc::new(self.import(&items).await?))
        };
        let queued = offline
            .into_iter()
            .map(|contact| self.outbox.enqueue(contact, items.clone()))
            .collect::<Result<Vec<_>>>()?;
        let transfer = content
            .map(|content| self.send_imported(content, items, now))
            .transpose()?;
        Ok(crate::Sent { transfer, queued })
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
            let expired = results
                .iter()
                .any(|r| matches!(r, RecipientState::Failed { error } if *error == link_expired()));
            let outcome = if expired {
                TransferOutcome::Expired
            } else if served_link || (!cancelled && results.contains(&RecipientState::Done)) {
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
                    .unwrap_or_else(declined);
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
        if to.len() > 1 && to.contains(&Recipient::Wormhole) {
            return Err(CoreError::invalid("a Wormhole code goes on its own"));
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
            // No device: a code reaches whoever types it.
            Recipient::Wormhole => ("wormhole".into(), wormhole_carrier()?),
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

    /// Names and measures each path as [`Self::import`] will read it.
    pub(crate) async fn describe(&self, paths: Vec<String>) -> Result<Vec<SendItem>> {
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            let name = display_name(&path);
            let source = ItemSource::Path { path };
            let (size, files) = match self.platform.read_item(source.clone()).await? {
                ItemData::Bytes(bytes) => (bytes.len() as u64, None),
                ItemData::Chunks { size, .. } => (size, None),
                #[cfg(not(target_family = "wasm"))]
                ItemData::File(file) => (file.metadata().map_err(CoreError::platform)?.len(), None),
                // shortcut: walks on the async thread, as `import` does; use
                // spawn_blocking if describing a huge folder stalls transfers.
                ItemData::Path(path) => {
                    let found = files_in(&name, &path)?;
                    let size = found.iter().map(|(_, _, len)| len).sum();
                    (size, path.is_dir().then_some(found.len() as u32))
                }
            };
            items.push(SendItem {
                name,
                size,
                files,
                source,
            });
        }
        Ok(items)
    }

    /// Reads every item through the Platform seam into the blob store.
    pub(crate) async fn import(&self, items: &[SendItem]) -> Result<Content> {
        let store = &self.node.store;
        let mut collection = Collection::default();
        let mut tags = Vec::new();
        let mut summaries: Vec<ItemSummary> = Vec::new();
        let mut total = 0;
        let mut referenced = Vec::new();
        let mut chunked = 0;
        #[cfg(not(target_family = "wasm"))]
        let mut by_descriptor = Vec::new();
        // Two items with one name (two picked "a.jpg"s, a provider folder with
        // twins) would overwrite each other on arrival: later ones are numbered.
        let mut seen = std::collections::HashSet::new();
        for item in items {
            let name = item.name.trim();
            if name.is_empty() || name.contains('\\') {
                return Err(CoreError::invalid("an item needs a plain name"));
            }
            let mut unique = name.to_owned();
            let mut n = 2;
            while !seen.insert(unique.clone()) {
                unique = numbered(name, n);
                n += 1;
            }
            let name = unique.as_str();
            let data = self.platform.read_item(item.source.clone()).await?;
            // A file inside a picked folder (a browser `File`, an Android
            // document) is named by its path ("Trip/a.jpg") and shows as one
            // item, the folder. A path walks its own folder instead.
            let top = if name.contains('/') {
                if matches!(data, ItemData::Path(_)) {
                    return Err(CoreError::invalid("an item needs a plain name"));
                }
                safe_relative_path(name)?;
                name.split('/').next().unwrap_or(name)
            } else {
                name
            };
            let mut size = 0;
            match data {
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
                ItemData::Chunks { size: len, chunks } => {
                    // Only the browser streams chunks, into a store in wasm memory
                    // (4 GiB at most, shared with everything else): cap the send.
                    let streamed = chunked + len;
                    if streamed > BROWSER_SEND_MAX {
                        return Err(CoreError::invalid(
                            "sends over 1.5 GB can't go from a browser; use the Waft app",
                        ));
                    }
                    chunked = streamed;
                    size = len;
                    let tag = add_chunks(store, chunks).await?;
                    collection.push(name.to_owned(), tag.hash());
                    tags.push(tag);
                }
                #[cfg(not(target_family = "wasm"))]
                ItemData::File(file) => {
                    size = file.metadata().map_err(CoreError::platform)?.len();
                    // A picked folder's files are copied in and closed: held open
                    // for the whole send, thousands of them run out of descriptors.
                    let in_place = match descriptor_path(&file) {
                        Some(path) if !name.contains('/') => add_file(store, path).await.ok(),
                        _ => None,
                    };
                    let tag = match in_place {
                        Some(tag) => {
                            self.transfers.descriptors.hold(tag.hash(), file);
                            by_descriptor.push(tag.hash());
                            tag
                        }
                        None => add_open_file(store, file).await?,
                    };
                    collection.push(name.to_owned(), tag.hash());
                    tags.push(tag);
                }
                ItemData::Path(path) => {
                    for (rel, file, len) in files_in(name, &path)? {
                        let file = std::path::absolute(file).map_err(CoreError::platform)?;
                        let before = stamp(&file);
                        let tag = add_file(store, file.clone()).await?;
                        referenced.push(Referenced {
                            name: rel.clone(),
                            path: file,
                            stamp: before,
                        });
                        size += len;
                        collection.push(rel, tag.hash());
                        tags.push(tag);
                    }
                }
            }
            total += size;
            match summaries.iter_mut().find(|i| i.name == top) {
                Some(folder) => folder.size += size,
                None => summaries.push(ItemSummary {
                    name: top.to_owned(),
                    size,
                }),
            }
        }
        let root = collection.store(store).await.map_err(CoreError::storage)?;
        let root_hash = root.hash();
        tags.push(root);
        Ok(Content {
            root: root_hash,
            items: summaries,
            total,
            _tags: tags,
            referenced,
            #[cfg(not(target_family = "wasm"))]
            by_descriptor,
            #[cfg(not(target_family = "wasm"))]
            descriptors: self.transfers.descriptors.clone(),
            #[cfg(not(target_family = "wasm"))]
            store: store.clone(),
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
                #[cfg(not(target_family = "wasm"))]
                Some((_, Carrier::Wormhole)) => self.offer_wormhole(id, content, &recipient).await,
            }
        };
        let state = tokio::select! {
            r = work => r.unwrap_or_else(|error| RecipientState::Failed {
                error: match content.changed() {
                    Some(name) => CoreError::invalid(format!(
                        "{} changed while it was being sent; send it again",
                        crate::text::quoted(name)
                    )),
                    None => error,
                },
            }),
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
        let (mut send, mut recv) = conn.open_bi().await.map_err(receiver_stopped)?;
        let offer = Request::Offer(OfferMsg {
            transfer: id.clone(),
            items: content.items.clone(),
            root: content.root.to_string(),
            addr: self.node.endpoint.addr(),
            // A contact has our profile already; only a stranger needs it.
            profile: matches!(recipient, Recipient::Nearby { .. }).then(|| self.profile()),
        });
        wire::write(&mut send, &offer).await?;
        self.transfers.state(id, recipient, RecipientState::Waiting);
        match wire::read_within(&mut recv, ANSWER_WAIT)
            .await
            .map_err(receiver_stopped)?
        {
            Reply::Accepted => self.node.guests.refresh(content.root, peer),
            Reply::Refused => return Ok(RecipientState::Declined),
            other => return Err(receiver_stopped(other)),
        }
        self.transfers
            .state(id, recipient, RecipientState::Transferring);
        let _route = self.follow_route(id, recipient, conn);
        loop {
            match wire::read_within(&mut recv, ANSWER_WAIT)
                .await
                .map_err(receiver_stopped)?
            {
                Reply::Progress { done } => self.transfers.change(
                    id,
                    TransferChange::Progress {
                        recipient: recipient.clone(),
                        done,
                        total: content.total,
                    },
                ),
                Reply::Done => return Ok(RecipientState::Done),
                // They stopped it on purpose: a "no", which the Outbox doesn't retry.
                Reply::Failed { reason } if reason == RECEIVER_CANCELLED => {
                    return Ok(RecipientState::Declined);
                }
                other => return Err(receiver_stopped(other)),
            }
        }
    }

    /// The files of imported `content`: name, hash and size each.
    #[cfg(not(target_family = "wasm"))]
    async fn stored_files(&self, content: &Content) -> Result<Vec<(String, Hash, u64)>> {
        use iroh_blobs::api::proto::BlobStatus;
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
            files.push((name.clone(), *hash, size));
        }
        Ok(files)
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
        self.transfers
            .state(id, recipient, RecipientState::Connecting);
        let store = &self.node.store;
        let files = self
            .stored_files(content)
            .await?
            .into_iter()
            .map(|(name, hash, size)| OutFile { name, hash, size })
            .collect();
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

    /// Sends `content` to whoever types a new Wormhole code, which goes out in
    /// a `wormholeCodeReady` change.
    #[cfg(not(target_family = "wasm"))]
    async fn offer_wormhole(
        self: &Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: &Recipient,
    ) -> Result<RecipientState> {
        use crate::wormhole::{OutFile, Step};
        let files = self
            .stored_files(content)
            .await?
            .into_iter()
            .map(|(name, hash, size)| OutFile { name, hash, size })
            .collect();
        let mut on = |step| match step {
            Step::Code(code) => {
                self.transfers
                    .change(id, TransferChange::WormholeCodeReady { code });
                self.transfers.state(id, recipient, RecipientState::Waiting);
            }
            Step::Connecting => self
                .transfers
                .state(id, recipient, RecipientState::Connecting),
            Step::Sending(route) => {
                self.transfers
                    .state(id, recipient, RecipientState::Transferring);
                let recipient = recipient.clone();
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
        };
        let delivered = self.wormhole.send(&self.node.store, files, &mut on).await?;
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
        .map_err(|_| CoreError::network("couldn't connect to the device"))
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
        let expires_at_ms = now_ms() + self.transfers.link_lifetime().as_millis() as u64;
        self.transfers.change(
            id,
            TransferChange::LinkReady {
                url: format!("{LINK_PREFIX}{ticket}"),
                expires_at_ms,
            },
        );
        self.transfers.state(id, recipient, RecipientState::Waiting);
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
                    } else {
                        served = true;
                        self.transfers.state(id, recipient, RecipientState::Done);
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
                        msg.tx.send(Ok(())).await.ok();
                        in_flight += 1;
                        self.transfers.state(id, recipient, RecipientState::Transferring);
                        // shortcut: any completed request counts as a download, including a
                        // receiver's metadata request; count bytes if this misleads.
                        let mut updates = msg.rx;
                        let done = done_tx.clone();
                        n0_future::task::spawn(async move {
                            while let Ok(Some(update)) = updates.recv().await {
                                if matches!(update, iroh_blobs::provider::events::RequestUpdate::Completed(_)) {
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
            RecipientState::Done
        } else if expired {
            RecipientState::Failed {
                error: link_expired(),
            }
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
        #[cfg(not(target_family = "wasm"))]
        if let Some(code) = crate::wormhole::parse_code(ticket) {
            return self.receive_wormhole(code?, sink).await;
        }
        // TODO(waft): Wormhole in the browser needs the mailbox and the transit
        // relay over WebSocket (ADR 0005).
        #[cfg(target_family = "wasm")]
        if ticket.starts_with("wormhole-transfer:")
            || ticket
                .split_once('-')
                .is_some_and(|(n, _)| n.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(CoreError::unimplemented("Wormhole codes in the browser"));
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

    /// Receives from a Wormhole sender. The code is the consent, as a link is:
    /// nothing asks. A wrong code fails here with [`CoreError::WrongCode`].
    #[cfg(not(target_family = "wasm"))]
    async fn receive_wormhole(
        self: &Arc<Self>,
        code: crate::wormhole::Code,
        sink: ReceiveSink,
    ) -> Result<TransferId> {
        // TODO(waft): begin the transfer before joining, so a receive can be
        // cancelled while it waits for the sender (up to a minute). Today the
        // call returns the join's error, such as a wrong code, and items come
        // from the offer, so this needs a Started without items.
        let incoming = self.wormhole.receive(code).await?;
        // Every early return below drops `incoming`, which turns the offer down.
        let listing = incoming.listing();
        let (items, total) =
            top_level(listing.iter().map(|(name, size)| (name.as_str(), *size)))
                .ok_or_else(|| CoreError::invalid("the sender's sizes don't add up"))?;
        self.check_room(&sink, incoming.room())?;
        let id = TransferId::random();
        let mut cancel = self.transfers.begin(&id, Vec::new())?;
        let from = Recipient::Wormhole;
        self.transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Receive,
                items,
                recipients: vec![from.clone()],
            },
        );
        let (inner, task_id) = (self.clone(), id.clone());
        n0_future::task::spawn(async move {
            let (to, mut pushed) = mpsc::channel(16);
            let expected = (total, incoming.count());
            let receiving = async {
                let route = |route| {
                    let recipient = Recipient::Wormhole;
                    inner
                        .transfers
                        .change(&task_id, TransferChange::Route { recipient, route });
                };
                if let Err(error) = incoming.accept(&inner.node.store, &to, route).await {
                    let _ = to.send(Pushed::Failed(error)).await;
                }
                // Saving ends the receive, once it has every file.
                std::future::pending::<()>().await;
            };
            let saving =
                inner.save_pushed(&task_id, &from, expected, &mut pushed, sink, &mut cancel);
            let outcome = tokio::select! {
                outcome = saving => outcome,
                () = receiving => unreachable!("receiving never ends by itself"),
            };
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
            _ => {
                log::warn!("offer refused: not from a contact or a listed Nearby device");
                return None;
            }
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
        let listed = async {
            let conn = self.blob_conn(Some((peer, offer.addr.clone()))).await?;
            self.fetch_listing(&conn, root).await
        };
        let (items, total) = listed
            .await
            .inspect_err(|e| log::warn!("offer refused: couldn't read its list of files: {e}"))
            .ok()?;
        if items != offer.items {
            log::warn!("offer refused: its list of files doesn't match what it holds");
            return None;
        }
        let sender = match &contact {
            Some(c) => Some(OfferSender {
                name: c.name.clone(),
                photo: c.photo.clone(),
                known: true,
            }),
            None => offer.profile.map(|p| OfferSender {
                name: p.name,
                photo: p.photo,
                known: false,
            }),
        };
        Some(CheckedOffer {
            from,
            contact,
            sender,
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
            log::warn!("offer refused: too many offers waiting");
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        let Some(CheckedOffer {
            from,
            contact,
            sender,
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
            log::warn!("offer refused: couldn't start the receive");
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
            let gone = wire::read_within::<Reply>(&mut recv, ANSWER_WAIT);
            let offer = IncomingOffer {
                id: id.clone(),
                from: ContactId(peer.to_string()),
                items: offered,
                sender,
            };
            self.ask(offer, slot, gone, &mut cancel).await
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
            TransferOutcome::Cancelled | TransferOutcome::Expired => Reply::Failed {
                reason: RECEIVER_CANCELLED.into(),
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

    /// Asks the user about `offer`.
    /// `None`: declined, cancelled, or the sender gave up first (`gone`).
    async fn ask(
        &self,
        offer: IncomingOffer,
        slot: OfferSlot<'_>,
        gone: impl Future,
        cancel: &mut watch::Receiver<bool>,
    ) -> Option<ReceiveSink> {
        let answer = self.transfers.wait_answer(&offer.id);
        // Now counted as waiting for an answer.
        drop(slot);
        self.events.emit(CoreEvent::IncomingOffer(offer));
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
        let offer = IncomingOffer {
            id: id.clone(),
            from: ContactId(from.clone()),
            items,
            sender: self
                .nearby
                .list()
                .into_iter()
                .find(|d| d.id == from)
                .map(|d| OfferSender {
                    name: d.name,
                    photo: d.photo,
                    known: false,
                }),
        };
        let sink = self.ask(offer, slot, answer.closed(), &mut cancel).await;
        let outcome = match sink {
            Some(sink) => match answer.send(true) {
                Ok(()) => {
                    let route = TransferChange::Route {
                        recipient: recipient.clone(),
                        route: Route::Local,
                    };
                    self.transfers.change(&id, route);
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
        // The browser's page sink, kept outside `work` so a failure can abort it.
        let opened: Mutex<Option<Arc<dyn FileSink>>> = Mutex::new(None);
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
            if matches!(sink, ReceiveSink::Browser) {
                // Streamed file by file into the page: the browser's blob store
                // is memory, so the data never lands in it.
                let out: Arc<dyn FileSink> = self.platform.create_sink().await?.into();
                *lock(&opened) = Some(out.clone());
                self.stream_to_sink(&fetch, conn, &*out, save_cancel, report)
                    .await?;
                let _ = store.tags().delete(&tag).await;
                self.history.remember_saved(fetch.id, None);
                return Ok(());
            }
            let local = store
                .remote()
                .local(content)
                .await
                .map_err(CoreError::storage)?
                .local_bytes();
            self.check_room(&sink, fetch.total.saturating_sub(local))?;
            let mut progress = store.remote().fetch(conn, content).stream();
            let mut last = Instant::now();
            while let Some(item) = progress.next().await {
                match item {
                    iroh_blobs::api::remote::GetProgressItem::Progress(n) => {
                        if last.elapsed() < PROGRESS_EVERY {
                            continue;
                        }
                        last = Instant::now();
                        self.report_progress(&fetch, local + n, report.as_deref_mut())
                            .await?;
                    }
                    iroh_blobs::api::remote::GetProgressItem::Done(_) => break,
                    // The error can quote the sender's reason for closing.
                    iroh_blobs::api::remote::GetProgressItem::Error(_) => {
                        return Err(CoreError::network("the download stopped"));
                    }
                }
            }
            self.report_progress(&fetch, fetch.total, report.as_deref_mut())
                .await?;
            let saved = self.save(fetch.id, fetch.root, sink, save_cancel).await?;
            let _ = store.tags().delete(&tag).await;
            self.history.remember_saved(fetch.id, saved);
            Ok(())
        };
        let result = tokio::select! {
            r = work => r,
            () = cancelled(cancel) => Err(CoreError::invalid("cancelled")),
        };
        if result.is_err() {
            let out = lock(&opened).take();
            if let Some(out) = out {
                let _ = out.abort().await;
            }
        }
        // `work` can fail from the same cancel first (the conflict question
        // watches it too), so ask the flag, not which branch won.
        if result.is_err() && *cancel.borrow() {
            // Cancelled on purpose: nothing to resume, let the data go.
            let _ = store.tags().delete(&tag).await;
            return TransferOutcome::Cancelled;
        }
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

    /// Tells the UI (and the sender, on a nearby receive) how much has arrived.
    async fn report_progress(
        &self,
        fetch: &Fetch<'_>,
        done: u64,
        report: Option<&mut SendStream>,
    ) -> Result<()> {
        self.transfers.change(
            fetch.id,
            TransferChange::Progress {
                recipient: fetch.from.clone(),
                done,
                total: fetch.total,
            },
        );
        if let Some(send) = report {
            wire::write(send, &Reply::Progress { done }).await?;
        }
        Ok(())
    }

    /// Streams a collection's files from the sender into `out`, one request on
    /// the root so a link share still opens it, holding at most one chunk.
    async fn stream_to_sink(
        &self,
        fetch: &Fetch<'_>,
        conn: Connection,
        out: &dyn FileSink,
        cancel: watch::Receiver<bool>,
        mut report: Option<&mut SendStream>,
    ) -> Result<()> {
        let files = self.collection_files(fetch.root).await?;
        let mut taken = Vec::new();
        for (name, _) in &files {
            if out.exists(name.clone()).await? {
                taken.push(name.clone());
            }
        }
        let replace = self.ask_conflict(fetch.id, &taken, cancel).await?;
        let mut names = Vec::new();
        for (name, _) in &files {
            let mut name = name.clone();
            if !replace && taken.contains(&name) {
                let mut n = 1;
                while out.exists(numbered(&name, n)).await? {
                    n += 1;
                }
                name = numbered(&name, n);
            }
            names.push(name);
        }

        // Child 0 is the list of names (already here); the files follow it.
        let mut request = iroh_blobs::protocol::GetRequest::builder()
            .root(iroh_blobs::protocol::ChunkRanges::empty())
            .next(iroh_blobs::protocol::ChunkRanges::empty());
        for _ in &files {
            request = request.next(iroh_blobs::protocol::ChunkRanges::all());
        }
        let connected =
            iroh_blobs::get::fsm::start(conn, request.build(fetch.root), Default::default())
                .next()
                .await
                .map_err(stopped)?;
        let mut next = connected.next().await.map_err(stopped)?;
        let (mut done, mut last) = (0u64, Instant::now());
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
                .filter(|index| *index < files.len())
                .ok_or_else(|| stopped(()))?;
            let (mut content, _size) = child.next(files[index].1).next().await.map_err(stopped)?;
            out.open(names[index].clone()).await?;
            let mut chunk = Vec::new();
            let end = loop {
                match content.next().await {
                    BlobContentNext::More((more, item)) => {
                        content = more;
                        if let BaoContentItem::Leaf(leaf) = item.map_err(stopped)? {
                            let len = leaf.data.len() as u64;
                            budget.take(len)?;
                            done += len;
                            chunk.extend_from_slice(&leaf.data);
                            if chunk.len() >= SINK_CHUNK {
                                out.write_chunk(std::mem::take(&mut chunk)).await?;
                            }
                            if last.elapsed() >= PROGRESS_EVERY {
                                last = Instant::now();
                                self.report_progress(fetch, done, report.as_deref_mut())
                                    .await?;
                            }
                        }
                    }
                    BlobContentNext::Done(end) => break end,
                }
            };
            if !chunk.is_empty() {
                out.write_chunk(chunk).await?;
            }
            out.close().await?;
            next = match end.next() {
                EndBlobNext::MoreChildren(child) => ConnectedNext::StartChild(child),
                EndBlobNext::Closing(closing) => break closing,
            };
        };
        closing.next().await.map_err(stopped)?;
        self.report_progress(fetch, fetch.total, report).await?;
        out.finish().await
    }

    /// The names and hashes in a collection already in the store, each name checked.
    async fn collection_files(&self, root: Hash) -> Result<Vec<(String, Hash)>> {
        let collection = Collection::load(root, &self.node.store)
            .await
            .map_err(CoreError::storage)?;
        let mut files = Vec::new();
        for (name, hash) in collection.iter() {
            safe_relative_path(name)?;
            files.push((name.clone(), *hash));
        }
        Ok(files)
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
                .map_err(|_| CoreError::network("couldn't connect to the sender")),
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
        let files = self.collection_files(root).await?;
        let dir = match sink {
            // Streamed by `stream_to_sink`, never saved after the fact.
            ReceiveSink::Browser => return Err(CoreError::invalid("a browser receive streams")),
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

    /// Fails early when the store's disk, or the folder's, can't hold the rest.
    fn check_room(&self, sink: &ReceiveSink, needed: u64) -> Result<()> {
        let folder = match sink {
            ReceiveSink::Directory { path } => Some(std::path::PathBuf::from(path)),
            ReceiveSink::DownloadDir => match self.settings.get().download_dir {
                DownloadDir::Path { path } => Some(path.into()),
                DownloadDir::Default => self.platform.download_dir(),
            },
            ReceiveSink::Browser => None,
        };
        // A content:// folder has no path to ask about.
        let folder = folder.filter(|f| !f.to_string_lossy().starts_with("content://"));
        let free: Vec<_> = [self.platform.data_dir(), folder]
            .iter()
            .flatten()
            .map(|p| free_space(p))
            .collect();
        check_room(needed, &free)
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
                    "{} would be saved through a link in the download folder",
                    crate::text::quoted(name)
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
        let mut saved: Vec<std::path::PathBuf> = Vec::new();
        // Files with the same content share one blob, which the first save
        // moves out of the store: later ones copy that saved file.
        let mut first: HashMap<Hash, usize> = HashMap::new();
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
            match first.get(hash) {
                Some(&i) => {
                    std::fs::copy(&saved[i], &target).map_err(CoreError::storage)?;
                }
                None => {
                    move_out(&self.node.store, *hash, &target).await?;
                    first.insert(*hash, saved.len());
                }
            }
            saved.push(target);
        }
        // One file: reveal the file itself; several: the folder they went to.
        let shown = match saved.as_slice() {
            [one] => one.clone(),
            _ => dir,
        };
        Ok(Some(shown.to_string_lossy().into_owned()))
    }

    /// For a folder only the platform can write (Android): stream each file
    /// straight into a file the platform opens, so it is never staged in app
    /// storage. The platform names duplicates, so there is no conflict question.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn export_via_platform(
        &self,
        folder: &str,
        files: Vec<(String, Hash)>,
    ) -> Result<Option<String>> {
        let mut saved = Vec::new();
        for (name, hash) in files {
            safe_relative_path(&name)?;
            let (file, handle) = self.platform.create_received(&name, folder)?;
            let written = write_blob(&self.node.store, hash, file).await;
            // An unfinished file is deleted, never left looking complete.
            let kept = self
                .platform
                .finish_received(&handle, &name, written.is_ok());
            written?;
            saved.push(kept?);
        }
        // As on desktop: one file is that file, several are the folder.
        Ok(Some(match saved.as_slice() {
            [one] => one.clone(),
            _ => folder.to_owned(),
        }))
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

/// Any failure while streaming a download. The error can quote the sender's
/// reason for closing, so none of it is passed on.
fn stopped<E>(_: E) -> CoreError {
    CoreError::network("the download stopped")
}

/// How a send ends when the only recipient said no. The Outbox tells a "no"
/// (dropped) from a failure (retried) by this.
pub(crate) fn declined() -> CoreError {
    CoreError::invalid("the recipient declined")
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

/// Refuses a receive of `needed` bytes when any disk it lands on (each `free`,
/// `None` when unknown) lacks room for the data plus its hash tree.
fn check_room(needed: u64, free: &[Option<u64>]) -> Result<()> {
    // The store keeps a hash tree of about 1/256 of the data beside it.
    let with_tree = needed.saturating_add(needed / 256);
    match free.iter().flatten().find(|&&f| f < with_tree) {
        Some(&f) => Err(CoreError::storage(format!(
            "not enough free space: this needs {}, and the disk has {} free",
            gigabytes(with_tree),
            gigabytes(f)
        ))),
        None => Ok(()),
    }
}

fn gigabytes(n: u64) -> String {
    format!("{:.1} GB", n as f64 / 1e9)
}

/// Bytes free on the disk holding `path` (or its nearest existing parent).
#[cfg(unix)]
// statvfs field widths differ by target (u32 on 32-bit, u64 on 64-bit Android).
#[allow(clippy::useless_conversion)]
fn free_space(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = path.ancestors().find(|p| p.exists())?;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid C string and `stat` a writable statvfs.
    (unsafe { libc::statvfs(c.as_ptr(), &mut stat) } == 0)
        .then(|| u64::from(stat.f_bavail) * u64::from(stat.f_frsize))
}

#[cfg(windows)]
fn free_space(path: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let path = path.ancestors().find(|p| p.exists())?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and `free` a writable u64.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(any(unix, windows)))]
fn free_space(_: &std::path::Path) -> Option<u64> {
    None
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
    /// Any Magic Wormhole app: a code, then classic transit.
    #[cfg(not(target_family = "wasm"))]
    Wormhole,
}

#[cfg(not(target_family = "wasm"))]
fn wormhole_carrier() -> Result<Carrier> {
    Ok(Carrier::Wormhole)
}

#[cfg(target_family = "wasm")]
fn wormhole_carrier() -> Result<Carrier> {
    // TODO(waft): Wormhole in the browser needs the mailbox and the transit
    // relay over WebSocket (ADR 0005).
    Err(CoreError::unimplemented("Wormhole codes in the browser"))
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
    sender: Option<OfferSender>,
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

/// Why a send ended when the receiver's side went wrong. A peer controls its
/// replies, the parse errors they cause and its reason for closing, so none of
/// that reaches the UI or a notification.
/// What a receiver reports when its person cancelled the receive.
const RECEIVER_CANCELLED: &str = "cancelled";

fn receiver_stopped<T>(_: T) -> CoreError {
    CoreError::network("the receiving device stopped")
}

/// Accepts `waft://receive#<ticket>`, any URL ending in `/receive#<ticket>`, or a bare ticket.
/// What a link share's recipient reports when its time limit ends it.
fn link_expired() -> CoreError {
    CoreError::invalid("the link expired")
}

fn not_a_link() -> CoreError {
    CoreError::invalid("this isn't a Waft link, a ticket or a Wormhole code")
}

fn parse_link(link: &str) -> Result<BlobTicket> {
    let raw = link
        .rsplit_once("receive#")
        .map_or(link, |(_, ticket)| ticket);
    let ticket: BlobTicket = raw.parse().map_err(|_| not_a_link())?;
    if ticket.format() != BlobFormat::HashSeq {
        return Err(not_a_link());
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

/// Saves a finished blob to `target`, moving the store's data file there
/// where it can (no second copy on disk), else copying it. Either way the
/// store keeps no copy of its own afterwards.
#[cfg(not(target_family = "wasm"))]
async fn move_out(
    store: &iroh_blobs::api::Store,
    hash: Hash,
    target: &std::path::Path,
) -> Result<()> {
    use iroh_blobs::api::blobs::{ExportMode, ExportOptions};
    let export = |mode| {
        store
            .export_with_opts(ExportOptions {
                hash,
                mode,
                target: target.to_owned(),
            })
            .finish()
    };
    let looked = |path: &std::path::Path| {
        std::fs::metadata(path)
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
    };
    let before = looked(target);
    // iroh-blobs falls back to a copy only on Unix's cross-device error (18);
    // Windows says 17, so any failed move is retried as a copy.
    if export(ExportMode::TryReference).await.is_err() {
        // A move can rename the data file and then fail to record it: `target`
        // then holds the only copy, so delete only a missing or partial one.
        let size = match store.blobs().status(hash).await {
            Ok(iroh_blobs::api::proto::BlobStatus::Complete { size }) => Some(size),
            _ => None,
        };
        let after = looked(target);
        let moved = after != before && after.zip(size).is_some_and(|((len, _), size)| len == size);
        if !moved {
            let _ = std::fs::remove_file(target);
            export(ExportMode::Copy).await.map_err(CoreError::storage)?;
        }
    }
    // Drop the entry now: it would point at the user's file, which they may move or edit
    // before the same content arrives again (the store never deletes External files).
    forget(store, [hash]).await;
    Ok(())
}

/// Removes entries from the store at once, unless another send still holds
/// one through a temp tag (two sends of the same file share its entry).
#[cfg(not(target_family = "wasm"))]
async fn forget(store: &iroh_blobs::api::Store, hashes: impl IntoIterator<Item = Hash>) {
    let held: std::collections::HashSet<Hash> = match store.tags().list_temp_tags().await {
        Ok(tags) => tags.map(|t| t.hash).collect().await,
        // Unsure who holds what: keep everything, GC removes it later.
        Err(_) => return,
    };
    let hashes = hashes.into_iter().filter(|h| !held.contains(h)).collect();
    let options = iroh_blobs::api::proto::BlobDeleteRequest {
        hashes,
        force: true,
    };
    // Best effort: GC still removes whatever this misses.
    let _ = store.blobs().delete_with_opts(options).await;
}

/// Writes a finished blob into `file`, a megabyte at a time.
#[cfg(not(target_family = "wasm"))]
async fn write_blob(
    store: &iroh_blobs::api::Store,
    hash: Hash,
    mut file: std::fs::File,
) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let mut reader = store.reader(hash);
    let mut buf = vec![0; 1024 * 1024];
    loop {
        let n = reader.read(&mut buf).await.map_err(CoreError::storage)?;
        if n == 0 {
            break;
        }
        let chunk = buf[..n].to_vec();
        file = tokio::task::spawn_blocking(move || {
            use std::io::Write;
            file.write_all(&chunk).map(|()| file)
        })
        .await
        .map_err(CoreError::storage)?
        .map_err(CoreError::storage)?;
    }
    tokio::task::spawn_blocking(move || file.sync_all())
        .await
        .map_err(CoreError::storage)?
        .map_err(CoreError::storage)
}

/// A path the store can reopen an open file by (Android content URIs hand
/// over a descriptor, not a path), when it is a regular, seekable file: bao
/// serves ranges, so pipes from cloud providers are copied instead.
/// The path lives only as long as this process keeps `file` open.
#[cfg(any(target_os = "android", target_os = "linux"))]
fn descriptor_path(file: &std::fs::File) -> Option<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    let meta = file.metadata().ok()?;
    meta.is_file()
        .then(|| format!("/proc/self/fd/{}", file.as_raw_fd()).into())
}

#[cfg(not(any(target_os = "android", target_os = "linux", target_family = "wasm")))]
fn descriptor_path(_: &std::fs::File) -> Option<std::path::PathBuf> {
    None
}

/// Copies an open file into the store, reading it off the async threads.
#[cfg(not(target_family = "wasm"))]
async fn add_open_file(store: &iroh_blobs::api::Store, mut file: std::fs::File) -> Result<TempTag> {
    use std::io::Read;
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let mut buf = vec![0; 256 * 1024];
        loop {
            let chunk = match file.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => Ok(buf[..n].to_vec()),
                Err(e) => Err(e),
            };
            let failed = chunk.is_err();
            if tx.blocking_send(chunk).is_err() || failed {
                return;
            }
        }
    });
    add_chunks(store, rx).await
}

/// Adds a stream of chunks to the store as one blob.
async fn add_chunks(
    store: &iroh_blobs::api::Store,
    rx: tokio::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
) -> Result<TempTag> {
    let chunks = n0_future::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|chunk| (chunk.map(bytes::Bytes::from), rx))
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

    #[tokio::test]
    async fn sent_content_drops_the_entries_it_read_through_descriptors() {
        let store = iroh_blobs::store::mem::MemStore::new();
        let body = vec![7u8; 100_000];
        let tag = store.add_bytes(body).temp_tag().await.unwrap();
        let hash = tag.hash();
        let content = Content {
            root: hash,
            items: Vec::new(),
            total: 0,
            _tags: vec![tag],
            referenced: Vec::new(),
            by_descriptor: vec![hash],
            descriptors: Descriptors::default(),
            store: (*store).clone(),
        };
        drop(content);
        for _ in 0..100 {
            if !store.blobs().has(hash).await.unwrap() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the descriptor's entry is still in the store");
    }

    #[tokio::test]
    async fn overlapping_sends_of_one_file_keep_its_entry_until_both_end() {
        let store = iroh_blobs::store::mem::MemStore::new();
        let body = vec![7u8; 100_000];
        let descriptors = Descriptors::default();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let send = |tag: TempTag, file: &str| {
            descriptors.hold(tag.hash(), std::fs::File::open(dir.join(file)).unwrap());
            Content {
                root: tag.hash(),
                items: Vec::new(),
                total: 0,
                by_descriptor: vec![tag.hash()],
                _tags: vec![tag],
                referenced: Vec::new(),
                descriptors: descriptors.clone(),
                store: (*store).clone(),
            }
        };
        let first = send(
            store.add_bytes(body.clone()).temp_tag().await.unwrap(),
            "Cargo.toml",
        );
        let second = send(
            store.add_bytes(body).temp_tag().await.unwrap(),
            "src/lib.rs",
        );
        let hash = first.root;
        drop(first);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            store.blobs().has(hash).await.unwrap(),
            "the second send lost its entry"
        );
        // The entry reads the first send's descriptor: it must still be open.
        let held = lock(&descriptors.0)[&hash][0].metadata().unwrap().len();
        let first_len = std::fs::metadata(dir.join("Cargo.toml")).unwrap().len();
        assert_eq!(held, first_len, "the first send's descriptor was closed");
        drop(second);
        for _ in 0..100 {
            if !store.blobs().has(hash).await.unwrap() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the entry outlived both sends");
    }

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

    /// Reports, when the last transfer stops running, whether History had
    /// already recorded it: the Outbox reads both and tells "still running" from
    /// "ended" by the first, then looks the outcome up in the second.
    struct Watch {
        history: Arc<History>,
        id: TransferId,
        recorded: Mutex<Option<bool>>,
    }

    impl Platform for Watch {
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
        fn keep_alive(&self, on: bool) {
            if !on {
                *lock(&self.recorded) = Some(self.history.get(&self.id).is_some());
            }
        }
    }

    #[test]
    fn a_receive_needs_room_on_every_disk_it_touches() {
        // Room for the data plus its ~0.4% hash tree.
        assert!(check_room(1_000_000_000, &[Some(1_010_000_000)]).is_ok());
        let err = check_room(1_000_000_000, &[Some(2_000_000_000), Some(900_000_000)])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("1.0 GB") && err.contains("0.9 GB free"),
            "{err}"
        );
        // Exactly the data with no room for the tree is too little.
        assert!(check_room(1_000_000_000, &[Some(1_000_000_000)]).is_err());
        // An unknown disk doesn't block.
        assert!(check_room(u64::MAX / 2, &[None]).is_ok());
    }

    #[test]
    fn a_transfer_is_in_history_before_it_stops_running() {
        let events = EventBus::new();
        let history = Arc::new(History::load(
            Arc::new(crate::platform::MemoryStorage::default()),
            events.clone(),
        ));
        let id = TransferId("t".into());
        let platform = Arc::new(Watch {
            history: history.clone(),
            id: id.clone(),
            recorded: Mutex::new(None),
        });
        let transfers = Transfers::new(events, history, platform.clone());
        transfers.begin(&id, vec![]).unwrap();
        transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Send,
                items: vec![],
                recipients: vec![],
            },
        );
        transfers.change(
            &id,
            TransferChange::Finished {
                outcome: TransferOutcome::Completed,
            },
        );
        assert!(!transfers.is_running(&id));
        assert_eq!(*lock(&platform.recorded), Some(true));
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
        assert!(parse_link(&format!("{LINK_PREFIX}nope")).is_err());
    }

    #[test]
    fn keep_both_numbers_the_file_name() {
        assert_eq!(numbered("a.txt", 1), "a (1).txt");
        assert_eq!(numbered("dir/a.tar.gz", 2), "dir/a.tar (2).gz");
        assert_eq!(numbered(".env", 1), ".env (1)");
        assert_eq!(numbered("dir.d/README", 3), "dir.d/README (3)");
    }
}
