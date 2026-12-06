//! Waft's core. The shell (`src-tauri`) and the browser build (`waft-web`) talk
//! only to [`Core`]; everything else here is its interface's vocabulary.
//!
//! Modules: Transfer, Contacts, Nearby, Outbox, History, Settings. Seams:
//! [`Platform`] and [`Storage`], with one adapter per platform.

mod contacts;
mod control;
mod diagnostics;
mod drop_folder;
mod error;
mod event;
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
mod platform;
mod seal;
mod settings;
#[cfg(test)]
mod tests_network;
mod text;
mod transfer;
mod usage;
mod wire;
#[cfg(not(target_family = "wasm"))]
mod wormhole;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast;

pub use contacts::{Contact, ContactId, ContactKind};
pub use diagnostics::{Diagnostics, Method, RecentError};
pub use drop_folder::{AcceptedDropFolder, DropFolder, DropFolderStatus, PendingDropFile};
pub use error::{CoreError, Result};
pub use event::{CoreEvent, Questions};
pub use held::{HeldFor, HeldSend, Holding};
pub use history::HistoryEntry;
pub use my_devices::{MyDeviceRequest, SharedDevice};
pub use nearby::{NearbyApp, NearbyDevice, NearbyUnavailable};
pub use net::CONTROL_ALPN;
pub use outbox::{HeldCopy, OutboxEntry, OutboxId, OutboxState};
pub use pairing::{InviteLink, PairRequest, PairRequestId, PairWaiting};
#[cfg(not(target_family = "wasm"))]
pub use platform::FileStorage;
pub use platform::{
    BoxFuture, DeviceKind, FileSink, ItemData, MemoryStorage, Notification, Platform, Storage,
};
pub use settings::{Accent, Discoverability, DownloadDir, Settings, SettingsPatch, Theme};
pub use transfer::{
    Bytes, Direction, IncomingOffer, ItemSource, ItemSummary, Offer, OfferSender, ReceiveConflict,
    ReceiveSink, Recipient, RecipientState, Route, SaveFolderMissing, SendItem, TransferChange,
    TransferEvent, TransferId, TransferOutcome, TransferStatus,
};
pub use usage::UsageReport;

/// This device as others see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct MyDevice {
    /// The device key, shown in full when comparing devices.
    pub id: String,
    pub name: String,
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
    pairing: pairing::Pairing,
    nearby: nearby::Nearby,
    #[cfg(not(target_family = "wasm"))]
    localsend: localsend::LocalSend,
    #[cfg(not(target_family = "wasm"))]
    wormhole: wormhole::Wormhole,
    outbox: outbox::Outbox,
    drop_folders: Arc<drop_folder::DropFolders>,
    usage: usage::Usage,
    /// Wakes the holding loop: a send arrived or ended.
    hold_wake: Arc<tokio::sync::Notify>,
    /// Holding work running now: sealing and handing off, pulling, delivering.
    hold_work: Arc<std::sync::atomic::AtomicUsize>,
    /// Devices a send can't connect to, though presence still shows them online.
    #[cfg(test)]
    cut_off: std::sync::Mutex<std::collections::HashSet<iroh::EndpointId>>,
    /// Tests: the holder's next "Done" to a hand-off is never sent.
    #[cfg(test)]
    lose_hold_done: std::sync::atomic::AtomicBool,
    /// Names receives chose and are still saving, so two never pick one.
    reservations: transfer::Reservations,
}

impl Core {
    /// Loads persisted state, starts the network endpoint and the background
    /// work: presence, Nearby discovery and Outbox delivery.
    pub async fn start(platform: Arc<dyn Platform>, storage: Arc<dyn Storage>) -> Result<Self> {
        let events = event::EventBus::new();
        let history = Arc::new(history::History::load(storage.clone(), events.clone()));
        let settings = settings::SettingsStore::load(storage.clone(), events.clone());
        let node = net::Node::start(platform.as_ref(), settings.get().held_dir.as_deref()).await?;
        held::forget_old_store(storage.as_ref(), node.store_dir.as_deref());
        let mut transfers =
            transfer::Transfers::new(events.clone(), history.clone(), platform.clone());
        if node.one_store {
            // One store: a send and a receive of the same file share its entry.
            transfers.inbox_leases = transfers.leases.clone();
        }
        let contacts = contacts::Contacts::load(storage.clone(), events.clone());
        let drop_folders = Arc::new(drop_folder::DropFolders::load(
            storage.clone(),
            events.clone(),
        ));
        let inner = Arc::new(Inner {
            group: my_devices::Group::load(storage.clone(), &contacts),
            contacts,
            settings,
            held: held::HeldStore::load(storage.clone(), events.clone()),
            transfers,
            pairing: pairing::Pairing::new(events.clone()),
            nearby: nearby::Nearby::new(events.clone()),
            #[cfg(not(target_family = "wasm"))]
            localsend: localsend::LocalSend::load(storage.as_ref())?,
            #[cfg(not(target_family = "wasm"))]
            wormhole: wormhole::Wormhole::new(),
            usage: usage::Usage::load(storage.clone()),
            outbox: outbox::Outbox::load(storage, events.clone(), drop_folders.clone()),
            drop_folders,
            hold_wake: Arc::default(),
            hold_work: Arc::default(),
            #[cfg(test)]
            cut_off: std::sync::Mutex::default(),
            #[cfg(test)]
            lose_hold_done: Default::default(),
            reservations: Default::default(),
            history,
            node,
            events,
            platform,
        });
        inner.node.serve(control::Control(Arc::downgrade(&inner)));
        inner.apply_discoverability(inner.settings.get().discoverability)?;
        let weak = Arc::downgrade(&inner);
        n0_future::task::spawn(contacts::run_presence(weak.clone()));
        n0_future::task::spawn(outbox::run_delivery(weak.clone(), outbox::retry_tick()));
        n0_future::task::spawn(holding::run_holding(weak.clone()));
        n0_future::task::spawn(notify::run_notifications(weak.clone()));
        #[cfg(not(target_family = "wasm"))]
        n0_future::task::spawn(localsend::run(weak.clone()));
        #[cfg(not(target_family = "wasm"))]
        n0_future::task::spawn(drop_folder::run(weak.clone()));
        #[cfg(not(target_family = "wasm"))]
        n0_future::task::spawn(nearby::run_discovery(weak));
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

    /// Every [`CoreEvent`] from now on. A subscriber that falls behind skips ahead.
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.inner.events.subscribe()
    }

    pub fn my_device(&self) -> MyDevice {
        MyDevice {
            id: self.inner.node.device_id(),
            name: self.inner.device_name(),
        }
    }

    /// Tells the endpoint the network changed. Android must call this from its
    /// connectivity callback (iroh can't see changes there itself); iOS calls
    /// it from its path monitor so contacts reconnect at once.
    pub async fn network_changed(&self) {
        self.inner.node.network_changed().await;
        self.inner.contacts.wake.notify_one();
        // A VPN coming or going decides whether Nearby can be heard.
        #[cfg(not(target_family = "wasm"))]
        self.inner.check_multicast();
    }

    pub async fn shutdown(&self) {
        #[cfg(not(target_family = "wasm"))]
        self.inner.localsend.set_enabled(false);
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
        self.inner.send_or_queue(items, to, None).await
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

    /// Running Transfers and the most recent finished ones, oldest first.
    pub fn transfers(&self) -> Vec<TransferStatus> {
        self.inner.transfers.statuses()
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

    /// Answers a `pairRequest`: accept (the codes match) or decline.
    pub fn respond_to_pair_request(&self, id: &PairRequestId, accept: bool) -> Result<()> {
        let _rt = self.rt();
        self.inner.pairing.respond(id, accept)
    }

    pub fn rename_contact(&self, id: &ContactId, name: &str) -> Result<()> {
        let _rt = self.rt();
        self.inner.contacts.rename(id, name)
    }

    /// Drops a nickname given here; the contact goes back to its own name.
    pub fn clear_contact_nickname(&self, id: &ContactId) -> Result<()> {
        let _rt = self.rt();
        self.inner.contacts.clear_nickname(id)
    }

    pub fn set_contact_trusted(&self, id: &ContactId, trusted: bool) -> Result<()> {
        let _rt = self.rt();
        self.inner.contacts.set_trusted(id, trusted)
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
        if blocked {
            self.inner.drop_peer(id);
        } else {
            self.inner.contacts.wake.notify_one();
        }
        Ok(())
    }

    /// Forgetting one of my devices takes it out of My devices everywhere first.
    pub fn forget_contact(&self, id: &ContactId) -> Result<()> {
        let _rt = self.rt();
        self.inner.leave_my_device(id)?;
        self.inner.contacts.forget(id)?;
        self.inner.drop_peer(id);
        self.inner.drop_held_device(&id.0);
        self.inner.drop_folders.forget_contact(id)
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
        // Delivery runs on presence changes; re-announce so an online contact gets it now.
        self.inner
            .events
            .emit(CoreEvent::Contacts(self.inner.contacts.list()));
        Ok(entry)
    }

    /// Removes an entry, cancelling its delivery if one is running, and
    /// asking its holders to delete held copies.
    pub fn cancel_outbox(&self, id: &OutboxId) -> Result<()> {
        let _rt = self.rt();
        let entry = self.inner.outbox.cancel(id)?;
        match entry.state {
            OutboxState::Delivering { transfer } => {
                let _ = self.inner.transfers.cancel(&transfer);
            }
            OutboxState::Held {
                holder,
                root,
                copies,
                ..
            } => {
                let holders = std::iter::once(holder).chain(copies.into_iter().map(|c| c.holder));
                for holder in holders.filter_map(|h| net::parse_id(&h.0).ok()) {
                    self.inner
                        .cancel_held(holder, root.clone(), entry.contact.0.clone());
                }
            }
            _ => {}
        }
        Ok(())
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

    /// What a feedback report may attach: recent error kinds and how recent
    /// transfers connected, derived from History.
    pub fn diagnostics(&self) -> Diagnostics {
        diagnostics::derive(&self.inner.history.list())
    }

    pub fn clear_history(&self) -> Result<()> {
        let _rt = self.rt();
        self.inner.history.clear()
    }

    /// Sends a sent row's items again, as [`Core::send`] does, to `to`; by
    /// default to whoever missed it, or to everyone if nobody did. Items moved
    /// or deleted since are left out and named in `missing`; with none left
    /// it fails with `filesGone`.
    pub async fn resend(&self, id: &TransferId, to: Option<Vec<Recipient>>) -> Result<Sent> {
        let entry = self
            .inner
            .history
            .get(id)
            .ok_or_else(|| CoreError::not_found("history entry"))?;
        if entry.sources.is_empty() {
            return Err(CoreError::invalid("only sent rows can be sent again"));
        }
        let to = match to {
            Some(to) => to,
            None if entry.missed.is_empty() => entry.recipients,
            None => entry.missed,
        };
        let (items, missing) = self.inner.still_there(entry.sources).await;
        if items.is_empty() {
            return Err(CoreError::FilesGone);
        }
        let sent = self.inner.send_or_queue(items, to, None).await?;
        Ok(Sent { missing, ..sent })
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
        self.inner.sweep_held().await;
        let max = self.inner.holder_max();
        Holding {
            available: max.is_some(),
            items: self.inner.held.list(),
            used_bytes: self.inner.held.used(),
            max_limit_bytes: max.filter(|m| *m != u64::MAX),
            folder_missing: self.inner.node.held_missing,
        }
    }

    /// Drops one held send; its data goes with it, and its sender hears
    /// "Not delivered: the holder removed it".
    pub async fn drop_held(&self, id: String) -> Result<()> {
        let removed = self.inner.held.drop_one(&id)?;
        self.inner
            .held
            .tell(&removed, wire::HeldOutcome::Removed, &[]);
        self.inner.hold_wake.notify_one();
        held::release(&self.inner.node.store, &removed).await;
        Ok(())
    }

    /// Moves held sends to `dir` (`None`: the app's own folder): copies them
    /// into a store there and records the folder. The shell restarts the app
    /// to use it. Refused when the drive lacks room for what is held.
    pub async fn move_held_dir(&self, dir: Option<String>) -> Result<()> {
        let inner = &self.inner;
        if inner.holder_max().is_none() {
            return Err(CoreError::invalid("only desktops can hold sends"));
        }
        let data = inner
            .platform
            .data_dir()
            .ok_or_else(|| CoreError::unimplemented("held sends in another folder"))?;
        let target = match &dir {
            Some(d) if d.trim().is_empty() => {
                return Err(CoreError::invalid("the folder is empty"));
            }
            Some(d) => {
                std::fs::create_dir_all(d).map_err(CoreError::storage)?;
                std::path::Path::new(d).join(net::HELD_STORE)
            }
            None => data.join("blobs"),
        };
        if Some(&target) == inner.node.store_dir.as_ref() {
            return Ok(());
        }
        let parent = target.parent().unwrap_or(&target);
        if transfer::free_space(parent).is_some_and(|free| free < inner.held.used()) {
            return Err(CoreError::invalid(
                "that drive hasn't room for what is held",
            ));
        }
        let (to, keep) = net::open_store(Some(target), None).await?;
        let from = &inner.node.store;
        let mut lost = Vec::new();
        for held in inner.held.list() {
            let tag = format!("{}{}-{}", held::HELD_TAG, held.id, held.for_device);
            let copied = match held.id.parse() {
                // A missing folder has nothing to copy: its sends are lost.
                Ok(root) if !inner.node.held_missing => held::copy_held(from, &to, root, tag).await,
                _ => Err(CoreError::storage("not there")),
            };
            if copied.is_err() {
                lost.push(held);
            }
        }
        let _ = to.sync_db().await;
        let _ = to.shutdown().await;
        drop(keep);
        for held in &lost {
            if let Ok(removed) = inner.held.drop_one(&held.id) {
                inner.held.tell(&removed, wire::HeldOutcome::Removed, &[]);
            }
        }
        if let Some(old) = &inner.node.store_dir {
            inner.held.leave_store(old)?;
        }
        inner.settings.set_held_dir(dir)
    }

    pub fn patch_settings(&self, patch: SettingsPatch) -> Result<Settings> {
        let _rt = self.rt();
        let before = self.inner.settings.get();
        let settings = self.inner.settings.patch(patch, self.inner.holder_max())?;
        if settings.usage_counts == Some(true) && before.usage_counts != Some(true) {
            self.inner.usage.start(history::now_ms());
        }
        let holds_changed = settings.hold_for_my_devices != before.hold_for_my_devices
            || settings.hold_for_contacts != before.hold_for_contacts;
        // Contacts learn the push ID, or that it's gone, from the profile.
        let push_changed = settings.wake_by_push != before.wake_by_push;
        let profile_changed =
            settings.device_name != before.device_name || settings.photo != before.photo;
        if profile_changed || holds_changed || push_changed {
            self.inner.announce_to_contacts();
        }
        if holds_changed {
            // Contacts choose holders from the shared list (decision 6).
            self.inner.share_with_contacts();
        }
        if settings.discoverability != before.discoverability {
            self.inner.apply_discoverability(settings.discoverability)?;
        } else if profile_changed {
            #[cfg(not(target_family = "wasm"))]
            self.inner.announce_profile();
        }
        Ok(settings)
    }
}

impl Inner {
    /// `None` unless this is a desktop; else the storage limit's ceiling.
    fn holder_max(&self) -> Option<u64> {
        (self.platform.device_kind() == DeviceKind::Computer).then(|| {
            let free = match &self.node.store_dir {
                Some(dir) => transfer::free_space(dir),
                None => self.platform.free_space(),
            };
            free.unwrap_or(u64::MAX)
        })
    }

    async fn sweep_held(&self) {
        self.expire_held(history::now_ms()).await;
    }

    /// Drops what expired by `now`; its senders hear "Expired: not delivered".
    async fn expire_held(&self, now: u64) {
        match self.held.sweep(now) {
            Ok(removed) => {
                if !removed.is_empty() {
                    self.held.tell(&removed, wire::HeldOutcome::Expired, &[]);
                    self.hold_wake.notify_one();
                }
                held::release(&self.node.store, &removed).await;
            }
            Err(e) => tracing::warn!("held sweep: {e}"),
        }
    }

    fn device_name(&self) -> String {
        let name = self.settings.get().device_name;
        if name.is_empty() {
            self.platform.default_device_name()
        } else {
            name
        }
    }

    /// What this device tells other devices about itself.
    fn profile(&self) -> wire::Profile {
        let settings = self.settings.get();
        let holder = self.holder_max().is_some() && !self.node.held_missing;
        wire::Profile {
            name: self.device_name(),
            kind: self.platform.device_kind(),
            photo: settings.photo,
            seals: true,
            holds_mine: holder && settings.hold_for_my_devices,
            holds_contacts: holder && settings.hold_for_contacts,
            push: None,
        }
    }

    /// The profile for a Contact, or a device that just proved pairing: with
    /// the push ID that wakes this device.
    fn contact_profile(&self) -> wire::Profile {
        wire::Profile {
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
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct TestPlatform {
        secrets: Mutex<Vec<(String, Vec<u8>)>>,
    }

    impl Platform for TestPlatform {
        fn default_device_name(&self) -> String {
            "Test device".into()
        }

        fn load_secret(&self, name: &str) -> Result<Option<Vec<u8>>> {
            let secrets = self.secrets.lock().unwrap();
            Ok(secrets
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, s)| s.clone()))
        }

        fn store_secret(&self, name: &str, secret: &[u8]) -> Result<()> {
            self.secrets
                .lock()
                .unwrap()
                .push((name.into(), secret.to_vec()));
            Ok(())
        }

        fn notify(&self, _: Notification) {}

        fn keep_alive(&self, _: bool) {}
    }

    #[tokio::test]
    async fn facade_keeps_identity_and_reports_changes() {
        let platform = Arc::new(TestPlatform::default());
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
            Arc::new(TestPlatform::default()),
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
