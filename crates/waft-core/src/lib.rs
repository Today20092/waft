//! Waft's core. The shell (`src-tauri`) and the browser build (`waft-web`) talk
//! only to [`Core`]; everything else here is its interface's vocabulary.
//!
//! Modules: Transfer, Contacts, Nearby, Outbox, History, Settings. Seams:
//! [`Platform`] and [`Storage`], with one adapter per platform.

mod activity;
mod app_tokens;
mod blobs;
mod contacts;
mod diagnostics;
mod drop_folder;
mod error;
mod event;
mod faces;
mod held;
mod history;
mod holding;
#[cfg(not(target_family = "wasm"))]
mod localsend;
mod my_devices;
mod nearby;
mod net;
mod notify;
mod outbox;
mod pairing;
#[cfg(not(target_family = "wasm"))]
mod peer_link;
mod platform;
#[cfg(all(not(target_family = "wasm"), any(test, feature = "relay-server")))]
mod relay_server;
mod seal;
mod settings;
mod synced;
#[cfg(test)]
mod tests_network;
mod text;
mod transfer;
mod usage;
mod waft_profile;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast;

pub use activity::{Place, Placed};
pub use app_tokens::{AppAccess, AppToken, AppTokenLink, NewAppToken};
pub use contacts::{Contact, ContactId, ContactKind};
pub use diagnostics::{Diagnostics, Method, RecentError};
pub use drop_folder::{AcceptedDropFolder, DropFolder, DropFolderStatus, PendingDropFile};
pub use error::{CoreError, Result};
pub use event::{CoreEvent, Questions};
pub use held::{HeldFor, HeldSend, Holding, Pruned, Volunteer, VolunteerState, Volunteering};
pub use history::HistoryEntry;
/// The crypto of every TLS connection Waft opens itself: what iroh uses for its own.
#[cfg(not(target_family = "wasm"))]
pub use iroh::tls::default_provider as tls_provider;
pub use my_devices::{MyDeviceRequest, SharedDevice};
pub use nearby::{NearbyApp, NearbyDevice, NearbyUnavailable};
pub use net::DEVICE_KEY;
pub use notify::{
    ContentKind, ContentSummary, Notification, RunningSummary, SendAction, TransferPeer, wording,
};
pub use outbox::{HandOver, HeldCopy, OutboxEntry, OutboxId, OutboxState, WakeStage};
pub use pairing::{InviteLink, PairRequest, PairRequestId, PairWaiting};
#[cfg(not(target_family = "wasm"))]
pub use peer_link::{HostedWifi, PeerLink, PeerLinkEvent, WifiNetwork};
pub use platform::{
    BoxFuture, DeviceKind, Existing, FileSink, HeadlessInvite, ItemData, MemoryStorage, Platform,
    Storage,
};
#[cfg(not(target_family = "wasm"))]
pub use platform::{FileStorage, replace_file};
#[cfg(all(not(target_family = "wasm"), any(test, feature = "relay-server")))]
pub use relay_server::{RelayConfig, RelayFor, RunningRelay};
pub use settings::{Accent, Discoverability, DownloadDir, Settings, SettingsPatch, Theme};
pub use transfer::{
    Bytes, Delivery, DeliveryCheck, Direction, IncomingOffer, ItemSource, ItemSummary, ItemTally,
    Offer, OfferSender, QuestionAnswer, QuestionId, ReceiveConflict, ReceiveSink, Recipient,
    RecipientResult, RecipientState, RequestLink, Retried, Retries, Route, SaveFolderMissing,
    SendItem, TransferChange, TransferEvent, TransferId, TransferOutcome, TransferStatus,
};
pub use usage::UsageReport;

/// This device as others see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MyDevice {
    /// The device key, shown in full when comparing devices.
    pub id: String,
    pub name: String,
    /// Phone or tablet, computer or browser, as the platform says.
    pub device_kind: DeviceKind,
}

/// What a send started: one Transfer to every Recipient reachable now, and an
/// Outbox entry for each offline Contact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Sent {
    /// `None` when every Recipient was an offline Contact.
    pub transfer: Option<TransferId>,
    pub queued: Vec<OutboxEntry>,
    /// Sending again: the items left out because they were moved or deleted.
    #[serde(default)]
    pub missing: Vec<String>,
}

/// The facade. Create one per process with [`Core::start`].
pub struct Core {
    inner: Arc<Inner>,
    /// The runtime `start` ran on. Sync methods enter it, because a shell may call
    /// them from a thread without one (Android's IPC thread), and they spawn tasks.
    #[cfg(not(target_family = "wasm"))]
    rt: tokio::runtime::Handle,
}

/// Every module, shared with the background tasks and the protocol handler.
pub(crate) struct Inner {
    platform: Arc<dyn Platform>,
    events: event::EventBus,
    node: net::Node,
    settings: settings::SettingsStore,
    held: held::HeldStore,
    history: Arc<history::History>,
    transfers: transfer::Transfers,
    contacts: contacts::Contacts,
    group: my_devices::Group,
    synced: synced::SyncStore,
    faces: faces::FaceStore,
    pairing: pairing::Pairing,
    nearby: nearby::Nearby,
    #[cfg(not(target_family = "wasm"))]
    peer_links: peer_link::PeerLinks,
    /// PeerDrop: the tokens given to apps, and the deliveries from them.
    app_state: Arc<peerdrop::state::State>,
    #[cfg(not(target_family = "wasm"))]
    intent_batcher: Arc<app_tokens::IntentBatcher>,
    #[cfg(not(target_family = "wasm"))]
    localsend: localsend::LocalSend,
    /// Tests: the servers Wormhole codes use.
    #[cfg(test)]
    wormhole: std::sync::Mutex<peerdrop_wormhole::Options>,
    outbox: outbox::Outbox,
    drop_folders: Arc<drop_folder::DropFolders>,
    usage: usage::Usage,
    alerts: notify::AlertState,
    /// A stopped mobile activity, distinct from merely losing focus.
    backgrounded: tokio::sync::watch::Sender<bool>,
    /// Holding work running now: sealing and handing off, pulling, delivering.
    hold_work: Arc<std::sync::atomic::AtomicUsize>,
    /// Devices a send can't connect to, though presence still shows them online.
    #[cfg(test)]
    cut_off: std::sync::Mutex<std::collections::HashSet<iroh::EndpointId>>,
    /// Tests: the holder's next "Done" to a hand-off is never sent.
    #[cfg(test)]
    lose_hold_done: std::sync::atomic::AtomicBool,
    /// Tests: the pull of the next retried hand-off fails.
    #[cfg(test)]
    fail_hold_retry: std::sync::atomic::AtomicBool,
    /// Tests: acts as v0.10.0 (protocol 0), which signs no receipts (#321).
    #[cfg(test)]
    older: std::sync::atomic::AtomicBool,
    /// Tests: this holder's notices never reach their senders.
    #[cfg(test)]
    mute_notices: std::sync::atomic::AtomicBool,
    /// Tests: the next download into the store stops at its first progress.
    #[cfg(test)]
    cut_download: std::sync::atomic::AtomicBool,
    /// Tests: n0's relays, never there in tests, answer again.
    #[cfg(test)]
    n0_back: std::sync::atomic::AtomicBool,
    /// Names receives chose and are still saving, so two never pick one.
    reservations: transfer::Reservations,
    /// Streamed receives cut off before the end, for a retry to carry on.
    kept: transfer::kept::KeptReceives,
    /// Which saved files came from which contact (#400).
    sent_before: Arc<transfer::sent_before::SentBefore>,
    /// Held sends this device has or is receiving now (ADR 0013, decision 7).
    held_receives: transfer::held_receive::HeldReceives,
    paused_receives: transfer::PausedReceives,
}

impl Core {
    /// Loads persisted state, starts the network endpoint and the background
    /// work: presence, Nearby discovery and Outbox delivery.
    pub async fn start(platform: Arc<dyn Platform>, storage: Arc<dyn Storage>) -> Result<Self> {
        let mut events = event::EventBus::new();
        let notifications = events.notifications();
        let history = Arc::new(history::History::load(storage.clone(), events.clone()));
        let settings = settings::SettingsStore::load(storage.clone(), events.clone());
        let node = net::Node::start(platform.as_ref(), settings.get().held_dir.as_deref()).await?;
        held::forget_old_store(storage.as_ref(), node.blobs.held_dir());
        let transfers = transfer::Transfers::new(events.clone(), history.clone(), platform.clone());
        let contacts = contacts::Contacts::load(storage.clone(), events.clone());
        let drop_folders = Arc::new(drop_folder::DropFolders::load(
            storage.clone(),
            events.clone(),
        ));
        #[cfg(not(target_family = "wasm"))]
        let (app_state, intent_batcher) = app_tokens::open_with_batcher(platform.data_dir())?;
        #[cfg(target_family = "wasm")]
        let app_state = app_tokens::open(platform.data_dir())?;
        let inner = Arc::new(Inner {
            group: my_devices::Group::load(storage.clone(), &contacts),
            synced: synced::SyncStore::load(storage.clone()),
            faces: faces::FaceStore::load(storage.clone()),
            contacts,
            settings,
            held: held::HeldStore::load(
                storage.clone(),
                events.clone(),
                platform.clone(),
                node.blobs.clone(),
            ),
            transfers,
            pairing: pairing::Pairing::new(events.clone()),
            nearby: nearby::Nearby::new(events.clone()),
            app_state: Arc::new(app_state),
            #[cfg(not(target_family = "wasm"))]
            intent_batcher,
            #[cfg(not(target_family = "wasm"))]
            peer_links: peer_link::PeerLinks::new(platform.peer_link()),
            #[cfg(not(target_family = "wasm"))]
            localsend: localsend::LocalSend::load(storage.as_ref(), platform.as_ref())?,
            #[cfg(test)]
            wormhole: Default::default(),
            usage: usage::Usage::load(storage.clone()),
            kept: transfer::kept::KeptReceives::load(storage.clone()),
            sent_before: transfer::sent_before::SentBefore::load(
                storage.clone(),
                &node.endpoint.secret_key().to_bytes(),
            ),
            held_receives: transfer::held_receive::HeldReceives::load(storage.clone()),
            paused_receives: Default::default(),
            outbox: outbox::Outbox::load(
                storage.clone(),
                events.clone(),
                drop_folders.clone(),
                history.clone(),
            ),
            drop_folders,
            alerts: notify::AlertState::default(),
            backgrounded: Default::default(),
            hold_work: Arc::default(),
            #[cfg(test)]
            cut_off: std::sync::Mutex::default(),
            #[cfg(test)]
            lose_hold_done: Default::default(),
            #[cfg(test)]
            fail_hold_retry: Default::default(),
            #[cfg(test)]
            older: Default::default(),
            #[cfg(test)]
            mute_notices: Default::default(),
            #[cfg(test)]
            cut_download: Default::default(),
            #[cfg(test)]
            n0_back: Default::default(),
            reservations: Default::default(),
            history,
            node,
            events,
            platform,
        });
        (inner.events).loaded(inner.outbox.list(), inner.history.list());
        inner.held.sweep_orphans().await;
        #[cfg(not(target_family = "wasm"))]
        {
            // A crash leaves the part files it was writing; a day is past any live receive.
            let day = std::time::Duration::from_secs(24 * 60 * 60);
            let dirs = inner.save_folders();
            tokio::task::spawn_blocking(move || {
                dirs.iter().for_each(|dir| transfer::sweep_parts(dir, day))
            });
        }
        // An unfinished owner setup only authorizes that run of `init`.
        // Clear its ask before any old contact can reconnect and accept it.
        if inner.platform.headless() {
            for contact in inner.contacts.list() {
                if contact.kind == ContactKind::Person
                    && contact.my_device_request == Some(MyDeviceRequest::Sent)
                {
                    inner
                        .contacts
                        .update(&contact.id, |c| c.my_device_request = None)?;
                }
            }
        }
        inner.node.serve(
            transfer::PeerDrop::new(Arc::downgrade(&inner)),
            net::OutdatedControl::new(Arc::downgrade(&inner)),
        );
        // A headless holder has nobody to answer strangers (LocalSend, Nearby)
        // and no download folder for direct sends (issue #487).
        let settings = inner.settings.get();
        if inner.platform.headless()
            && (settings.discoverability == Discoverability::Everyone
                || settings.auto_accept_from_my_devices)
        {
            let patch = SettingsPatch {
                discoverability: Some(Discoverability::ContactsOnly),
                auto_accept_from_my_devices: Some(false),
                ..SettingsPatch::default()
            };
            inner.settings.patch(patch, None)?;
        }
        // A device new to faces per device starts with the one it wears.
        inner.follow_faces();
        inner.wear_default_face();
        inner.import_paired();
        // Before Discoverability turns the radios on.
        #[cfg(not(target_family = "wasm"))]
        if let Some(events) = inner.peer_links.start() {
            n0_future::task::spawn(peer_link::run(Arc::downgrade(&inner), events));
        }
        inner.apply_discoverability(inner.settings.get().discoverability)?;
        let weak = Arc::downgrade(&inner);
        n0_future::task::spawn(contacts::run_presence(weak.clone()));
        let closed = inner.node.endpoint.closed();
        n0_future::task::spawn(closed.run_until(net::own_relays::run(weak.clone())));
        n0_future::task::spawn(outbox::run_delivery(
            weak.clone(),
            outbox::retry_tick(),
            outbox::hold_retry(),
        ));
        n0_future::task::spawn(holding::run_holding(weak.clone(), holding::hold_tick()));
        n0_future::task::spawn(notify::run_notifications(
            weak.clone(),
            notifications,
            storage,
            settings.notify_private,
        ));
        n0_future::task::spawn(transfer::delivery::run_checks(weak.clone()));
        #[cfg(not(target_family = "wasm"))]
        n0_future::task::spawn(localsend::run(weak.clone()));
        #[cfg(not(target_family = "wasm"))]
        n0_future::task::spawn(drop_folder::run(weak.clone()));
        #[cfg(not(target_family = "wasm"))]
        n0_future::task::spawn(contacts::run_address_watch(weak.clone()));
        #[cfg(not(target_family = "wasm"))]
        n0_future::task::spawn(nearby::run_discovery(weak.clone(), true));
        #[cfg(not(target_family = "wasm"))]
        n0_future::task::spawn(nearby::run_discovery(weak, false));
        Ok(Self {
            inner,
            #[cfg(not(target_family = "wasm"))]
            rt: tokio::runtime::Handle::current(),
        })
    }

    #[cfg(not(target_family = "wasm"))]
    fn rt(&self) -> tokio::runtime::EnterGuard<'_> {
        self.rt.enter()
    }

    /// The browser has no Tokio runtime to enter.
    #[cfg(target_family = "wasm")]
    fn rt(&self) -> std::marker::PhantomData<()> {
        std::marker::PhantomData
    }

    /// Every [`CoreEvent`] from now on. A subscriber that falls behind skips ahead,
    /// and catches up by passing on [`Core::snapshot`].
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.inner.events.subscribe()
    }

    /// The current state as the events that carry it whole, for a subscriber
    /// that lagged and missed some.
    pub fn snapshot(&self) -> Vec<CoreEvent> {
        vec![
            CoreEvent::Settings(self.settings()),
            CoreEvent::Contacts(self.contacts()),
            CoreEvent::Transfers(self.transfers()),
            CoreEvent::Questions(self.questions()),
            CoreEvent::Outbox(self.outbox()),
            CoreEvent::Nearby(self.nearby()),
            CoreEvent::NearbyUnavailable(self.nearby_unavailable()),
            CoreEvent::DropFolders(self.drop_folders()),
            CoreEvent::DropFolderPending(self.drop_folder_pending()),
            CoreEvent::History(self.history()),
            CoreEvent::Activity(self.activity()),
            CoreEvent::Held(self.inner.held.list()),
        ]
    }

    pub fn my_device(&self) -> MyDevice {
        MyDevice {
            id: self.inner.node.device_id(),
            name: self.inner.device_name(),
            device_kind: self.inner.platform.device_kind(),
        }
    }

    /// Tells the endpoint the network changed. Android must call this from its
    /// connectivity callback (iroh can't see changes there itself); iOS calls
    /// it from its path monitor and the browser on `online`, so contacts
    /// reconnect at once. Desktop needs no call: the core watches its own
    /// addresses there.
    pub async fn network_changed(&self) {
        // Only here: a link between two phones also changes the network, in
        // the middle of the send it is for.
        self.inner.node.end_fixed();
        self.refresh_network().await;
    }

    /// Refreshes discovery and reconnects missing contacts on a wake or a
    /// return to the foreground, keeping working connections open.
    pub async fn refresh_network(&self) {
        self.inner.node.network_changed().await;
        self.inner.contacts.wake();
        // A VPN coming or going, or a new hotspot interface, decides whether
        // Nearby can be heard and which interface mDNS uses.
        #[cfg(not(target_family = "wasm"))]
        {
            if self.inner.node.mdns.current().is_none() {
                let _ = self
                    .inner
                    .apply_discoverability(self.settings().discoverability);
            } else {
                self.inner.node.mdns.refresh();
                self.inner.node.peerdrop_mdns.refresh();
                self.inner.check_multicast();
            }
            self.inner.localsend.announce_now();
        }
    }

    /// Starts a relay for this person's devices on TCP port 443 and UDP port
    /// 7842 (ADR 0028). Await [`RunningRelay::run`] for as long as it should work.
    #[cfg(all(not(target_family = "wasm"), any(test, feature = "relay-server")))]
    pub async fn start_relay(&self, config: &RelayConfig) -> Result<RunningRelay> {
        relay_server::start(&self.inner, config).await
    }

    pub async fn shutdown(&self) {
        #[cfg(not(target_family = "wasm"))]
        {
            self.inner.localsend.set_enabled(false);
            self.inner.peer_links.shutdown();
        }
        self.inner.node.shutdown().await;
    }

    // Transfer

    /// Names and measures paths (content URIs on Android) for the list of items
    /// to send. A folder carries the total size and count of the files in it.
    pub async fn describe_paths(&self, paths: Vec<String>) -> Result<Vec<SendItem>> {
        self.inner.describe(paths).await
    }

    /// Sends one set of items to every Recipient as one Transfer, with
    /// per-Recipient state; offline Contacts wait in the Outbox instead. A
    /// `Link` or `Wormhole` Recipient must be the only one.
    pub async fn send(&self, items: Vec<SendItem>, to: Vec<Recipient>) -> Result<Sent> {
        self.inner.send_or_queue(items, to, None, None).await
    }

    /// [`Core::send`] to one contact, asked for away from Waft's screens: a
    /// notification says so and can cancel it ([`Core::cancel_announced`]).
    /// `by_app`: another program asked, which the notification says too.
    pub async fn send_announced(
        &self,
        items: Vec<SendItem>,
        to: ContactId,
        by_app: bool,
    ) -> Result<Sent> {
        let to = Recipient::Contact { id: to };
        let content = notify::summary_of(&items);
        let sent = self.send(items, vec![to.clone()]).await?;
        let events = &self.inner.events;
        if let Some(id) = &sent.transfer {
            events.announce(notify::Input::Announced(id.clone(), by_app));
        }
        if let Some(entry) = sent.queued.first() {
            let id = TransferId(entry.id.0.clone());
            events.announce(notify::Input::AnnouncedQueued(id, content, to, by_app));
        }
        Ok(sent)
    }

    /// Cancels the send a `Notification::Sending` was about, by its `id`.
    pub fn cancel_announced(&self, id: &TransferId) -> Result<()> {
        self.cancel_transfer(id)
            .or_else(|_| self.cancel_outbox(&OutboxId(id.0.clone())))
    }

    /// One Recipient that is reachable now: the Transfer's id.
    #[cfg(test)]
    pub(crate) async fn send_one(&self, items: Vec<SendItem>, to: Recipient) -> Result<TransferId> {
        self.inner.send(items, vec![to]).await
    }

    /// Receives from a link or QR ticket, or a Magic Wormhole code.
    pub async fn receive(&self, offer: Offer, sink: ReceiveSink) -> Result<TransferId> {
        self.inner.receive(offer, sink).await
    }

    /// Lets an app that isn't Waft send to this device, or fetch one thing
    /// from it, over PeerDrop. Its link holds the secret and is told only now.
    pub async fn create_app_token(&self, new: NewAppToken) -> Result<AppTokenLink> {
        self.inner.create_app_token(new).await
    }

    /// What apps were allowed, oldest first.
    pub fn app_tokens(&self) -> Result<Vec<AppToken>> {
        self.inner.app_tokens()
    }

    /// Takes a permission back: its link stops working, and so does a transfer
    /// it started.
    pub fn revoke_app_token(&self, id: &str) -> Result<()> {
        self.inner.revoke_app_token(id)
    }

    /// Running Transfers and the most recent finished ones, oldest first.
    pub fn transfers(&self) -> Vec<TransferStatus> {
        self.inner.transfers.statuses()
    }

    /// The running Transfers together, for the notification that follows
    /// them; `None` when nothing runs.
    pub fn running_summary(&self) -> Option<RunningSummary> {
        notify::running_summary(&self.inner)
    }

    /// Every question waiting for the user: offers, pair requests, conflicts.
    pub fn questions(&self) -> Questions {
        self.inner.events.questions()
    }

    /// Whether restarting now would cut something off: a running Transfer
    /// (an open link or code share counts), a question waiting for an
    /// answer, an Outbox delivery, or a held send moving. Queued, stale and
    /// held Outbox entries persist, so they don't count.
    pub fn busy(&self) -> bool {
        let questions = self.questions();
        self.transfers().iter().any(|t| t.outcome.is_none())
            || !questions.offers.is_empty()
            || !questions.pair_requests.is_empty()
            || !questions.conflicts.is_empty()
            || self
                .outbox()
                .iter()
                .any(|e| matches!(e.state, OutboxState::Delivering { .. }))
            || self
                .inner
                .hold_work
                .load(std::sync::atomic::Ordering::SeqCst)
                > 0
    }

    /// Whether this device should stay reachable in the background (Android
    /// keeps a foreground service for it): someone may send to it, so a
    /// Contact that isn't blocked, or Nearby open to everyone.
    ///
    /// Not when push can wake this device (ADR 0016): the background service
    /// then runs only during transfers.
    pub fn wants_presence(&self) -> bool {
        self.inner.push_id().is_none()
            && (self.contacts().iter().any(|c| !c.blocked)
                || self.settings().discoverability == Discoverability::Everyone)
    }

    /// Cancels a running transfer, or declines an incoming offer.
    pub fn cancel_transfer(&self, id: &TransferId) -> Result<()> {
        let _rt = self.rt();
        self.inner.transfers.cancel(id)
    }

    /// Accepts an offer from `questions` into the Download folder (the browser's
    /// download in the browser), or declines it.
    pub fn respond_to_offer(&self, id: &TransferId, accept: bool) -> Result<()> {
        let _rt = self.rt();
        self.inner.transfers.respond(id, accept)
    }

    /// Takes back a decline in its few seconds before the sender is told
    /// (the offer shows `declined`): the offer is asked again as it was.
    pub fn undo_decline(&self, id: &TransferId) -> Result<()> {
        let _rt = self.rt();
        self.inner.transfers.undo_decline(id)
    }

    /// Answers a question from its notification. Fails, changing nothing, when
    /// `id` no longer waits on that very `question`.
    pub fn answer_question(
        &self,
        id: &TransferId,
        question: &QuestionId,
        answer: QuestionAnswer,
    ) -> Result<()> {
        let _rt = self.rt();
        self.inner.transfers.answer_question(id, question, answer)
    }

    /// Whether the user is looking at Waft: on screen and in front. The shell
    /// says so at each change. Phones start in view. In view the
    /// screens say it all, so there are no notifications.
    pub fn set_in_view(&self, in_view: bool) {
        self.inner.events.in_view(in_view);
        #[cfg(not(target_family = "wasm"))]
        self.inner.bluetooth_view(in_view);
    }

    /// Native lifecycle notification. Permission prompts only change focus.
    pub fn set_backgrounded(&self, stopped: bool) {
        self.inner.backgrounded.send_replace(stopped);
    }

    /// Accepts an offer from `questions` into `folder`. For a Drop folder's
    /// first send, its later sends save there too.
    pub fn accept_offer_into(&self, id: &TransferId, folder: String) -> Result<()> {
        let _rt = self.rt();
        if folder.is_empty() {
            return Err(CoreError::invalid("Choose a folder to save into"));
        }
        let sink = ReceiveSink::Directory { path: folder };
        self.inner.transfers.respond_into(id, sink)
    }

    /// Answers a conflict from `questions`: replace the old files, or keep both.
    pub fn resolve_conflict(&self, transfer: &TransferId, replace: bool) -> Result<()> {
        let _rt = self.rt();
        self.inner.transfers.resolve_conflict(transfer, replace)
    }

    // Contacts

    pub fn contacts(&self) -> Vec<Contact> {
        self.inner.contacts.list()
    }

    pub async fn pair_by_code(&self, code: &str) -> Result<Contact> {
        self.inner.pair_by_code(code).await
    }

    pub async fn pair_by_link(&self, link: &str) -> Result<Contact> {
        self.inner.pair_by_link(link).await
    }

    pub async fn create_invite_link(&self) -> Result<InviteLink> {
        self.inner.create_invite_link().await
    }

    /// A link anyone can use to send files to this device without asking
    /// (#140), for a day or until Waft closes.
    pub async fn create_request_link(&self) -> Result<RequestLink> {
        self.inner.create_request_link().await
    }

    /// The newest request link that still works, to show again.
    pub fn request_link(&self) -> Option<RequestLink> {
        self.inner.transfers.request_link()
    }

    /// Stops request links before they expire: new sends to them are refused.
    pub fn stop_request_link(&self) {
        self.inner.stop_request_links()
    }

    /// Answers a `pairRequest`: accept (the codes match) or decline.
    pub fn respond_to_pair_request(&self, id: &PairRequestId, accept: bool) -> Result<()> {
        let _rt = self.rt();
        self.inner.pairing.respond(id, accept)
    }

    pub fn rename_contact(&self, id: &ContactId, name: &str) -> Result<()> {
        let _rt = self.rt();
        self.inner.contacts.rename(id, name)?;
        self.inner.sync_contact(id);
        Ok(())
    }

    /// Drops a nickname given here; the contact goes back to its own name.
    pub fn clear_contact_nickname(&self, id: &ContactId) -> Result<()> {
        let _rt = self.rt();
        self.inner.contacts.clear_nickname(id)?;
        self.inner.sync_contact(id);
        Ok(())
    }

    /// Saves every receive from this contact into `dir` (a path or an Android
    /// folder URI); `None` goes back to the normal save folder.
    pub fn set_contact_save_dir(&self, id: &ContactId, dir: Option<String>) -> Result<()> {
        let _rt = self.rt();
        self.inner.contacts.set_save_dir(id, dir)
    }

    /// Pins a contact first in Send and in the share sheet.
    pub fn set_contact_favorite(&self, id: &ContactId, favorite: bool) -> Result<()> {
        let _rt = self.rt();
        self.inner.contacts.set_favorite(id, favorite)
    }

    /// `MyDevice`: "This is my device", or confirms the other device's ask;
    /// it counts once both have said so (ADR 0011). `Person`: takes it out of
    /// My devices on every device in the group, or declines or withdraws the ask.
    pub fn set_contact_kind(&self, id: &ContactId, kind: ContactKind) -> Result<()> {
        let _rt = self.rt();
        match kind {
            ContactKind::MyDevice => self.inner.ask_my_device(id),
            ContactKind::Person => self.inner.leave_my_device(id),
        }
    }

    /// Blocking drops the contact's live connections and transfers at once.
    pub fn set_contact_blocked(&self, id: &ContactId, blocked: bool) -> Result<()> {
        let _rt = self.rt();
        self.inner.contacts.set_blocked(id, blocked)?;
        self.inner.sync_contact(id);
        if blocked {
            self.inner.drop_peer(id);
        } else {
            if let Some(contact) = self.inner.contacts.get(id) {
                self.inner.import_paired_contact(&contact);
            }
            self.inner.contacts.wake();
        }
        Ok(())
    }

    /// Forgetting one of my devices takes it out of My devices everywhere first.
    pub fn forget_contact(&self, id: &ContactId) -> Result<()> {
        let _rt = self.rt();
        // Looked at before leaving, which makes a My device a Person: only a
        // Person is forgotten on my other devices too.
        let person = self
            .inner
            .contacts
            .get(id)
            .filter(|c| c.kind == ContactKind::Person);
        self.inner.leave_my_device(id)?;
        if person.is_some_and(|c| !c.holder_only) {
            return self.inner.forget_synced(id);
        }
        self.inner.forget_here(id)
    }

    // Nearby

    pub fn nearby(&self) -> Vec<NearbyDevice> {
        self.inner.nearby.list()
    }

    /// Why Nearby can't run, as also sent in `nearbyUnavailable` events.
    pub fn nearby_unavailable(&self) -> Option<NearbyUnavailable> {
        self.inner.nearby.unavailable()
    }

    pub fn set_discoverability(&self, value: Discoverability) -> Result<Settings> {
        self.patch_settings(SettingsPatch {
            discoverability: Some(value),
            ..SettingsPatch::default()
        })
    }

    /// Asks a Nearby device to pair. Resolves once both sides have answered.
    /// Only Waft devices can be paired: a LocalSend device gives `notPairable`.
    pub async fn request_nearby_pair(&self, device_id: &str) -> Result<()> {
        self.inner.request_nearby_pair(device_id).await.map(drop)
    }

    // Outbox

    pub fn outbox(&self) -> Vec<OutboxEntry> {
        self.inner.outbox.list()
    }

    /// Queues a send for `contact` whatever its presence. The UI goes through
    /// [`Core::send`], which queues only offline Contacts.
    #[cfg(test)]
    pub(crate) fn enqueue(&self, contact: ContactId, items: Vec<SendItem>) -> Result<OutboxEntry> {
        let _rt = self.rt();
        self.inner.usable_contact(&contact)?;
        let entry = self.inner.outbox.enqueue(contact, items, None)?;
        // An online contact gets it now, not on the tick.
        self.inner.outbox.wake.notify_one();
        Ok(entry)
    }

    /// Removes an entry, cancelling its delivery if one is running, and
    /// asking its holders to delete held copies. History gets a cancelled row.
    pub fn cancel_outbox(&self, id: &OutboxId) -> Result<()> {
        let _rt = self.rt();
        self.inner.cancel_queued(id, true)
    }

    /// Hands one send to my own holder now (ADR 0013, "take sends right
    /// away"): a queued entry skips the wake wait, and an offer still waiting
    /// for its answer gets a copy beside it. My own holders only, on any
    /// network; a contact's desktop never.
    pub fn hand_to_holder(&self, send: HandOver) -> Result<()> {
        let _rt = self.rt();
        let target = match &send {
            HandOver::Queued { id } => {
                let entry = (self.inner.outbox.get(id))
                    .ok_or_else(|| CoreError::not_found("outbox entry"))?;
                if entry.state != OutboxState::Queued {
                    return Err(CoreError::invalid("this send isn't waiting"));
                }
                entry.contact
            }
            HandOver::Waiting { contact, .. } => contact.clone(),
        };
        // A holder the send is for doesn't hold it for itself.
        let mut holders = self.inner.my_holders().into_iter();
        let Some(holder) = holders.find(|h| h.id != target) else {
            return Err(CoreError::invalid(
                "none of your desktops that hold sends is online",
            ));
        };
        match send {
            HandOver::Queued { id } => {
                let to = self.inner.usable_contact(&target)?;
                if !to.seals {
                    return Err(CoreError::invalid(format!(
                        "{} runs an older Waft that can't take held sends",
                        to.name
                    )));
                }
                platform::lock(&self.inner.outbox.hand_now).insert(id);
                self.inner.outbox.wake.notify_one();
                Ok(())
            }
            HandOver::Waiting { transfer, contact } => {
                self.inner.copy_alongside(&transfer, &contact, &holder)
            }
        }
    }

    /// Makes my online desktop `device` hold sends for my devices from now on
    /// (ADR 0013), as if its _My devices_ switch was turned on there. Once this
    /// returns, [`Core::hand_to_holder`] can give it sends.
    pub async fn turn_on_holding(&self, device: &ContactId) -> Result<()> {
        let contact = self.inner.usable_contact(device)?;
        let reply = (self.inner)
            .call_contact(device, &my_devices::x_waft::Request::TurnOnHolding)
            .await?;
        let name = &contact.name;
        match reply {
            // Its new profile is on the way; the next hand-off needn't wait for it.
            my_devices::x_waft::Reply::Done => {
                self.inner.contacts.update(device, |c| c.holds = true)
            }
            my_devices::x_waft::Reply::Failed(reason) => Err(CoreError::invalid(format!(
                "{name} couldn't turn on holding: {reason}"
            ))),
            my_devices::x_waft::Reply::Unsupported => Err(CoreError::invalid(format!(
                "{name} runs an older Waft that can't be told to hold sends"
            ))),
            _ => Err(CoreError::invalid(format!(
                "{name} didn't turn on holding: it's not one of your devices"
            ))),
        }
    }

    /// Keeps a stale entry waiting another 7 days.
    pub fn keep_outbox(&self, id: &OutboxId) -> Result<()> {
        let _rt = self.rt();
        self.inner.outbox.keep(id)
    }

    // Drop folders (#158)

    pub fn drop_folders(&self) -> Vec<DropFolder> {
        self.inner.drop_folders.list()
    }

    /// Sends each file saved into `path` from now on to `contact` (a Contact or
    /// My device), once it stops changing. Desktop only.
    pub fn add_drop_folder(&self, contact: &ContactId, path: String) -> Result<DropFolder> {
        let _rt = self.rt();
        self.inner.add_drop_folder(contact, path)
    }

    /// Stops watching; what was already sent stays sent.
    pub fn remove_drop_folder(&self, id: &str) -> Result<()> {
        let _rt = self.rt();
        self.inner.drop_folders.remove(id)
    }

    /// Sends from a Drop folder its receiver declined again: files saved
    /// meanwhile go now, and the receiver is asked once more.
    pub fn resume_drop_folder(&self, id: &str) -> Result<()> {
        let _rt = self.rt();
        self.inner.drop_folders.set_declined(id, false)
    }

    /// Pauses or resumes sending from a Drop folder; files saved while paused
    /// go once it resumes.
    pub fn set_drop_folder_paused(&self, id: &str, paused: bool) -> Result<()> {
        let _rt = self.rt();
        self.inner.drop_folders.set_paused(id, paused)
    }

    /// New files waiting a moment before they go (#161).
    pub fn drop_folder_pending(&self) -> Vec<PendingDropFile> {
        self.inner.drop_folders.pending()
    }

    /// Skips a waiting file: it stays in the folder, and goes only if edited later.
    pub fn unsend_drop_file(&self, folder: &str, path: &str) -> Result<()> {
        self.inner.drop_folders.unsend(folder, path)
    }

    /// Stops accepting `contact`'s Drop folder `id` (from its
    /// `accepted_drop_folders`): its next send asks again.
    pub fn stop_drop_folder(&self, contact: &ContactId, id: &str) -> Result<()> {
        let _rt = self.rt();
        self.inner.stop_drop_folder(contact, id)
    }

    // History

    pub fn history(&self) -> Vec<HistoryEntry> {
        self.inner.history.list()
    }

    /// Where each send and receive is now: one row for each recipient, joined
    /// from Transfers, the Outbox and History (`activity`). Sent whole as
    /// `CoreEvent::Activity` whenever it changes.
    pub fn activity(&self) -> Vec<Placed> {
        self.inner.events.activity()
    }

    /// What a feedback report may attach: recent error kinds and how recent
    /// transfers connected, derived from History.
    pub fn diagnostics(&self) -> Diagnostics {
        self.inner.history.diagnostics()
    }

    pub fn clear_history(&self) -> Result<()> {
        let _rt = self.rt();
        self.inner.history.clear()
    }

    /// The user has seen what went wrong with this row: it no longer needs
    /// attention (`HistoryEntry::needs_attention`), and stays in History.
    pub fn dismiss_attention(&self, id: &TransferId) {
        let _rt = self.rt();
        self.inner.history.dismiss(id);
    }

    /// Removes one row from History, with those of its further attempts. The
    /// files stay, here and there.
    pub fn remove_history(&self, id: &TransferId) {
        let _rt = self.rt();
        for id in self.inner.history.remove(id) {
            // Its notification, if any, still offers to try it again.
            let gone = Notification::OfferClosed { id };
            self.inner.platform.notify(gone);
        }
    }

    /// Sends a sent row's items again, as [`Core::send`] does, to `to`; by
    /// default to whoever missed it, or to everyone if nobody did. Items moved
    /// or deleted since are left out and named in `missing`; with none left
    /// it fails with `filesGone`. Whoever has it may then have it twice, as may
    /// one whose app can't say what it has ([`Core::retry_failed`] can't do
    /// that). Fails while another attempt at it runs for one of them.
    pub async fn resend(&self, id: &TransferId, to: Option<Vec<Recipient>>) -> Result<Sent> {
        let entry = self
            .inner
            .history
            .get(id)
            .ok_or_else(|| CoreError::not_found("history entry"))?;
        if entry.sources.is_empty() {
            return Err(CoreError::invalid("only sent rows can be sent again"));
        }
        let to = to.unwrap_or(entry.send_again_to);
        let (items, missing) = self.inner.still_there(entry.sources).await;
        if items.is_empty() {
            return Err(CoreError::FilesGone);
        }
        // Another attempt at the same delivery, so a device that got it after
        // all says so instead of saving it twice; a new one for who has it.
        let has_it = |r: &Recipient| {
            (entry.results.get(&transfer::recipient_key(r))).is_some_and(|r| !r.delivery.missed())
        };
        let again = !to.iter().any(has_it) && missing.is_empty();
        let delivery = entry.delivery.filter(|_| again).map(|d| d.id);
        // A link or a code is a new one each time; nobody in particular waits for it.
        let anyone = |r: &Recipient| matches!(r, Recipient::Link | Recipient::Wormhole);
        let claimed = delivery.is_some() && !to.iter().any(anyone);
        if claimed {
            self.inner.history.claim(id, &to)?;
        }
        let sent = (self.inner.send_or_queue(items, to.clone(), None, delivery)).await;
        if claimed && sent.is_err() {
            self.inner.history.release(id, &to);
        }
        let sent = sent?;
        platform::lock(&self.inner.alerts.resent).insert(id.clone());
        // Its notification, if any, still offers it.
        let gone = Notification::OfferClosed { id: id.clone() };
        self.inner.platform.notify(gone);
        if !claimed {
            self.inner.history.dismiss(id);
        }
        Ok(Sent { missing, ..sent })
    }

    /// Tries a send again for `to`, or for everyone it failed for, of those it
    /// may go to (`HistoryEntry::retries`): never one that has it, may have
    /// it, said no or was cancelled. Only the failed items go where their
    /// device named them. Empty when there is nobody to try, as on a second
    /// tap. Fails with `filesGone` or `filesChanged`, sending nothing, when
    /// the files aren't what they were.
    pub async fn retry_failed(
        &self,
        id: &TransferId,
        to: Option<Vec<Recipient>>,
    ) -> Result<Vec<Retried>> {
        self.inner.retry_failed(id, to).await
    }

    /// Does what a send's notification offers (`SendAction`), which may be
    /// old: each thing once, and only while it still holds. An error when the
    /// person has to look: nothing to do, or no answer.
    pub async fn act_on_send(&self, id: &TransferId) -> Result<()> {
        let entry = (self.inner.history.origin(id)).ok_or_else(|| CoreError::not_found("send"))?;
        let id = &entry.id;
        match entry.action() {
            Some(SendAction::RetryFailed) => {
                let retried: Vec<Retried> = self.retry_failed(id, None).await?;
                return match retried.is_empty() {
                    true => Err(CoreError::invalid("already sent again")),
                    false => Ok(()),
                };
            }
            Some(SendAction::Check) => {
                let mut settled = Ok(());
                for to in &entry.recipients {
                    if self.check_delivery(id, to).await? != DeliveryCheck::Settled {
                        settled = Err(CoreError::Unconfirmed);
                    }
                }
                return settled;
            }
            Some(SendAction::SendAgain) => {}
            None => return Err(CoreError::invalid("nobody missed this send")),
        }
        let resent = &self.inner.alerts.resent;
        // Taken before the send starts, so a second tap meanwhile sends nothing.
        if !platform::lock(resent).insert(id.clone()) {
            return Err(CoreError::invalid("already sent again"));
        }
        let sent = self.resend(id, None).await;
        if sent.is_err() {
            platform::lock(resent).remove(id);
        }
        sent.map(drop)
    }

    /// Asks `to`'s device how a send whose last reply was lost ended there
    /// (#589). Its History row and Transfer change when it says.
    pub async fn check_delivery(&self, id: &TransferId, to: &Recipient) -> Result<DeliveryCheck> {
        self.inner.check_delivery(id, to).await
    }

    // Usage

    /// What the next anonymous daily count would contain ("See what's sent").
    pub fn usage_preview(&self) -> UsageReport {
        // Now before History, so a send finishing in between waits for the next count.
        let now = history::now_ms();
        self.inner.usage.preview(&self.inner.history.list(), now)
    }

    /// Today's anonymous count for the shell to send, or `None`: not allowed,
    /// or already taken this UTC day. Taking it starts the next period.
    pub fn take_usage_report(&self) -> Option<UsageReport> {
        let allowed = self.inner.settings.get().usage_counts == Some(true);
        let now = history::now_ms();
        self.inner
            .usage
            .take(&self.inner.history.list(), allowed, now)
    }

    // Settings

    pub fn settings(&self) -> Settings {
        self.inner.settings.get()
    }

    // Holding (issue #128)

    /// What this device holds for others, and the storage limit's ceiling.
    pub async fn holding(&self) -> Holding {
        self.inner.held.holding().await
    }

    /// Drops the send `id` held for `for_device`; its data goes with it, and
    /// its sender hears "Not delivered: the holder removed it".
    pub async fn drop_held(&self, id: String, for_device: String) -> Result<()> {
        let removed = Some(held::HeldOutcome::Removed);
        let which = held::Which::For(&id, &for_device);
        self.inner.held.end(which, removed).await?;
        Ok(())
    }

    /// Deletes expired held sends and leftover data now, not on the next sweep.
    /// `all` deletes every held send; each sender hears that the holder removed it.
    pub async fn prune_held(&self, all: bool) -> Result<Pruned> {
        self.inner.held.prune(all).await
    }

    /// When this device last delivered a held send, in ms since 1970.
    pub fn last_held_delivery(&self) -> Option<u64> {
        self.inner.held.last_delivery()
    }

    /// What this device gives strangers from now on (volunteer mode, #298).
    /// Nothing until a host sets it, at each start.
    pub fn set_volunteer(&self, limits: Volunteer) -> Result<()> {
        self.inner.held.volunteers.set(limits)?;
        self.inner.held.wake.notify_one();
        Ok(())
    }

    /// What strangers use of it.
    pub fn volunteering(&self) -> Volunteering {
        let limit = self.inner.settings.get().hold_limit_bytes;
        self.inner.held.volunteering(limit)
    }

    /// Moves held sends to `dir` (`None`: the app's own folder): copies them
    /// into a store there and records the folder. The shell restarts the app
    /// to use it. Refused when the drive lacks room for what is held. Returns
    /// whether it moved: `false` when `dir` is the folder already in use.
    pub async fn move_held_dir(&self, dir: Option<String>) -> Result<bool> {
        let moved = self.inner.held.move_to(dir.as_deref()).await?;
        if moved {
            self.inner.settings.set_held_dir(dir)?;
        }
        Ok(moved)
    }

    /// Gives another of my devices a face: a photo and the Waftling recipe
    /// behind it, either empty for none. A device that is off takes it when
    /// it next connects to any of my devices.
    pub fn set_device_face(&self, id: &ContactId, photo: String, face: String) -> Result<()> {
        let _rt = self.rt();
        self.inner.set_device_face(id, photo, face)
    }

    pub fn patch_settings(&self, patch: SettingsPatch) -> Result<Settings> {
        let _rt = self.rt();
        let before = self.inner.settings.get();
        let patch = patch.choosing_icon();
        let settings = self.inner.settings.patch(patch, self.inner.held.max())?;
        if settings.usage_counts == Some(true) && before.usage_counts != Some(true) {
            self.inner.usage.start(history::now_ms());
        }
        let holds_changed = settings.hold_for_my_devices != before.hold_for_my_devices
            || settings.hold_for_contacts != before.hold_for_contacts
            || settings.hold_right_away != before.hold_right_away;
        // Contacts learn the push ID, or that it's gone, from the profile.
        let push_changed = settings.wake_by_push != before.wake_by_push;
        let profile_changed =
            settings.device_name != before.device_name || settings.photo != before.photo;
        let wore = if settings.photo != before.photo || settings.face != before.face {
            self.inner.wore(&settings)
        } else {
            Ok(())
        };
        let shared = if settings.same_face == before.same_face {
            Ok(())
        } else {
            self.inner.share_face(settings.same_face)
        };
        if let Err(e) = wore.and(shared) {
            // Not saved for my other devices: this one goes back too.
            self.inner.follow_faces();
            return Err(e);
        }
        if settings.relays != before.relays {
            self.inner.sync_relays();
        }
        if profile_changed || holds_changed || push_changed {
            self.inner.announce_to_contacts();
        }
        if holds_changed || settings.device_name != before.device_name {
            // Contacts choose holders from the shared list (decision 6) and
            // name my devices from it.
            self.inner.share_with_contacts();
        }
        if settings.discoverability != before.discoverability {
            self.inner.apply_discoverability(settings.discoverability)?;
        } else if profile_changed {
            #[cfg(not(target_family = "wasm"))]
            self.inner.announce_profile();
        }
        #[cfg(not(target_family = "wasm"))]
        if settings.bluetooth_nearby != before.bluetooth_nearby
            || settings.discoverability != before.discoverability
            || profile_changed
        {
            if !settings.bluetooth_nearby {
                self.inner.nearby.stop_bluetooth();
            }
            self.inner.show_over_bluetooth();
        }
        Ok(settings)
    }
}

impl Inner {
    /// Forgets a contact on this device: its links, held sends and Drop folders.
    fn forget_here(&self, id: &ContactId) -> Result<()> {
        self.contacts.forget(id, |_| self.unpair(id))?;
        self.forgotten(id)
    }

    /// The rest of [`Inner::forget_here`], for a contact already off the list
    /// and unpaired.
    fn forgotten(&self, id: &ContactId) -> Result<()> {
        self.drop_peer(id);
        let removed = Some(held::HeldOutcome::Removed);
        self.held.end_soon(held::Which::Device(&id.0), removed);
        self.drop_folders.forget_contact(id)
    }

    fn device_name(&self) -> String {
        let name = self.settings.get().device_name;
        if name.is_empty() {
            self.platform.default_device_name()
        } else {
            name
        }
    }

    /// Whether this device signs a receipt for each held send it gets (#321).
    pub(crate) fn signs_receipts(&self) -> bool {
        #[cfg(test)]
        return !self.older.load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(test))]
        true
    }

    /// The Waft protocol level this device tells others.
    fn protocol(&self) -> u16 {
        #[cfg(test)]
        if self.older.load(std::sync::atomic::Ordering::SeqCst) {
            return 0;
        }
        waft_profile::PROTOCOL_VERSION
    }

    /// What this device tells other devices about itself.
    fn profile(&self) -> waft_profile::Profile {
        let settings = self.settings.get();
        let holder = self.held.max().is_some() && !self.node.blobs.held_missing();
        waft_profile::Profile {
            name: self.device_name(),
            kind: self.platform.device_kind(),
            photo: settings.photo,
            seals: true,
            holds_mine: holder && settings.hold_for_my_devices,
            holds_contacts: holder && settings.hold_for_contacts,
            holds_now: holder && settings.hold_for_my_devices && settings.hold_right_away,
            can_hold: holder,
            push: None,
            receipts: self.signs_receipts(),
            protocol: self.protocol(),
            app_version: Some(env!("CARGO_PKG_VERSION").into()),
        }
    }

    /// The profile for a Contact, or a device that just proved pairing: with
    /// the push ID that wakes this device.
    fn contact_profile(&self) -> waft_profile::Profile {
        waft_profile::Profile {
            push: self.push_id(),
            ..self.profile()
        }
    }

    /// This device's push ID, while Wake by push is on and push can reach it.
    fn push_id(&self) -> Option<String> {
        self.settings
            .get()
            .wake_by_push
            .then(|| self.platform.push_id())
            .flatten()
    }

    fn usable_contact(&self, id: &ContactId) -> Result<Contact> {
        let contact = self
            .contacts
            .get(id)
            .ok_or_else(|| CoreError::not_found("contact"))?;
        if contact.blocked {
            return Err(CoreError::invalid("this contact is blocked"));
        }
        Ok(contact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::test_double::PlainPlatform;

    #[tokio::test]
    async fn facade_keeps_identity_and_reports_changes() {
        let platform = Arc::new(PlainPlatform::default());
        let storage = Arc::new(MemoryStorage::default());
        let core = Core::start(platform.clone(), storage.clone())
            .await
            .unwrap();
        let mut rx = core.subscribe();

        let me = core.my_device();
        assert_eq!(me.name, "Test device");

        core.patch_settings(SettingsPatch {
            device_name: Some("Desk".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
        let settings = loop {
            if let CoreEvent::Settings(s) = rx.recv().await.unwrap() {
                break s;
            }
        };
        assert_eq!(settings.device_name, "Desk");
        assert_eq!(core.my_device().name, "Desk");

        let unknown = ContactId("nobody".into());
        assert!(matches!(
            core.enqueue(unknown, vec![]),
            Err(CoreError::NotFound { .. })
        ));
        assert!(matches!(
            core.receive(Offer { ticket: "x".into() }, ReceiveSink::DownloadDir)
                .await,
            Err(CoreError::InvalidInput { .. })
        ));
        assert!(matches!(
            core.pair_by_link("https://example.com").await,
            Err(CoreError::InvalidInput { .. })
        ));
        core.shutdown().await;

        // Same platform, same key: the device id survives a restart.
        let again = Core::start(platform, storage).await.unwrap();
        assert_eq!(again.my_device().id, me.id);
        assert_eq!(again.settings().device_name, "Desk");
        again.shutdown().await;
    }

    #[tokio::test]
    async fn allowing_counts_once_a_day_even_after_switching_back_on() {
        let core = Core::start(
            Arc::new(PlainPlatform::default()),
            Arc::new(MemoryStorage::default()),
        )
        .await
        .unwrap();
        let set = |on| {
            core.patch_settings(SettingsPatch {
                usage_counts: Some(on),
                ..SettingsPatch::default()
            })
            .unwrap();
        };
        assert_eq!(core.take_usage_report(), None, "not asked yet");
        set(true);
        assert!(core.take_usage_report().is_some(), "allowed: today's count");
        set(false);
        set(true);
        assert_eq!(core.take_usage_report(), None, "already counted today");
        core.shutdown().await;
    }
}
