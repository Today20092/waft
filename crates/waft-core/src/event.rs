use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast;

use crate::activity::{Activity, Placed};
use crate::contacts::Contact;
use crate::drop_folder::{DropFolder, PendingDropFile};
use crate::held::HeldSend;
use crate::history::HistoryEntry;
use crate::nearby::{NearbyDevice, NearbyUnavailable};
use crate::outbox::OutboxEntry;
use crate::pairing::{PairRequest, PairWaiting};
use crate::platform::lock;
use crate::settings::Settings;
use crate::transfer::{
    IncomingOffer, ReceiveConflict, SaveFolderMissing, TransferEvent, TransferStatus,
};

/// Everything the core tells the UI. List-shaped modules send their whole new
/// snapshot, so the UI never has to merge deltas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum CoreEvent {
    /// One change to one Transfer, for core modules. The UI shows `Transfers`
    /// and reads only `Progress` here, which is too frequent for a snapshot.
    Transfer(TransferEvent),
    /// Running Transfers and the most recent finished ones, oldest first.
    Transfers(Vec<TransferStatus>),
    Contacts(Vec<Contact>),
    /// The moment a device asks to send, for notifications; the UI shows
    /// `Questions`.
    IncomingOffer(IncomingOffer),
    /// The moment a pairing asks, for notifications; the UI shows `Questions`.
    PairRequest(PairRequest),
    /// Every question waiting for the user.
    Questions(Questions),
    /// The user confirmed a pairing they asked of a Nearby device: show this
    /// code until it answers too.
    PairWaiting(PairWaiting),
    Nearby(Vec<NearbyDevice>),
    /// Why Nearby can't run here; `None` once it runs again.
    NearbyUnavailable(Option<NearbyUnavailable>),
    Outbox(Vec<OutboxEntry>),
    DropFolders(Vec<DropFolder>),
    /// New Drop folder files waiting a moment before they go, which
    /// `unsend_drop_file` can still skip.
    DropFolderPending(Vec<PendingDropFile>),
    History(Vec<HistoryEntry>),
    /// Where each send and receive is, joined from the three lists above.
    Activity(Vec<Placed>),
    Settings(Settings),
    /// What this device holds for others changed: admitted, delivered,
    /// dropped or expired. Usage and the limit come from `holding`.
    Held(Vec<HeldSend>),
    /// A receive from a contact went to the normal save folder because the
    /// contact's own folder wasn't there.
    SaveFolderMissing(SaveFolderMissing),
}

/// Questions waiting for the user, oldest first. Each stays until answered
/// with its command (`respond_to_offer`, `respond_to_pair_request`,
/// `resolve_conflict`) or until it closes on its own: a pair request times out
/// or the other side gives up; an offer or conflict ends with its transfer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Questions {
    pub offers: Vec<IncomingOffer>,
    pub pair_requests: Vec<PairRequest>,
    pub conflicts: Vec<ReceiveConflict>,
}

/// The one channel every module publishes into. It also keeps the open
/// Questions, which Transfer and Pairing both add to, and the Activity, which
/// it joins from the lists passing through.
#[derive(Debug, Clone)]
pub(crate) struct EventBus {
    tx: broadcast::Sender<CoreEvent>,
    notifications: Option<crate::notify::Inbox>,
    questions: Arc<Mutex<Questions>>,
    activity: Arc<Mutex<Activity>>,
}

impl EventBus {
    pub(crate) fn new() -> Self {
        // Progress events are frequent; a slow subscriber skips ahead rather than block the core.
        let (tx, _) = broadcast::channel(256);
        Self {
            tx,
            notifications: None,
            questions: Arc::default(),
            activity: Arc::default(),
        }
    }

    /// Subscribe before cloning the bus. Progress can displace a finished
    /// transfer from the UI broadcast, but must never cost it its alert.
    pub(crate) fn notifications(&mut self) -> crate::notify::Reader {
        let (tx, rx) = crate::notify::Inbox::new();
        self.notifications = Some(tx);
        rx
    }

    #[cfg(test)]
    pub(crate) async fn notifications_settled(&self) {
        self.notifications.as_ref().unwrap().settled().await;
    }

    /// Keep changes of view in the same order as transfer ends. A watch
    /// could skip a quick return to the app between two background spells.
    pub(crate) fn in_view(&self, visible: bool) {
        if let Some(tx) = &self.notifications {
            tx.view(visible);
        }
    }

    /// In the same queue as transfer ends, so a send that already ended
    /// isn't announced after its end.
    pub(crate) fn announce(&self, input: crate::notify::Input) {
        if let Some(tx) = &self.notifications {
            tx.announce(input);
        }
    }

    pub(crate) fn emit(&self, event: CoreEvent) {
        self.emit_with_folders(event, &Default::default());
    }

    pub(crate) fn emit_with_folders(
        &self,
        event: CoreEvent,
        folders: &std::collections::HashSet<String>,
    ) {
        if let Some(tx) = &self.notifications {
            tx.publish(&event, folders);
        }
        // Held across both sends, so the Activity never follows a list older
        // than the one it was joined from.
        let mut activity = lock(&self.activity);
        let placed = activity.see(&event);
        // No subscribers is fine: the UI may not be listening yet.
        let _ = self.tx.send(event);
        if let Some(placed) = placed {
            let _ = self.tx.send(CoreEvent::Activity(placed));
        }
    }

    /// The lists as they were loaded, which nothing published.
    pub(crate) fn loaded(&self, outbox: Vec<OutboxEntry>, history: Vec<HistoryEntry>) {
        let mut activity = lock(&self.activity);
        activity.see(&CoreEvent::Outbox(outbox));
        activity.see(&CoreEvent::History(history));
    }

    pub(crate) fn activity(&self) -> Vec<Placed> {
        lock(&self.activity).rows()
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.tx.subscribe()
    }

    pub(crate) fn questions(&self) -> Questions {
        lock(&self.questions).clone()
    }

    /// Changes the open questions and, if that changed them, publishes them all.
    pub(crate) fn questions_change(&self, change: impl FnOnce(&mut Questions)) {
        let mut questions = lock(&self.questions);
        let before = questions.clone();
        change(&mut questions);
        // Sent under the lock, so two changes can't publish out of order.
        if *questions != before {
            self.emit(CoreEvent::Questions(questions.clone()));
        }
    }
}
