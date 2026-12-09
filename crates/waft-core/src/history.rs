//! History: finished transfers, newest first. Records itself from Transfer events.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{
    Direction, ItemSummary, Recipient, RecipientState, Route, SendItem, TransferChange,
    TransferEvent, TransferId, TransferOutcome,
};

const KEY: &str = "history";
/// Oldest entries drop off past this many.
pub(crate) const MAX_ENTRIES: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: TransferId,
    pub direction: Direction,
    pub items: Vec<ItemSummary>,
    pub recipients: Vec<Recipient>,
    /// The route that carried most bytes (the last one seen if none were
    /// counted); `None` if no route was ever seen.
    pub route: Option<Route>,
    pub outcome: TransferOutcome,
    pub started_at_ms: u64,
    pub finished_at_ms: u64,
    /// What was sent, so the row can be sent again. Empty for receives.
    #[serde(default)]
    pub sources: Vec<SendItem>,
    /// Where received items were saved (a file, or the folder for several).
    #[serde(default)]
    pub saved_to: Option<String>,
    /// The device's name when the transfer started, for a transfer with one
    /// device: names a Nearby device that has since gone, or a removed contact.
    #[serde(default)]
    pub peer_name: Option<String>,
    /// Recipients whose leg ended declined, failed or cancelled: who Send
    /// again sends to. Empty when everyone got it.
    #[serde(default)]
    pub missed: Vec<Recipient>,
    /// Who Send again goes to by default: whoever missed it, or everyone if
    /// nobody did. `Core::resend` without recipients uses it too.
    #[serde(default)]
    pub send_again_to: Vec<Recipient>,
    /// A held send whose holder said it was delivered, to a recipient too
    /// old to sign a receipt (#321): the holder's word, not the recipient's.
    #[serde(default)]
    pub unverified: bool,
    /// An unverified row's held send, so the recipient's own receipt, when
    /// it comes, can verify it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(skip)]
    pub held_root: Option<String>,
    /// A receive whose every file was already here, byte for byte: nothing
    /// was saved again, and `saved_to` is where the files already were.
    #[serde(default)]
    pub already_here: bool,
}

/// The one copy of Send again's default.
fn send_again_to(recipients: &[Recipient], missed: &[Recipient]) -> Vec<Recipient> {
    if missed.is_empty() {
        recipients.to_vec()
    } else {
        missed.to_vec()
    }
}

/// What Transfer tells History beyond its events.
#[derive(Default)]
struct Details {
    sources: Vec<SendItem>,
    saved_to: Option<String>,
    peer_name: Option<String>,
    /// The held send's root, when only its holder vouches for it.
    unverified: Option<String>,
    already_here: bool,
    /// Sends to people: each Recipient named, and the device that took it.
    taken: Vec<(Recipient, Recipient)>,
}

/// A transfer that has started but not finished.
struct Running {
    direction: Direction,
    items: Vec<ItemSummary>,
    recipients: Vec<Recipient>,
    route: Option<Route>,
    /// Per recipient: its current route and the bytes it had moved so far.
    paths: HashMap<Recipient, (Route, u64)>,
    /// Bytes carried on each route.
    carried: Vec<(Route, u64)>,
    /// Recipients whose leg ended, and whether they got it.
    ended: HashMap<Recipient, bool>,
    started_at_ms: u64,
}

impl Running {
    /// The route that carried most bytes, else the last one seen.
    fn main_route(&self) -> Option<Route> {
        self.carried
            .iter()
            .filter(|(_, bytes)| *bytes > 0)
            .max_by_key(|(_, bytes)| *bytes)
            .map(|(route, _)| *route)
            .or(self.route)
    }
}

pub(crate) struct History {
    storage: Arc<dyn Storage>,
    events: EventBus,
    entries: Mutex<Vec<HistoryEntry>>,
    running: Mutex<HashMap<TransferId, Running>>,
    details: Mutex<HashMap<TransferId, Details>>,
}

impl History {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        let mut entries: Vec<HistoryEntry> = load_json(storage.as_ref(), KEY);
        for e in &mut entries {
            // Rows from before Send again's default was reported.
            e.send_again_to = send_again_to(&e.recipients, &e.missed);
            // Rows from before a held send's expiry was typed.
            if e.outcome == TransferOutcome::Expired && e.route == Some(Route::Held) {
                e.outcome = TransferOutcome::HeldExpired;
            }
            // Rows from before a "no" was typed: the sender's side ended `Failed`.
            if e.outcome
                == (TransferOutcome::Failed {
                    error: CoreError::invalid("the recipient declined"),
                })
            {
                e.outcome = TransferOutcome::Declined;
            }
        }
        Self {
            storage,
            events,
            entries: Mutex::new(entries),
            running: Mutex::new(HashMap::new()),
            details: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn list(&self) -> Vec<HistoryEntry> {
        lock(&self.entries).clone()
    }

    pub(crate) fn get(&self, id: &TransferId) -> Option<HistoryEntry> {
        lock(&self.entries).iter().find(|e| &e.id == id).cloned()
    }

    pub(crate) fn remember_sources(&self, id: &TransferId, sources: Vec<SendItem>) {
        lock(&self.details).entry(id.clone()).or_default().sources = sources;
    }

    /// What a running send was made from; empty for a receive.
    pub(crate) fn sources(&self, id: &TransferId) -> Vec<SendItem> {
        (lock(&self.details).get(id)).map_or_else(Vec::new, |d| d.sources.clone())
    }

    /// Leaves a running transfer out of History; its `Finished` adds nothing.
    pub(crate) fn forget(&self, id: &TransferId) {
        lock(&self.running).remove(id);
        lock(&self.details).remove(id);
    }

    pub(crate) fn remember_saved(&self, id: &TransferId, saved_to: Option<String>) {
        lock(&self.details).entry(id.clone()).or_default().saved_to = saved_to;
    }

    /// A held send's delivery rests on its holder's word only (#321).
    pub(crate) fn mark_unverified(&self, id: &TransferId, root: &str) {
        lock(&self.details)
            .entry(id.clone())
            .or_default()
            .unverified = Some(root.to_owned());
    }

    /// The recipient's own receipt for the held send at `root` arrived: a row
    /// that rested on its holder's word now says delivered (#443).
    pub(crate) fn verify(&self, root: &str) {
        let mut entries = lock(&self.entries);
        let Some(row) = (entries.iter_mut()).find(|e| e.held_root.as_deref() == Some(root)) else {
            return;
        };
        row.unverified = false;
        row.held_root = None;
        let _ = save_json(self.storage.as_ref(), KEY, &*entries);
        let snapshot = entries.clone();
        drop(entries);
        self.events.emit(CoreEvent::History(snapshot));
    }

    /// Every file of this receive was already here (see [`HistoryEntry::already_here`]).
    pub(crate) fn mark_already_here(&self, id: &TransferId) {
        lock(&self.details)
            .entry(id.clone())
            .or_default()
            .already_here = true;
    }

    pub(crate) fn remember_peer_name(&self, id: &TransferId, name: String) {
        lock(&self.details).entry(id.clone()).or_default().peer_name = Some(name);
    }

    /// A send to `named`'s person was answered on `by` (#309): its row names
    /// that device.
    pub(crate) fn taken(
        &self,
        id: &TransferId,
        named: Recipient,
        by: Recipient,
        name: Option<String>,
    ) {
        let alone = lock(&self.running)
            .get(id)
            .is_some_and(|r| r.recipients.len() == 1);
        let mut details = lock(&self.details);
        let details = details.entry(id.clone()).or_default();
        details.taken.push((named, by));
        if alone && name.is_some() {
            details.peer_name = name;
        }
    }

    pub(crate) fn clear(&self) -> Result<()> {
        let mut entries = lock(&self.entries);
        save_json(self.storage.as_ref(), KEY, &Vec::<HistoryEntry>::new())?;
        entries.clear();
        drop(entries);
        self.events.emit(CoreEvent::History(Vec::new()));
        Ok(())
    }

    /// Folds one transfer event into History. Only `Finished` adds an entry.
    pub(crate) fn record(&self, event: &TransferEvent) {
        let mut running = lock(&self.running);
        match &event.change {
            TransferChange::Started {
                direction,
                items,
                recipients,
            } => {
                running.insert(
                    event.id.clone(),
                    Running {
                        direction: *direction,
                        items: items.clone(),
                        recipients: recipients.clone(),
                        route: None,
                        paths: HashMap::new(),
                        carried: Vec::new(),
                        ended: HashMap::new(),
                        started_at_ms: now_ms(),
                    },
                );
            }
            TransferChange::Route { recipient, route } => {
                if let Some(r) = running.get_mut(&event.id) {
                    r.route = Some(*route);
                    r.paths.entry(recipient.clone()).or_insert((*route, 0)).0 = *route;
                }
            }
            TransferChange::Progress {
                recipient, done, ..
            } => {
                let Some(r) = running.get_mut(&event.id) else {
                    return;
                };
                let Some((route, seen)) = r.paths.get_mut(recipient) else {
                    return;
                };
                let moved = done.saturating_sub(*seen);
                *seen = (*seen).max(*done);
                let route = *route;
                match r.carried.iter_mut().find(|(k, _)| *k == route) {
                    Some((_, bytes)) => *bytes += moved,
                    None => r.carried.push((route, moved)),
                }
            }
            TransferChange::Finished { outcome } => {
                let Some(mut r) = running.remove(&event.id) else {
                    return;
                };
                drop(running);
                let route = r.main_route();
                let details = lock(&self.details).remove(&event.id).unwrap_or_default();
                // A leg with no end was cancelled, or queued in the Outbox,
                // which delivers it: only a cancelled send missed those.
                let cancelled = !matches!(outcome, TransferOutcome::Completed);
                for (named, by) in &details.taken {
                    for to in &mut r.recipients {
                        if to == named {
                            *to = by.clone();
                        }
                    }
                    if let Some(got) = r.ended.remove(named) {
                        r.ended.insert(by.clone(), got);
                    }
                }
                let missed = match r.direction {
                    Direction::Receive => Vec::new(),
                    Direction::Send => (r.recipients.iter())
                        .filter(|to| r.ended.get(*to).map_or(cancelled, |got| !got))
                        .cloned()
                        .collect(),
                };
                self.push(HistoryEntry {
                    send_again_to: send_again_to(&r.recipients, &missed),
                    id: event.id.clone(),
                    direction: r.direction,
                    items: r.items,
                    recipients: r.recipients,
                    route,
                    outcome: outcome.clone(),
                    started_at_ms: r.started_at_ms,
                    finished_at_ms: now_ms(),
                    sources: details.sources,
                    saved_to: details.saved_to,
                    peer_name: details.peer_name,
                    missed,
                    unverified: details.unverified.is_some(),
                    held_root: details.unverified,
                    already_here: details.already_here,
                });
            }
            TransferChange::Recipient { recipient, state } => {
                let got = match state {
                    RecipientState::Done => true,
                    RecipientState::Declined | RecipientState::Failed { .. } => false,
                    _ => return,
                };
                if let Some(r) = running.get_mut(&event.id) {
                    r.ended.insert(recipient.clone(), got);
                }
            }
            TransferChange::LinkReady { .. } | TransferChange::WormholeCodeReady { .. } => {}
        }
    }

    /// Adds a row on top, replacing an earlier row of the same transfer (a
    /// cancelled send that turned out delivered).
    fn push(&self, entry: HistoryEntry) {
        let mut entries = lock(&self.entries);
        entries.retain(|e| e.id != entry.id);
        entries.insert(0, entry);
        entries.truncate(MAX_ENTRIES);
        // shortcut: a failed write keeps the entry in memory only; it is lost on
        // restart. Surface it once the core has a diagnostics event.
        let _ = save_json(self.storage.as_ref(), KEY, &*entries);
        let snapshot = entries.clone();
        drop(entries);
        self.events.emit(CoreEvent::History(snapshot));
    }
}

/// How far ahead of this clock a peer's time stamp may be.
const PEER_AHEAD_MS: u64 = 60 * 60 * 1000;

/// A time stamp a peer sent for a change, capped near this clock: newest-wins
/// merges would otherwise let one set far ahead on purpose win forever (#346).
pub(crate) fn peer_ms(at_ms: u64) -> u64 {
    at_ms.min(now_ms().saturating_add(PEER_AHEAD_MS))
}

pub(crate) fn now_ms() -> u64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CoreError;
    use crate::platform::MemoryStorage;

    fn history() -> (History, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        (History::load(storage.clone(), EventBus::new()), storage)
    }

    fn event(id: &str, change: TransferChange) -> TransferEvent {
        TransferEvent {
            id: TransferId(id.into()),
            change,
        }
    }

    fn started(id: &str) -> TransferEvent {
        event(
            id,
            TransferChange::Started {
                direction: Direction::Receive,
                items: vec![ItemSummary {
                    name: "photo.jpg".into(),
                    size: 10,
                    text: None,
                }],
                recipients: vec![Recipient::Link],
            },
        )
    }

    fn finished(id: &str, outcome: TransferOutcome) -> TransferEvent {
        event(id, TransferChange::Finished { outcome })
    }

    fn route(id: &str, route: Route) -> TransferEvent {
        event(
            id,
            TransferChange::Route {
                recipient: Recipient::Link,
                route,
            },
        )
    }

    fn progress(id: &str, done: u64) -> TransferEvent {
        event(
            id,
            TransferChange::Progress {
                recipient: Recipient::Link,
                done,
                total: 10,
            },
        )
    }

    #[test]
    fn records_a_finished_transfer_with_the_route_that_carried_most_bytes() {
        let (h, _) = history();
        h.record(&started("a"));
        h.record(&route("a", Route::Relay));
        h.record(&progress("a", 7));
        h.record(&route("a", Route::Direct));
        h.record(&progress("a", 10));
        assert!(h.list().is_empty(), "nothing is recorded until it finishes");
        h.record(&finished("a", TransferOutcome::Completed));

        let entries = h.list();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].route, Some(Route::Relay));
        assert_eq!(entries[0].items[0].name, "photo.jpg");
        assert!(entries[0].finished_at_ms >= entries[0].started_at_ms);
    }

    #[test]
    fn without_bytes_the_last_route_is_recorded() {
        let (h, _) = history();
        h.record(&started("a"));
        h.record(&route("a", Route::Relay));
        h.record(&route("a", Route::Local));
        h.record(&finished("a", TransferOutcome::Completed));
        assert_eq!(h.list()[0].route, Some(Route::Local));
    }

    #[test]
    fn records_failures_newest_first() {
        let (h, _) = history();
        h.record(&started("a"));
        h.record(&started("b"));
        h.record(&finished("a", TransferOutcome::Completed));
        let error = CoreError::Network {
            reason: "gone".into(),
        };
        h.record(&finished("b", TransferOutcome::Failed { error }));
        let ids: Vec<_> = h.list().into_iter().map(|e| e.id.0).collect();
        assert_eq!(ids, ["b", "a"]);
    }

    #[test]
    fn ignores_finish_without_start() {
        let (h, _) = history();
        h.record(&finished("ghost", TransferOutcome::Completed));
        assert!(h.list().is_empty());
    }

    #[test]
    fn persists_and_clears() {
        let (h, storage) = history();
        h.record(&started("a"));
        h.record(&finished("a", TransferOutcome::Cancelled));
        let reloaded = History::load(storage.clone(), EventBus::new());
        assert_eq!(reloaded.list(), h.list());

        let events = EventBus::new();
        let mut rx = events.subscribe();
        let reloaded = History::load(storage.clone(), events);
        reloaded.clear().unwrap();
        assert!(reloaded.list().is_empty());
        assert_eq!(rx.try_recv().unwrap(), CoreEvent::History(vec![]));
        assert!(History::load(storage, EventBus::new()).list().is_empty());
    }

    #[test]
    fn keeps_at_most_max_entries() {
        let (h, _) = history();
        for i in 0..MAX_ENTRIES + 3 {
            let id = i.to_string();
            h.record(&started(&id));
            h.record(&finished(&id, TransferOutcome::Completed));
        }
        let entries = h.list();
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries[0].id.0, (MAX_ENTRIES + 2).to_string());
    }

    #[test]
    fn an_old_decline_row_loads_as_declined() {
        let (h, storage) = history();
        h.record(&started("no"));
        let old = TransferOutcome::Failed {
            error: CoreError::invalid("the recipient declined"),
        };
        h.record(&finished("no", old));
        h.record(&started("broke"));
        let broke = TransferOutcome::Failed {
            error: CoreError::network("gone"),
        };
        h.record(&finished("broke", broke.clone()));

        let again = History::load(storage, EventBus::new());
        let outcome = |id: &str| again.get(&TransferId(id.into())).unwrap().outcome;
        assert_eq!(outcome("no"), TransferOutcome::Declined);
        assert_eq!(outcome("broke"), broke);
    }

    #[test]
    fn an_old_held_expiry_row_loads_as_held_expired() {
        let (h, storage) = history();
        for (id, route) in [("held", Route::Held), ("link", Route::Relay)] {
            h.record(&started(id));
            h.record(&self::route(id, route));
            h.record(&finished(id, TransferOutcome::Expired));
        }
        let again = History::load(storage, EventBus::new());
        let outcome = |id: &str| again.get(&TransferId(id.into())).unwrap().outcome;
        assert_eq!(outcome("held"), TransferOutcome::HeldExpired);
        assert_eq!(outcome("link"), TransferOutcome::Expired);
    }

    #[test]
    fn send_again_goes_to_whoever_missed_it_else_everyone() {
        let (h, _) = history();
        let send = |id: &str, to: &[Recipient]| {
            h.record(&event(
                id,
                TransferChange::Started {
                    direction: Direction::Send,
                    items: Vec::new(),
                    recipients: to.to_vec(),
                },
            ));
        };
        let (sam, ana) = (
            Recipient::Contact {
                id: crate::contacts::ContactId("sam".into()),
            },
            Recipient::Contact {
                id: crate::contacts::ContactId("ana".into()),
            },
        );
        let state = |id: &str, to: &Recipient, state| {
            event(
                id,
                TransferChange::Recipient {
                    recipient: to.clone(),
                    state,
                },
            )
        };
        let both = [sam.clone(), ana.clone()];

        send("one", &both);
        h.record(&state("one", &sam, RecipientState::Done));
        h.record(&state("one", &ana, RecipientState::Declined));
        h.record(&finished("one", TransferOutcome::Completed));
        send("all", &both);
        for to in &both {
            h.record(&state("all", to, RecipientState::Done));
        }
        h.record(&finished("all", TransferOutcome::Completed));

        let to = |id: &str| h.get(&TransferId(id.into())).unwrap().send_again_to;
        assert_eq!(to("one"), std::slice::from_ref(&ana));
        assert_eq!(to("all"), both);
    }
}
