//! Outbox: sends waiting for a contact to come online. The core delivers them,
//! not the UI: when the contact comes online, again after a failure, and after
//! a restart. An entry waiting 7 days goes `stale` and asks the user again.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use n0_future::time::{Instant, sleep_until};

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast::error::RecvError;

use crate::Inner;
use crate::contacts::ContactId;
use crate::drop_folder::DropFolders;
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::now_ms;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{
    Content, Recipient, SendItem, TransferChange, TransferId, TransferOutcome, declined,
};

const KEY: &str = "outbox";
const STALE_AFTER_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// How often queued entries are looked at for contacts that are online.
/// Shorter in tests: the paused clock advances slowly while iroh runs, and
/// tests that wait for a sweep took ~50 s each on Windows.
const RETRY_TICK: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(60)
};
#[cfg(test)]
thread_local! {
    /// A test's own tick for the Cores it starts (`Core::start` runs on the
    /// test's thread): longer than a check's window proves the tick didn't help.
    pub(crate) static TEST_RETRY_TICK: std::cell::Cell<Duration> =
        const { std::cell::Cell::new(RETRY_TICK) };
}

/// The tick a Core starting now uses.
pub(crate) fn retry_tick() -> Duration {
    #[cfg(test)]
    return TEST_RETRY_TICK.get();
    #[cfg(not(test))]
    RETRY_TICK
}
/// Backoff after a failed delivery: 1 minute, doubling to 1 hour.
const RETRY_FIRST: Duration = Duration::from_secs(60);
const RETRY_MAX: Duration = Duration::from_secs(60 * 60);
/// Failed connections in a row after which a send to a contact who shows
/// online goes to a holder, as if the contact were offline (#162).
const MISSES_TO_HOLD: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct OutboxId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OutboxState {
    /// Waiting for the contact to come online.
    Queued,
    /// A transfer is running for this entry.
    Delivering { transfer: TransferId },
    /// Waited 7 days. Not delivered until the user keeps it (`keep_outbox`) or cancels it.
    Stale,
    /// A holder keeps it until the contact is online (ADR 0013): "Held on
    /// `holder_name`: delivers when … is online". Cancelling deletes the copy.
    #[serde(rename_all = "camelCase")]
    Held {
        holder: ContactId,
        holder_name: String,
        /// The sealed send's root, as the holder knows it.
        root: String,
        /// A second holder keeping a copy (decision 7), if one took it.
        #[serde(default)]
        copies: Vec<HeldCopy>,
    },
}

/// Another holder keeping a copy of a held send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HeldCopy {
    pub holder: ContactId,
    pub holder_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OutboxEntry {
    pub id: OutboxId,
    pub contact: ContactId,
    pub items: Vec<SendItem>,
    pub state: OutboxState,
    pub created_at_ms: u64,
    /// When the current 7-day wait started (creation, or the last "keep").
    #[serde(default)]
    pub waiting_since_ms: u64,
    /// Why it isn't held, when a holder refused: "Desktop is full, kept on
    /// this device instead".
    #[serde(default)]
    pub note: Option<String>,
    /// The id of the Drop folder it comes from, which its offer names (#159).
    #[serde(default)]
    pub drop_folder: Option<String>,
}

pub(crate) struct Outbox {
    storage: Arc<dyn Storage>,
    events: EventBus,
    entries: Mutex<Vec<OutboxEntry>>,
    /// Told of every change, for each folder's status.
    drop_folders: Arc<DropFolders>,
    /// Failed connections in a row per queued entry. Not saved: after a
    /// restart the count starts again.
    misses: Mutex<HashMap<OutboxId, u8>>,
}

impl Outbox {
    pub(crate) fn load(
        storage: Arc<dyn Storage>,
        events: EventBus,
        drop_folders: Arc<DropFolders>,
    ) -> Self {
        let mut entries: Vec<OutboxEntry> = load_json(storage.as_ref(), KEY);
        // A delivery interrupted by a restart goes back to the queue.
        for entry in &mut entries {
            if matches!(entry.state, OutboxState::Delivering { .. }) {
                entry.state = OutboxState::Queued;
            }
            if entry.waiting_since_ms == 0 {
                entry.waiting_since_ms = entry.created_at_ms;
            }
        }
        drop_folders.outbox_changed(&entries);
        Self {
            storage,
            events,
            drop_folders,
            entries: Mutex::new(entries),
            misses: Mutex::default(),
        }
    }

    pub(crate) fn list(&self) -> Vec<OutboxEntry> {
        lock(&self.entries).clone()
    }

    /// Queues `items` for `contact`, from the Drop folder `drop_folder` if
    /// any. The caller checks the contact exists.
    pub(crate) fn enqueue(
        &self,
        contact: ContactId,
        items: Vec<SendItem>,
        drop_folder: Option<String>,
    ) -> Result<OutboxEntry> {
        if items.is_empty() {
            return Err(CoreError::invalid("nothing to send"));
        }
        let now = now_ms();
        let entry = OutboxEntry {
            id: OutboxId(TransferId::random().0),
            contact,
            items,
            state: OutboxState::Queued,
            created_at_ms: now,
            waiting_since_ms: now,
            note: None,
            drop_folder,
        };
        self.change(|entries| {
            entries.push(entry.clone());
            Ok(())
        })?;
        Ok(entry)
    }

    /// Removes an entry; returns it (a running delivery or a held copy to stop).
    pub(crate) fn cancel(&self, id: &OutboxId) -> Result<OutboxEntry> {
        let mut removed = None;
        self.change(|entries| {
            let index = entries
                .iter()
                .position(|e| &e.id == id)
                .ok_or_else(|| CoreError::not_found("outbox entry"))?;
            removed = Some(entries.remove(index));
            Ok(())
        })?;
        removed.ok_or_else(|| CoreError::not_found("outbox entry"))
    }

    /// A holder took a queued entry; false if it is no longer queued. `note`
    /// says why it was held when that isn't plain.
    pub(crate) fn set_held(&self, id: &OutboxId, state: OutboxState, note: Option<String>) -> bool {
        let mut held = false;
        let _ = self.change(|entries| {
            if let Some(e) = entries
                .iter_mut()
                .find(|e| &e.id == id && e.state == OutboxState::Queued)
            {
                e.state = state;
                e.note = note;
                held = true;
            }
            Ok(())
        });
        held
    }

    /// A try to deliver `id` couldn't connect, or the connection broke.
    pub(crate) fn missed(&self, id: &OutboxId) {
        let mut misses = lock(&self.misses);
        let count = misses.entry(id.clone()).or_default();
        *count = count.saturating_add(1);
    }

    /// Whether `id`'s contact can't be reached from here although it may show
    /// online: a holder may then take it (#162).
    pub(crate) fn unreachable(&self, id: &OutboxId) -> bool {
        lock(&self.misses)
            .get(id)
            .is_some_and(|n| *n >= MISSES_TO_HOLD)
    }

    pub(crate) fn set_note(&self, id: &OutboxId, note: Option<String>) {
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                e.note = note;
            }
            Ok(())
        });
    }

    /// `holder`'s copy of `root` for `for_device` ended. The entry closes,
    /// and is returned, when `last` (delivered, declined) or when no other
    /// holder keeps a copy; otherwise only that holder leaves it.
    pub(crate) fn take_held(
        &self,
        holder: &str,
        root: &str,
        for_device: &str,
        last: bool,
    ) -> Option<OutboxEntry> {
        let mut taken = None;
        let _ = self.change(|entries| {
            let held = |e: &OutboxEntry| {
                e.contact.0 == for_device
                    && matches!(&e.state, OutboxState::Held { holder: h, root: r, copies, .. }
                        if r == root && (h.0 == holder || copies.iter().any(|c| c.holder.0 == holder)))
            };
            let Some(index) = entries.iter().position(held) else {
                return Ok(());
            };
            let OutboxState::Held {
                holder: h,
                holder_name,
                copies,
                ..
            } = &mut entries[index].state
            else {
                return Ok(());
            };
            copies.retain(|c| c.holder.0 != holder);
            if !last && h.0 == holder && !copies.is_empty() {
                let next = copies.remove(0);
                *h = next.holder;
                *holder_name = next.holder_name;
            } else if last || h.0 == holder {
                taken = Some(entries.remove(index));
            }
            Ok(())
        });
        taken
    }

    /// Keeps waiting for a stale entry: another 7 days.
    pub(crate) fn keep(&self, id: &OutboxId) -> Result<()> {
        self.change(|entries| {
            let entry = entries
                .iter_mut()
                .find(|e| &e.id == id)
                .ok_or_else(|| CoreError::not_found("outbox entry"))?;
            entry.waiting_since_ms = now_ms();
            if entry.state == OutboxState::Stale {
                entry.state = OutboxState::Queued;
            }
            Ok(())
        })
    }

    /// Marks entries stale after 7 days and returns the queued ones for `online` contacts.
    fn due(&self, online: &[ContactId]) -> Vec<OutboxEntry> {
        let now = now_ms();
        let _ = self.change(|entries| {
            for e in entries.iter_mut() {
                if e.state == OutboxState::Queued && now >= e.waiting_since_ms + STALE_AFTER_MS {
                    e.state = OutboxState::Stale;
                }
            }
            Ok(())
        });
        self.list()
            .into_iter()
            .filter(|e| e.state == OutboxState::Queued && online.contains(&e.contact))
            .collect()
    }

    pub(crate) fn set_state(&self, id: &OutboxId, state: OutboxState) {
        let _ = self.change(|entries| {
            if let Some(e) = entries.iter_mut().find(|e| &e.id == id) {
                e.state = state;
            }
            Ok(())
        });
    }

    /// A delivery finished: drop the entry when done, declined or cancelled
    /// (by the user, from History), else queue it again and count a failed
    /// connection as a miss; any other failure starts the count again.
    fn finished(&self, transfer: &TransferId, outcome: &TransferOutcome) {
        // The outcome says it, so a missed event can't turn a "no" into a retry.
        let dropped = *outcome == TransferOutcome::Failed { error: declined() }
            || *outcome == TransferOutcome::Cancelled;
        let mut requeued = None;
        let _ = self.change(|entries| {
            let delivering =
                |e: &OutboxEntry| matches!(&e.state, OutboxState::Delivering { transfer: t } if t == transfer);
            if *outcome == TransferOutcome::Completed || dropped {
                entries.retain(|e| !delivering(e));
            } else if let Some(e) = entries.iter_mut().find(|e| delivering(e)) {
                e.state = OutboxState::Queued;
                requeued = Some(e.id.clone());
            }
            Ok(())
        });
        let Some(id) = requeued else { return };
        // shortcut: every network error counts, including a receiver that
        // failed mid-send for its own reasons; a holder then retries it, which
        // is harmless. Split the error kinds if that ever misleads.
        if matches!(
            outcome,
            TransferOutcome::Failed {
                error: CoreError::Network { .. }
            }
        ) {
            self.missed(&id);
        } else {
            lock(&self.misses).remove(&id);
        }
    }

    fn change(&self, edit: impl FnOnce(&mut Vec<OutboxEntry>) -> Result<()>) -> Result<()> {
        let mut entries = lock(&self.entries);
        let mut next = entries.clone();
        edit(&mut next)?;
        if next == *entries {
            return Ok(());
        }
        save_json(self.storage.as_ref(), KEY, &next)?;
        *entries = next.clone();
        drop(entries);
        lock(&self.misses).retain(|id, _| next.iter().any(|e| &e.id == id));
        self.drop_folders.outbox_changed(&next);
        self.events.emit(CoreEvent::Outbox(next));
        Ok(())
    }
}

/// When an entry may be tried again: the first try is immediate, then the wait
/// doubles from 1 minute to 1 hour after each failure. The contact coming back
/// cuts a wait short once; again only after a wait has run out.
/// Also paces the wakes of an offline Contact, keyed by its id (ADR 0016).
struct Backoff<K = OutboxId> {
    next: HashMap<K, Wait>,
}

impl<K> Default for Backoff<K> {
    fn default() -> Self {
        Self {
            next: HashMap::new(),
        }
    }
}

struct Wait {
    ends: Instant,
    length: Duration,
    cut_short: bool,
}

impl<K: Eq + std::hash::Hash + Clone> Backoff<K> {
    /// Whether to try `id` now. The caller must then try it: saying yes to a
    /// contact that `came_back` uses up its early retry.
    fn take(&mut self, id: &K, now: Instant, came_back: bool) -> bool {
        let Some(wait) = self.next.get_mut(id) else {
            return true;
        };
        if wait.ends <= now {
            wait.cut_short = false;
        } else if came_back && !wait.cut_short {
            wait.cut_short = true;
        } else {
            return false;
        }
        true
    }

    fn failed(&mut self, id: &K, now: Instant) {
        let last = self.next.get(id);
        let length = last.map_or(RETRY_FIRST, |w| (w.length * 2).min(RETRY_MAX));
        let wait = Wait {
            ends: now + length,
            length,
            cut_short: last.is_some_and(|w| w.cut_short),
        };
        self.next.insert(id.clone(), wait);
    }

    /// The first wait that ends after `time`.
    fn next_after(&self, time: Instant) -> Option<Instant> {
        let ends = self.next.values().map(|w| w.ends);
        ends.filter(|ends| *ends > time).min()
    }

    fn forget(&mut self, id: &K) {
        self.next.remove(id);
    }

    /// Drops entries that left the Outbox.
    fn retain(&mut self, keep: impl Fn(&K) -> bool) {
        self.next.retain(|id, _| keep(id));
    }
}

/// Delivers queued entries: on presence changes and on a timer, with backoff
/// per entry, and follows each delivery's transfer to its end.
pub(crate) async fn run_delivery(inner: Weak<Inner>, retry_tick: Duration) {
    let Some(mut rx) = inner.upgrade().map(|i| i.events.subscribe()) else {
        return;
    };
    let mut tick = n0_future::time::interval(retry_tick);
    // Which outbox entry each running delivery belongs to.
    let mut deliveries: HashMap<TransferId, OutboxId> = HashMap::new();
    // Imported once per entry and kept between tries.
    let mut imported: HashMap<OutboxId, Arc<Content>> = HashMap::new();
    let mut backoff = Backoff::default();
    // When each offline Contact with queued entries may be woken again.
    let mut wakes: Backoff<ContactId> = Backoff::default();
    // Entries whose contact came back while a delivery was running: that
    // delivery may fail on the old connection, and the return still counts.
    let mut returned: HashSet<OutboxId> = HashSet::new();
    // When queued entries were last looked at: a wait ending later needs a look.
    let mut looked = Instant::now();
    // Who was online then, to tell who has come back since.
    let mut online: Vec<ContactId> = Vec::new();
    loop {
        let retry = backoff.next_after(looked);
        let (event, lagged) = tokio::select! {
            event = rx.recv() => match event {
                Ok(event) => (Some(event), false),
                Err(RecvError::Lagged(_)) => (None, true),
                Err(RecvError::Closed) => return,
            },
            _ = tick.tick() => (None, false),
            () = sleep_until(retry.unwrap_or(looked)), if retry.is_some() => (None, false),
        };
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        let now = Instant::now();
        // A failed delivery whose contact returned meanwhile is looked at now.
        let mut early = false;
        if let Some(CoreEvent::Transfer(event)) = &event
            && let Some(entry) = deliveries.get(&event.id).cloned()
        {
            if let TransferChange::Finished { outcome } = &event.change {
                deliveries.remove(&event.id);
                this.outbox.finished(&event.id, outcome);
                if this.outbox.unreachable(&entry) {
                    this.held.wake.notify_one();
                }
                if *outcome == TransferOutcome::Completed {
                    backoff.forget(&entry);
                    returned.remove(&entry);
                } else {
                    backoff.failed(&entry, now);
                    early = returned.contains(&entry);
                }
            }
            if !early {
                continue;
            }
        }
        // A resumed Drop folder's entries go now too.
        let wake = matches!(
            event,
            None | Some(CoreEvent::Contacts(_) | CoreEvent::DropFolders(_))
        );
        if !early && !wake {
            continue;
        }
        // A delivery whose end this loop can't have seen (events skipped while
        // lagging, or not started by it) and that no longer runs: History has
        // its outcome if it finished; otherwise it goes back to the queue.
        for entry in this.outbox.list() {
            if let OutboxState::Delivering { transfer } = &entry.state
                && (lagged || !deliveries.contains_key(transfer))
                && !this.transfers.is_running(transfer)
            {
                deliveries.remove(transfer);
                let outcome = this.history.get(transfer).map(|h| h.outcome);
                match outcome {
                    Some(outcome) => {
                        this.outbox.finished(transfer, &outcome);
                        if outcome == TransferOutcome::Completed {
                            backoff.forget(&entry.id);
                        } else {
                            backoff.failed(&entry.id, now);
                        }
                    }
                    None => {
                        this.outbox.set_state(&entry.id, OutboxState::Queued);
                        backoff.failed(&entry.id, now);
                    }
                }
            }
        }
        looked = now;
        let entries = this.outbox.list();
        imported.retain(|id, _| entries.iter().any(|e| &e.id == id));
        backoff.retain(|id| entries.iter().any(|e| &e.id == id));
        returned.retain(|id| entries.iter().any(|e| &e.id == id));
        let contacts = this.contacts.list().into_iter();
        let online_now = contacts.filter(|c| c.online && !c.blocked).map(|c| c.id);
        let online_before = std::mem::replace(&mut online, online_now.collect());
        for entry in &entries {
            let back = online.contains(&entry.contact) && !online_before.contains(&entry.contact);
            if back && matches!(entry.state, OutboxState::Delivering { .. }) {
                returned.insert(entry.id.clone());
            }
        }
        // An offline Contact that gave a push ID is woken (ADR 0016): at once,
        // then once per Outbox backoff window; online again starts over.
        let waiting = |c: &ContactId| {
            !online.contains(c)
                && (entries.iter()).any(|e| &e.contact == c && e.state == OutboxState::Queued)
        };
        wakes.retain(waiting);
        for contact in this.contacts.list() {
            let Some(push_id) = contact.push_id.filter(|_| !contact.blocked) else {
                continue;
            };
            if waiting(&contact.id) && wakes.take(&contact.id, now, false) {
                wakes.failed(&contact.id, now);
                this.platform.wake(push_id);
            }
        }
        for entry in this.outbox.due(&online) {
            // A no or Pause stopped its Drop folder: kept until it resumes.
            if (entry.drop_folder.as_deref()).is_some_and(|id| this.drop_folders.is_stopped(id)) {
                continue;
            }
            let came_back = !online_before.contains(&entry.contact) || returned.contains(&entry.id);
            if !backoff.take(&entry.id, now, came_back) {
                continue;
            }
            returned.remove(&entry.id);
            let to = vec![Recipient::Contact {
                id: entry.contact.clone(),
            }];
            let content = match imported.get(&entry.id) {
                // A file changed since: its old hash can't be sent, so read it again.
                Some(content) if content.changed().is_none() => content.clone(),
                _ => match this.import(&entry.items).await {
                    Ok(mut content) => {
                        content.drop_folder = entry
                            .drop_folder
                            .as_deref()
                            .and_then(|id| this.drop_folders.tag(id));
                        let content = Arc::new(content);
                        imported.insert(entry.id.clone(), content.clone());
                        content
                    }
                    // shortcut: an entry that can't be read (a file gone missing)
                    // stays queued and backs off; surface it once there's a
                    // diagnostics event.
                    Err(_) => {
                        backoff.failed(&entry.id, now);
                        continue;
                    }
                },
            };
            match this.send_imported(content, entry.items.clone(), to, false) {
                Ok(transfer) => {
                    deliveries.insert(transfer.clone(), entry.id.clone());
                    this.outbox
                        .set_state(&entry.id, OutboxState::Delivering { transfer });
                }
                Err(_) => backoff.failed(&entry.id, now),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use n0_future::time::sleep;
    use tokio::sync::broadcast;

    use super::*;
    use crate::platform::{BoxFuture, ItemData, MemoryStorage};
    use crate::transfer::{ItemSource, TransferEvent};
    use crate::{Contact, Core, DeviceKind, Discoverability, Notification, Platform};

    fn no_folders() -> Arc<DropFolders> {
        Arc::new(DropFolders::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
        ))
    }

    /// Counts how often the core reads an item, which it does once per import.
    #[derive(Default)]
    struct CountingPlatform {
        reads: AtomicUsize,
    }

    impl Platform for CountingPlatform {
        fn default_device_name(&self) -> String {
            "Test device".into()
        }

        fn load_secret(&self, _: &str) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }

        fn store_secret(&self, _: &str, _: &[u8]) -> Result<()> {
            Ok(())
        }

        fn notify(&self, _: Notification) {}

        fn keep_alive(&self, _: bool) {}

        fn read_item(&self, _: ItemSource) -> BoxFuture<Result<ItemData>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(ItemData::Bytes(b"x".to_vec())) })
        }
    }

    /// A Core with an entry queued for a contact that looks online but can't be
    /// reached, so every delivery fails.
    struct Unreachable {
        core: Core,
        platform: Arc<CountingPlatform>,
        events: broadcast::Receiver<CoreEvent>,
        contact: Contact,
    }

    impl Unreachable {
        async fn start() -> Self {
            Self::start_as(true).await
        }

        /// With `online` false the contact is away, so nothing is delivered yet.
        async fn start_as(online: bool) -> Self {
            let platform = Arc::new(CountingPlatform::default());
            let core = Core::start(platform.clone(), Arc::new(MemoryStorage::default()))
                .await
                .unwrap();
            let events = core.subscribe();
            let contact = Contact {
                online,
                ..Contact::new(
                    ContactId(iroh::SecretKey::generate().public().to_string()),
                    "Away",
                    DeviceKind::default(),
                )
            };
            // Keep the test device off the LAN.
            core.set_discoverability(Discoverability::ContactsOnly)
                .unwrap();
            core.inner.contacts.upsert(contact.clone()).unwrap();
            core.enqueue(contact.id.clone(), vec![item()]).unwrap();
            Self {
                core,
                platform,
                events,
                contact,
            }
        }

        /// Waits for the next delivery to start and returns when it did.
        async fn started(&mut self) -> Instant {
            self.transfer(|c| matches!(c, TransferChange::Started { .. }))
                .await
        }

        /// Waits for the running delivery to end and returns when it did.
        async fn failed(&mut self) -> Instant {
            self.transfer(|c| matches!(c, TransferChange::Finished { .. }))
                .await
        }

        async fn transfer(&mut self, wanted: impl Fn(&TransferChange) -> bool) -> Instant {
            tokio::time::timeout(3 * RETRY_MAX, async {
                loop {
                    if let CoreEvent::Transfer(TransferEvent { change, .. }) =
                        self.events.recv().await.unwrap()
                        && wanted(&change)
                    {
                        return Instant::now();
                    }
                }
            })
            .await
            .expect("a delivery in time")
        }

        /// The contact goes offline and comes back, as presence would report it.
        async fn reconnect(&self) {
            for online in [false, true] {
                let contact = Contact {
                    online,
                    ..self.contact.clone()
                };
                self.core.inner.contacts.upsert(contact).unwrap();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_return_retries_early_once_without_importing_again() {
        let mut t = Unreachable::start().await;
        t.started().await;
        let failed = t.failed().await;

        t.reconnect().await;
        assert!(
            t.started().await - failed < RETRY_FIRST,
            "the return cuts the wait short"
        );
        t.failed().await;

        t.reconnect().await;
        let again = tokio::time::timeout(Duration::from_secs(5), t.started()).await;
        assert!(again.is_err(), "a second return waits its turn");
        assert_eq!(t.platform.reads.load(Ordering::SeqCst), 1);
        t.core.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_return_during_a_delivery_still_retries_early_once_it_fails() {
        let mut t = Unreachable::start().await;
        t.started().await;
        t.reconnect().await;
        let failed = t.failed().await;
        assert!(
            t.started().await - failed < RETRY_FIRST,
            "the return was missed while the delivery ran"
        );
        t.core.shutdown().await;
    }

    /// Marks the only entry as delivering `transfer`, as if an event about its
    /// end was missed while the delivery loop lagged.
    fn mid_delivery(t: &Unreachable, transfer: &TransferId) {
        let entry = t.core.inner.outbox.list().remove(0);
        t.core.inner.outbox.set_state(
            &entry.id,
            OutboxState::Delivering {
                transfer: transfer.clone(),
            },
        );
    }

    fn state_of(t: &Unreachable) -> Option<OutboxState> {
        t.core.inner.outbox.list().first().map(|e| e.state.clone())
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_whose_end_was_missed_is_settled_from_history() {
        let t = Unreachable::start_as(false).await;
        let done = TransferId("done".into());
        mid_delivery(&t, &done);
        for change in [
            TransferChange::Started {
                direction: crate::transfer::Direction::Send,
                items: vec![],
                recipients: vec![],
            },
            TransferChange::Finished {
                outcome: TransferOutcome::Completed,
            },
        ] {
            t.core.inner.history.record(&TransferEvent {
                id: done.clone(),
                change,
            });
        }
        sleep(RETRY_TICK + Duration::from_secs(1)).await;
        assert_eq!(state_of(&t), None, "delivered, so not sent again");
        assert_eq!(t.platform.reads.load(Ordering::SeqCst), 0);
        t.core.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_that_vanished_without_a_trace_is_queued_again() {
        let t = Unreachable::start_as(false).await;
        mid_delivery(&t, &TransferId("gone".into()));
        sleep(RETRY_TICK + Duration::from_secs(1)).await;
        assert_eq!(state_of(&t), Some(OutboxState::Queued));
        t.core.shutdown().await;
    }

    fn item() -> SendItem {
        SendItem {
            name: "a.txt".into(),
            size: 1,
            files: None,
            source: ItemSource::Path {
                path: "C:/a.txt".into(),
            },
        }
    }

    #[test]
    fn enqueue_persists_and_cancel_removes() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new(), no_folders());
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert_eq!(
            Outbox::load(storage.clone(), EventBus::new(), no_folders()).list(),
            vec![entry.clone()]
        );
        assert_eq!(outbox.cancel(&entry.id).unwrap().state, OutboxState::Queued);
        assert!(outbox.list().is_empty());
        assert!(outbox.cancel(&entry.id).is_err());
    }

    /// A Drop folder says what the Outbox holds for it, and that it is paused.
    #[test]
    fn drop_folder_status_follows_the_outbox() {
        use crate::drop_folder::{DropFolder, DropFolderStatus};
        let storage = Arc::new(MemoryStorage::default());
        let folder = DropFolder {
            id: "f".into(),
            path: "Scans".into(),
            contact: ContactId("c".into()),
            declined: false,
            paused: false,
            status: DropFolderStatus::UpToDate,
        };
        save_json(storage.as_ref(), "drop_folders", &vec![folder]).unwrap();
        let folders = Arc::new(DropFolders::load(storage.clone(), EventBus::new()));
        let status = || folders.list()[0].status;
        let outbox = Outbox::load(storage, EventBus::new(), folders.clone());
        assert_eq!(status(), DropFolderStatus::UpToDate);

        let entry = (outbox.enqueue(
            ContactId("c".into()),
            vec![item(), item()],
            Some("f".into()),
        ))
        .unwrap();
        assert_eq!(status(), DropFolderStatus::Holding { count: 2 });
        folders.set_paused("f", true).unwrap();
        assert_eq!(status(), DropFolderStatus::Paused);
        folders.set_paused("f", false).unwrap();
        outbox.cancel(&entry.id).unwrap();
        assert_eq!(status(), DropFolderStatus::UpToDate);
    }

    /// Kept twice, a send closes once: when delivered, or when both copies ended.
    #[test]
    fn a_send_kept_twice_ends_once() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
        );
        let held = || OutboxState::Held {
            holder: ContactId("h1".into()),
            holder_name: "One".into(),
            root: "r".into(),
            copies: vec![HeldCopy {
                holder: ContactId("h2".into()),
                holder_name: "Two".into(),
            }],
        };
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert!(outbox.set_held(&entry.id, held(), None));
        // The first copy expires: the second holder keeps it.
        assert_eq!(outbox.take_held("h1", "r", "c", false), None);
        assert!(matches!(&outbox.list()[0].state,
            OutboxState::Held { holder, copies, .. } if holder.0 == "h2" && copies.is_empty()));
        assert!(outbox.take_held("h2", "r", "c", false).is_some());
        // Delivered by either: closed at once; the other's word changes nothing.
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        assert!(outbox.set_held(&entry.id, held(), None));
        assert!(outbox.take_held("h2", "r", "c", true).is_some());
        assert_eq!(outbox.take_held("h1", "r", "c", true), None);
        assert!(outbox.list().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn retries_double_from_a_minute_to_an_hour() {
        let mut backoff = Backoff::default();
        let id = OutboxId("e".into());
        assert!(
            backoff.take(&id, Instant::now(), false),
            "the first try is immediate"
        );
        for minutes in [1, 2, 4, 8, 16, 32, 60, 60] {
            let failed = Instant::now();
            backoff.failed(&id, failed);
            let ends = backoff.next_after(failed).unwrap();
            assert_eq!(ends - failed, Duration::from_secs(minutes * 60));
            sleep_until(ends - Duration::from_secs(1)).await;
            assert!(!backoff.take(&id, Instant::now(), false));
            sleep_until(ends).await;
            assert!(backoff.take(&id, Instant::now(), false));
        }
        backoff.forget(&id);
        assert!(backoff.take(&id, Instant::now(), false));
        backoff.failed(&id, Instant::now());
        backoff.retain(|_| false);
        assert!(backoff.next.is_empty(), "entries that left are pruned");
    }

    #[tokio::test(start_paused = true)]
    async fn a_return_cuts_one_wait_short_until_a_wait_runs_out() {
        let mut backoff = Backoff::default();
        let id = OutboxId("e".into());
        backoff.failed(&id, Instant::now());
        assert!(backoff.take(&id, Instant::now(), true));
        backoff.failed(&id, Instant::now());
        assert!(!backoff.take(&id, Instant::now(), true), "not every time");
        sleep_until(backoff.next_after(Instant::now()).unwrap()).await;
        assert!(backoff.take(&id, Instant::now(), false));
        backoff.failed(&id, Instant::now());
        assert!(backoff.take(&id, Instant::now(), true));
    }

    /// Two failed connections in a row make an entry holdable; any other
    /// failure, or a success, starts the count again (#162).
    #[test]
    fn failed_connections_in_a_row_make_an_entry_unreachable() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
        );
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        let t = TransferId("t".into());
        let fail = |error: CoreError| {
            outbox.set_state(
                &entry.id,
                OutboxState::Delivering {
                    transfer: t.clone(),
                },
            );
            outbox.finished(&t, &TransferOutcome::Failed { error });
        };
        fail(CoreError::network("couldn't connect to the device"));
        assert!(!outbox.unreachable(&entry.id), "one miss isn't enough");
        fail(CoreError::Busy);
        fail(CoreError::network("the device didn't answer"));
        assert!(!outbox.unreachable(&entry.id), "not in a row");
        fail(CoreError::network("the receiving device stopped"));
        assert!(outbox.unreachable(&entry.id));
        outbox.cancel(&entry.id).unwrap();
        assert!(
            lock(&outbox.misses).is_empty(),
            "entries that left are pruned"
        );
    }

    #[test]
    fn rejects_empty_sends() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
        );
        assert!(outbox.enqueue(ContactId("c".into()), vec![], None).is_err());
    }

    #[test]
    fn goes_stale_after_a_week_until_kept() {
        let outbox = Outbox::load(
            Arc::new(MemoryStorage::default()),
            EventBus::new(),
            no_folders(),
        );
        let c = ContactId("c".into());
        let entry = outbox.enqueue(c.clone(), vec![item()], None).unwrap();
        outbox
            .change(|e| {
                e[0].waiting_since_ms -= STALE_AFTER_MS;
                Ok(())
            })
            .unwrap();
        assert!(outbox.due(std::slice::from_ref(&c)).is_empty());
        assert_eq!(outbox.list()[0].state, OutboxState::Stale);
        outbox.keep(&entry.id).unwrap();
        assert_eq!(outbox.due(&[c]).len(), 1);
    }

    #[test]
    fn a_declined_or_cancelled_delivery_is_dropped_not_retried() {
        for outcome in [
            TransferOutcome::Failed { error: declined() },
            TransferOutcome::Cancelled,
        ] {
            let outbox = Outbox::load(
                Arc::new(MemoryStorage::default()),
                EventBus::new(),
                no_folders(),
            );
            let entry = outbox
                .enqueue(ContactId("c".into()), vec![item()], None)
                .unwrap();
            let t = TransferId("t".into());
            outbox.set_state(
                &entry.id,
                OutboxState::Delivering {
                    transfer: t.clone(),
                },
            );
            outbox.finished(&t, &outcome);
            assert!(outbox.list().is_empty(), "{outcome:?}");
        }
    }

    #[test]
    fn a_restart_requeues_deliveries_and_a_failure_retries() {
        let storage = Arc::new(MemoryStorage::default());
        let outbox = Outbox::load(storage.clone(), EventBus::new(), no_folders());
        let entry = outbox
            .enqueue(ContactId("c".into()), vec![item()], None)
            .unwrap();
        let t = TransferId("t".into());
        outbox.set_state(
            &entry.id,
            OutboxState::Delivering {
                transfer: t.clone(),
            },
        );
        let reloaded = Outbox::load(storage, EventBus::new(), no_folders());
        assert_eq!(reloaded.list()[0].state, OutboxState::Queued);

        let failed = TransferOutcome::Failed {
            error: CoreError::network("x"),
        };
        outbox.finished(&t, &failed);
        assert_eq!(outbox.list()[0].state, OutboxState::Queued);
        outbox.set_state(
            &entry.id,
            OutboxState::Delivering {
                transfer: t.clone(),
            },
        );
        outbox.finished(&t, &TransferOutcome::Completed);
        assert!(outbox.list().is_empty());
    }
}
