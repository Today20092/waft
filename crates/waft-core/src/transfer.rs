//! Transfer: send items to recipients, receive an offer into a sink, cancel,
//! and a typed event stream with progress, per-recipient state and route.
//!
//! How bytes move is private to this module, one adapter per protocol in
//! [`carrier`]: iroh-blobs (Waft devices and links), LocalSend and Wormhole.
//! Each moves one leg (a Recipient, or a receive's sender) and reports; the
//! state machine here turns the reports into per-recipient states, events and
//! History, and the legs' ends into the outcome, the same for all of them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, SendStream};
use iroh::{EndpointAddr, EndpointId};
use iroh_blobs::api::TempTag;
use iroh_blobs::format::collection::Collection;
use iroh_blobs::ticket::BlobTicket;
use iroh_blobs::{BlobFormat, Hash};
#[cfg(not(target_family = "wasm"))]
use n0_future::time::Instant;
use n0_future::time::timeout;
use serde::{Deserialize, Serialize};
use specta::Type;
#[cfg(not(target_family = "wasm"))]
use tokio::sync::mpsc;
use tokio::sync::{oneshot, watch};

use crate::Inner;
use crate::contacts::{Contact, ContactId, ContactKind};
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::History;
use crate::nearby::is_localsend;
use crate::net;
use crate::platform::{FileSink, ItemData, Platform, lock, random_bytes};
use crate::settings::{Discoverability, DownloadDir};
use crate::text::{display_name, safe_relative_path};
use crate::wire::{self, OfferMsg, Reply};

mod carrier;
mod store;
use carrier::iroh::RECEIVER_CANCELLED;
use carrier::{Carrier, End, Ended, Reporter, Step, cancelled, until_cancelled};
use store::{Lease, Leases, Partial};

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
    /// Who still needs each store entry Transfer added.
    leases: Leases,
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
            leases: Leases::default(),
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

    /// Runs one leg of a transfer: emits what its adapter reports as it
    /// happens, then its end as that Recipient's last state. The only place
    /// leg reports become events.
    async fn run_leg<F>(
        &self,
        id: &TransferId,
        with: &Recipient,
        work: impl FnOnce(Reporter) -> F,
    ) -> End
    where
        F: Future<Output = Ended>,
    {
        let (reporter, mut steps) = Reporter::new();
        let mut work = std::pin::pin!(work(reporter));
        let end = loop {
            tokio::select! {
                biased;
                Some(step) = steps.recv() => self.report(id, with, step),
                ended = &mut work => break ended.unwrap_or_else(|end| end),
            }
        };
        while let Ok(step) = steps.try_recv() {
            self.report(id, with, step);
        }
        let last = match &end {
            End::Done => RecipientState::Done,
            End::Declined => RecipientState::Declined,
            // The outcome says so; the Recipient didn't fail.
            End::Cancelled => return end,
            End::Expired => RecipientState::Failed {
                error: link_expired(),
            },
            End::Failed(error) => RecipientState::Failed {
                error: error.clone(),
            },
        };
        self.state(id, with, last);
        end
    }

    /// Runs every Recipient's leg of a send together, then finishes it.
    async fn run_legs<F>(
        &self,
        id: &TransferId,
        to: &[Recipient],
        work: impl Fn(Recipient, Reporter) -> F,
    ) where
        F: Future<Output = Ended>,
    {
        let legs = to.iter().map(|recipient| async {
            let end = self
                .run_leg(id, recipient, |report| work(recipient.clone(), report))
                .await;
            (recipient.clone(), end)
        });
        let ends = n0_future::join_all(legs).await;
        let outcome = outcome(&ends);
        self.change(id, TransferChange::Finished { outcome });
    }

    fn report(&self, id: &TransferId, with: &Recipient, step: Step) {
        let recipient = with.clone();
        match step {
            Step::Connecting => self.state(id, with, RecipientState::Connecting),
            Step::Waiting => self.state(id, with, RecipientState::Waiting),
            Step::Transferring => self.state(id, with, RecipientState::Transferring),
            Step::Served => self.state(id, with, RecipientState::Done),
            Step::Route(route) => self.change(id, TransferChange::Route { recipient, route }),
            Step::Progress { done, total } => self.change(
                id,
                TransferChange::Progress {
                    recipient,
                    done,
                    total,
                },
            ),
            Step::LinkReady { url, expires_at_ms } => {
                self.change(id, TransferChange::LinkReady { url, expires_at_ms })
            }
            #[cfg(not(target_family = "wasm"))]
            Step::WormholeCode(code) => self.change(id, TransferChange::WormholeCodeReady { code }),
            Step::Saved(saved) => self.history.remember_saved(id, saved),
        }
    }
}

/// Imported items, kept in the store while this lives.
pub(crate) struct Content {
    pub(crate) root: Hash,
    pub(crate) items: Vec<ItemSummary>,
    total: u64,
    _lease: Lease,
    /// Files the store reads in place, as they were when imported.
    referenced: Vec<Referenced>,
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
            let deliver = |recipient, report| {
                inner.deliver(&task_id, &content, recipient, cancel.clone(), report)
            };
            inner.transfers.run_legs(&task_id, &to, deliver).await;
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
        let mut lease = self.transfers.leases.lease(store);
        let mut summaries: Vec<ItemSummary> = Vec::new();
        let mut total = 0;
        let mut referenced = Vec::new();
        let mut chunked = 0;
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
                    collection.push(name.to_owned(), lease.add(tag));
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
                    collection.push(name.to_owned(), lease.add(tag));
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
                    let hash = match in_place {
                        Some(tag) => lease.add_read_through(tag, file),
                        None => lease.add(add_open_file(store, file).await?),
                    };
                    collection.push(name.to_owned(), hash);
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
                        collection.push(rel, lease.add(tag));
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
        let root = lease.add(collection.store(store).await.map_err(CoreError::storage)?);
        Ok(Content {
            root,
            items: summaries,
            total,
            _lease: lease,
            referenced,
        })
    }

    /// One Recipient's leg of a send, through whichever adapter reaches it.
    async fn deliver(
        &self,
        id: &TransferId,
        content: &Content,
        recipient: Recipient,
        cancel: watch::Receiver<bool>,
        report: Reporter,
    ) -> Ended {
        let report = &report;
        if recipient == Recipient::Link {
            // A link share stops itself on cancel and reports whether it was used.
            let lifetime = self.transfers.link_lifetime();
            return self.share_link(content, lifetime, cancel, report).await;
        }
        let work = async {
            match self.carrier(&recipient)? {
                None => unreachable!("links are handled above"),
                Some((_, Carrier::Iroh(peer))) => {
                    self.send_iroh(id, content, &recipient, peer, report).await
                }
                #[cfg(not(target_family = "wasm"))]
                Some((_, Carrier::LocalSend(peer))) => {
                    self.send_localsend(content, peer, report).await
                }
                #[cfg(not(target_family = "wasm"))]
                Some((_, Carrier::Wormhole)) => self.send_wormhole(content, report).await,
            }
        };
        match until_cancelled(cancel, work).await {
            // A file edited mid-send fails every receiver: say which.
            Err(End::Failed(error)) => Err(End::Failed(match content.changed() {
                Some(name) => CoreError::invalid(format!(
                    "{} changed while it was being sent; send it again",
                    crate::text::quoted(name)
                )),
                None => error,
            })),
            ended => ended,
        }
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
        let cancel = self.transfers.begin(&id, Vec::new())?;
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
            let end = inner.receive_blobs(fetch, sink, &cancel, None).await;
            let outcome = outcome(&[(Recipient::Link, end)]);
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
        let cancel = self.transfers.begin(&id, Vec::new())?;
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
            let expected = (total, incoming.count());
            let (inner, task_id, cancel) = (&inner, &task_id, &cancel);
            let leg = |report: Reporter| async move {
                let (to, mut pushed) = mpsc::channel(16);
                let receiving = inner.accept_wormhole(incoming, to, &report);
                // Saving ends the receive, once it has every file.
                let saving =
                    inner.save_pushed(task_id, expected, &mut pushed, sink, cancel, &report);
                tokio::select! {
                    ended = saving => ended,
                    () = receiving => unreachable!("receiving never ends by itself"),
                }
            };
            let end = inner.transfers.run_leg(task_id, &from, leg).await;
            let outcome = outcome(&[(from, end)]);
            inner
                .transfers
                .change(task_id, TransferChange::Finished { outcome });
        });
        Ok(id)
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
            let outcome = outcome(&[(from, End::Cancelled)]);
            self.transfers
                .change(&id, TransferChange::Finished { outcome });
            return;
        };
        let end = match wire::write(&mut send, &Reply::Accepted).await {
            Ok(()) => {
                let fetch = Fetch {
                    id: &id,
                    from: from.clone(),
                    root,
                    total,
                    conn: None,
                    fallback: Some((peer, addr)),
                };
                self.receive_blobs(fetch, sink, &cancel, Some(&mut send))
                    .await
            }
            Err(error) => End::Failed(error),
        };
        let outcome = outcome(&[(from, end)]);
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
        let end = match sink {
            Some(sink) => match answer.send(true) {
                Ok(()) => {
                    let expected = (total, files.len());
                    let (inner, on, pushed, cancel) = (&*self, &id, &mut pushed, &cancel);
                    let leg = |report: Reporter| async move {
                        report.report(Step::Route(Route::Local));
                        inner
                            .save_pushed(on, expected, pushed, sink, cancel, &report)
                            .await
                    };
                    self.transfers.run_leg(&id, &recipient, leg).await
                }
                Err(_) => End::Cancelled,
            },
            None => {
                let _ = answer.send(false);
                End::Cancelled
            }
        };
        let outcome = outcome(&[(recipient, end)]);
        self.transfers
            .change(&id, TransferChange::Finished { outcome });
    }

    /// A pushed receive's leg (LocalSend, Wormhole): collects `count` pushed
    /// files into the store, then saves them.
    #[cfg(not(target_family = "wasm"))]
    async fn save_pushed(
        &self,
        id: &TransferId,
        (total, count): (u64, usize),
        pushed: &mut mpsc::Receiver<Pushed>,
        sink: ReceiveSink,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended {
        report.report(Step::Transferring);
        let progress = |done| report.report(Step::Progress { done, total });
        let work = async {
            let store = &self.node.store;
            let mut collection = Collection::default();
            // Held through the save, which drops each entry it moves out.
            let mut lease = self.transfers.leases.lease(store);
            let (mut done, mut last, mut files) = (0, Instant::now(), 0);
            while files < count {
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
                        collection.push(name, lease.add(tag));
                        files += 1;
                    }
                    Some(Pushed::Failed(error)) => return Err(error.into()),
                    // The sender cancelled.
                    Some(Pushed::Stopped) | None => return Err(End::Cancelled),
                }
            }
            progress(total);
            let root = lease.add(collection.store(store).await.map_err(CoreError::storage)?);
            let saved = self.save(id, root, sink, cancel.clone()).await?;
            drop(lease);
            report.report(Step::Saved(saved));
            Ok(End::Done)
        };
        until_cancelled(cancel.clone(), work).await
    }

    /// A receive's leg over iroh-blobs: fetches the collection (resuming
    /// whatever is already local) and saves it into `sink`.
    async fn receive_blobs(
        &self,
        fetch: Fetch<'_>,
        sink: ReceiveSink,
        cancel: &watch::Receiver<bool>,
        sender: Option<&mut SendStream>,
    ) -> End {
        let store = &self.node.store;
        let partial = &Partial::new(fetch.root);
        // The browser's page sink, kept outside the leg so a failure can abort it.
        let opened: &Mutex<Option<Arc<dyn FileSink>>> = &Mutex::new(None);
        let (id, from) = (fetch.id, fetch.from.clone());
        let flag = cancel.clone();
        let end = self
            .transfers
            .run_leg(id, &from, |report| async move {
                let work = async {
                    partial.keep(store).await?;
                    let saved = if matches!(sink, ReceiveSink::Browser) {
                        // Streamed file by file into the page: the browser's blob
                        // store is memory, so the data never lands in it.
                        let out: Arc<dyn FileSink> = self.platform.create_sink().await?.into();
                        *lock(opened) = Some(out.clone());
                        let files = self.sink_names(id, fetch.root, &*out, flag.clone()).await?;
                        self.stream_blobs(&fetch, &files, &*out, &report, sender)
                            .await?;
                        None
                    } else {
                        self.fetch_blobs(&fetch, &sink, &report, sender).await?;
                        self.save(id, fetch.root, sink, flag.clone()).await?
                    };
                    partial.release(store).await;
                    report.report(Step::Saved(saved));
                    Ok(End::Done)
                };
                match until_cancelled(flag.clone(), work).await {
                    // A failure can come from the same cancel first, so ask the
                    // flag, not which branch won.
                    Err(_) if *flag.borrow() => Err(End::Cancelled),
                    ended => ended,
                }
            })
            .await;
        if end != End::Done {
            let out = lock(opened).take();
            if let Some(out) = out {
                let _ = out.abort().await;
            }
        }
        if end == End::Cancelled {
            // Cancelled on purpose: nothing to resume, let the data go.
            partial.release(store).await;
        }
        end
    }

    /// The names a browser receive saves `root`'s files under, asking about
    /// any the page already has (replace, or keep both).
    async fn sink_names(
        &self,
        id: &TransferId,
        root: Hash,
        out: &dyn FileSink,
        cancel: watch::Receiver<bool>,
    ) -> Ended<Vec<(String, Hash)>> {
        let files = self.collection_files(root).await?;
        let mut taken = Vec::new();
        for (name, _) in &files {
            if out.exists(name.clone()).await? {
                taken.push(name.clone());
            }
        }
        let replace = self.ask_conflict(id, &taken, cancel).await?;
        let mut named = Vec::new();
        for (mut name, hash) in files {
            if !replace && taken.contains(&name) {
                let mut n = 1;
                while out.exists(numbered(&name, n)).await? {
                    n += 1;
                }
                name = numbered(&name, n);
            }
            named.push((name, hash));
        }
        Ok(named)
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

    /// Drops partial downloads nobody resumed within a week.
    pub(crate) async fn sweep_partials(&self) {
        store::sweep_partials(&self.node.store).await;
    }

    /// The partial downloads kept, by content.
    #[cfg(test)]
    pub(crate) async fn partial_downloads(&self) -> Vec<iroh_blobs::HashAndFormat> {
        store::partials(&self.node.store).await
    }

    /// Writes a fetched collection into `sink`; returns where it landed.
    async fn save(
        &self,
        id: &TransferId,
        root: Hash,
        sink: ReceiveSink,
        cancel: watch::Receiver<bool>,
    ) -> Ended<Option<String>> {
        let files = self.collection_files(root).await?;
        let dir = match sink {
            // Streamed by `stream_blobs`, never saved after the fact.
            ReceiveSink::Browser => {
                return Err(CoreError::invalid("a browser receive streams").into());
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
    ) -> Ended<bool> {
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
            // Dropped unanswered: the transfer stopped.
            a = answer => a.map_err(|_| End::Cancelled),
            () = cancelled(&mut cancel) => Err(End::Cancelled),
        }
    }

    #[cfg(target_family = "wasm")]
    async fn export(
        &self,
        _: &TransferId,
        _: &std::path::Path,
        _: Vec<(String, Hash)>,
        _: watch::Receiver<bool>,
    ) -> Ended<Option<String>> {
        Err(CoreError::unimplemented("saving to a folder in the browser").into())
    }

    #[cfg(not(target_family = "wasm"))]
    async fn export(
        &self,
        id: &TransferId,
        dir: &std::path::Path,
        files: Vec<(String, Hash)>,
        cancel: watch::Receiver<bool>,
    ) -> Ended<Option<String>> {
        let folder = dir.to_string_lossy().into_owned();
        if folder.starts_with("content://") {
            return Ok(self.export_via_platform(&folder, files).await?);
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
                    let leases = &self.transfers.leases;
                    leases.move_out(&self.node.store, *hash, &target).await?;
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

/// How a transfer ends, from how each of its legs ended: the only place an
/// outcome is decided, for sends and receives.
fn outcome(ends: &[(Recipient, End)]) -> TransferOutcome {
    if ends.iter().any(|(_, end)| *end == End::Expired) {
        return TransferOutcome::Expired;
    }
    // A link share ends when the user stops it; it succeeded if anyone downloaded.
    let served_link = ends
        .iter()
        .any(|(to, end)| *to == Recipient::Link && *end == End::Done);
    let cancelled = ends.iter().any(|(_, end)| *end == End::Cancelled);
    let done = ends.iter().any(|(_, end)| *end == End::Done);
    if served_link || (!cancelled && done) {
        TransferOutcome::Completed
    } else if cancelled {
        TransferOutcome::Cancelled
    } else {
        let error = ends
            .iter()
            .find_map(|(_, end)| match end {
                End::Failed(error) => Some(error.clone()),
                _ => None,
            })
            .unwrap_or_else(declined);
        TransferOutcome::Failed { error }
    }
}

/// How a send ends when the only recipient said no. The Outbox tells a "no"
/// (dropped) from a failure (retried) by this.
pub(crate) fn declined() -> CoreError {
    CoreError::invalid("the recipient declined")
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

/// What a link share's recipient reports when its time limit ends it.
fn link_expired() -> CoreError {
    CoreError::invalid("the link expired")
}

fn not_a_link() -> CoreError {
    CoreError::invalid("this isn't a Waft link, a ticket or a Wormhole code")
}

/// Accepts `waft://receive#<ticket>`, any URL ending in `/receive#<ticket>`, or a bare ticket.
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

    /// Transfers with no network, and every transfer change it emits.
    fn offline() -> (
        Transfers,
        tokio::sync::broadcast::Receiver<CoreEvent>,
        TransferId,
    ) {
        let events = EventBus::new();
        let history = Arc::new(History::load(
            Arc::new(crate::platform::MemoryStorage::default()),
            events.clone(),
        ));
        let rx = events.subscribe();
        let transfers = Transfers::new(events, history, Arc::new(NoPlatform));
        (transfers, rx, TransferId("t".into()))
    }

    fn changes(rx: &mut tokio::sync::broadcast::Receiver<CoreEvent>) -> Vec<TransferChange> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|event| match event {
                CoreEvent::Transfer(event) => Some(event.change),
                _ => None,
            })
            .collect()
    }

    fn states(changes: &[TransferChange], of: &Recipient) -> Vec<RecipientState> {
        changes
            .iter()
            .filter_map(|change| match change {
                TransferChange::Recipient { recipient, state } if recipient == of => {
                    Some(state.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn finished(changes: &[TransferChange]) -> Option<&TransferOutcome> {
        match changes.last() {
            Some(TransferChange::Finished { outcome }) => Some(outcome),
            _ => None,
        }
    }

    fn nearby(name: &str) -> Recipient {
        Recipient::Nearby {
            device_id: name.into(),
        }
    }

    #[tokio::test]
    async fn a_send_completes_when_one_recipient_declines_and_another_takes_it() {
        let (transfers, mut rx, id) = offline();
        let (yes, no) = (nearby("yes"), nearby("no"));
        let to = [yes.clone(), no.clone()];
        transfers
            .run_legs(&id, &to, |to, report| async move {
                report.report(Step::Connecting);
                if to != nearby("yes") {
                    return Ok(End::Declined);
                }
                report.report(Step::Transferring);
                report.report(Step::Progress { done: 3, total: 3 });
                Ok(End::Done)
            })
            .await;
        let changes = changes(&mut rx);
        use RecipientState::*;
        assert_eq!(states(&changes, &yes), [Connecting, Transferring, Done]);
        assert_eq!(states(&changes, &no), [Connecting, Declined]);
        assert!(changes.contains(&TransferChange::Progress {
            recipient: yes,
            done: 3,
            total: 3
        }));
        assert_eq!(finished(&changes), Some(&TransferOutcome::Completed));
    }

    #[tokio::test]
    async fn a_send_cancelled_midway_is_cancelled_and_no_recipient_failed() {
        let (transfers, mut rx, id) = offline();
        let cancel = transfers.begin(&id, vec![]).unwrap();
        let (to, report_started) = ([nearby("a")], tokio::sync::Notify::new());
        let send = transfers.run_legs(&id, &to, |_, report| {
            let (cancel, started) = (cancel.clone(), &report_started);
            async move {
                report.report(Step::Transferring);
                started.notify_one();
                until_cancelled(cancel, std::future::pending()).await
            }
        });
        let stop = async {
            report_started.notified().await;
            transfers.cancel(&id).unwrap();
        };
        tokio::join!(send, stop);
        let changes = changes(&mut rx);
        assert_eq!(
            states(&changes, &nearby("a")),
            [RecipientState::Transferring]
        );
        assert_eq!(finished(&changes), Some(&TransferOutcome::Cancelled));
        assert!(!transfers.is_running(&id));
    }

    #[tokio::test]
    async fn an_unused_link_share_expires_and_a_used_one_completes() {
        let (transfers, mut rx, id) = offline();
        transfers
            .run_legs(&id, &[Recipient::Link], |_, report| async move {
                let url = "https://usewaft.app/receive#x".to_owned();
                report.report(Step::LinkReady {
                    url,
                    expires_at_ms: 1,
                });
                report.report(Step::Waiting);
                Ok(End::Expired)
            })
            .await;
        let changes = changes(&mut rx);
        assert!(matches!(changes[0], TransferChange::LinkReady { .. }));
        let expired = RecipientState::Failed {
            error: link_expired(),
        };
        assert_eq!(
            states(&changes, &Recipient::Link),
            [RecipientState::Waiting, expired]
        );
        assert_eq!(finished(&changes), Some(&TransferOutcome::Expired));

        // Downloaded, then stopped by the user: it served its purpose.
        let used = [(Recipient::Link, End::Done)];
        assert_eq!(outcome(&used), TransferOutcome::Completed);
    }

    #[tokio::test]
    async fn a_failure_reaches_its_recipient_and_the_outcome() {
        let (transfers, mut rx, id) = offline();
        let gone = CoreError::network("the receiving device stopped");
        let to = [nearby("a"), nearby("b")];
        transfers
            .run_legs(&id, &to, |to, _| {
                let gone = gone.clone();
                async move {
                    if to == nearby("a") {
                        Err(gone.into())
                    } else {
                        Ok(End::Declined)
                    }
                }
            })
            .await;
        let changes = changes(&mut rx);
        let failed = RecipientState::Failed {
            error: gone.clone(),
        };
        assert_eq!(states(&changes, &nearby("a")), [failed]);
        assert_eq!(
            finished(&changes),
            Some(&TransferOutcome::Failed { error: gone })
        );

        // Nobody failed, everybody said no: the Outbox reads this as a "no".
        let declined_all = [(nearby("a"), End::Declined)];
        assert_eq!(
            outcome(&declined_all),
            TransferOutcome::Failed { error: declined() }
        );
    }

    #[tokio::test]
    async fn a_receive_whose_sender_gives_up_is_cancelled_not_failed() {
        let (transfers, mut rx, id) = offline();
        let from = nearby("a");
        let end = transfers
            .run_leg(&id, &from, |report| async move {
                report.report(Step::Transferring);
                Err(End::Cancelled)
            })
            .await;
        assert_eq!(outcome(&[(from.clone(), end)]), TransferOutcome::Cancelled);
        assert_eq!(
            states(&changes(&mut rx), &from),
            [RecipientState::Transferring]
        );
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
