//! Transfer: send items to recipients, receive an offer into a sink, cancel,
//! and a typed event stream with progress, per-recipient state and route.
//!
//! How bytes move is private to this module, one adapter per protocol in
//! [`carrier`]: iroh-blobs (Waft devices and links), LocalSend and Wormhole.
//! Each moves one leg (a Recipient, or a receive's sender) and reports; the
//! state machine here turns the reports into per-recipient states, events and
//! History, and the legs' ends into the outcome, the same for all of them.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, SendStream};
use iroh::{EndpointAddr, EndpointId};
use iroh_blobs::api::TempTag;
use iroh_blobs::format::collection::Collection;
use iroh_blobs::ticket::BlobTicket;
use iroh_blobs::{BlobFormat, Hash, HashAndFormat};
#[cfg(not(target_family = "wasm"))]
use n0_future::time::Instant;
use n0_future::time::{sleep, timeout};
use serde::{Deserialize, Serialize};
use specta::Type;
#[cfg(not(target_family = "wasm"))]
use tokio::sync::mpsc;
use tokio::sync::{oneshot, watch};

use crate::Inner;
use crate::app_tokens::AppAccess;
use crate::contacts::{Contact, ContactId};
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::{History, now_ms};
use crate::nearby::{is_localsend, peerdrop_device, peerdrop_id};
use crate::net;
use crate::outbox::OutboxId;
use crate::platform::{Platform, lock, random_bytes};
use crate::settings::DownloadDir;
use crate::text::safe_relative_path;
use crate::wire::{self, OfferMsg, Reply};

mod carrier;
mod content;
pub(crate) mod delivery;
pub(crate) mod held_receive;
pub(crate) mod kept;
mod offer_policy;
mod result;
pub(crate) mod retry;
mod status;
pub(crate) mod target;
pub(crate) use carrier::iroh::{HandOff, HoldAsk, Withdrawn};
use carrier::iroh::{NOT_SAVED, RECEIVER_CANCELLED, SEALED_OUTDATED, SENDER_CANCELLED, not_saved};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use carrier::peerdrop::APP;
pub(crate) use carrier::peerdrop::Handler as PeerDrop;
#[cfg(not(target_family = "wasm"))]
use carrier::until_cancelled;
use carrier::{Carrier, End, Ended, Reporter, Step, cancelled};
pub(crate) use content::Content;
#[cfg(not(target_family = "wasm"))]
pub(crate) use content::blob_bytes;
pub use delivery::DeliveryCheck;
use delivery::{DeliveryKey, SentDelivery};
use kept::StreamedReceive;
use offer_policy::{From, Gate};
pub use result::{Delivery, ItemTally, RecipientResult};
pub(crate) use result::{ItemEnd, result, tally_items};
pub use retry::{Retried, Retries};
pub(crate) use status::recipient_key;
pub use status::{Bytes, TransferStatus};
pub(crate) use target::Reservations;
pub(crate) use target::Target;
#[cfg(not(target_family = "wasm"))]
pub(crate) use target::sweep_parts;

/// Link and QR shares. The site serves the web app at this path, so a browser
/// without Waft can open it; the fragment never reaches the server. Android
/// opens it in the app (App Links); `waft://receive#` links still parse.
const LINK_PREFIX: &str = "https://usewaft.app/receive#";
/// Request links (#140): anyone who opens one, in the browser or the app, can
/// send files to the device that made it. The fragment is
/// `<device>.<token>.<name>`, the name in base64url for the page to show.
const REQUEST_PREFIX: &str = "https://usewaft.app/request#";
/// How long a link share serves, and a request link takes sends, before it stops by itself.
pub(crate) const LINK_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a decline can be undone before the sender is told.
#[cfg_attr(test, allow(dead_code))]
const UNDO_WINDOW: Duration = Duration::from_secs(5);

/// How long an accept of a withdrawn held offer still says why it can't.
const WITHDRAWN_KEEP: Duration = Duration::from_secs(24 * 60 * 60);
/// The most a browser sends at once: about 1.5 GB.
const BROWSER_SEND_MAX: u64 = 1_500_000_000;
/// The longest text a send also carries in its offer, ready to copy (#142).
/// Longer text still arrives as its file.
pub(crate) const MAX_TEXT: usize = 32 * 1024;
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// How much of a browser receive is handed to the page at a time.
const SINK_CHUNK: usize = 1 << 20;
/// Offers waiting for the user, in all and from one device.
const MAX_OFFERS_WAITING: usize = 8;
/// How long a send waits on a person at the other end to answer an offer, or
/// between progress reports, before giving up.
const ANSWER_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(10 * 60)
};
/// How long a send waits, once every byte arrived, for the receiver to save
/// and answer any question about a file already there.
const SAVE_WAIT: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_OFFERS_PER_DEVICE: usize = 2;
/// The most request links open at once (#483).
const MAX_REQUEST_LINKS: usize = 16;
/// The most receives from request links that run without asking at once;
/// more are asked about (#483).
const MAX_AUTO_RECEIVES: usize = 4;
/// A LocalSend sender that stops sending this long fails the receive.
#[cfg(not(target_family = "wasm"))]
const PUSH_IDLE: Duration = Duration::from_secs(60);
/// Caps on a share's metadata: 32 768 files, 4 MiB of names.
const MAX_LISTING: u64 = 32 * 32 * 1024;
const MAX_META: u64 = 4 << 20;
/// A receive this big is tagged to resume after a cut or a restart.
const RESUME_FROM: u64 = 1 << 20;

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
    /// The device that made this request link (#140), which takes the send
    /// without asking.
    Request { link: String },
}

/// A link that lets anyone who has it send files to this device without
/// asking (#140), until it expires or Waft closes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RequestLink {
    pub url: String,
    pub expires_at_ms: u64,
}

/// The device and token in a request link.
fn parse_request(link: &str) -> Result<(EndpointId, String)> {
    let invalid = || CoreError::invalid("that isn't a Waft request link");
    // Any host, like pairing links: `waft://`, and the web app wherever it's served.
    let (_, rest) = link.trim().rsplit_once("request#").ok_or_else(invalid)?;
    let mut parts = rest.split('.');
    let (Some(device), Some(token)) = (parts.next(), parts.next()) else {
        return Err(invalid());
    };
    if token.is_empty() {
        return Err(invalid());
    }
    Ok((
        net::parse_id(device).map_err(|_| invalid())?,
        token.to_owned(),
    ))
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
    /// Pasted text (#142), sent as a text file under the item's name.
    Text { text: String },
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
    /// Kept by a holder and delivered later (ADR 0013).
    Held,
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
    /// Some of the items were saved before it failed.
    Partial {
        items: ItemTally,
        error: CoreError,
    },
    Failed {
        error: CoreError,
    },
    /// Out of reach before it answered: the Outbox keeps the send in `entry`.
    Queued {
        entry: OutboxId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TransferOutcome {
    Completed,
    Cancelled,
    /// A link share reached its time limit and stopped serving.
    Expired,
    /// The user declined an incoming offer, or, on the sender's side, every
    /// recipient said no. A send to several keeps each "no" on its leg as
    /// `RecipientState::Declined`.
    Declined,
    /// A held send expired at its holder before it was delivered (ADR 0013).
    HeldExpired,
    /// The holder removed a held send before it was delivered.
    HeldRemoved,
    Failed {
        error: CoreError,
    },
}

/// One asking of one question, made up here and never sent: a notification's
/// button answers only the question it was shown for, so a late tap can't
/// answer the transfer's next one, nor one asked after a restart.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct QuestionId(pub String);

impl QuestionId {
    fn random() -> Self {
        Self(TransferId::random().0)
    }
}

/// A notification button's answer (`Core::answer_question`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionAnswer {
    Accept,
    Decline,
    /// Takes back a decline in its undo window.
    Undo,
    KeepBoth,
    Replace,
}

/// A device wants to send; answer with `respond_to_offer`. The transfer has
/// already emitted `Started`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IncomingOffer {
    pub id: TransferId,
    /// The sender: a contact, or for a Nearby device its device id.
    pub from: ContactId,
    pub items: Vec<ItemSummary>,
    /// Who is asking; `None` for a stranger that didn't say.
    pub sender: Option<OfferSender>,
    /// A held send for another of my devices, by name: "A send for your
    /// phone is waiting. Take it here instead?" (ADR 0013, decision 8).
    #[serde(default)]
    pub instead_of: Option<String>,
    /// The name of the sender's Drop folder it comes from: accepting lets
    /// that folder's later sends arrive unasked (#159).
    #[serde(default)]
    pub drop_folder: Option<String>,
    /// Declined, and the sender is told once the undo window ends
    /// (`Core::undo_decline` takes it back until then).
    #[serde(default)]
    pub declined: bool,
    /// For this device's notifications; the UI answers by transfer.
    #[serde(skip)]
    pub question: QuestionId,
}

/// The sender as shown to the person asked. A contact is shown by the name and
/// photo saved here, whatever the offer says; a stranger by what it claims,
/// cleaned, with `known` false so the screen can say it is unverified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct OfferSender {
    pub name: String,
    pub photo: Option<String>,
    pub known: bool,
    /// What an app's token allows; its `name` is then the owner's word for it.
    #[serde(default)]
    pub app: Option<AppAccess>,
}

/// A receive would write over files that already exist; answer with
/// `resolve_conflict` (replace, or keep both as "name (1).ext").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ReceiveConflict {
    pub transfer: TransferId,
    pub names: Vec<String>,
    /// For this device's notifications; the UI answers by transfer.
    #[serde(skip)]
    pub question: QuestionId,
}

/// Name and size of one item, as shown in progress and History.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ItemSummary {
    pub name: String,
    pub size: u64,
    /// A pasted text send's words, up to [`MAX_TEXT`] bytes, so the receiver
    /// can copy them (#142). `None` for files, and left out of the offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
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
    /// Somebody asked to stop it. How it ended comes with `Finished`: a save
    /// that was done by then still counts.
    Cancelling,
    Finished {
        outcome: TransferOutcome,
    },
}

/// A transfer in flight: how to cancel it and what it may be waiting on.
struct Running {
    cancel: watch::Sender<bool>,
    /// Device ids, as recipients name them.
    peers: Vec<String>,
    /// The last question asked; what it waits on is below.
    question: QuestionId,
    answer: Option<oneshot::Sender<Option<ReceiveSink>>>,
    /// Set while a decline waits out its undo window.
    undo: Option<oneshot::Sender<()>>,
    conflict: Option<oneshot::Sender<bool>>,
}

pub(crate) struct Transfers {
    events: EventBus,
    history: Arc<History>,
    platform: Arc<dyn Platform>,
    running: Mutex<HashMap<TransferId, Running>>,
    /// The Outbox also wants the app kept running (ADR 0013, "wake first, then
    /// hold"); read and changed under `running`'s lock.
    outbox_awake: AtomicBool,
    /// Held offers their holder withdrew, whether another delivered the send,
    /// and when; kept for [`WITHDRAWN_KEEP`].
    withdrawn: Mutex<HashMap<TransferId, (bool, n0_future::time::Instant)>>,
    /// Sends the Outbox started: one that fails is tried again by itself, so
    /// nobody is alerted.
    pub(crate) retried: Mutex<HashSet<TransferId>>,
    /// What the UI shows of running and recently finished transfers.
    statuses: Mutex<Vec<TransferStatus>>,
    /// Which items of those transfers are folders, by name; those without any
    /// are left out. An [`ItemSummary`] can't say: it is what peers send.
    folders: Mutex<HashMap<TransferId, HashSet<String>>>,
    /// Offers being checked (fetching their listing) before they can wait for
    /// an answer, per device; they count against the offer caps.
    checking: Mutex<HashMap<String, usize>>,
    /// Open request links, by token. In memory:
    /// shortcut: a restart closes them all, like link shares; persist them if
    /// people want links that outlive the app.
    requests: Mutex<Vec<(String, RequestLink)>>,
    /// Bytes receives under way still write, by disk, so receives together
    /// can't each pass [`Inner::check_room`] for the same free space (#483).
    reserved: Reserved,
    /// Receives running without asking, from request links (#483).
    auto_receives: Mutex<usize>,
    /// Tests shorten a link's lifetime here instead of waiting a day.
    #[cfg(test)]
    pub(crate) link_lifetime: Mutex<Duration>,
    /// Tests set the undo window; it is none unless they do.
    #[cfg(test)]
    pub(crate) undo_window: Mutex<Duration>,
    /// Tests say how much every disk has free.
    #[cfg(test)]
    pub(crate) free: Mutex<Option<u64>>,
}

/// A place among the offers allowed to wait; freed when dropped.
pub(crate) struct OfferSlot<'a> {
    transfers: &'a Transfers,
    peer: String,
}

type Reserved = Arc<Mutex<HashMap<String, u64>>>;

/// Free space a receive holds until it ends; see [`Inner::check_room`].
pub(crate) struct Room {
    reserved: Reserved,
    /// The disk the data arrives on, and the bytes still to come.
    arriving: Option<(String, u64)>,
    /// The folder's disk, and the bytes the save writes to it.
    saving: Option<(String, u64)>,
}

impl Room {
    /// `left` bytes are still to come: what landed is out of the disk's free
    /// space already, so holding it too would count it twice.
    pub(crate) fn left(&mut self, left: u64) {
        if let Some((disk, held)) = &mut self.arriving {
            let left = with_tree(left).min(*held);
            release(&self.reserved, disk, *held - left);
            *held = left;
        }
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        for (disk, held) in self.arriving.iter().chain(&self.saving) {
            release(&self.reserved, disk, *held);
        }
    }
}

fn release(reserved: &Reserved, disk: &str, bytes: u64) {
    if let Some(all) = lock(reserved).get_mut(disk) {
        *all -= bytes;
    }
}

/// A place among the receives taken without asking; freed when dropped.
struct AutoSlot<'a>(&'a Transfers);

impl Drop for AutoSlot<'_> {
    fn drop(&mut self) {
        *lock(&self.0.auto_receives) -= 1;
    }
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
            outbox_awake: Default::default(),
            withdrawn: Mutex::default(),
            retried: Mutex::default(),
            statuses: Mutex::new(Vec::new()),
            folders: Mutex::default(),
            checking: Mutex::new(HashMap::new()),
            requests: Mutex::default(),
            reserved: Reserved::default(),
            auto_receives: Mutex::default(),
            #[cfg(test)]
            link_lifetime: Mutex::new(LINK_LIFETIME),
            #[cfg(test)]
            undo_window: Mutex::new(Duration::ZERO),
            #[cfg(test)]
            free: Mutex::default(),
        }
    }

    /// Keeps which of `id`'s items are folders, for as long as its status.
    /// Called before `Started`, so whoever hears that finds them.
    fn remember_folders(&self, id: &TransferId, folders: HashSet<String>) {
        if folders.is_empty() {
            return;
        }
        let mut live: HashSet<TransferId> = lock(&self.running).keys().cloned().collect();
        live.extend(lock(&self.statuses).iter().map(|t| t.id.clone()));
        let mut all = lock(&self.folders);
        all.retain(|id, _| live.contains(id));
        all.insert(id.clone(), folders);
    }

    /// The names of `id`'s items that are folders.
    pub(crate) fn folders(&self, id: &TransferId) -> HashSet<String> {
        lock(&self.folders).get(id).cloned().unwrap_or_default()
    }

    fn link_lifetime(&self) -> Duration {
        #[cfg(test)]
        return *lock(&self.link_lifetime);
        #[cfg(not(test))]
        LINK_LIFETIME
    }

    /// Opens a new request link, made by `link` from its token and expiry.
    fn open_request(&self, link: impl FnOnce(&str, u64) -> RequestLink) -> RequestLink {
        let token = data_encoding::BASE32_NOPAD
            .encode(&random_bytes::<16>())
            .to_lowercase();
        let link = link(&token, now_ms() + self.link_lifetime().as_millis() as u64);
        let mut requests = self.open_requests();
        // The oldest closes past the cap, so links can't pile up (#483).
        let extra = (requests.len() + 1).saturating_sub(MAX_REQUEST_LINKS);
        requests.drain(..extra);
        requests.push((token, link.clone()));
        link
    }

    /// A place among the receives taken without asking, if one is free.
    fn auto_slot(&self) -> Option<AutoSlot<'_>> {
        let mut running = lock(&self.auto_receives);
        (*running < MAX_AUTO_RECEIVES).then(|| {
            *running += 1;
            AutoSlot(self)
        })
    }

    /// The open request links, oldest first; expired ones are dropped.
    fn open_requests(&self) -> std::sync::MutexGuard<'_, Vec<(String, RequestLink)>> {
        let now = now_ms();
        let mut requests = lock(&self.requests);
        requests.retain(|(_, link)| link.expires_at_ms > now);
        requests
    }

    /// Whether `token` belongs to a request link that is still open.
    fn request_open(&self, token: &str) -> bool {
        self.open_requests().iter().any(|(t, _)| t == token)
    }

    /// The newest open request link, to show again.
    pub(crate) fn request_link(&self) -> Option<RequestLink> {
        self.open_requests().last().map(|(_, link)| link.clone())
    }

    /// Closes every open request link; sends already under way finish.
    pub(crate) fn stop_request_links(&self) {
        lock(&self.requests).clear();
    }

    fn undo_window(&self) -> Duration {
        #[cfg(test)]
        return *lock(&self.undo_window);
        #[cfg(not(test))]
        UNDO_WINDOW
    }

    /// The Outbox wants the app kept running while a queued send waits for its
    /// wake or its hand-off, also when no transfer runs.
    pub(crate) fn keep_awake_for_outbox(&self, on: bool) {
        let running = lock(&self.running);
        if self.outbox_awake.swap(on, Ordering::SeqCst) != on && running.is_empty() {
            self.platform.keep_alive(on);
        }
    }

    /// Registers a transfer before its `Started` event; the receiver fires on cancel.
    fn begin(&self, id: &TransferId, peers: Vec<String>) -> Result<watch::Receiver<bool>> {
        let (cancel, rx) = watch::channel(false);
        let mut running = lock(&self.running);
        if running.contains_key(id) {
            return Err(CoreError::invalid("this transfer is already running"));
        }
        if running.is_empty() && !self.outbox_awake.load(Ordering::SeqCst) {
            self.platform.keep_alive(true);
        }
        running.insert(
            id.clone(),
            Running {
                cancel,
                peers,
                question: QuestionId::default(),
                answer: None,
                undo: None,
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
        // Dropped, not answered "no": a cancel ends cancelled, not declined.
        drop(entry.answer.take());
        if !entry.cancel.send_replace(true) {
            drop(running);
            self.change(id, TransferChange::Cancelling);
        }
        Ok(())
    }

    /// A send to a person reached `peer` too (#309): blocking it cancels the send.
    pub(crate) fn add_peer(&self, id: &TransferId, peer: String) {
        if let Some(r) = lock(&self.running).get_mut(id) {
            r.peers.push(peer);
        }
    }

    /// That device's part of a send to a person ended without taking it.
    pub(crate) fn remove_peer(&self, id: &TransferId, peer: &str) {
        if let Some(r) = lock(&self.running).get_mut(id)
            && let Some(i) = r.peers.iter().position(|p| p == peer)
        {
            r.peers.remove(i);
        }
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

    /// Whether a transfer with `peer` runs, or its offer is being checked.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn runs_with(&self, peer: &str) -> bool {
        let running = lock(&self.running);
        running.values().any(|r| r.peers.iter().any(|p| p == peer))
            || lock(&self.checking).contains_key(peer)
    }

    pub(crate) fn resolve_conflict(&self, id: &TransferId, replace: bool) -> Result<()> {
        let waiting = lock(&self.running)
            .get_mut(id)
            .and_then(|r| r.conflict.take())
            .ok_or_else(|| CoreError::not_found("conflict"))?;
        let _ = waiting.send(replace);
        Ok(())
    }

    /// Answers `question` from its notification, if `id` still waits on that
    /// very question and the answer fits how it stands now.
    pub(crate) fn answer_question(
        &self,
        id: &TransferId,
        question: &QuestionId,
        answer: QuestionAnswer,
    ) -> Result<()> {
        use QuestionAnswer::*;
        let mut running = lock(&self.running);
        let asked = running.get_mut(id).filter(|r| r.question == *question);
        let answered = asked.and_then(|r| match answer {
            // Declined already: only Undo fits.
            Accept | Decline if r.undo.is_some() => None,
            Accept | Decline => {
                let accept = answer == Accept;
                (r.answer.take()).map(|a| a.send(accept.then(default_sink)).is_ok())
            }
            Undo => r.undo.take().map(|u| u.send(()).is_ok()),
            KeepBoth | Replace => (r.conflict.take()).map(|c| c.send(answer == Replace).is_ok()),
        });
        match answered {
            Some(true) => Ok(()),
            _ => Err(CoreError::not_found("question")),
        }
    }

    /// Accepts (into the default place) or declines a pending incoming offer.
    pub(crate) fn respond(&self, id: &TransferId, accept: bool) -> Result<()> {
        let _ = self.take_answer(id)?.send(accept.then(default_sink));
        Ok(())
    }

    /// Takes the waiting answer for an offer, or says why there is none: both
    /// ways to accept give the same message for a withdrawn or delivered offer.
    fn take_answer(&self, id: &TransferId) -> Result<oneshot::Sender<Option<ReceiveSink>>> {
        if let Some(answer) = lock(&self.running)
            .get_mut(id)
            .and_then(|r| r.answer.take())
        {
            return Ok(answer);
        }
        Err(match lock(&self.withdrawn).get(id).map(|(d, _)| *d) {
            Some(true) => CoreError::invalid("Already delivered"),
            Some(false) => CoreError::invalid("This send was already taken or withdrawn"),
            None => CoreError::not_found("offer"),
        })
    }

    /// Takes back a decline still in its undo window: the offer is asked again.
    pub(crate) fn undo_decline(&self, id: &TransferId) -> Result<()> {
        let undo = lock(&self.running)
            .get_mut(id)
            .and_then(|r| r.undo.take())
            .ok_or_else(|| CoreError::invalid("Too late to undo: the sender was told"))?;
        let _ = undo.send(());
        Ok(())
    }

    /// Accepts an offer into `sink`: a folder chosen for it (tests: the
    /// browser's sink on desktop).
    pub(crate) fn respond_into(&self, id: &TransferId, sink: ReceiveSink) -> Result<()> {
        let _ = self.take_answer(id)?.send(Some(sink));
        Ok(())
    }

    pub(crate) fn statuses(&self) -> Vec<TransferStatus> {
        lock(&self.statuses).clone()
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

    fn wait_answer(
        &self,
        id: &TransferId,
        question: &QuestionId,
    ) -> oneshot::Receiver<Option<ReceiveSink>> {
        let (tx, rx) = oneshot::channel();
        if let Some(r) = lock(&self.running).get_mut(id) {
            r.question = question.clone();
            r.answer = Some(tx);
        }
        rx
    }

    fn wait_undo(&self, id: &TransferId) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        if let Some(r) = lock(&self.running).get_mut(id) {
            r.undo = Some(tx);
        }
        rx
    }

    fn wait_conflict(&self, id: &TransferId, question: &QuestionId) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        if let Some(r) = lock(&self.running).get_mut(id) {
            r.question = question.clone();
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
            {
                let mut running = lock(&self.running);
                if running.remove(&event.id).is_some()
                    && running.is_empty()
                    && !self.outbox_awake.load(Ordering::SeqCst)
                {
                    self.platform.keep_alive(false);
                }
            }
            let id = &event.id;
            self.events.questions_change(|q| {
                q.offers.retain(|o| o.id != *id);
                q.conflicts.retain(|c| c.transfer != *id);
            });
        }
        // Folded and sent under one lock, so snapshots can't go out of order.
        let mut statuses = lock(&self.statuses);
        status::apply(&mut statuses, &event);
        if let Some(status) = statuses.iter_mut().find(|t| t.id == event.id) {
            self.history
                .claim_received_only(&event.id, &mut status.results);
        }
        // Its History row knows whose word an end is: the screen claims no more.
        // The send it was another attempt at has a new result too.
        if let TransferChange::Finished { .. } = &event.change {
            self.show_results(&mut statuses, &event.id);
        }
        // Progress is too frequent for a whole snapshot; it stays a delta.
        let snapshot = !matches!(event.change, TransferChange::Progress { .. });
        self.events.emit(CoreEvent::Transfer(event));
        if snapshot {
            self.events.emit(CoreEvent::Transfers(statuses.clone()));
        }
    }

    /// `id`'s History row learned more after it ended: its screen shows it too.
    pub(crate) fn results_changed(&self, id: &TransferId) {
        let mut statuses = lock(&self.statuses);
        if self.show_results(&mut statuses, id) {
            self.events.emit(CoreEvent::Transfers(statuses.clone()));
        }
    }

    /// Gives `id`, and the send it is another attempt at, the results of their
    /// History rows. False if neither shows.
    fn show_results(&self, statuses: &mut [TransferStatus], id: &TransferId) -> bool {
        let mut shown = false;
        for row in [self.history.get(id), self.history.origin(id)] {
            if let Some(row) = row
                && let Some(status) = statuses.iter_mut().find(|t| t.id == row.id)
            {
                status.results = row.results;
                shown = true;
            }
        }
        shown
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
            End::Queued(entry) => RecipientState::Queued {
                entry: entry.clone(),
            },
            End::Partial(error, ends) => {
                let offered = self.history.offered(id);
                RecipientState::Partial {
                    items: tally(error, offered, ends),
                    error: error.clone(),
                }
            }
            End::Tallied(error, items) => RecipientState::Partial {
                items: *items,
                error: error.clone(),
            },
            End::Expired => RecipientState::Failed {
                error: link_expired(),
            },
            End::Failed(error) | End::Unreachable(error) => RecipientState::Failed {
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
        cancel: &watch::Receiver<bool>,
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
        let outcome = match outcome(&ends, *cancel.borrow()) {
            // Each recipient's result says what is known of it; nothing sends
            // a cancelled one again by itself.
            TransferOutcome::Failed { .. } if *cancel.borrow() => TransferOutcome::Cancelled,
            outcome => outcome,
        };
        self.change(id, TransferChange::Finished { outcome });
    }

    /// Runs a receive from `Started` to `Finished`, the counterpart of
    /// [`Self::run_legs`]: asks the user if `consent` says to (until the sender
    /// is `gone`), hands the answer to `carry`, and turns its end into the
    /// outcome. The Carrier's `carry` tells its sender the answer and, given a
    /// place to save, fetches as one leg; a refused receive ends cancelled.
    async fn run_receive<F>(
        &self,
        receive: Receive,
        consent: Consent<'_>,
        gone: impl Future,
        carry: impl FnOnce(Option<ReceiveSink>, watch::Receiver<bool>) -> F,
    ) where
        F: Future<Output = End>,
    {
        let Receive {
            id,
            from,
            items,
            mut cancel,
        } = receive;
        let sink = match consent {
            Consent::Given(sink) => Ok(sink),
            Consent::Auto(slot) => {
                drop(slot);
                Ok(default_sink())
            }
            Consent::Ask {
                slot,
                sender,
                instead_of,
                drop_folder,
            } => {
                let offer = IncomingOffer {
                    id: id.clone(),
                    from: ContactId(device_id(&from).unwrap_or_default().to_owned()),
                    items,
                    sender,
                    instead_of,
                    drop_folder,
                    declined: false,
                    question: QuestionId::random(),
                };
                self.ask(offer, slot, gone, &mut cancel).await
            }
        };
        let outcome = match sink {
            Ok(sink) => outcome(&[(from, carry(Some(sink), cancel).await)], true),
            Err(declined) => {
                carry(None, cancel).await;
                if declined {
                    TransferOutcome::Declined
                } else {
                    TransferOutcome::Cancelled
                }
            }
        };
        self.change(&id, TransferChange::Finished { outcome });
    }

    /// Asks the user about `offer`. A decline is held for the undo window
    /// before it counts; Accept is not delayed.
    /// `Err(true)`: the user declined; `Err(false)`: cancelled, or the sender
    /// gave up first (`gone`).
    async fn ask(
        &self,
        offer: IncomingOffer,
        slot: OfferSlot<'_>,
        gone: impl Future,
        cancel: &mut watch::Receiver<bool>,
    ) -> std::result::Result<ReceiveSink, bool> {
        let mut answer = self.wait_answer(&offer.id, &offer.question);
        // Now counted as waiting for an answer.
        drop(slot);
        let id = offer.id.clone();
        self.events
            .questions_change(|q| q.offers.push(offer.clone()));
        self.events.emit(CoreEvent::IncomingOffer(offer.clone()));
        let show = |declined: bool| {
            let offer = IncomingOffer {
                declined,
                ..offer.clone()
            };
            self.events.questions_change(|q| {
                if let Some(o) = q.offers.iter_mut().find(|o| o.id == offer.id) {
                    *o = offer.clone();
                }
            });
            self.events.emit(CoreEvent::IncomingOffer(offer));
        };
        let mut gone = std::pin::pin!(gone);
        let sink = loop {
            let answered = tokio::select! {
                a = &mut answer => a.map_err(|_| false),
                _ = &mut gone => Err(false),
                () = cancelled(cancel) => Err(false),
            };
            match answered {
                Ok(Some(sink)) => break Ok(sink),
                Err(end) => break Err(end),
                Ok(None) => {}
            }
            // Declined: the sender keeps waiting until the window ends. Accept
            // or Decline again inside it answer at once.
            // Undo first: a second tap on Decline must find the offer declined.
            let undo = self.wait_undo(&id);
            answer = self.wait_answer(&id, &offer.question);
            show(true);
            tokio::select! {
                a = &mut answer => break a.map_err(|_| false).and_then(|a| a.ok_or(true)),
                Ok(()) = undo => show(false),
                () = sleep(self.undo_window()) => break Err(true),
                _ = &mut gone => break Err(false),
                () = cancelled(cancel) => break Err(false),
            }
        };
        if let Some(r) = lock(&self.running).get_mut(&id) {
            r.answer = None;
            r.undo = None;
        }
        self.events
            .questions_change(|q| q.offers.retain(|o| o.id != id));
        sink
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
            Step::ReceivedOnly => self.history.mark_received_only(id, recipient),
            Step::Taken { by, name } => {
                (self.history).taken(id, recipient, Recipient::Contact { id: by }, name)
            }
        }
    }
}

/// Checks `to` names somebody, and that a link share or a Wormhole code is
/// its only Recipient.
fn alone_if_link_or_code(to: &[Recipient]) -> Result<()> {
    if to.is_empty() {
        return Err(CoreError::invalid("nobody to send to"));
    }
    if to.len() > 1 && to.contains(&Recipient::Link) {
        return Err(CoreError::invalid("a link share goes on its own"));
    }
    if to.len() > 1 && to.contains(&Recipient::Wormhole) {
        return Err(CoreError::invalid("a Wormhole code goes on its own"));
    }
    Ok(())
}

/// Where a test stops a receiver between saving and replying (#589).
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrashAfter {
    /// The files are saved; nothing says so yet.
    Save,
    /// The end is kept; the sender hasn't heard it.
    Keep,
}

/// What a send does with a Contact that goes away before it answers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IfUnreachable {
    /// Its leg fails (tests that send whatever the presence).
    #[cfg(test)]
    Fail,
    /// It gets an Outbox entry, to be held, instead of a failure (#173).
    Queue,
    /// A try of an Outbox entry, which stays queued: no History row.
    Retry,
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
        let content = Arc::new(self.content_for(&items, &to).await?);
        self.send_imported(content, items, to, IfUnreachable::Fail)
    }

    /// [`Self::send`] to the Recipients reachable now; each offline Contact
    /// gets an Outbox entry instead. Nothing is queued if the send can't start.
    /// `drop_folder`: the Drop folder it comes from, which its offers name.
    /// `delivery`: the delivery it is another attempt at, if any (ADR 0020).
    pub(crate) async fn send_or_queue(
        self: &Arc<Self>,
        items: Vec<SendItem>,
        to: Vec<Recipient>,
        drop_folder: Option<crate::wire::DropTag>,
        delivery: Option<String>,
    ) -> Result<crate::Sent> {
        if items.is_empty() {
            return Err(CoreError::invalid("nothing to send"));
        }
        // The same device twice would get two offers racing for one folder.
        let mut unique: Vec<Recipient> = Vec::new();
        for recipient in to {
            if !unique.contains(&recipient) {
                unique.push(recipient);
            }
        }
        // On the whole list: a Link or code beside an offline Contact is refused too.
        alone_if_link_or_code(&unique)?;
        let (now, offline) = self.split_offline(unique, drop_folder.is_some());
        let content = if now.is_empty() {
            None
        } else {
            self.peers_of(&now)?;
            let mut content = self.content_for(&items, &now).await?;
            content.drop_folder = drop_folder.clone();
            content.delivery = delivery.clone();
            Some(content)
        };
        self.start(content, items, now, offline, drop_folder, delivery)
    }

    /// Whether a send to the Contact `id` has to bring up a Peer link
    /// (ADR 0022). The other device asks its person to join, so only a send
    /// someone starts does this: the Outbox waits until the Contact is online.
    fn only_over_bluetooth(&self, id: &ContactId) -> bool {
        #[cfg(not(target_family = "wasm"))]
        let heard = self.nearby.bluetooth_only(&id.0).is_some();
        #[cfg(target_family = "wasm")]
        let heard = false;
        heard && self.usable_contact(id).is_ok_and(|c| !c.online)
    }

    /// Splits `to` into who is sent to now and the Contacts that are offline.
    /// A `drop_folder` sends by itself, so Bluetooth alone doesn't reach.
    fn split_offline(
        &self,
        to: Vec<Recipient>,
        drop_folder: bool,
    ) -> (Vec<Recipient>, Vec<ContactId>) {
        let mut offline: Vec<ContactId> = Vec::new();
        let mut now = Vec::new();
        for recipient in to {
            match &recipient {
                // A blocked or unknown Contact fails its own leg, in `peers_of`.
                Recipient::Contact { id }
                    if self.usable_contact(id).is_ok_and(|c| !c.online)
                        && (drop_folder || !self.only_over_bluetooth(id)) =>
                {
                    offline.push(id.clone())
                }
                _ => now.push(recipient),
            }
        }
        (now, offline)
    }

    /// Sends `content`, imported from `items`, to the Recipients in `now`, and
    /// queues `items` for those `offline`.
    fn start(
        self: &Arc<Self>,
        content: Option<Content>,
        items: Vec<SendItem>,
        now: Vec<Recipient>,
        offline: Vec<ContactId>,
        drop_folder: Option<crate::wire::DropTag>,
        delivery: Option<String>,
    ) -> Result<crate::Sent> {
        // Started first: if it can't start, nothing is queued either.
        let transfer = content
            .map(|content| {
                self.send_imported(Arc::new(content), items.clone(), now, IfUnreachable::Queue)
            })
            .transpose()?;
        let queued = offline
            .into_iter()
            .map(|contact| {
                let folder = drop_folder.as_ref().map(|t| t.id.clone());
                (self.outbox).enqueue_again(contact, items.clone(), folder, delivery.clone())
            })
            .collect::<Result<Vec<_>>>()?;
        // The send's row counts them too, and follows them to their end.
        if let Some(id) = &transfer {
            for entry in &queued {
                let to = Recipient::Contact {
                    id: entry.contact.clone(),
                };
                let entry = entry.id.clone();
                (self.transfers).state(id, &to, RecipientState::Queued { entry });
            }
        }
        if !queued.is_empty() {
            // A Contact that came online during the import would otherwise
            // wait for the retry tick.
            self.outbox.wake.notify_one();
        }
        Ok(crate::Sent {
            transfer,
            queued,
            missing: Vec::new(),
        })
    }

    /// Starts sending content already imported (the Outbox keeps it between
    /// tries). `unreachable` says what a Contact out of reach comes to.
    pub(crate) fn send_imported(
        self: &Arc<Self>,
        content: Arc<Content>,
        items: Vec<SendItem>,
        to: Vec<Recipient>,
        unreachable: IfUnreachable,
    ) -> Result<TransferId> {
        let peers = self.peers_of(&to)?;
        let id = TransferId::random();
        let cancel = self.transfers.begin(&id, peers)?;
        if unreachable == IfUnreachable::Retry {
            lock(&self.transfers.retried).insert(id.clone());
        }
        self.history.remember_sources(&id, items.clone());
        let delivery = SentDelivery {
            id: content.delivery.clone().unwrap_or_else(|| id.0.clone()),
            root: if content.read() {
                content.root.to_string()
            } else {
                String::new()
            },
            files: 0,
        };
        self.history.remember_delivery(&id, delivery);
        self.remember_peer_name(&id, &to);
        (self.transfers).remember_folders(&id, content.folders.clone());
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
            let (inner, task_id, items, to) = (&inner, &task_id, &items, &to);
            let deliver = |recipient: Recipient, report| {
                let cancel = cancel.clone();
                let content = &content;
                async move {
                    let ended = inner
                        .deliver(task_id, content, recipient.clone(), &cancel, report)
                        .await;
                    let Recipient::Contact { id } = &recipient else {
                        return ended;
                    };
                    match ended {
                        // A copy waits beside this offer: it delivers it instead.
                        Err(End::Unreachable(_))
                            if unreachable == IfUnreachable::Queue
                                && inner.outbox.alongside_of(task_id, id).is_some() =>
                        {
                            let Some(entry) = inner.outbox.alongside_of(task_id, id) else {
                                return ended;
                            };
                            let queued = entry.id.clone();
                            inner.end_alongside(entry, false);
                            if to.len() == 1 {
                                inner.history.forget(task_id);
                            }
                            Ok(End::Queued(queued))
                        }
                        // The Outbox keeps it and says so; a row saying it
                        // failed would be wrong (#466, #591).
                        // Their cancel partway is an end, which nothing else would tell.
                        Err(end @ (End::Unreachable(_) | End::Failed(_) | End::Partial(..)))
                            if unreachable == IfUnreachable::Retry
                                && !*cancel.borrow()
                                && !matches!(end, End::Partial(CoreError::Cancelled, _)) =>
                        {
                            inner.history.forget(task_id);
                            Err(end)
                        }
                        Err(End::Unreachable(error)) if unreachable == IfUnreachable::Queue => {
                            let entry = inner
                                .outbox
                                .enqueue_again(
                                    id.clone(),
                                    items.clone(),
                                    content.drop_folder.as_ref().map(|t| t.id.clone()),
                                    // The same delivery: what arrived isn't saved twice.
                                    (content.delivery.clone()).or(Some(task_id.0.clone())),
                                )
                                .map_err(|e| {
                                    log::warn!("couldn't queue an unreachable send: {e}");
                                    End::Failed(error)
                                })?;
                            // This try counts towards handing it to a holder (#162).
                            inner.outbox.missed(&entry.id);
                            // Looked at now (a holder may take it), not on the next tick.
                            inner.outbox.wake.notify_one();
                            if to.len() == 1 {
                                inner.history.forget(task_id);
                            }
                            Ok(End::Queued(entry.id))
                        }
                        other => other,
                    }
                }
            };
            (inner.transfers)
                .run_legs(task_id, to, &cancel, deliver)
                .await;
        });
        Ok(id)
    }

    /// The devices `to` names that can be reached, after checking the list
    /// makes sense. An error only if none can: an unreachable one beside
    /// others fails its own leg instead, in [`Self::deliver`] (#218).
    fn peers_of(&self, to: &[Recipient]) -> Result<Vec<String>> {
        alone_if_link_or_code(to)?;
        let mut peers = Vec::new();
        let mut unreachable = None;
        let mut reachable = false;
        for recipient in to {
            match self.carrier(recipient) {
                Ok(peer) => {
                    reachable = true;
                    peers.extend(peer.map(|(peer, _)| peer));
                }
                Err(error) => unreachable = unreachable.or(Some(error)),
            }
        }
        match unreachable {
            Some(error) if !reachable => Err(error),
            _ => Ok(peers),
        }
    }

    /// A new request link to this device (#140).
    pub(crate) async fn create_request_link(&self) -> Result<RequestLink> {
        // Never hand out a link nobody can reach (#192).
        net::dialable_addr(&self.node.endpoint).await?;
        let device = self.node.device_id();
        let name = data_encoding::BASE64URL_NOPAD.encode(self.device_name().as_bytes());
        Ok(self
            .transfers
            .open_request(|token, expires_at_ms| RequestLink {
                url: format!("{REQUEST_PREFIX}{device}.{token}.{name}"),
                expires_at_ms,
            }))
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
            Recipient::Nearby { device_id } if peerdrop_id(device_id).is_some() => {
                let peer = self.peerdrop_nearby(device_id)?;
                (device_id.clone(), Carrier::PeerDrop(peer))
            }
            Recipient::Nearby { device_id } => {
                (device_id.clone(), Carrier::Iroh(net::parse_id(device_id)?))
            }
            // No device: a code reaches whoever types it.
            Recipient::Wormhole => ("wormhole".into(), wormhole_carrier()?),
            Recipient::Request { link } if carrier::peerdrop::is_link(link) => {
                let peer = carrier::peerdrop::push_link(link)?;
                let id = peerdrop_device(&peer.id().to_string());
                (id, Carrier::PeerDrop(peer))
            }
            Recipient::Request { link } => {
                let (peer, _) = parse_request(link)?;
                (peer.to_string(), Carrier::Iroh(peer))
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
        // browsers don't have (ADR 0009).
        Err(CoreError::unimplemented("LocalSend in the browser"))
    }

    /// One Recipient's leg of a send, through whichever adapter reaches it.
    async fn deliver(
        self: &Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: Recipient,
        cancel: &watch::Receiver<bool>,
        report: Reporter,
    ) -> Ended {
        let report = &report;
        // Only a Waft device can open a sealed send.
        if content.sealed.is_some()
            && !matches!(self.carrier(&recipient), Ok(Some((_, Carrier::Iroh(_)))))
        {
            return Err(CoreError::invalid("a sealed send goes only to Waft devices").into());
        }
        if recipient == Recipient::Link {
            // A link share stops itself on cancel and reports whether it was used.
            let lifetime = self.transfers.link_lifetime();
            return (self.share_link(content, lifetime, cancel.clone(), report)).await;
        }
        let work = async {
            match self.carrier(&recipient)? {
                None => unreachable!("links are handled above"),
                Some((_, Carrier::Iroh(peer))) => {
                    // A Drop folder belongs to the one device it was set up with.
                    let reach = match &recipient {
                        // That device may have it all already: no other is offered it.
                        Recipient::Contact { id }
                            if self.outbox.only_to(content.delivery.as_deref(), id) =>
                        {
                            Vec::new()
                        }
                        Recipient::Contact { id } if content.drop_folder.is_none() => {
                            (self.contacts.get(id))
                                .map(|c| self.person_reach(&c))
                                .unwrap_or_default()
                        }
                        _ => Vec::new(),
                    };
                    // Held until the send ends; then the Wi-Fi goes down.
                    #[cfg(not(target_family = "wasm"))]
                    let link = match &recipient {
                        Recipient::Nearby { device_id }
                            if self.nearby.bluetooth_only(device_id).is_some() =>
                        {
                            Some(device_id)
                        }
                        Recipient::Contact { id }
                            if content.drop_folder.is_none() && self.only_over_bluetooth(id) =>
                        {
                            Some(&id.0)
                        }
                        _ => None,
                    };
                    #[cfg(not(target_family = "wasm"))]
                    let link = match link {
                        Some(device_id) => {
                            report.report(Step::Connecting);
                            let link = self.host_for(device_id);
                            let link = async { link.await.map_err(End::Unreachable) };
                            Some(until_cancelled(cancel.clone(), link).await?)
                        }
                        None => None,
                    };
                    #[cfg(target_family = "wasm")]
                    let link = None::<()>;
                    // The link reaches that one device only.
                    if reach.len() > 1 && link.is_none() {
                        self.send_fork(id, content, &recipient, reach, cancel, report)
                            .await
                    } else {
                        self.send_iroh(id, content, &recipient, peer, cancel, report, None)
                            .await
                    }
                }
                Some((_, Carrier::PeerDrop(peer))) => {
                    self.send_peerdrop(id, content, peer, cancel, report).await
                }
                #[cfg(not(target_family = "wasm"))]
                Some((_, Carrier::LocalSend(peer))) => {
                    self.send_localsend(content, peer, cancel, report).await
                }
                #[cfg(not(target_family = "wasm"))]
                Some((_, Carrier::Wormhole)) => {
                    let sent = self.send_wormhole(content, report);
                    let ended = until_cancelled(cancel.clone(), sent).await;
                    report.unless_all_sent(ended)
                }
            }
        };
        match work.await {
            // It didn't fail, and nobody said no: it was stopped here.
            Ok(End::Declined) | Err(End::Unreachable(_)) if *cancel.borrow() => Err(End::Cancelled),
            Err(End::Failed(error)) if *cancel.borrow() && error != CoreError::Unconfirmed => {
                Err(End::Cancelled)
            }
            // Every byte had gone out, or their device says why: an edit since
            // has no part in it.
            Err(End::Failed(error)) if error == CoreError::Unconfirmed || error == not_saved() => {
                Err(End::Failed(error))
            }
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
        if carrier::peerdrop::is_link(ticket) {
            return self.receive_peerdrop(ticket, sink).await;
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(code) = crate::wormhole::parse_code(ticket) {
            return self.receive_wormhole(code?, sink).await;
        }
        // TODO(waft): Wormhole in the browser needs the mailbox and the transit
        // relay over WebSocket (ADR 0009).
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
        let (items, folders, total, listing) = self.fetch_listing(&conn, ticket.hash()).await?;
        let receive = self.begin_receive(Recipient::Link, items, folders)?;
        let id = receive.id.clone();
        let (inner, task_id) = (self.clone(), id.clone());
        n0_future::task::spawn(async move {
            // The listing stays tagged until the receive is over.
            let _listing = listing;
            let (inner, id) = (&inner, &task_id);
            let carry = |sink: Option<ReceiveSink>, cancel| async move {
                let Some(sink) = sink else {
                    return End::Cancelled;
                };
                let fetch = Fetch {
                    id,
                    from: Recipient::Link,
                    root: ticket.hash(),
                    total,
                    conn: Some(conn),
                    fallback: None,
                    opened: None,
                    sink,
                };
                let end = inner.receive_blobs(fetch, &cancel, None).await;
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
        let room = self.check_room(&sink, incoming.room(), incoming.room(), false)?;
        let folders = folder_names(listing.iter().map(|(name, _)| name.as_str()));
        let receive = self.begin_receive(Recipient::Wormhole, items, folders)?;
        let id = receive.id.clone();
        let (inner, task_id) = (self.clone(), id.clone());
        n0_future::task::spawn(async move {
            let expected = (total, incoming.count());
            let (inner, task_id) = (&inner, &task_id);
            let carry = |sink: Option<ReceiveSink>, cancel| async move {
                let Some(sink) = sink else {
                    return End::Cancelled;
                };
                let cancel = &cancel;
                let leg = |report: Reporter| async move {
                    let (to, mut pushed) = mpsc::channel(16);
                    let receiving = inner.accept_wormhole(incoming, to, &report);
                    // Saving ends the receive, once it has every file.
                    let into = (sink, room);
                    let saving =
                        inner.save_pushed(task_id, expected, &mut pushed, into, cancel, &report);
                    tokio::select! {
                        ended = saving => ended,
                        () = receiving => unreachable!("receiving never ends by itself"),
                    }
                };
                let from = Recipient::Wormhole;
                inner.transfers.run_leg(task_id, &from, leg).await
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

    /// What an offer that passed [`Inner::gate_offer`] really holds. The items
    /// shown are read from the sender's collection (sizes verified), and an
    /// offer whose own list disagrees is refused.
    async fn check_offer(
        self: &Arc<Self>,
        peer: EndpointId,
        offer: OfferMsg,
        from: From,
    ) -> Option<CheckedOffer> {
        // Whoever it is from, by `gate`; a held send's signer is checked below.
        let held = offer.held;
        let contact = match from {
            From::Contact => Some(self.contacts.get(&ContactId(peer.to_string()))?),
            From::Nearby | From::Signer => None,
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
        if (offer.items.is_empty() && !held) || !named_safely {
            return None;
        }
        let listed = async {
            let conn = self.blob_conn(Some((peer, offer.addr.clone()))).await?;
            let (files, listing) = self
                .fetch_files(self.node.blobs.inbox(), &conn, root)
                .await?;
            #[cfg(test)]
            if (self.close_offer_conn).swap(false, std::sync::atomic::Ordering::SeqCst) {
                conn.close(0u32.into(), b"test");
            }
            #[cfg(test)]
            if let Some(run) = lock(&self.during_check).take() {
                run();
            }
            let opened = match &offer.sealed {
                Some(sealed) => Some(self.open_sealed(sealed, root, &files)?),
                None => None,
            };
            Ok::<_, CoreError>((files, opened, listing, conn))
        };
        let (files, opened, listing, conn) = listed
            .await
            .inspect_err(|e| log::warn!("offer refused: couldn't read its list of files: {e}"))
            .ok()?;
        // Sent directly, a sealed send must be the sender's own; held, its
        // signer is the contact whose rules then apply.
        let sealed_by_peer = opened.as_ref().map(|o| o.sender == peer);
        if !offer_policy::sealed_by_sender(from, sealed_by_peer) {
            log::warn!("offer refused: sealed by another device");
            return None;
        }
        let (from, contact) = match (from, &opened, contact) {
            (From::Signer, Some(o), _) => {
                let c =
                    (self.contacts.get(&ContactId(o.sender.to_string()))).filter(|c| !c.blocked)?;
                (Recipient::Contact { id: c.id.clone() }, Some(c))
            }
            (From::Signer, None, _) => return None,
            (_, _, Some(c)) => (Recipient::Contact { id: c.id.clone() }, Some(c)),
            (_, _, None) => (
                Recipient::Nearby {
                    device_id: peer.to_string(),
                },
                None,
            ),
        };
        // What arrives (ciphertext, when sealed) and what the person sees.
        let (_, total) = top_level(files.iter().map(|(n, s)| (n.as_str(), *s)))?;
        let shown = opened.as_ref().map_or(&files, |o| &o.files);
        let (items, _) = top_level(shown.iter().map(|(n, s)| (n.as_str(), *s)))?;
        let folders = folder_names(shown.iter().map(|(n, _)| n.as_str()));
        let same = items.len() == offer.items.len()
            && items
                .iter()
                .zip(&offer.items)
                .all(|(a, b)| a.name == b.name && a.size == b.size);
        if !held && !same {
            log::warn!("offer refused: its list of files doesn't match what it holds");
            return None;
        }
        // A text send's words come in the offer; kept only if they fit and
        // match the size of the file that carries them.
        let items = match held {
            true => items,
            false => (offer.items.into_iter())
                .map(|mut i| {
                    i.text = i
                        .text
                        .filter(|t| t.len() <= MAX_TEXT && t.len() as u64 == i.size);
                    i
                })
                .collect(),
        };
        let sender = match &contact {
            Some(c) => Some(OfferSender {
                name: c.name.clone(),
                photo: c.photo.clone(),
                known: true,
                app: None,
            }),
            None => offer.profile.map(|p| OfferSender {
                name: p.name,
                photo: p.photo,
                known: false,
                app: None,
            }),
        };
        Some(CheckedOffer {
            from,
            contact,
            sender,
            root,
            items,
            folders,
            total,
            addr: offer.addr,
            opened,
            listing,
            conn,
        })
    }

    /// Opens a sealed send's header (ADR 0012) and checks it describes the
    /// collection at `root`, whose `files` are (opaque name, ciphertext size).
    /// The header, signed by the sender, names the files, never the server.
    pub(crate) fn open_sealed(
        &self,
        sealed: &crate::seal::Sealed,
        root: Hash,
        files: &[(String, u64)],
    ) -> Result<crate::seal::Opened> {
        let opened = crate::seal::open(self.node.endpoint.secret_key(), sealed)?;
        let fits = opened.root == root
            && opened.files.len() == files.len()
            && opened
                .files
                .iter()
                .zip(files)
                .all(|((name, plain), (_, sent))| {
                    crate::seal::sealed_len(*plain) == *sent && safe_relative_path(name).is_ok()
                });
        if !fits {
            return Err(CoreError::invalid(
                "this sealed send doesn't match its files",
            ));
        }
        Ok(opened)
    }

    /// Handles an `Offer` from `conn`'s device.
    pub(crate) async fn on_offer(
        self: &Arc<Self>,
        conn: Connection,
        mut offer: OfferMsg,
        mut send: SendStream,
        recv: iroh::endpoint::RecvStream,
    ) {
        // Read while asking (did the sender give up?), then while receiving
        // (did a holder's sender cancel?): one reader at a time.
        let recv = tokio::sync::Mutex::new(recv);
        let peer = conn.remote_id();
        let Some(slot) = self.transfers.reserve_offer(&peer.to_string()) else {
            log::warn!("offer refused: too many offers waiting");
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        // Who it is from and whether it is considered, before anything answers
        // from or marks what this device received (#483).
        let (from, requested, instead_of) = match self.gate_offer(peer, &offer) {
            Gate::Open {
                from,
                requested,
                instead_of,
            } => (from, requested, instead_of),
            Gate::LinkExpired => {
                let _ = wire::write(&mut send, &Reply::LinkExpired).await;
                return;
            }
            Gate::Outdated => {
                let reason = SEALED_OUTDATED;
                let _ = wire::write(&mut send, &Reply::failed(reason)).await;
                return;
            }
            Gate::Refused => {
                log::warn!(
                    "offer refused: not from a contact, a listed Nearby device or a contact's held send"
                );
                let _ = wire::write(&mut send, &Reply::Refused).await;
                return;
            }
        };
        // Another attempt at a direct send that already arrived hears so
        // (#589); one at a send still being received waits for its end.
        let attempt = offer.transfer.clone();
        let turn = match DeliveryKey::of(peer, &offer) {
            Some(key) => Some(self.deliveries.turn(key).await),
            None => None,
        };
        if let Some(reply) = (turn.as_ref()).and_then(|t| self.deliveries.replay(&t.key, &attempt))
        {
            let _ = wire::write(&mut send, &Reply::Accepted).await;
            let _ = wire::write(&mut send, &reply).await;
            return;
        }
        // A held send kept twice (ADR 0013, decision 7) is taken once: a
        // repeat offer hears it is here, one during the receive "not now".
        let held_root = offer.held.then(|| offer.root.clone());
        // A held send's receipt (#321), for a holder that reads one, signed
        // for the device it was for.
        let mine = offer.for_device.is_none();
        let for_device = (offer.for_device.clone()).unwrap_or_else(|| self.node.device_id());
        let receipt = (held_root.as_deref())
            .and_then(|root| self.held_receipt(root, &for_device))
            .filter(|_| offer.receipt);
        // Only the sender itself names its Drop folder, never a holder.
        let tag = offer.drop_folder.take().filter(|_| !offer.held);
        // Marked as being received until this offer ends, on every path out.
        let held_guard = match held_root.as_deref() {
            Some(root) => match self.held_receives.begin(root, &for_device, mine) {
                Ok(guard) => Some(guard),
                Err(had) => {
                    let reply = if had {
                        write_receipt(&mut send, receipt.as_ref()).await;
                        Reply::Done
                    } else {
                        Reply::failed("busy")
                    };
                    let _ = wire::write(&mut send, &reply).await;
                    return;
                }
            },
            None => None,
        };
        let person = offer.person && !offer.held;
        let Some(CheckedOffer {
            from,
            contact,
            sender,
            root,
            items,
            folders,
            total,
            addr,
            opened,
            listing: _listing,
            conn,
        }) = self.check_offer(peer, offer, from).await
        else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        // Blocked, forgotten or no longer my device since the offer came in:
        // reading its list of files can take a while (#594).
        let contact = match contact.map(|c| self.usable_contact(&c.id)).transpose() {
            Ok(contact) => contact,
            Err(_) => {
                let _ = wire::write(&mut send, &Reply::Refused).await;
                return;
            }
        };
        // The same send asked for directly and kept by a holder beside it
        // (ADR 0013, "take sends right away") gets one prompt: the held offer
        // hears "busy" while the direct one is open, and "done" a short while
        // after it arrived, in case the sender's cancel is late.
        let same = |sender: &EndpointId, plain: &Hash| format!("same {sender} {plain}");
        let same_key = match (&held_root, &opened) {
            (Some(_), Some(o)) => o.plain.map(|plain| same(&o.sender, &plain)),
            (None, None) if contact.is_some() => Some(same(&peer, &root)),
            _ => None,
        };
        if let (Some(held), Some(key)) = (&held_guard, &same_key)
            && let Some(got) = self.held_receives.state(key)
        {
            let reply = if got {
                held.got_held(&for_device);
                write_receipt(&mut send, receipt.as_ref()).await;
                Reply::Done
            } else {
                Reply::failed("busy")
            };
            let _ = wire::write(&mut send, &reply).await;
            return;
        }
        // Only a direct offer marks it: a held one is kept by its own root.
        let same_guard = (same_key.as_deref())
            .filter(|_| held_root.is_none())
            .map(|key| self.held_receives.mark(key));
        let Ok(receive) = self.begin_receive(from.clone(), items, folders) else {
            log::warn!("offer refused: couldn't start the receive");
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        // Not in Nearby: History names them by the name they sent.
        if let (true, Some(s)) = (requested, &sender) {
            self.history.remember_peer_name(&receive.id, s.name.clone());
        }
        let (consent, approving, _auto_slot) =
            self.consent(slot, contact.as_ref(), requested, tag, sender, instead_of);
        // A Drop folder's chosen place wins over the sender's own folder.
        let drop_folder_place = matches!(consent, Consent::Given(_));
        // The sender gives up by cancelling or going away.
        let left = std::sync::atomic::AtomicBool::new(false);
        // Another of my person's devices answered this send first (#309).
        let elsewhere = std::sync::atomic::AtomicBool::new(false);
        let id = &receive.id.clone();
        let gone = async {
            let read = wire::read_within::<Reply>(&mut *recv.lock().await, ANSWER_WAIT).await;
            // A holder withdrawing a held offer says "done" if it went elsewhere,
            // and so does a sender whose send another of my devices answered.
            let done = matches!(read, Ok(Reply::Done));
            if held_root.is_some() || done {
                let delivered = done && held_root.is_some();
                let mut withdrawn = lock(&self.transfers.withdrawn);
                withdrawn.retain(|_, (_, at)| at.elapsed() < WITHDRAWN_KEEP);
                withdrawn.insert(id.clone(), (delivered, n0_future::time::Instant::now()));
            }
            elsewhere.store(
                done && held_root.is_none(),
                std::sync::atomic::Ordering::Relaxed,
            );
            left.store(true, std::sync::atomic::Ordering::Relaxed);
        };
        let held_at = held_root.as_deref();
        let (held_guard, same_guard) = (&held_guard, &same_guard);
        // Who sealed a held send: they hear its receipt directly too.
        let signer = opened
            .as_ref()
            .map(|o| o.sender)
            .filter(|_| held_at.is_some());
        let (left, elsewhere, recv) = (&left, &elsewhere, &recv);
        let (turn, attempt) = (&turn, &attempt);
        let for_device = &for_device;
        let carry = |sink: Option<ReceiveSink>, cancel: watch::Receiver<bool>| async move {
            let asked_drop = approving.is_some();
            if let (Some(sink), Some(tag), Recipient::Contact { id }) = (&sink, approving, &from) {
                self.accept_drop_folder(id, tag, sink.clone());
            }
            let Some(sink) = sink else {
                let gone = left.load(std::sync::atomic::Ordering::Relaxed);
                // A holder that stopped waiting offers it again: no row each
                // time. Nor for a send another of my devices took.
                let taken = elsewhere.load(std::sync::atomic::Ordering::Relaxed);
                if (held_at.is_some() || taken) && gone {
                    self.history.forget(id);
                }
                // A person's no to a Drop folder pauses it; a sender that
                // names one understands the reply (#159), as does one asking
                // each of my devices (#309).
                let said_no = (asked_drop || person) && !gone && !*cancel.borrow();
                let reply = if said_no {
                    Reply::Declined
                } else {
                    Reply::Refused
                };
                let _ = wire::write(&mut send, &reply).await;
                return End::Cancelled;
            };
            let drop_folder = drop_folder_place || asked_drop;
            let sink = self.sender_sink(contact.as_ref(), sink, drop_folder).await;
            let mut stopped_by = RECEIVER_CANCELLED;
            let end = match wire::write(&mut send, &Reply::Accepted).await {
                Ok(()) => {
                    let fetch = Fetch {
                        id,
                        from,
                        root,
                        total,
                        conn: Some(conn),
                        fallback: Some((peer, addr)),
                        opened,
                        sink,
                    };
                    // A sender that cancels says so, whenever that is. Anything
                    // else leaves the receive going.
                    let stopped = async {
                        let mut recv = recv.lock().await;
                        loop {
                            match wire::read_within::<Reply>(&mut recv, SAVE_WAIT).await {
                                Ok(Reply::Failed { reason, .. }) if reason == SENDER_CANCELLED => {
                                    return;
                                }
                                Ok(_) => {}
                                Err(_) => std::future::pending::<()>().await,
                            }
                        }
                    };
                    let blobs = self.receive_blobs(fetch, &cancel, Some(&mut send));
                    tokio::pin!(blobs);
                    tokio::select! {
                        end = &mut blobs => end,
                        () = stopped => {
                            // Through the receive's own cancel, so a streamed
                            // sink is aborted and its part let go. What it had
                            // saved by then stays, and the sender hears so.
                            let _ = self.transfers.cancel(id);
                            stopped_by = SENDER_CANCELLED;
                            blobs.await
                        }
                    }
                }
                Err(error) => End::Failed(error),
            };
            if end == End::Done {
                if let Some(held) = held_guard {
                    held.got_held(for_device);
                }
                if let Some(direct) = same_guard {
                    direct.got_direct();
                }
            }
            if end == End::Done
                && let (Some(signer), Some(root)) = (signer, held_at)
            {
                write_receipt(&mut send, receipt.as_ref()).await;
                self.receipt_to_sender(signer, root, for_device);
            }
            let reply = match &end {
                End::Done => Reply::Done,
                // Fixed words: the error may name local paths or the user.
                End::Partial(error, items) => Reply::Failed {
                    reason: match error {
                        CoreError::Cancelled => stopped_by.into(),
                        _ => "failed".into(),
                    },
                    items: items.clone(),
                },
                // No room, or a folder it can't write: trying again by itself
                // would only copy it all once more.
                End::Failed(CoreError::Storage { .. }) => Reply::failed(NOT_SAVED),
                End::Failed(_)
                | End::Tallied(..)
                | End::Unreachable(_)
                | End::Declined
                | End::Queued(_) => Reply::failed("failed"),
                End::Cancelled | End::Expired => Reply::failed(stopped_by),
            };
            #[cfg(test)]
            if *lock(&self.crash_after) == Some(CrashAfter::Save) {
                return end;
            }
            if let Some(turn) = turn {
                self.deliveries.keep(&turn.key, attempt, &reply);
            }
            #[cfg(test)]
            if *lock(&self.crash_after) == Some(CrashAfter::Keep) {
                return end;
            }
            let _ = wire::write(&mut send, &reply).await;
            let _ = send.finish();
            end
        };
        self.transfers
            .run_receive(receive, consent, gone, carry)
            .await;
    }

    /// Whether `contact` is a browser: its "done", or its receipt, says it
    /// has the files, and maybe only that it asked for a download (#586).
    /// shortcut: one that wrote to a chosen folder reads the same, until the
    /// last reply can carry that (#589).
    pub(crate) fn only_receives(&self, contact: &ContactId) -> bool {
        (self.contacts.get(contact)).is_some_and(|c| c.device_kind == crate::DeviceKind::Browser)
    }

    /// This device's receipt for the held send at `root` (#321).
    fn held_receipt(&self, root: &str, for_device: &str) -> Option<wire::Receipt> {
        let me = self.node.endpoint.secret_key();
        (self.signs_receipts()).then(|| wire::Receipt::sign(me, root, for_device))
    }

    /// The sender of a held send this device got hears its receipt directly
    /// too, the next time it is reachable, in case the holder's word never
    /// arrives (#321). Older senders don't read one, so they get none.
    fn receipt_to_sender(&self, sender: EndpointId, root: &str, for_device: &str) {
        let to = sender.to_string();
        let reads =
            (self.contacts.get(&ContactId(to.clone()))).is_some_and(|c| c.supports_receipts());
        if let Some(receipt) = self.held_receipt(root, for_device).filter(|_| reads) {
            (self.held).queue_receipt(to, root.to_owned(), for_device.to_owned(), receipt);
        }
    }

    /// Starts a receive from `from`: registers it, names the sender for History
    /// and emits `Started`. [`Transfers::run_receive`] takes it from there.
    /// `folders` names the items that are folders.
    fn begin_receive(
        &self,
        from: Recipient,
        items: Vec<ItemSummary>,
        folders: HashSet<String>,
    ) -> Result<Receive> {
        // A local id: an offer's sender names its own transfer with its own.
        let id = TransferId::random();
        let peers = device_id(&from).map(str::to_owned).into_iter().collect();
        let cancel = self.transfers.begin(&id, peers)?;
        self.remember_peer_name(&id, std::slice::from_ref(&from));
        self.transfers.remember_folders(&id, folders);
        self.transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Receive,
                items: items.clone(),
                recipients: vec![from.clone()],
            },
        );
        Ok(Receive {
            id,
            from,
            items,
            cancel,
        })
    }

    /// An Outbox entry ended without a transfer of its own: a held send
    /// (ADR 0013, `held`), or one the user cancelled. History gets its row, as
    /// a send to `to`. The row's transfer takes the entry's id, so the screen
    /// that followed the entry can follow it to its end, and a later end
    /// replaces the row.
    pub(crate) fn record_held_end(
        &self,
        entry: OutboxId,
        delivery: String,
        items: Vec<SendItem>,
        to: Recipient,
        held: bool,
        outcome: TransferOutcome,
    ) {
        let id = TransferId(entry.0);
        let summaries = items
            .iter()
            .map(|i| ItemSummary {
                name: i.name.clone(),
                size: i.size,
                text: None,
            })
            .collect();
        let folders = (items.iter().filter(|i| i.files.is_some()))
            .map(|i| i.name.clone())
            .collect();
        self.transfers.remember_folders(&id, folders);
        self.history.remember_sources(&id, items);
        // What it sent was sealed: the plain root isn't known any more.
        let delivery = SentDelivery {
            id: delivery,
            root: String::new(),
            files: 0,
        };
        self.history.remember_delivery(&id, delivery);
        self.remember_peer_name(&id, std::slice::from_ref(&to));
        if matches!(&to, Recipient::Contact { id } if self.only_receives(id)) {
            self.history.mark_received_only(&id, to.clone());
        }
        self.transfers.change(
            &id,
            TransferChange::Started {
                direction: Direction::Send,
                items: summaries,
                recipients: vec![to.clone()],
            },
        );
        if held {
            self.transfers.change(
                &id,
                TransferChange::Route {
                    recipient: to,
                    route: Route::Held,
                },
            );
        }
        self.transfers
            .change(&id, TransferChange::Finished { outcome });
    }

    /// Tells History who a one-device transfer is with, by name, while the
    /// name is at hand: a Nearby device may be gone by the time it ends.
    fn remember_peer_name(&self, id: &TransferId, with: &[Recipient]) {
        if let [with] = with
            && let Some(name) = self.peer_name(with)
        {
            self.history.remember_peer_name(id, name);
        }
    }

    /// What `with` is called now; `None` when nothing says.
    pub(crate) fn peer_name(&self, with: &Recipient) -> Option<String> {
        match with {
            Recipient::Contact { id } => self.contacts.get(id).map(|c| c.name),
            Recipient::Nearby { device_id } => self
                .nearby
                .list()
                .into_iter()
                .find(|d| &d.id == device_id)
                .map(|d| d.name),
            // The name its maker put in the link: their word, cleaned.
            Recipient::Request { link } => link
                .rsplit_once("request#")
                .and_then(|(_, rest)| rest.split('.').nth(2))
                .and_then(|n| data_encoding::BASE64URL_NOPAD.decode(n.as_bytes()).ok())
                .and_then(|b| String::from_utf8(b).ok())
                .map(|n| crate::text::clean_name(&n))
                .filter(|n| !n.is_empty()),
            Recipient::Link | Recipient::Wormhole => None,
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
        answer: mpsc::Sender<bool>,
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
        answer: mpsc::Sender<bool>,
        mut pushed: mpsc::Receiver<Pushed>,
    ) {
        // The server refuses sizes that overflow; this only double-checks.
        let Some((items, total)) =
            top_level(files.iter().map(|(name, size)| (name.as_str(), *size)))
        else {
            let _ = answer.try_send(false);
            return;
        };
        let Some(slot) = self.transfers.reserve_offer(&from) else {
            let _ = answer.try_send(false);
            return;
        };
        let sender = self
            .nearby
            .list()
            .into_iter()
            .find(|d| d.id == from)
            .map(|d| OfferSender {
                name: d.name,
                photo: d.photo,
                known: false,
                app: None,
            });
        let recipient = Recipient::Nearby { device_id: from };
        let folders = folder_names(files.iter().map(|(name, _)| name.as_str()));
        let Ok(receive) = self.begin_receive(recipient.clone(), items, folders) else {
            let _ = answer.try_send(false);
            return;
        };
        let id = &receive.id.clone();
        let (inner, answer, recipient) = (&*self, &answer, &recipient);
        let carry = |sink: Option<ReceiveSink>, cancel| async move {
            let Some(sink) = sink else {
                let _ = answer.try_send(false);
                return End::Cancelled;
            };
            let room = match inner.check_room(&sink, total, total, false) {
                Ok(room) => room,
                Err(e) => {
                    let _ = answer.try_send(false);
                    return End::Failed(e);
                }
            };
            if answer.try_send(true).is_err() {
                return End::Cancelled;
            }
            let expected = (total, files.len());
            let (pushed, cancel) = (&mut pushed, &cancel);
            let leg = |report: Reporter| async move {
                report.report(Step::Route(Route::Local));
                inner
                    .save_pushed(id, expected, pushed, (sink, room), cancel, &report)
                    .await
            };
            inner.transfers.run_leg(id, recipient, leg).await
        };
        let consent = Consent::Ask {
            slot,
            sender,
            instead_of: None,
            drop_folder: None,
        };
        self.transfers
            .run_receive(receive, consent, answer.closed(), carry)
            .await;
    }

    /// A pushed receive's leg (LocalSend, Wormhole): collects `count` pushed
    /// files into the store, then saves them.
    #[cfg(not(target_family = "wasm"))]
    async fn save_pushed(
        &self,
        id: &TransferId,
        (total, count): (u64, usize),
        pushed: &mut mpsc::Receiver<Pushed>,
        (sink, mut room): (ReceiveSink, Room),
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended {
        report.report(Step::Transferring);
        let progress = |done| report.report(Step::Progress { done, total });
        let mut items = Vec::new();
        let of_each = &mut items;
        let landed = &target::Landed::default();
        let work = async {
            let store = self.node.blobs.inbox();
            let mut collection = Collection::default();
            // Held through the save, which drops each entry it moves out.
            let mut lease = self.node.blobs.receive_lease();
            let (mut done, mut last, mut files) = (0, Instant::now(), 0);
            while files < count {
                let next = timeout(PUSH_IDLE, pushed.recv())
                    .await
                    .map_err(|_| CoreError::network("the sending device stopped"))?;
                match next {
                    Some(Pushed::Bytes(n)) => {
                        done += n;
                        room.left(total.saturating_sub(done));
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
            let files = self.collection_files(root).await?;
            *of_each = item_of_each(files.iter().map(|(name, _)| name.as_str()));
            let target = self.target(&sink, files.len()).await?;
            let cancel = cancel.clone();
            let saved = self
                .save(id, &target, files, Some(total), None, cancel, landed)
                .await?;
            drop(lease);
            report.report(Step::Saved(saved));
            Ok(End::Done)
        };
        match landed.until_cancelled(cancel.clone(), work).await {
            Err(_) if *cancel.borrow() && !landed.whole() => {
                Err(stopped_short(&items, &landed.files()))
            }
            ended => ended,
        }
    }

    /// A receive's leg over iroh-blobs. A folder the core writes fetches the
    /// collection into the store (resuming whatever is already local) and
    /// moves it out; a host's sink gets it streamed, carrying on what an
    /// earlier try left when the sink can keep a part (ADR 0007).
    async fn receive_blobs(
        &self,
        fetch: Fetch<'_>,
        cancel: &watch::Receiver<bool>,
        sender: Option<&mut SendStream>,
    ) -> End {
        let store = self.node.blobs.inbox();
        let root = fetch.root;
        let partial = &self.node.blobs.partial(root);
        let (id, from) = (fetch.id, fetch.from.clone());
        let flag = cancel.clone();
        self.transfers
            .run_leg(id, &from, |report| async move {
                // The host's sink (the page, an Android folder), kept outside
                // the work so a failure or a cancel can keep or abort it.
                let mut streamed: Option<StreamedReceive> = None;
                let slot = &mut streamed;
                let mut items = Vec::new();
                let of_each = &mut items;
                let landed = &target::Landed::default();
                let work = async {
                    let mut files = self.collection_files(root).await?;
                    // Held to the end, so another receive of the same files
                    // that saves first can't delete them from under this one.
                    let mut lease = self.node.blobs.receive_lease();
                    let tag = store
                        .tags()
                        .temp_tag(HashAndFormat::hash_seq(root))
                        .await
                        .map_err(CoreError::storage)?;
                    lease.add_seq(tag, files.iter().map(|(_, hash)| *hash));
                    let key = fetch.opened.as_ref().map(|o| o.key);
                    if let Some(opened) = &fetch.opened {
                        // Opaque names give way to the real ones the header carries.
                        if opened.files.len() != files.len() {
                            return Err(CoreError::invalid(
                                "this sealed send doesn't match its files",
                            )
                            .into());
                        }
                        for ((name, _), (real, _)) in files.iter_mut().zip(&opened.files) {
                            name.clone_from(real);
                        }
                    }
                    *of_each = item_of_each(files.iter().map(|(name, _)| name.as_str()));
                    let target = self.target(&fetch.sink, files.len()).await?;
                    let folder = target.folder();
                    // A sealed send's hashes are of its ciphertext, so never match a file.
                    let same_within = key.is_none().then_some(fetch.total);
                    let saved = match target.sink() {
                        // Streamed file by file: the browser's blob store is
                        // memory, and on Android a second copy would double
                        // the space a receive needs.
                        Some(out) => {
                            let into = slot.insert(StreamedReceive::new(
                                &self.kept,
                                out.clone(),
                                root,
                                folder.clone(),
                                key,
                            ));
                            let earlier = into.earlier(files.len());
                            // Files an earlier try saved keep its names; the rest
                            // are named again, as another receive may have taken
                            // one of those names meanwhile.
                            let mut files: Vec<(String, Hash)> = match &earlier {
                                Some(k) => {
                                    let hashes = files.into_iter().map(|(_, h)| h);
                                    k.names.iter().cloned().zip(hashes).collect()
                                }
                                None => files,
                            };
                            let rest = files.split_off(earlier.as_ref().map_or(0, |k| k.saved));
                            let ask = |taken| self.ask_conflict(id, taken, flag.clone());
                            let (rest, here_rest, reserved) =
                                target::names(&target, rest, same_within, ask, &self.reservations)
                                    .await?;
                            let mut here = vec![None; files.len()];
                            here.extend(here_rest);
                            files.extend(rest);
                            into.record(earlier, files.iter().map(|(n, _)| n.clone()).collect());
                            let landing = Landing {
                                target: &target,
                                files: &files,
                                here: &here,
                                reserved: &reserved,
                                landed,
                            };
                            landed.expect(files.len());
                            let first = into.saved().0;
                            for (index, at) in here.iter().enumerate() {
                                if index < first || at.is_some() {
                                    landed.add(index);
                                }
                            }
                            let closed = self
                                .stream_blobs(&fetch, landing, into, &report, sender)
                                .await?;
                            into.finish().await?;
                            if here.iter().all(Option::is_some) {
                                self.history.mark_already_here(id);
                            }
                            let landed = out.landed(id).await;
                            if landed.is_none() && matches!(fetch.sink, ReceiveSink::Browser) {
                                report.report(Step::ReceivedOnly);
                            }
                            // One file: reveal the file itself; several: their folder.
                            let at = match (closed.as_slice(), here.as_slice()) {
                                (_, [Some(at)]) => Some(at.clone()),
                                ([one], _) if files.len() == 1 => one.clone(),
                                _ => folder,
                            };
                            at.or(landed)
                        }
                        None => {
                            // A small receive isn't worth resuming: the listing's temp
                            // tag keeps it, and no tag write commits the store.
                            if fetch.total >= RESUME_FROM {
                                partial.keep().await?;
                            }
                            // Held through the save, which may write the files anew.
                            let _room = self.fetch_blobs(&fetch, &report, sender).await?;
                            let saved = self
                                .save(id, &target, files, same_within, key, flag.clone(), landed)
                                .await?;
                            partial.release().await;
                            saved
                        }
                    };
                    drop(lease);
                    report.report(Step::Saved(saved));
                    Ok(End::Done)
                };
                let end = landed.until_cancelled(flag.clone(), work).await;
                // A page hands over nothing before its last file; a folder
                // keeps those it took whole.
                let kept = match &streamed {
                    Some(into) if !into.keeps_files() => Vec::new(),
                    _ => landed.files(),
                };
                let end = match end {
                    // A failure can come from the same cancel first, so ask the
                    // flag, not which branch won.
                    Err(_) if *flag.borrow() && !landed.whole() => {
                        Err(stopped_short(&items, &kept))
                    }
                    Err(End::Failed(
                        error @ (CoreError::Storage { .. } | CoreError::Platform { .. }),
                    )) if streamed.is_some() => Err(cut_short(error, &items, &kept)),
                    end => end,
                };
                let cancelled = matches!(
                    end,
                    Err(End::Cancelled | End::Partial(CoreError::Cancelled, _))
                );
                if let (Err(_), Some(mut into)) = (&end, streamed) {
                    into.stop(cancelled).await;
                    drop(into);
                    self.sweep_kept().await;
                }
                if cancelled {
                    // Cancelled on purpose: nothing to resume, let the data go.
                    partial.release().await;
                }
                end
            })
            .await
    }

    /// Deletes the parts of cut-off receives nobody carried on within a week,
    /// and of the oldest past the most that are kept.
    pub(crate) async fn sweep_kept(&self) {
        for old in self.kept.take_old() {
            let Some(part) = old.part.clone() else {
                continue;
            };
            if let Ok(Some(out)) = self.platform.receive_sink(old.folder(), 1).await {
                let _ = out.discard(part).await;
            }
        }
    }

    /// The names and hashes in a collection already in the store, each name checked.
    async fn collection_files(&self, root: Hash) -> Result<Vec<(String, Hash)>> {
        let collection = Collection::load(root, self.node.blobs.inbox())
            .await
            .map_err(CoreError::storage)?;
        let mut files = Vec::new();
        for (name, hash) in collection.iter() {
            safe_relative_path(name)?;
            files.push((name.clone(), *hash));
        }
        Ok(files)
    }

    /// The destination `sink` names for a receive of `files` files: what the
    /// platform writes (the page, an Android folder), else a folder the core
    /// writes itself.
    pub(crate) async fn target(&self, sink: &ReceiveSink, files: usize) -> Result<Target> {
        let folder = match sink {
            ReceiveSink::Browser => None,
            ReceiveSink::Directory { path } => Some(path.clone()),
            ReceiveSink::DownloadDir => Some(
                self.download_folder()
                    .ok_or_else(|| CoreError::platform("no download folder"))?
                    .to_string_lossy()
                    .into_owned(),
            ),
        };
        Ok(
            match (
                self.platform.receive_sink(folder.clone(), files).await?,
                folder,
            ) {
                (Some(sink), folder) => Target::Host {
                    sink: sink.into(),
                    folder,
                },
                (None, Some(folder)) => Target::Folder(folder.into()),
                (None, None) => return Err(CoreError::unimplemented("saving in the browser")),
            },
        )
    }

    /// Whether a receive could write into `folder` now.
    pub(super) async fn folder_available(&self, folder: &str) -> bool {
        match self.platform.receive_sink(Some(folder.to_owned()), 1).await {
            // Only the host reaches it (an Android tree): looking inside fails
            // once the folder or its grant is gone.
            Ok(Some(sink)) => sink.exists(".waft-check".into()).await.is_ok(),
            Ok(None) => std::path::Path::new(folder).is_dir(),
            Err(_) => false,
        }
    }

    /// Where `ReceiveSink::DownloadDir` points.
    pub(crate) fn download_folder(&self) -> Option<std::path::PathBuf> {
        match self.settings.get().download_dir {
            DownloadDir::Path { path } => Some(path.into()),
            DownloadDir::Default => self.platform.download_dir(),
        }
    }

    /// Every folder the core itself saves receives in: the normal one, each
    /// contact's, and each Drop folder's chosen one. Never a content URI.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn save_folders(&self) -> std::collections::HashSet<std::path::PathBuf> {
        let contacts = self.contacts.list().into_iter().flat_map(|c| {
            let drops = c.accepted_drop_folders.into_iter();
            let drops = drops.filter_map(|d| match d.save_to {
                ReceiveSink::Directory { path } => Some(path),
                _ => None,
            });
            c.save_dir.into_iter().chain(drops).map(Into::into)
        });
        self.download_folder().into_iter().chain(contacts).collect()
    }

    /// Writes stored `files` into `target`, asking about names already
    /// there; returns where they landed.
    #[allow(clippy::too_many_arguments)]
    async fn save(
        &self,
        id: &TransferId,
        target: &Target,
        files: Vec<(String, Hash)>,
        same_within: Option<u64>,
        key: Option<crate::seal::ContentKey>,
        cancel: watch::Receiver<bool>,
        landed: &target::Landed,
    ) -> Ended<Option<String>> {
        let items = item_of_each(files.iter().map(|(name, _)| name.as_str()));
        let ask = |taken| self.ask_conflict(id, taken, cancel);
        // Reserved until saved: another receive into this folder numbers past them.
        let (files, here, reserved) =
            target::names(target, files, same_within, ask, &self.reservations).await?;
        if here.iter().all(Option::is_some) {
            self.history.mark_already_here(id);
        }
        let saved = target.save(&self.node.blobs, files, &here, key, &reserved, landed);
        let saved = saved.await;
        saved.map_err(|unsaved| cut_short(unsaved.error, &items, &unsaved.saved))
    }

    /// Fails early when the store's disk can't hold the `needed` bytes still
    /// to come, or the folder's the `total` a save onto another disk copies
    /// (any disk when `sealed`, as a save decrypts beside the store), beside
    /// what other receives under way still write. The room is held for this one
    /// until the result is dropped. A folder that isn't a path (an Android
    /// content URI) has no free space to read, which counts as enough: a write
    /// that fails later ends the receive with nothing published.
    pub(crate) fn check_room(
        &self,
        sink: &ReceiveSink,
        needed: u64,
        total: u64,
        sealed: bool,
    ) -> Result<Room> {
        let (store, folder) = self.disks(sink);
        let moved = !sealed
            && matches!((&store, &folder), (Some(store), Some(folder)) if store.id == folder.id);
        let saving = if moved { 0 } else { total };
        reserve(
            &self.transfers.reserved,
            store.map(|disk| (disk, with_tree(needed))),
            folder.map(|disk| (disk, saving)),
        )
    }

    /// As [`Inner::check_room`], for a receive streamed straight into the
    /// folder. The store's disk stands in for a folder whose space is unknown.
    pub(crate) fn check_room_streamed(&self, sink: &ReceiveSink, needed: u64) -> Result<Room> {
        let (store, folder) = self.disks(sink);
        let disk = folder.or(store).map(|disk| (disk, needed));
        reserve(&self.transfers.reserved, disk, None)
    }

    /// The bytes receives under way still hold, on every disk.
    #[cfg(test)]
    pub(crate) fn held_room(&self) -> u64 {
        lock(&self.transfers.reserved).values().sum()
    }

    /// The store's disk and the folder's, where their free space can be read.
    fn disks(&self, sink: &ReceiveSink) -> (Option<Disk>, Option<Disk>) {
        let folder = match sink {
            ReceiveSink::Directory { path } => Some(std::path::PathBuf::from(path)),
            ReceiveSink::DownloadDir => self.download_folder(),
            ReceiveSink::Browser => None,
        };
        let disk = |path: std::path::PathBuf| {
            let free = free_space(&path)?;
            #[cfg(test)]
            let free = lock(&self.transfers.free).unwrap_or(free);
            let id = disk_id(&path)?;
            Some(Disk { id, free })
        };
        (
            self.platform.data_dir().and_then(disk),
            folder.and_then(disk),
        )
    }

    /// Asks keep-both-or-replace about `taken`; `true` means replace.
    async fn ask_conflict(
        &self,
        id: &TransferId,
        taken: Vec<String>,
        mut cancel: watch::Receiver<bool>,
    ) -> Ended<bool> {
        let conflict = ReceiveConflict {
            transfer: id.clone(),
            names: taken,
            question: QuestionId::random(),
        };
        let answer = self.transfers.wait_conflict(id, &conflict.question);
        self.events.questions_change(|q| q.conflicts.push(conflict));
        let replace = tokio::select! {
            // Dropped unanswered: the transfer stopped.
            a = answer => a.map_err(|_| End::Cancelled),
            () = cancelled(&mut cancel) => Err(End::Cancelled),
        };
        self.events
            .questions_change(|q| q.conflicts.retain(|c| c.transfer != *id));
        replace
    }
}

/// A contact's save folder was missing, so its receive went to the normal
/// save folder instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SaveFolderMissing {
    pub contact: ContactId,
    /// The contact's name, to say whose folder it was.
    pub name: String,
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
/// outcome is decided, for sends and receives. `stopped`: cancelled here, not
/// by one of several receivers, whose own result says so.
fn outcome(ends: &[(Recipient, End)], stopped: bool) -> TransferOutcome {
    let ends: Vec<_> = (ends.iter())
        .filter(|(_, end)| !matches!(end, End::Queued(_)))
        .collect();
    if ends.is_empty() {
        // Every leg went to the Outbox; History forgot the transfer.
        return TransferOutcome::Cancelled;
    }
    if ends.iter().any(|(_, end)| *end == End::Expired) {
        return TransferOutcome::Expired;
    }
    // A link share ends when the user stops it; it succeeded if anyone downloaded.
    let served_link = ends
        .iter()
        .any(|(to, end)| *to == Recipient::Link && *end == End::Done);
    let done = ends.iter().any(|(_, end)| match end {
        End::Done => true,
        // Everything they took arrived; the rest they left out on purpose.
        End::Tallied(_, items) => items.delivered + items.skipped == items.total,
        _ => false,
    });
    let cancelled = (ends.iter()).any(|(_, end)| match end {
        End::Cancelled => true,
        End::Partial(CoreError::Cancelled, _) | End::Tallied(CoreError::Cancelled, _) => {
            stopped || !done
        }
        _ => false,
    });
    if served_link || (!cancelled && done) {
        TransferOutcome::Completed
    } else if cancelled {
        TransferOutcome::Cancelled
    } else {
        let error = ends.iter().find_map(|(_, end)| match end {
            End::Failed(error)
            | End::Partial(error, _)
            | End::Tallied(error, _)
            | End::Unreachable(error) => Some(error.clone()),
            _ => None,
        });
        match error {
            Some(error) => TransferOutcome::Failed { error },
            // Nobody failed, everybody said no.
            None => TransferOutcome::Declined,
        }
    }
}

/// How the items of a send or receive that ended in part on `error` did.
fn tally(error: &CoreError, offered: usize, ends: &[ItemEnd]) -> ItemTally {
    let mut items = tally_items(offered as u32, &all(offered), ends);
    if *error == CoreError::Cancelled {
        items.cancelled = std::mem::take(&mut items.failed);
    }
    items
}

/// Every item of `offered`: Waft takes an offer whole.
// TODO(waft): pass the accepted ones once an offer can be taken in part (#583).
fn all(offered: usize) -> Vec<u32> {
    (0..offered as u32).collect()
}

/// What a receive the disk refused says; the error itself can name local paths.
pub(crate) const UNWRITTEN: &str =
    "the files couldn't be written to this disk. Check its free space, then have them sent again";

/// A disk a receive writes to, and the bytes free on it.
struct Disk {
    id: String,
    free: u64,
}

/// Holds what a receive writes where its data arrives and where it is saved
/// (one disk or two; `None` when its free space is unknown), or refuses when
/// either lacks the room beside what is held already.
fn reserve(
    reserved: &Reserved,
    arriving: Option<(Disk, u64)>,
    saving: Option<(Disk, u64)>,
) -> Result<Room> {
    let mut all = lock(reserved);
    let parts = || arriving.iter().chain(&saving);
    for (disk, _) in parts() {
        let needed = (parts().filter(|(d, _)| d.id == disk.id))
            .fold(0u64, |sum, (_, bytes)| sum.saturating_add(*bytes));
        let held = all.get(&disk.id).copied().unwrap_or(0);
        let free = disk.free.saturating_sub(held);
        if needed > free {
            return Err(CoreError::storage(format!(
                "not enough free space: this needs {}, and the disk has {} free. Free up space, then have it sent again",
                readable(needed),
                readable(free)
            )));
        }
    }
    let room = Room {
        reserved: reserved.clone(),
        arriving: arriving.map(|(disk, bytes)| (disk.id, bytes)),
        saving: saving.map(|(disk, bytes)| (disk.id, bytes)),
    };
    for (disk, bytes) in room.arriving.iter().chain(&room.saving) {
        *all.entry(disk.clone()).or_default() += bytes;
    }
    Ok(room)
}

/// `bytes` and the hash tree the store keeps beside them, about 1/256.
fn with_tree(bytes: u64) -> u64 {
    bytes.saturating_add(bytes / 256)
}

fn readable(n: u64) -> String {
    match n {
        100_000_000.. => format!("{:.1} GB", n as f64 / 1e9),
        _ => format!("{:.1} MB", n as f64 / 1e6),
    }
}

/// Names the disk holding `path` (or its nearest existing parent), so a save
/// that can't be a rename is known before it starts.
#[cfg(unix)]
fn disk_id(path: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let path = path.ancestors().find(|p| p.exists())?;
    Some(std::fs::metadata(path).ok()?.dev().to_string())
}

#[cfg(windows)]
fn disk_id(path: &std::path::Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    // Links resolved: a folder can be one to another drive.
    let path = path.ancestors().find_map(|p| p.canonicalize().ok())?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // The mount point is never longer than the path and its separator.
    let mut root = vec![0u16; wide.len() + 1];
    // SAFETY: `wide` is NUL-terminated and `root` writable for its length.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW(
            wide.as_ptr(),
            root.as_mut_ptr(),
            root.len() as u32,
        )
    };
    let end = root.iter().position(|c| *c == 0)?;
    (ok != 0).then(|| String::from_utf16_lossy(&root[..end]).to_lowercase())
}

#[cfg(not(any(unix, windows)))]
fn disk_id(_: &std::path::Path) -> Option<String> {
    None
}

/// Bytes free on the disk holding `path` (or its nearest existing parent).
#[cfg(unix)]
// statvfs field widths differ by target (u32 on 32-bit, u64 on 64-bit Android).
#[allow(clippy::useless_conversion)]
pub(crate) fn free_space(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = path.ancestors().find(|p| p.exists())?;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid C string and `stat` a writable statvfs.
    (unsafe { libc::statvfs(c.as_ptr(), &mut stat) } == 0)
        .then(|| u64::from(stat.f_bavail) * u64::from(stat.f_frsize))
}

#[cfg(windows)]
pub(crate) fn free_space(path: &std::path::Path) -> Option<u64> {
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
pub(crate) fn free_space(_: &std::path::Path) -> Option<u64> {
    None
}

/// `"dir/a.txt", 2` gives `"dir/a (2).txt"`. The stem is shortened when the
/// number would push the file name past the 255-byte limit.
fn numbered(name: &str, n: u32) -> String {
    let (dir, file) = name.rsplit_once('/').unwrap_or(("", name));
    let max = crate::text::MAX_PART_BYTES;
    let (mut stem, mut suffix) = match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(" ({n}).{ext}")),
        _ => (file, format!(" ({n})")),
    };
    if suffix.len() >= max {
        // An extension too long to keep: number the whole name instead.
        (stem, suffix) = (file, format!(" ({n})"));
    }
    let mut end = stem.len().min(max - suffix.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let file = format!("{}{suffix}", &stem[..end]);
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
    // relay over WebSocket (ADR 0009).
    Err(CoreError::unimplemented("Wormhole codes in the browser"))
}

/// What LocalSend's server hands a receive once the user accepted.
#[cfg(not(target_family = "wasm"))]
pub(crate) enum Pushed {
    /// Bytes arrived, for progress.
    Bytes(u64),
    /// One whole file is in the store.
    File {
        name: String,
        tag: iroh_blobs::api::TempTag,
    },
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
    // By name, so a peer's 32k-file list costs one pass, not one per file.
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut total = 0u64;
    for (name, size) in files {
        total = total.checked_add(size)?;
        let top = name.split('/').next().unwrap_or(name);
        match index.get(top) {
            // Can't overflow: no item is bigger than the total.
            Some(&i) => items[i].size += size,
            None => {
                index.insert(top, items.len());
                items.push(ItemSummary {
                    name: top.to_owned(),
                    size,
                    text: None,
                });
            }
        }
    }
    Some((items, total))
}

/// The top-level names in a file list that are folders: a file lies in them.
fn folder_names<'a>(files: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
    (files.into_iter().filter_map(|name| name.split_once('/')))
        .map(|(top, _)| top.to_owned())
        .collect()
}

/// The item each of `names`' files belongs to, as [`top_level`] lists them.
fn item_of_each<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<u32> {
    let mut items: HashMap<&str, u32> = HashMap::new();
    (names.into_iter())
        .map(|name| {
            let top = name.split('/').next().unwrap_or(name);
            let next = items.len() as u32;
            *items.entry(top).or_insert(next)
        })
        .collect()
}

/// How a save that failed on `error` ends: in part, when it had put whole
/// items in place. `items` is each file's item, `saved` the files in place.
fn cut_short(error: CoreError, items: &[u32], saved: &[usize]) -> End {
    let count = items.iter().max().map_or(0, |last| last + 1);
    let mut left = vec![0usize; count as usize];
    for (file, item) in items.iter().enumerate() {
        left[*item as usize] += usize::from(!saved.contains(&file));
    }
    if left.iter().all(|files| *files > 0) {
        return End::Failed(error);
    }
    let ends = (0..count).zip(left);
    End::Partial(
        error,
        ends.map(|(item, left)| ItemEnd {
            item,
            saved: left == 0,
        })
        .collect(),
    )
}

/// How a transfer that was cancelled before its last file was in place ends:
/// the items whole by then are kept, and said to be.
fn stopped_short(items: &[u32], saved: &[usize]) -> End {
    match cut_short(CoreError::Cancelled, items, saved) {
        End::Failed(_) => End::Cancelled,
        part => part,
    }
}

/// A receive that has emitted `Started`, for [`Transfers::run_receive`] to finish.
struct Receive {
    id: TransferId,
    from: Recipient,
    items: Vec<ItemSummary>,
    cancel: watch::Receiver<bool>,
}

/// Whether a receive asks the user first, and where it saves otherwise.
enum Consent<'a> {
    /// A link or code: whoever opened it already chose, and where to.
    Given(ReceiveSink),
    /// My own device: into the default place, unasked.
    Auto(OfferSlot<'a>),
    /// Ask, showing `sender`; `slot` holds the offer's place until it waits.
    Ask {
        slot: OfferSlot<'a>,
        sender: Option<OfferSender>,
        instead_of: Option<String>,
        drop_folder: Option<String>,
    },
}

/// Whether PeerDrop reaches `to`: a device found nearby, or behind a link.
pub(crate) fn is_peerdrop(to: &Recipient) -> bool {
    match to {
        Recipient::Nearby { device_id } => peerdrop_id(device_id).is_some(),
        Recipient::Request { link } => carrier::peerdrop::is_link(link),
        _ => false,
    }
}

/// Writes a held send's receipt before its "done", when the holder reads one.
async fn write_receipt(send: &mut SendStream, receipt: Option<&wire::Receipt>) {
    if let Some(receipt) = receipt {
        let _ = wire::write(send, &Reply::Receipt(receipt.clone())).await;
    }
}

/// The device a Recipient names; `None` for a link or a Wormhole code.
fn device_id(recipient: &Recipient) -> Option<&str> {
    match recipient {
        Recipient::Contact { id } => Some(&id.0),
        Recipient::Nearby { device_id } => Some(device_id),
        Recipient::Link | Recipient::Wormhole | Recipient::Request { .. } => None,
    }
}

/// An offer worth asking about, with what its collection really holds.
struct CheckedOffer {
    from: Recipient,
    contact: Option<Contact>,
    sender: Option<OfferSender>,
    root: Hash,
    items: Vec<ItemSummary>,
    folders: HashSet<String>,
    total: u64,
    addr: EndpointAddr,
    opened: Option<crate::seal::Opened>,
    /// Keeps the listing from the inbox's GC while the offer waits for its
    /// answer; dropped with the offer, whichever way it ends.
    listing: TempTag,
    /// The blob connection the listing came over, reused for the download;
    /// dropped (and so closed) with a refused or declined offer.
    conn: Connection,
}

/// Where a receive fetches from.
struct Fetch<'a> {
    id: &'a TransferId,
    from: Recipient,
    root: Hash,
    total: u64,
    /// An open blob connection: a link's, or the one an offer was checked over.
    conn: Option<Connection>,
    /// Who to dial otherwise, and the addresses to fall back on.
    fallback: Option<(EndpointId, EndpointAddr)>,
    /// A sealed send's opened header: `total` then counts ciphertext.
    opened: Option<crate::seal::Opened>,
    /// Where it saves.
    sink: ReceiveSink,
}

/// Where a streamed receive's files go: the names [`target::names`] chose.
#[derive(Clone, Copy)]
struct Landing<'a> {
    target: &'a Target,
    files: &'a [(String, Hash)],
    /// The files already there, which aren't fetched.
    here: &'a [Option<String>],
    reserved: &'a target::Reservation<'a>,
    landed: &'a target::Landed,
}

/// What a link share's recipient reports when its time limit ends it.
fn link_expired() -> CoreError {
    CoreError::LinkExpired
}

fn not_a_link() -> CoreError {
    CoreError::invalid("this isn't a Waft link, a ticket or a Wormhole code")
}

/// Accepts `waft://receive#<ticket>`, any URL ending in `/receive#<ticket>`, or a bare ticket.
pub(crate) fn parse_link(link: &str) -> Result<BlobTicket> {
    let raw = link
        .rsplit_once("receive#")
        .map_or(link, |(_, ticket)| ticket);
    let ticket: BlobTicket = raw.parse().map_err(|_| not_a_link())?;
    if ticket.format() != BlobFormat::HashSeq {
        return Err(not_a_link());
    }
    Ok(ticket)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Questions;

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

    fn on(id: &str, free: u64, bytes: u64) -> Option<(Disk, u64)> {
        let id = id.into();
        Some((Disk { id, free }, bytes))
    }

    #[test]
    fn a_receive_needs_room_on_every_disk_it_touches() {
        let held = Reserved::default();
        for (free, fits) in [(999, false), (1000, true), (1001, true)] {
            let room = reserve(&held, on("c", free, 1000), None);
            assert_eq!(room.is_ok(), fits, "{free} free");
            let room = reserve(&held, on("c", 9999, 1000), on("d", free, 1000));
            assert_eq!(room.is_ok(), fits, "{free} free where it is saved");
        }
        // Saved by copying on the one disk: both copies stand at once.
        assert!(reserve(&held, on("c", 1999, 1000), on("c", 1999, 1000)).is_err());
        assert!(reserve(&held, on("c", 2000, 1000), on("c", 2000, 1000)).is_ok());
        // An unknown disk doesn't block.
        assert!(reserve(&held, None, None).is_ok());
        // Sizes a peer made up can't wrap around.
        assert!(reserve(&held, on("c", 5, u64::MAX), on("c", 5, u64::MAX)).is_err());

        let error = reserve(&held, on("c", 900_000_000, 1_000_000_000), None);
        let error = error.err().unwrap().to_string();
        assert!(
            error.contains("1.0 GB") && error.contains("0.9 GB free") && error.contains("Free up"),
            "{error}"
        );
        assert!(lock(&held).values().all(|bytes| *bytes == 0));
    }

    #[test]
    fn receives_share_one_budget_and_give_back_what_landed() {
        let held = Reserved::default();
        let mut first = reserve(&held, on("c", 1000, 600), None).unwrap();
        // Each fits alone; together they don't. Another disk has its own budget.
        assert!(reserve(&held, on("c", 1000, 600), None).is_err());
        assert!(reserve(&held, on("d", 1000, 600), None).is_ok());
        // 500 landed, so the disk reports 500 free and 100 are still to come.
        first.left(100);
        assert!(reserve(&held, on("c", 500, 401), None).is_err());
        assert!(reserve(&held, on("c", 500, 400), None).is_ok());
        // A later, larger figure can't take room back.
        first.left(600);
        assert!(reserve(&held, on("c", 500, 400), None).is_ok());
        drop(first);
        assert!(reserve(&held, on("c", 500, 500), None).is_ok());
        assert!(lock(&held).values().all(|bytes| *bytes == 0));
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

    /// The Outbox keeping the app awake outlasts a transfer that ends meanwhile.
    #[test]
    fn a_transfer_ending_keeps_the_app_awake_for_the_outbox() {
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
        transfers.keep_awake_for_outbox(true);
        transfers.change(
            &id,
            TransferChange::Finished {
                outcome: TransferOutcome::Completed,
            },
        );
        assert_eq!(*lock(&platform.recorded), None, "still awake");
        transfers.keep_awake_for_outbox(false);
        assert!(lock(&platform.recorded).is_some(), "now let go");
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

    /// Request links and the receives they start without asking are capped
    /// (#483): the oldest link closes, and past the cap a receive is asked about.
    #[test]
    fn request_links_and_their_receives_are_capped() {
        let (transfers, _, _) = offline();
        let open = |n: usize| {
            transfers.open_request(|token, expires_at_ms| RequestLink {
                url: format!("{n} {token}"),
                expires_at_ms,
            })
        };
        let first = open(0);
        let token = first.url.split(' ').nth(1).unwrap().to_owned();
        assert!(transfers.request_open(&token));
        for n in 1..=MAX_REQUEST_LINKS {
            open(n);
        }
        assert!(!transfers.request_open(&token), "the oldest closed");
        assert_eq!(transfers.open_requests().len(), MAX_REQUEST_LINKS);
        let slots: Vec<_> = (0..MAX_AUTO_RECEIVES)
            .map(|_| transfers.auto_slot().unwrap())
            .collect();
        assert!(transfers.auto_slot().is_none());
        drop(slots);
        assert!(transfers.auto_slot().is_some());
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
            .run_legs(
                &id,
                &to,
                &watch::channel(false).1,
                |to, report| async move {
                    report.report(Step::Connecting);
                    if to != nearby("yes") {
                        return Ok(End::Declined);
                    }
                    report.report(Step::Transferring);
                    report.report(Step::Progress { done: 3, total: 3 });
                    Ok(End::Done)
                },
            )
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
        let send = transfers.run_legs(&id, &to, &cancel, |_, report| {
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
            .run_legs(
                &id,
                &[Recipient::Link],
                &watch::channel(false).1,
                |_, report| async move {
                    let url = "https://usewaft.app/receive#x".to_owned();
                    report.report(Step::LinkReady {
                        url,
                        expires_at_ms: 1,
                    });
                    report.report(Step::Waiting);
                    Ok(End::Expired)
                },
            )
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
        assert_eq!(outcome(&used, true), TransferOutcome::Completed);
    }

    #[tokio::test]
    async fn a_failure_reaches_its_recipient_and_the_outcome() {
        let (transfers, mut rx, id) = offline();
        let gone = CoreError::network("the receiving device stopped");
        let to = [nearby("a"), nearby("b")];
        transfers
            .run_legs(&id, &to, &watch::channel(false).1, |to, _| {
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
        assert_eq!(outcome(&declined_all, false), TransferOutcome::Declined);

        // One of two stopped it partway: the send isn't cancelled for both.
        let partway = End::Partial(CoreError::Cancelled, Vec::new());
        let two = [(nearby("a"), End::Done), (nearby("b"), partway)];
        assert_eq!(outcome(&two, false), TransferOutcome::Completed);
        assert_eq!(outcome(&two, true), TransferOutcome::Cancelled);
        assert_eq!(outcome(&two[1..], false), TransferOutcome::Cancelled);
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
        assert_eq!(
            outcome(&[(from.clone(), end)], false),
            TransferOutcome::Cancelled
        );
        assert_eq!(
            states(&changes(&mut rx), &from),
            [RecipientState::Transferring]
        );
    }

    /// A receive from `from` as `begin_receive` leaves it: running, `Started` out.
    fn started(transfers: &Transfers, id: &TransferId, from: &Recipient) -> Receive {
        let cancel = transfers.begin(id, vec![]).unwrap();
        let items = vec![ItemSummary {
            name: "a.txt".into(),
            size: 3,
            text: None,
        }];
        transfers.change(
            id,
            TransferChange::Started {
                direction: Direction::Receive,
                items: items.clone(),
                recipients: vec![from.clone()],
            },
        );
        Receive {
            id: id.clone(),
            from: from.clone(),
            items,
            cancel,
        }
    }

    async fn asked(events: &mut tokio::sync::broadcast::Receiver<CoreEvent>) -> IncomingOffer {
        loop {
            if let CoreEvent::IncomingOffer(offer) = events.recv().await.unwrap()
                && !offer.declined
            {
                return offer;
            }
        }
    }

    /// Asks about a receive from "a", lets `meanwhile` act once the question is
    /// out, and returns what the Carrier was handed and the changes emitted.
    async fn ask_then(
        meanwhile: impl AsyncFnOnce(&Transfers, &TransferId, IncomingOffer),
        gone: impl Future,
    ) -> (Option<Option<ReceiveSink>>, Vec<TransferChange>) {
        let (transfers, mut rx, id) = offline();
        let mut events = transfers.events.subscribe();
        let receive = started(&transfers, &id, &nearby("a"));
        let slot = transfers.reserve_offer("a").unwrap();
        let handed = &Mutex::new(None);
        // Says `Done` whatever it gets: a refusal must still end cancelled.
        let carry = |sink, _| async move {
            *lock(handed) = Some(sink);
            End::Done
        };
        let consent = Consent::Ask {
            slot,
            sender: None,
            instead_of: None,
            drop_folder: None,
        };
        let run = transfers.run_receive(receive, consent, gone, carry);
        let act = async {
            let offer = asked(&mut events).await;
            let open = transfers.events.questions().offers;
            assert_eq!(
                open,
                std::slice::from_ref(&offer),
                "the snapshot holds the question"
            );
            meanwhile(&transfers, &id, offer).await;
        };
        tokio::join!(run, act);
        assert!(!transfers.is_running(&id));
        // Answered, cancelled or given up: the question closes, in the getter
        // and in the last snapshot sent.
        assert_eq!(transfers.events.questions(), Questions::default());
        let mut last = None;
        while let Ok(event) = events.try_recv() {
            if let CoreEvent::Questions(q) = event {
                last = Some(q);
            }
        }
        assert_eq!(last, Some(Questions::default()));
        let status = transfers.statuses().pop().expect("a status");
        // Each test checks which, from the changes.
        assert!(matches!(
            status.outcome,
            Some(TransferOutcome::Cancelled | TransferOutcome::Declined)
        ));
        let handed = lock(handed).take();
        (handed, changes(&mut rx))
    }

    #[tokio::test]
    async fn a_declined_receive_tells_the_sender_and_is_declined() {
        let decline = async |transfers: &Transfers, id: &TransferId, offer: IncomingOffer| {
            assert_eq!(offer.from, ContactId("a".into()));
            assert_eq!(offer.items.len(), 1);
            transfers.respond(id, false).unwrap();
        };
        let (handed, changes) = ask_then(decline, std::future::pending::<()>()).await;
        assert_eq!(handed, Some(None), "the sender hears no");
        assert!(matches!(changes[0], TransferChange::Started { .. }));
        assert_eq!(changes.len(), 2, "no leg ran: {changes:?}");
        assert_eq!(finished(&changes), Some(&TransferOutcome::Declined));
    }

    #[tokio::test]
    async fn a_receive_cancelled_while_asking_is_cancelled() {
        let cancel = async |transfers: &Transfers, id: &TransferId, _| {
            transfers.cancel(id).unwrap();
        };
        let (handed, changes) = ask_then(cancel, std::future::pending::<()>()).await;
        assert_eq!(handed, Some(None));
        assert_eq!(finished(&changes), Some(&TransferOutcome::Cancelled));
    }

    #[tokio::test]
    async fn a_receive_whose_sender_leaves_while_asking_is_cancelled() {
        let (leave, gone) = oneshot::channel::<()>();
        let leave = async move |_: &Transfers, _: &TransferId, _| drop(leave);
        let (handed, changes) = ask_then(leave, gone).await;
        assert_eq!(handed, Some(None));
        assert_eq!(finished(&changes), Some(&TransferOutcome::Cancelled));
    }

    #[tokio::test]
    async fn an_accepted_receive_whose_leg_fails_fails() {
        let (transfers, mut rx, id) = offline();
        let mut events = transfers.events.subscribe();
        let from = nearby("a");
        let receive = started(&transfers, &id, &from);
        let slot = transfers.reserve_offer("a").unwrap();
        let gone = CoreError::network("the sending device stopped");
        let carry = |sink, _| {
            let (transfers, id, from, gone) = (&transfers, &id, &from, gone.clone());
            async move {
                assert_eq!(sink, Some(default_sink()));
                let leg = |report: Reporter| async move {
                    report.report(Step::Transferring);
                    Err(gone.into())
                };
                transfers.run_leg(id, from, leg).await
            }
        };
        let consent = Consent::Ask {
            slot,
            sender: None,
            instead_of: None,
            drop_folder: None,
        };
        let run = transfers.run_receive(receive, consent, std::future::pending::<()>(), carry);
        let accept = async {
            asked(&mut events).await;
            transfers.respond(&id, true).unwrap();
        };
        tokio::join!(run, accept);
        let changes = changes(&mut rx);
        let failed = RecipientState::Failed {
            error: gone.clone(),
        };
        assert_eq!(
            states(&changes, &from),
            [RecipientState::Transferring, failed]
        );
        assert_eq!(
            finished(&changes),
            Some(&TransferOutcome::Failed { error: gone })
        );
    }

    #[tokio::test]
    async fn a_link_or_auto_receive_goes_ahead_without_asking() {
        let (transfers, mut rx, id) = offline();
        let mut events = transfers.events.subscribe();
        let folder = ReceiveSink::Directory { path: "x".into() };
        let receive = started(&transfers, &id, &Recipient::Link);
        let given = Consent::Given(folder.clone());
        let carry = |sink, _| async move {
            assert_eq!(sink, Some(folder));
            End::Done
        };
        let gone = std::future::pending::<()>();
        transfers.run_receive(receive, given, gone, carry).await;
        let changes = changes(&mut rx);
        assert_eq!(finished(&changes), Some(&TransferOutcome::Completed));

        let id = TransferId("auto".into());
        let receive = started(&transfers, &id, &nearby("b"));
        let auto = Consent::Auto(transfers.reserve_offer("b").unwrap());
        let carry = |sink, _| async move {
            assert_eq!(sink, Some(default_sink()));
            End::Done
        };
        let gone = std::future::pending::<()>();
        transfers.run_receive(receive, auto, gone, carry).await;
        let asked = std::iter::from_fn(|| events.try_recv().ok())
            .any(|event| matches!(event, CoreEvent::IncomingOffer(_)));
        assert!(!asked);
        assert!(transfers.reserve_offer("b").is_some(), "the slot is freed");
    }

    #[test]
    fn ids_are_unique() {
        assert_ne!(TransferId::random(), TransferId::random());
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

    #[test]
    fn keep_both_shortens_a_long_name_to_fit() {
        let max = crate::text::MAX_PART_BYTES;
        let long = format!("{}.txt", "é".repeat(125)); // 254 bytes
        let got = numbered(&format!("dir/{long}"), 12);
        let file = got.strip_prefix("dir/").unwrap();
        assert!(file.len() <= max && file.ends_with(" (12).txt"), "{file}");
        assert!(crate::text::safe_relative_path(&got).is_ok());
        // An extension too long to keep is numbered as part of the name.
        let ext = format!("a.{}", "x".repeat(max - 2));
        let got = numbered(&ext, 1);
        assert!(got.len() <= max && got.ends_with(" (1)"), "{got}");
        // Every number still fits, so a search for a free one ends.
        assert!(numbered(&"y".repeat(max), u32::MAX).len() <= max);
    }
}
