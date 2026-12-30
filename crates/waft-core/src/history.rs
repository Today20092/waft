//! History: finished transfers, newest first. Records itself from Transfer events.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::nearby::is_localsend;
use crate::notify::SendAction;
use crate::outbox::{OutboxEntry, OutboxId, OutboxState};
use crate::platform::{Storage, load_json_or, lock, save_json};
use crate::transfer::delivery::SentDelivery;
use crate::transfer::retry::{Attempt, Claimed, Left};
use crate::transfer::{
    Delivery, Direction, ItemSummary, Recipient, RecipientResult, RecipientState, Retries, Route,
    SendItem, TransferChange, TransferEvent, TransferId, TransferOutcome, recipient_key, result,
};

const KEY: &str = "history";
const SENDING: &str = "sending";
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
    /// What each recipient got, keyed by `recipient_key`; one still waiting
    /// in the Outbox is followed to its end. Empty on rows from before this
    /// was kept: their `outcome` is all that is known.
    #[serde(default)]
    pub results: BTreeMap<String, RecipientResult>,
    /// Recipients the Outbox took over, and the entry each waits in, whose
    /// state names the holder. Once one has ended, the id of the row that
    /// recorded its end.
    #[serde(default)]
    pub queued: Vec<(Recipient, OutboxId)>,
    /// What to ask a recipient whose last reply was lost (#589).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(skip)]
    pub delivery: Option<SentDelivery>,
    /// It ended badly or unconfirmed for someone, and the user has neither
    /// sent it again nor dismissed it. False on rows from before this was kept.
    #[serde(default)]
    pub needs_attention: bool,
    /// Who Retry failed goes to, and the further attempts so far (#593).
    #[serde(default)]
    pub retries: Retries,
    /// What is left to do for each recipient, by `recipient_key`: nothing for
    /// one who has it, nor while another attempt for them runs.
    /// The one rule for every screen and for a notification's button.
    #[serde(default)]
    pub next: BTreeMap<String, SendAction>,
    /// Every id this row is the one that counts for (`History::origin`): its
    /// own unless it was an attempt at another send, its further attempts',
    /// and the Outbox entries its recipients waited in. Each id is on one row.
    #[serde(default)]
    pub stands_for: Vec<TransferId>,
}

/// Whether `to`'s `result` is worth the user's look: something went wrong,
/// rather than someone having chosen it. An unused link running out is calm.
fn wants_attention(to: &Recipient, result: &RecipientResult) -> bool {
    match result.delivery {
        Delivery::Partial
        | Delivery::Unconfirmed
        | Delivery::NoAnswer
        | Delivery::Failed
        | Delivery::Removed => true,
        Delivery::Expired => matches!(to, Recipient::Contact { .. }),
        _ => false,
    }
}

impl HistoryEntry {
    /// Whose result says it missed them, and Send again's default, after
    /// `results` changed.
    fn settle(&mut self) {
        if !self.results.values().any(RecipientResult::unconfirmed)
            && let Some(sent) = &mut self.delivery
        {
            sent.offered.clear();
        }
        let is = |to: &&Recipient, test: fn(Delivery) -> bool| {
            (self.results.get(&recipient_key(to))).is_some_and(|r| test(r.delivery))
        };
        let on_its_way = |d| matches!(d, Delivery::Pending | Delivery::Queued | Delivery::Held);
        if self.direction == Direction::Send {
            self.missed = (self.recipients.iter())
                .filter(|to| is(to, Delivery::missed))
                .cloned()
                .collect();
        }
        let settled: Vec<_> = (self.recipients.iter())
            .filter(|to| !is(to, on_its_way))
            .cloned()
            .collect();
        self.send_again_to = send_again_to(&settled, &self.missed);
        self.retries.to = self.retry_to();
        self.next = self.next_steps();
        // One being tried again is dealt with, until that ends.
        self.needs_attention &= (self.recipients.iter())
            .filter(|to| !self.retries.running.contains(to))
            .any(|to| {
                (self.results.get(&recipient_key(to))).is_some_and(|r| wants_attention(to, r))
            });
    }

    /// Who Retry failed may go to, the same for every screen and notification:
    /// whoever it certainly failed for. One that may have arrived is checked
    /// first, a "no" or a cancel is kept, and an app that can't tell what it
    /// has already is sent to again only one by one, on purpose.
    fn retry_to(&self) -> Vec<Recipient> {
        if self.direction != Direction::Send || self.sources.is_empty() {
            return Vec::new();
        }
        let expired = TransferOutcome::Failed {
            error: CoreError::LinkExpired,
        };
        let may = |to: &&Recipient| {
            let key = recipient_key(to);
            let asks = match to {
                Recipient::Link | Recipient::Wormhole => false,
                Recipient::Nearby { device_id } => !is_localsend(device_id),
                Recipient::Request { .. } => self.outcome != expired,
                Recipient::Contact { .. } => true,
            };
            let failed = (self.results.get(&key)).is_some_and(|r| match r.delivery {
                Delivery::Failed | Delivery::Expired | Delivery::Removed => true,
                Delivery::Partial => {
                    // PeerDrop offers the whole delivery again, and the receiver skips what it has.
                    r.items.is_some_and(|i| i.unconfirmed == 0 && i.failed > 0)
                }
                _ => false,
            });
            asks && failed && !self.retries.running.contains(to)
        };
        self.recipients.iter().filter(may).cloned().collect()
    }

    /// What is left to do for each recipient (`next`), after `retries.to`
    /// and `missed`: try again what certainly failed, else ask a device that
    /// may have it (#589), else send everything again, on purpose.
    fn next_steps(&self) -> BTreeMap<String, SendAction> {
        if self.direction != Direction::Send {
            return BTreeMap::new();
        }
        let step = |to: &Recipient| {
            let key = recipient_key(to);
            let step = if self.retries.running.contains(to) {
                return None;
            } else if self.retries.to.contains(to) {
                SendAction::RetryFailed
            } else if (self.results.get(&key)).is_some_and(|r| r.unconfirmed()) {
                SendAction::Check
            } else if !self.sources.is_empty() && self.missed.contains(to) {
                SendAction::SendAgain
            } else {
                return None;
            };
            Some((key, step))
        };
        self.recipients.iter().filter_map(step).collect()
    }

    /// What a notification about this send can do with one tap.
    pub(crate) fn action(&self) -> Option<SendAction> {
        let any = |step| self.next.values().any(|next| *next == step);
        if any(SendAction::RetryFailed) {
            return Some(SendAction::RetryFailed);
        }
        if any(SendAction::Check) {
            return Some(SendAction::Check);
        }
        let [to] = &self.recipients[..] else {
            return None;
        };
        let key = recipient_key(to);
        // A part may be saved twice, which a notification has no room to say.
        let localsend = matches!(to, Recipient::Nearby { device_id } if is_localsend(device_id));
        let partial = (self.results.get(&key)).is_some_and(|r| r.delivery == Delivery::Partial);
        (self.next.get(&key) == Some(&SendAction::SendAgain) && !partial && !localsend)
            .then_some(SendAction::SendAgain)
    }

    /// Another attempt for `to` starts, with only its failed items if `part`.
    fn attempt(&mut self, to: &Recipient, part: bool) {
        let key = recipient_key(to);
        let attempt = Attempt {
            was: (self.results.get(&key).cloned()).unwrap_or(Delivery::Failed.into()),
            left: self.retries.left.get(&key).cloned(),
            part,
            queued: false,
            ended: None,
        };
        self.retries.attempts.insert(key, attempt);
        self.retries.running.push(to.clone());
        // What its attempts are known by, on a row from before that was kept.
        self.delivery.get_or_insert_with(|| SentDelivery {
            replacements: Default::default(),
            id: self.id.0.clone(),
            root: String::new(),
            files: 0,
            offered: Vec::new(),
        });
    }

    /// The attempt for `to` came to nothing: they stand as before it.
    fn release(&mut self, to: &Recipient) {
        self.retries.running.retain(|r| r != to);
        self.retries.attempts.remove(&recipient_key(to));
        self.needs_attention = true;
        self.settle();
    }

    /// `end`, another send's row, records how an attempt at this one ended, or
    /// learned more about it. `taken`: each Recipient named, and the device of
    /// theirs that answered; `None` for later word on an attempt that had
    /// ended, which isn't the one running now.
    fn fold(&mut self, end: &HistoryEntry, taken: Option<&[(Recipient, Recipient)]>) -> bool {
        let of = |d: &Option<SentDelivery>| d.as_ref().map(|d| d.id.clone());
        if self.id == end.id || end.delivery.is_none() || of(&self.delivery) != of(&end.delivery) {
            return false;
        }
        let mut changed = false;
        for by in &end.recipients {
            let by_key = recipient_key(by);
            let Some(got) = end.results.get(&by_key) else {
                continue;
            };
            let ended = (end.id.clone(), by.clone());
            // Told before, or the attempt still running that this one is.
            let known = (self.recipients.iter()).find(|to| {
                (self.retries.attempts.get(&recipient_key(to)))
                    .is_some_and(|a| a.ended.as_ref() == Some(&ended))
            });
            let running = || {
                let to = (taken?.iter().find(|(_, b)| b == by)).map_or(by, |(named, _)| named);
                Some(to).filter(|to| self.retries.running.contains(to))
            };
            let Some(to) = known.or_else(running).cloned() else {
                continue;
            };
            if !self.retries.rows.contains(&end.id) {
                self.retries.rows.push(end.id.clone());
                changed = true;
            }
            // Its end comes from the Outbox.
            if matches!(
                got.delivery,
                Delivery::Pending | Delivery::Queued | Delivery::Held
            ) {
                continue;
            }
            let key = recipient_key(&to);
            let Some(attempt) = self.retries.attempts.get_mut(&key) else {
                continue;
            };
            attempt.ended = Some(ended);
            let (result, left) = attempt.result(got, end.retries.left.get(&by_key));
            match left {
                Some(left) => self.retries.left.insert(key.clone(), left),
                None => self.retries.left.remove(&key),
            };
            self.retries.running.retain(|r| *r != to);
            self.needs_attention |= wants_attention(&to, &result);
            self.results.insert(key, result);
            changed = true;
        }
        if changed {
            self.settle_outcome();
            self.settle();
        }
        changed
    }

    fn settle_outcome(&mut self) {
        if self.results.values().all(|r| r.delivery.arrived()) {
            self.outcome = TransferOutcome::Completed;
        } else if self
            .results
            .values()
            .all(|r| r.delivery == Delivery::Declined)
        {
            self.outcome = TransferOutcome::Declined;
        } else if self
            .results
            .values()
            .all(|r| r.delivery == Delivery::NoAnswer)
        {
            self.outcome = TransferOutcome::Failed {
                error: CoreError::NoAnswer,
            };
        }
    }

    /// Outbox entry `id` stands at `result`. True if that changed this row.
    fn queued_is(&mut self, id: &OutboxId, result: &RecipientResult) -> bool {
        let mut changed = false;
        for (to, entry) in &self.queued {
            if entry == id {
                let was = self.results.insert(recipient_key(to), result.clone());
                if was.as_ref() != Some(result) {
                    changed = true;
                    // New trouble, even on a row already dismissed.
                    self.needs_attention |= wants_attention(to, result);
                }
            }
        }
        if changed {
            self.settle_outcome();
            self.settle();
        }
        changed
    }
}

/// Follows `row`'s attempts in the Outbox: one that left it with no end
/// recorded was discarded, or ended with a restart.
fn attempts_queued(row: &mut HistoryEntry, outbox: &[OutboxEntry]) -> bool {
    let Some(delivery) = row.delivery.as_ref().map(|d| d.id.clone()) else {
        return false;
    };
    let mut gone = Vec::new();
    for to in &row.retries.running {
        // One waiting beside a direct offer isn't the attempt: the offer is.
        let waits = (outbox.iter()).any(|e| {
            matches!(to, Recipient::Contact { id } if *id == e.contact)
                && e.alongside.is_none()
                && e.delivery() == delivery
        });
        match row.retries.attempts.get_mut(&recipient_key(to)) {
            Some(attempt) if waits => attempt.queued = true,
            Some(attempt) if !attempt.queued => {}
            _ => gone.push(to.clone()),
        }
    }
    gone.iter().for_each(|to| row.release(to));
    !gone.is_empty()
}

/// Where the row that counts for `id` is (see [`History::origin`]).
pub(crate) fn origin_of(entries: &[HistoryEntry], id: &TransferId) -> Option<usize> {
    let retried = |id| entries.iter().position(|e| e.retries.rows.contains(id));
    let queued =
        || (entries.iter()).position(|e| e.id != *id && e.queued.iter().any(|(_, q)| q.0 == id.0));
    let own = || entries.iter().position(|e| e.id == *id);
    retried(id)
        .or_else(|| queued().map(|i| retried(&entries[i].id).unwrap_or(i)))
        .or_else(own)
}

/// [`origin_of`] for every id of `entries`, read once: asking about each row
/// in turn would read the whole list each time.
pub(crate) struct Origins<'a> {
    /// The first row with the id among its attempts' rows.
    retried: HashMap<&'a str, usize>,
    /// The first other row with a recipient queued under the id.
    queued: HashMap<&'a str, usize>,
    /// The first row with the id.
    own: HashMap<&'a str, usize>,
    /// Each row's id, to follow a queued one to the row that retried it.
    ids: Vec<&'a str>,
}

impl<'a> Origins<'a> {
    pub(crate) fn new(entries: &'a [HistoryEntry]) -> Self {
        let mut origins = Self {
            retried: HashMap::new(),
            queued: HashMap::new(),
            own: HashMap::new(),
            ids: Vec::with_capacity(entries.len()),
        };
        for (i, e) in entries.iter().enumerate() {
            origins.ids.push(&e.id.0);
            origins.own.entry(&e.id.0).or_insert(i);
            for row in &e.retries.rows {
                origins.retried.entry(&row.0).or_insert(i);
            }
            for (_, entry) in e.queued.iter().filter(|(_, q)| q.0 != e.id.0) {
                origins.queued.entry(&entry.0).or_insert(i);
            }
        }
        origins
    }

    /// Where the row that counts for `id` is.
    pub(crate) fn of(&self, id: &str) -> Option<usize> {
        let retried = |id| self.retried.get(id).copied();
        retried(id)
            .or_else(|| (self.queued.get(id)).map(|&i| retried(self.ids[i]).unwrap_or(i)))
            .or_else(|| self.own.get(id).copied())
    }

    /// Whether a row has `id` for its own.
    pub(crate) fn has(&self, id: &str) -> bool {
        self.own.contains_key(id)
    }
}

/// Says on each row which ids it counts for (`stands_for`), so a screen
/// handed any of them finds the row without knowing how attempts fold.
fn stand(entries: &mut [HistoryEntry]) {
    let mut ids = vec![Vec::new(); entries.len()];
    let origins = Origins::new(entries);
    for e in entries.iter() {
        let queued = e.queued.iter().map(|(_, q)| TransferId(q.0.clone()));
        for id in (e.retries.rows.iter().cloned())
            .chain(queued)
            .chain([e.id.clone()])
        {
            if let Some(i) = origins.of(&id.0)
                && !ids[i].contains(&id)
            {
                ids[i].push(id);
            }
        }
    }
    drop(origins);
    for (e, ids) in entries.iter_mut().zip(ids) {
        e.stands_for = ids;
    }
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
#[derive(Default, Clone)]
struct Details {
    /// Only a direct send needs recovery. The Outbox owns its own attempts.
    direct: bool,
    sources: Vec<SendItem>,
    saved_to: Option<String>,
    peer_name: Option<String>,
    /// The held send's root, when only its holder vouches for it.
    unverified: Option<String>,
    already_here: bool,
    /// Who can say only that their device has the files, not that it saved them.
    received_only: Vec<Recipient>,
    /// Sends to people: each Recipient named, and the device that took it.
    taken: Vec<(Recipient, Recipient)>,
    delivery: Option<SentDelivery>,
    /// What failed for a recipient, where it can go alone.
    left: Vec<(Recipient, Left)>,
}

/// A transfer that has started but not finished.
#[derive(Clone)]
struct Running {
    cleared: bool,
    direction: Direction,
    items: Vec<ItemSummary>,
    recipients: Vec<Recipient>,
    route: Option<Route>,
    /// Per recipient: its current route and the bytes it had moved so far.
    paths: HashMap<Recipient, (Route, u64)>,
    /// Bytes carried on each route.
    carried: Vec<(Route, u64)>,
    /// Each recipient's last state.
    states: HashMap<Recipient, RecipientState>,
    started_at_ms: u64,
}

/// The row a restart would leave, including the mapping needed to fold a retry.
#[derive(Clone, Serialize, Deserialize)]
struct SendEnd {
    row: HistoryEntry,
    taken: Vec<(Recipient, Recipient)>,
}

impl Running {
    /// Without a final event, only the recipients who answered are certain.
    fn end(
        mut self,
        id: &TransferId,
        mut details: Details,
        outcome: Option<&TransferOutcome>,
    ) -> SendEnd {
        let route = self.main_route();
        for (named, by) in &details.taken {
            for to in self.recipients.iter_mut().chain(&mut details.received_only) {
                if to == named {
                    *to = by.clone();
                }
            }
            if let Some(state) = self.states.remove(named) {
                self.states.insert(by.clone(), state);
            }
            for (to, _) in details.left.iter_mut().filter(|(to, _)| to == named) {
                *to = by.clone();
            }
        }
        let word = match (details.already_here, &details.unverified) {
            (true, _) => Some(Delivery::AlreadyHere),
            (_, Some(_)) => Some(Delivery::HolderSays),
            _ => None,
        };
        let results = (self.recipients.iter())
            .map(|to| {
                let got = result(self.direction, to, self.states.get(to), outcome);
                let got = match word {
                    _ if got.delivery == Delivery::Pending => Delivery::Unconfirmed.into(),
                    Some(word) if got.delivery == Delivery::Delivered => word.into(),
                    None if got.delivery == Delivery::Delivered
                        && details.received_only.contains(to) =>
                    {
                        Delivery::Received.into()
                    }
                    _ => got,
                };
                (recipient_key(to), got)
            })
            .collect();
        let queued = (self.states.into_iter())
            .filter_map(|(to, state)| match state {
                RecipientState::Queued { entry } => Some((to, entry)),
                _ => None,
            })
            .collect();
        let left = (details.left.into_iter())
            .map(|(to, left)| (recipient_key(&to), left))
            .collect();
        let mut entry = HistoryEntry {
            id: id.clone(),
            direction: self.direction,
            items: self.items,
            recipients: self.recipients,
            route,
            outcome: outcome.cloned().unwrap_or(TransferOutcome::Failed {
                error: CoreError::Unconfirmed,
            }),
            started_at_ms: self.started_at_ms,
            finished_at_ms: now_ms(),
            sources: details.sources,
            saved_to: details.saved_to,
            peer_name: details.peer_name,
            missed: Vec::new(),
            send_again_to: Vec::new(),
            next: BTreeMap::new(),
            stands_for: Vec::new(),
            results,
            queued,
            unverified: details.unverified.is_some(),
            held_root: details.unverified,
            already_here: details.already_here,
            delivery: details.delivery,
            // `settle` clears it when nothing went wrong.
            needs_attention: true,
            retries: Retries {
                left,
                ..Retries::default()
            },
        };
        if outcome.is_none() {
            entry.settle_outcome();
        }
        entry.settle();

        SendEnd {
            row: entry,
            taken: details.taken,
        }
    }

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

/// One write keeps retry claims, finished rows and unfinished offers together.
#[derive(Default, Serialize, Deserialize)]
struct Document {
    entries: Vec<HistoryEntry>,
    sending: Vec<SendEnd>,
    // A decline still owed to the Outbox survives Clear without keeping any
    // History row, file name or contact. Forget it once the entry is gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    declined: Vec<OutboxId>,
    // A queued try has one recipient. A standby follows just its own leg.
    #[serde(skip)]
    waiting: Vec<(TransferId, Option<crate::ContactId>, OutboxId)>,
    #[serde(skip)]
    not_saved: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Current(Document),
    Legacy(Vec<HistoryEntry>),
}

/// A malformed row should cost only that row. The normal typed read avoids
/// building a second JSON tree unless the document needs repair.
fn valid_rows<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Vec<T> {
    let serde_json::Value::Array(rows) = value else {
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|row| serde_json::from_value(row).ok())
        .collect()
}

fn salvage(raw: &str) -> Option<Stored> {
    let value = serde_json::from_str(raw).ok()?;
    Some(match value {
        serde_json::Value::Object(mut fields) => Stored::Current(Document {
            entries: valid_rows(fields.remove("entries").unwrap_or_default()),
            sending: valid_rows(fields.remove("sending").unwrap_or_default()),
            declined: valid_rows(fields.remove("declined").unwrap_or_default()),
            ..Default::default()
        }),
        rows => Stored::Legacy(valid_rows(rows)),
    })
}

pub(crate) struct History {
    storage: Arc<dyn Storage>,
    events: EventBus,
    document: Mutex<Document>,
    running: Mutex<HashMap<TransferId, Running>>,
    details: Mutex<HashMap<TransferId, Details>>,
}

impl History {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        // A current document supersedes the old key even if its cleanup failed.
        let stored = load_json_or(storage.as_ref(), KEY, salvage);
        let (mut doc, legacy) = match stored.unwrap_or_else(|| Stored::Legacy(Vec::new())) {
            Stored::Current(doc) => (doc, false),
            Stored::Legacy(entries) => {
                let sending = load_json_or(storage.as_ref(), SENDING, |raw| {
                    valid_rows(serde_json::from_str(raw).unwrap_or_default())
                });
                (
                    Document {
                        entries,
                        sending,
                        ..Default::default()
                    },
                    true,
                )
            }
        };
        if !doc.sending.is_empty() {
            doc.sending.sort_by_key(|end| end.row.started_at_ms);
            for end in doc.sending.drain(..) {
                if !doc.entries.iter().any(|e| e.id == end.row.id) {
                    Self::insert(&mut doc.entries, end.row, &end.taken);
                }
            }
            // On failure the old document is still recoverable. The next
            // successful write includes these rows too.
            if let Err(e) = save_json(storage.as_ref(), KEY, &doc) {
                doc.not_saved = true;
                log::warn!("could not save recovered History: {e}");
            } else if legacy && let Err(e) = save_json(storage.as_ref(), SENDING, &doc.sending) {
                log::warn!("could not clear legacy sends: {e}");
            }
        }
        for e in &mut doc.entries {
            // Browser File handles belong to the previous page.
            if e.sources
                .iter()
                .any(|item| matches!(item.source, crate::ItemSource::Browser { .. }))
            {
                e.sources.clear();
            }
            // Rows from before Send again's default was reported.
            if e.results.is_empty() {
                e.send_again_to = send_again_to(&e.recipients, &e.missed);
            }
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
            e.retries.to = e.retry_to();
            e.next = e.next_steps();
            // The restart ended every attempt but those the Outbox has: it
            // says which when it loads.
            for attempt in e.retries.attempts.values_mut() {
                attempt.queued = true;
            }
        }
        stand(&mut doc.entries);
        Self {
            storage,
            events,
            document: Mutex::new(doc),
            running: Mutex::new(HashMap::new()),
            details: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn diagnostics(&self) -> crate::Diagnostics {
        let doc = lock(&self.document);
        let mut diagnostics = crate::diagnostics::derive(&doc.entries);
        diagnostics.history_not_saved = doc.not_saved;
        diagnostics
    }

    pub(crate) fn list(&self) -> Vec<HistoryEntry> {
        lock(&self.document).entries.clone()
    }

    /// When `id` ended; now, if its row is gone.
    pub(crate) fn ended_at(&self, id: &TransferId) -> u64 {
        self.get(id).map_or_else(now_ms, |row| row.finished_at_ms)
    }

    pub(crate) fn get(&self, id: &TransferId) -> Option<HistoryEntry> {
        lock(&self.document)
            .entries
            .iter()
            .find(|e| &e.id == id)
            .cloned()
    }

    #[cfg(test)]
    pub(crate) fn edit(&self, id: &TransferId, edit: impl FnOnce(&mut HistoryEntry)) {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        edit(entries.iter_mut().find(|e| &e.id == id).unwrap());
        self.changed(doc);
    }

    /// Save before the first offer, then only when the answer could change.
    pub(crate) fn track_send(&self, id: &TransferId) {
        let running = lock(&self.running);
        lock(&self.details).entry(id.clone()).or_default().direct = true;
        self.save_send(id, &running);
    }

    // The running lock orders these writes with Finished and forget. Change
    // only this send so a later offer cannot restore a cleared recovery copy.
    fn save_send(&self, id: &TransferId, running: &HashMap<TransferId, Running>) {
        if running.get(id).is_some_and(|r| r.cleared) {
            return;
        }
        let end = running.get(id).and_then(|r| {
            let details = lock(&self.details).get(id)?.clone();
            Some(r.clone().end(id, details, None))
        });
        let mut doc = lock(&self.document);
        doc.sending.retain(|end| end.row.id != *id);
        if let Some(end) = end {
            doc.sending.insert(0, end);
            // Never forget an active offer to make room for a newer one.
            if doc.sending.len() > MAX_ENTRIES
                && let Some((i, _)) = doc
                    .sending
                    .iter()
                    .enumerate()
                    .filter(|(_, end)| !running.contains_key(&end.row.id))
                    .min_by_key(|(_, end)| end.row.started_at_ms)
            {
                doc.sending.remove(i);
            }
        }
        self.persist(&mut doc);
    }

    pub(crate) fn remember_sources(&self, id: &TransferId, sources: Vec<SendItem>) {
        lock(&self.details).entry(id.clone()).or_default().sources = sources;
    }

    pub(crate) fn remember_delivery(&self, id: &TransferId, delivery: SentDelivery) {
        lock(&self.details).entry(id.clone()).or_default().delivery = Some(delivery);
    }

    /// Which bytes a send went out with, known only now.
    pub(crate) fn remember_root(&self, id: &TransferId, root: String) {
        self.update_delivery(id, |sent| {
            sent.root = root;
            true
        });
    }

    /// The files in this offer. A retry may offer fewer.
    pub(crate) fn remember_files(&self, id: &TransferId, offered: Vec<(String, u32)>) {
        self.update_delivery(id, |sent| {
            if offered.len() <= sent.files {
                return false;
            }
            sent.files = offered.len();
            sent.offered = offered;
            true
        });
    }

    /// Save the id this peer will actually be offered before sending again.
    pub(crate) fn replace_delivery(&self, id: &TransferId, peer: String, delivery: String) {
        self.update_delivery(id, |sent| {
            sent.replacements.insert(peer, delivery);
            true
        });
    }

    fn update_delivery(&self, id: &TransferId, update: impl FnOnce(&mut SentDelivery) -> bool) {
        let running = lock(&self.running);
        let mut details = lock(&self.details);
        if let Some(d) = details.get_mut(id)
            && d.delivery.as_mut().is_some_and(update)
            && d.direct
        {
            drop(details);
            self.save_send(id, &running);
        }
    }

    /// The delivery a running send is an attempt at.
    pub(crate) fn delivery(&self, id: &TransferId) -> Option<String> {
        let details = lock(&self.details);
        Some(details.get(id)?.delivery.as_ref()?.id.clone())
    }

    /// The row that counts for `id`: that of the send it was another attempt
    /// at, or whose recipient waited in the Outbox under it; else its own.
    pub(crate) fn origin(&self, id: &TransferId) -> Option<HistoryEntry> {
        let doc = lock(&self.document);
        let entries = &doc.entries;
        origin_of(entries, id).map(|i| entries[i].clone())
    }

    /// Starts an attempt for everyone of `to` (by default, everyone) the send
    /// `id` failed for, and returns them with the items each misses, if not
    /// all. Told and changed under one lock, so two taps, or two screens,
    /// never both start one.
    pub(crate) fn claim_failed(
        &self,
        id: &TransferId,
        to: Option<&[Recipient]>,
    ) -> Result<(HistoryEntry, Claimed)> {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let row = origin_of(entries, id).ok_or_else(|| CoreError::not_found("history entry"))?;
        let row = &mut entries[row];
        let claimed: Vec<_> = (row.retries.to.iter())
            .filter(|r| to.is_none_or(|to| to.contains(r)))
            .map(|r| (r.clone(), row.retries.left.get(&recipient_key(r)).cloned()))
            .collect();
        for (to, left) in &claimed {
            row.attempt(to, left.is_some());
        }
        row.settle();
        let row = row.clone();
        if !claimed.is_empty() {
            self.changed(doc);
        }
        Ok((row, claimed))
    }

    /// Starts an attempt at all of the send `id` for each of `to`; fails if
    /// one is under way for any of them.
    pub(crate) fn claim(&self, id: &TransferId, to: &[Recipient]) -> Result<()> {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let row = origin_of(entries, id).ok_or_else(|| CoreError::not_found("history entry"))?;
        let row = &mut entries[row];
        if to.iter().any(|to| row.retries.running.contains(to)) {
            return Err(CoreError::invalid("it is already being sent again"));
        }
        for to in to {
            if row.recipients.contains(to) {
                row.attempt(to, false);
            }
        }
        row.settle();
        self.changed(doc);
        Ok(())
    }

    /// An attempt for each of `to` couldn't start: they can be tried again.
    pub(crate) fn release(&self, id: &TransferId, to: &[Recipient]) {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        if let Some(row) = origin_of(entries, id) {
            to.iter().for_each(|to| entries[row].release(to));
            self.changed(doc);
        }
    }

    /// The send to ask `to`'s device about: `id`, or the last attempt at it if
    /// that is the one whose end is unknown.
    pub(crate) fn unconfirmed(
        &self,
        id: &TransferId,
        to: &Recipient,
    ) -> Option<(HistoryEntry, Recipient)> {
        // Both rows under one lock: `confirm` settles them together (#827).
        let doc = lock(&self.document);
        let get = |id: &TransferId| doc.entries.iter().find(|e| e.id == *id).cloned();
        let row = get(id)?;
        let attempt = (row.retries.attempts.get(&recipient_key(to)))
            .and_then(|a| a.ended.clone())
            .and_then(|(id, by)| Some((get(&id)?, by)));
        let unknown = |(row, to): &(HistoryEntry, Recipient)| {
            (row.results.get(&recipient_key(to))).is_some_and(|r| r.unconfirmed())
        };
        (attempt.filter(unknown)).or_else(|| Some((row, to.clone())).filter(unknown))
    }

    /// `to`'s device said how an unconfirmed send ended: the row says so now.
    /// `None` if it already knew.
    pub(crate) fn confirm(
        &self,
        id: &TransferId,
        to: &Recipient,
        got: RecipientResult,
        left: Option<Left>,
    ) -> Option<()> {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let row = entries.iter_mut().find(|e| e.id == *id)?;
        let key = recipient_key(to);
        let was = row.results.get_mut(&key)?;
        if !was.unconfirmed() {
            return None;
        }
        *was = got.clone();
        // An attempt under way set out from not knowing: its end can't undo this.
        if let Some(attempt) = row.retries.attempts.get_mut(&key) {
            attempt.was = got;
            attempt.left = left.clone();
        }
        if let Some(left) = left {
            row.retries.left.insert(key, left);
        }
        row.settle_outcome();
        row.settle();
        let row = row.clone();
        entries.iter_mut().for_each(|e| {
            e.fold(&row, None);
        });
        self.changed(doc);
        Some(())
    }

    /// What a running send was made from; empty for a receive.
    pub(crate) fn sources(&self, id: &TransferId) -> Vec<SendItem> {
        (lock(&self.details).get(id)).map_or_else(Vec::new, |d| d.sources.clone())
    }

    /// Leaves a running transfer out of History; its `Finished` adds nothing.
    pub(crate) fn forget(&self, id: &TransferId) {
        let mut running = lock(&self.running);
        running.remove(id);
        let removed = lock(&self.details).remove(id);
        if removed.is_some_and(|d| d.direct) {
            self.save_send(id, &running);
        }
    }

    pub(crate) fn remember_saved(&self, id: &TransferId, saved_to: Option<String>) {
        lock(&self.details).entry(id.clone()).or_default().saved_to = saved_to;
    }

    /// `to` has the files once it is done, but nothing confirms a save: its
    /// browser was asked for a download (#586).
    pub(crate) fn mark_received_only(&self, id: &TransferId, to: Recipient) {
        let mut details = lock(&self.details);
        details
            .entry(id.clone())
            .or_default()
            .received_only
            .push(to);
    }

    /// Lowers `results` of running transfer `id` to what
    /// [`mark_received_only`](Self::mark_received_only) allows.
    pub(crate) fn claim_received_only(
        &self,
        id: &TransferId,
        results: &mut BTreeMap<String, RecipientResult>,
    ) {
        let details = lock(&self.details);
        for to in details.get(id).into_iter().flat_map(|d| &d.received_only) {
            if let Some(got) = results.get_mut(&recipient_key(to))
                && got.delivery == Delivery::Delivered
            {
                *got = Delivery::Received.into();
            }
        }
    }

    /// A held send's delivery rests on its holder's word only (#321).
    pub(crate) fn mark_unverified(&self, id: &TransferId, root: &str) {
        lock(&self.details)
            .entry(id.clone())
            .or_default()
            .unverified = Some(root.to_owned());
    }

    /// The recipient's own receipt for the held send at `root` arrived: a row
    /// that rested on its holder's word now says delivered (#443). Returns it.
    pub(crate) fn verify(&self, root: &str, got: Delivery) -> Option<TransferId> {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let row = (entries.iter_mut()).find(|e| e.held_root.as_deref() == Some(root))?;
        let id = row.id.clone();
        row.unverified = false;
        row.held_root = None;
        for r in row.results.values_mut() {
            *r = got.into();
        }
        // The row's id is its Outbox entry's: the send it came from knows too.
        let entry = OutboxId(id.0.clone());
        let row = entries.iter().find(|e| e.id == id).cloned();
        for e in entries.iter_mut() {
            e.queued_is(&entry, &got.into());
            if let Some(row) = &row {
                e.fold(row, None);
            }
        }
        self.changed(doc);
        Some(id)
    }

    fn persist(&self, doc: &mut Document) {
        // Each change writes the entire document, including any earlier failed write.
        let result = save_json(self.storage.as_ref(), KEY, doc);
        doc.not_saved = result.is_err();
        if let Err(e) = result {
            log::warn!("could not save History: {e}");
        }
    }

    /// Saves and shows the rows as they are now.
    fn changed(&self, mut doc: std::sync::MutexGuard<'_, Document>) {
        stand(&mut doc.entries);
        self.persist(&mut doc);
        let snapshot = doc.entries.clone();
        drop(doc);
        self.events.emit(CoreEvent::History(snapshot));
    }

    /// How many items a running transfer offered.
    pub(crate) fn offered(&self, id: &TransferId) -> usize {
        lock(&self.running).get(id).map_or(0, |r| r.items.len())
    }

    /// The recipient event may be the last write before a restart.
    fn declined(&self, id: &TransferId, who: &crate::ContactId) {
        let mut doc = lock(&self.document);
        let Document {
            waiting,
            declined,
            sending,
            entries,
            ..
        } = &mut *doc;
        let before = declined.len();
        for (transfer, contact, entry) in waiting {
            if transfer == id
                && contact.as_ref().is_none_or(|c| c == who)
                && !declined.contains(entry)
            {
                // Save the answer and its marker together. A queued try
                // can end before it has a row of its own.
                declined.push(entry.clone());
                if contact.is_none() {
                    for row in &mut *entries {
                        row.queued_is(entry, &Delivery::Declined.into());
                    }
                }
            }
        }
        if before != declined.len() {
            if let Some(end) = sending.iter_mut().find(|e| e.row.id == *id) {
                let key = recipient_key(&Recipient::Contact { id: who.clone() });
                end.row.results.insert(key, Delivery::Declined.into());
                end.row.settle_outcome();
                end.row.settle();
            }
            self.persist(&mut doc);
        }
    }

    /// A saved answer outranks recovery, including rows saved by versions
    /// before we kept declines separately for the Outbox.
    pub(crate) fn outbox_outcome(
        &self,
        entry: &OutboxEntry,
        id: &TransferId,
    ) -> Option<TransferOutcome> {
        let doc = lock(&self.document);
        if doc.declined.contains(&entry.id) {
            return Some(TransferOutcome::Declined);
        }
        let row = doc.entries.iter().find(|row| row.id == *id)?;
        if entry.alongside.is_some() {
            let to = Recipient::Contact {
                id: entry.contact.clone(),
            };
            if let Some(result) = row.results.get(&recipient_key(&to)) {
                return match result.delivery {
                    Delivery::Declined => Some(TransferOutcome::Declined),
                    Delivery::NoAnswer => Some(TransferOutcome::Failed {
                        error: CoreError::NoAnswer,
                    }),
                    Delivery::Cancelled => Some(TransferOutcome::Cancelled),
                    d if d.arrived() => Some(TransferOutcome::Completed),
                    _ => None,
                };
            }
        }
        Some(row.outcome.clone())
    }

    /// A standby copy takes over an unanswered offer on restart. Its eventual
    /// row belongs to this send, just like a recipient queued while offline.
    pub(crate) fn recover_alongside(&self, id: &TransferId, entry: &OutboxEntry) {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let by = Recipient::Contact {
            id: entry.contact.clone(),
        };
        let mut changed = false;
        for row in entries {
            // The retry and the visible send both follow the copy. Match
            // only the latest attempt, since an older one may still answer.
            let to = if row.id == *id {
                Some(&by)
            } else {
                row.recipients.iter().find(|to| {
                    row.retries
                        .attempts
                        .get(&recipient_key(to))
                        .and_then(|a| a.ended.as_ref())
                        .is_some_and(|(attempt, peer)| attempt == id && peer == &by)
                })
            };
            if let Some(to) = to
                && row
                    .results
                    .get(&recipient_key(to))
                    .is_some_and(|r| r.delivery == Delivery::Unconfirmed)
            {
                row.queued.retain(|(who, _)| who != to);
                row.queued.push((to.clone(), entry.id.clone()));
                changed |= row.queued_is(&entry.id, &Delivery::Queued.into());
            }
        }
        if changed {
            self.changed(doc);
        }
    }

    /// The Outbox is now `outbox`: rows whose recipients wait there say
    /// whether each is queued or held. One that left with no end recorded was
    /// discarded.
    pub(crate) fn outbox_changed(&self, outbox: &[OutboxEntry]) {
        let mut doc = lock(&self.document);
        doc.waiting = outbox
            .iter()
            .filter_map(|e| {
                if let OutboxState::Delivering { transfer } = &e.state {
                    Some((transfer.clone(), None, e.id.clone()))
                } else {
                    Some((e.alongside.clone()?, Some(e.contact.clone()), e.id.clone()))
                }
            })
            .collect();
        let before = doc.declined.len();
        doc.declined.retain(|id| outbox.iter().any(|e| e.id == *id));
        let pruned = before != doc.declined.len();
        let entries = &mut doc.entries;
        let mut changed = false;
        for e in entries.iter_mut() {
            for (to, id) in e.queued.clone() {
                let was = e.results.get(&recipient_key(&to)).map(|r| r.delivery);
                if !matches!(was, Some(Delivery::Queued | Delivery::Held)) {
                    continue;
                }
                let now = match outbox.iter().find(|entry| entry.id == id) {
                    None => Delivery::Cancelled,
                    Some(entry) => match entry.state {
                        OutboxState::Held { .. } => Delivery::Held,
                        _ => Delivery::Queued,
                    },
                };
                changed |= e.queued_is(&id, &now.into());
            }
            changed |= attempts_queued(e, outbox);
        }
        if changed {
            self.changed(doc);
        } else if pruned {
            self.persist(&mut doc);
        }
    }

    /// Outbox entry `entry` was delivered, or given up on, by `transfer`: the
    /// row of the send it came from gets the same result.
    pub(crate) fn outbox_ended(&self, entry: &OutboxEntry, transfer: &TransferId) {
        let id = &entry.id;
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let Some(ended) = entries.iter().find(|e| e.id == *transfer).cloned() else {
            return;
        };
        let (Some(result), Some(by)) = (ended.results.values().next(), ended.recipients.first())
        else {
            return;
        };
        let named = Recipient::Contact {
            id: entry.contact.clone(),
        };
        let taken = [(named, by.clone())];
        let mut changed = false;
        for e in entries.iter_mut() {
            changed |= e.fold(&ended, Some(&taken));
            changed |= e.queued_is(id, result);
            // The end's own row, so the two can show as one.
            for (_, entry) in e.queued.iter_mut().filter(|(_, entry)| entry == id) {
                *entry = OutboxId(transfer.0.clone());
                changed = true;
            }
        }
        if changed {
            self.changed(doc);
        }
    }

    /// The user dealt with this row: sent it again, or dismissed it.
    pub(crate) fn dismiss(&self, id: &TransferId) {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let row = (entries.iter_mut()).find(|e| e.id == *id && e.needs_attention);
        if let Some(row) = row {
            row.needs_attention = false;
            self.changed(doc);
        }
    }

    /// Removes the send or receive `id`, with the rows of its further attempts:
    /// alone, one of those would show in its place. What still runs or waits
    /// goes on, and gets a row of its own when it ends. Returns every id the
    /// row stood for.
    pub(crate) fn remove(&self, id: &TransferId) -> Vec<TransferId> {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let Some(row) = origin_of(entries, id) else {
            return Vec::new();
        };
        let gone = entries.remove(row).stands_for;
        entries.retain(|e| !gone.contains(&e.id));
        self.changed(doc);
        gone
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
        let running = lock(&self.running);
        let alone = running.get(id).is_some_and(|r| r.recipients.len() == 1);
        let mut guard = lock(&self.details);
        let details = guard.entry(id.clone()).or_default();
        details.taken.push((named, by));
        if alone && name.is_some() {
            details.peer_name = name;
        }
        if details.direct {
            drop(guard);
            self.save_send(id, &running);
        }
    }

    pub(crate) fn clear(&self) -> Result<()> {
        let mut running = lock(&self.running);
        let mut doc = lock(&self.document);
        let empty = Document {
            declined: doc.declined.clone(),
            waiting: doc.waiting.clone(),
            ..Default::default()
        };
        save_json(self.storage.as_ref(), KEY, &empty)?;
        *doc = empty;
        for r in running
            .values_mut()
            .filter(|r| r.direction == Direction::Send)
        {
            r.cleared = true;
        }
        drop(doc);
        drop(running);
        self.events.emit(CoreEvent::History(Vec::new()));
        Ok(())
    }

    /// Folds one transfer event into History. Only `Finished` adds an entry.
    /// If the user cleared the row, return its final results for the live screen.
    pub(crate) fn record(
        &self,
        event: &TransferEvent,
    ) -> Option<BTreeMap<String, RecipientResult>> {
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
                        cleared: false,
                        direction: *direction,
                        items: items.clone(),
                        recipients: recipients.clone(),
                        route: None,
                        paths: HashMap::new(),
                        carried: Vec::new(),
                        states: HashMap::new(),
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
                let r = running.get_mut(&event.id)?;
                let (route, seen) = r.paths.get_mut(recipient)?;
                let moved = done.saturating_sub(*seen);
                *seen = (*seen).max(*done);
                let route = *route;
                match r.carried.iter_mut().find(|(k, _)| *k == route) {
                    Some((_, bytes)) => *bytes += moved,
                    None => r.carried.push((route, moved)),
                }
            }
            TransferChange::Finished { outcome } => {
                let r = running.remove(&event.id)?;
                let details = lock(&self.details).remove(&event.id).unwrap_or_default();
                let cleared = r.cleared;
                let direct = details.direct;
                let end = r.end(&event.id, details, Some(outcome));
                if cleared {
                    return Some(end.row.results);
                }
                // `running` is held until here, so a recipient queued
                // meanwhile finds the transfer running or its row.
                let mut doc = lock(&self.document);
                if direct {
                    doc.sending.retain(|end| end.row.id != event.id);
                }
                Self::insert(&mut doc.entries, end.row, &end.taken);
                self.changed(doc);
            }
            TransferChange::Recipient { recipient, state } => {
                if let Some(r) = running.get_mut(&event.id) {
                    if let (Recipient::Contact { id }, RecipientState::Declined) =
                        (recipient, state)
                    {
                        self.declined(&event.id, id);
                    }
                    let queued = matches!(state, RecipientState::Queued { .. });
                    if queued && !r.recipients.contains(recipient) {
                        r.recipients.push(recipient.clone());
                    }
                    r.states.insert(recipient.clone(), state.clone());
                    if !matches!(
                        state,
                        RecipientState::Waiting
                            | RecipientState::Connecting
                            | RecipientState::Transferring
                    ) && lock(&self.details).get(&event.id).is_some_and(|d| d.direct)
                    {
                        self.save_send(&event.id, &running);
                    }
                } else if let RecipientState::Queued { entry } = state {
                    self.add_queued(&event.id, recipient, entry);
                }
            }
            TransferChange::LinkReady { .. }
            | TransferChange::WormholeCodeReady { .. }
            | TransferChange::Cancelling => {}
        }
        None
    }

    /// A recipient queued beside a send that has already ended.
    fn add_queued(&self, id: &TransferId, to: &Recipient, entry: &OutboxId) {
        let mut doc = lock(&self.document);
        let entries = &mut doc.entries;
        let Some(row) = entries.iter_mut().find(|e| e.id == *id) else {
            return;
        };
        if !row.recipients.contains(to) {
            row.recipients.push(to.clone());
        }
        row.queued.push((to.clone(), entry.clone()));
        row.results
            .insert(recipient_key(to), Delivery::Queued.into());
        row.settle();
        self.changed(doc);
    }

    /// Adds a row on top, replacing an earlier row of the same transfer (a
    /// cancelled send that turned out delivered). A row under an Outbox
    /// entry's id is that entry's end, which the send it came from shows too.
    /// `taken`: each Recipient named, and the device that answered for it.
    fn insert(
        entries: &mut Vec<HistoryEntry>,
        mut entry: HistoryEntry,
        taken: &[(Recipient, Recipient)],
    ) {
        entries.retain(|e| e.id != entry.id);
        for e in entries.iter_mut() {
            if e.fold(&entry, Some(taken)) {
                // The row it was another attempt at asks for attention instead.
                entry.needs_attention = false;
            }
        }
        if let Some(result) = entry.results.values().next() {
            let ended = OutboxId(entry.id.0.clone());
            for e in entries.iter_mut() {
                e.queued_is(&ended, result);
            }
        }
        // The parent carries the attention flag for this attempt. Keep it
        // even if it was the oldest row when the retry started.
        if entries.len() >= MAX_ENTRIES {
            let victim = entries
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, e)| {
                    !e.retries.rows.contains(&entry.id) && e.retries.running.is_empty()
                })
                .min_by_key(|(_, e)| e.started_at_ms)
                .map(|(i, _)| i);
            if let Some(i) = victim {
                let old = entries.remove(i);
                // A later insertion can age out the parent before its retry.
                // Return attention only to its latest unresolved attempts.
                if old.needs_attention {
                    for attempt in old.retries.attempts.values() {
                        if let Some((id, by)) = &attempt.ended
                            && let Some(row) = entries.iter_mut().find(|r| r.id == *id)
                            && row
                                .results
                                .get(&recipient_key(by))
                                .is_some_and(|r| wants_attention(by, r))
                        {
                            row.needs_attention = true;
                        }
                    }
                }
            }
        }
        entries.insert(0, entry);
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

/// `rows` renamed `r0`, `r1`… and tied together every way rows fold: attempts
/// with rows of their own, recipients queued under an Outbox entry (`o5`…),
/// under another row, under a row that is itself an attempt, and under the
/// row's own id; some still being tried again, some needing attention.
#[cfg(test)]
pub(crate) fn tangled(mut rows: Vec<HistoryEntry>) -> Vec<HistoryEntry> {
    let id = |i: usize| TransferId(format!("r{i}"));
    for (i, row) in rows.iter_mut().enumerate() {
        row.id = id(i);
        let last = row.recipients.last().cloned().unwrap();
        row.retries = Retries::default();
        if i % 7 == 1 {
            row.retries.rows = vec![id(i + 1)];
        }
        if i % 14 == 1 {
            row.retries.rows.push(id(i + 2));
        }
        if i % 11 == 0 {
            row.retries.running = vec![row.recipients[0].clone()];
        }
        row.queued = match i {
            _ if i % 50 == 25 => vec![(last, OutboxId(format!("r{i}")))],
            _ if i % 20 == 10 => vec![(last, OutboxId(format!("r{}", i + 3)))],
            _ if i % 5 == 0 => vec![(last, OutboxId(format!("o{i}")))],
            _ => Vec::new(),
        };
        row.needs_attention = i % 3 == 0;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CoreError;
    use crate::platform::{MemoryStorage, load_json};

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

    fn entry(id: &str, state: OutboxState) -> OutboxEntry {
        OutboxEntry {
            id: OutboxId(id.into()),
            contact: crate::ContactId("c".into()),
            items: vec![],
            state,
            created_at_ms: 0,
            waiting_since_ms: 0,
            note: None,
            drop_folder: None,
            alongside: None,
            wake: Default::default(),
            files_gone: false,
            not_saved: false,
            past_roots: Vec::new(),
            maybe_held: Vec::new(),
            delivery: None,
            unsure: None,
            uncounted: true,
        }
    }

    /// A row follows its queued recipient to held, then to a final end that a
    /// later Outbox list never takes back (#584).
    #[test]
    fn a_queued_recipients_result_follows_its_outbox_entry() {
        let to = |id: &str| Recipient::Contact {
            id: crate::ContactId(id.into()),
        };
        let (h, storage) = history();
        h.record(&event(
            "a",
            TransferChange::Started {
                direction: Direction::Send,
                items: vec![],
                recipients: vec![to("now")],
            },
        ));
        let state = |id: &str, state| {
            let recipient = to(id);
            h.record(&event("a", TransferChange::Recipient { recipient, state }));
        };
        let queued = |id: &str| RecipientState::Queued {
            entry: OutboxId(id.into()),
        };
        state("now", RecipientState::Done);
        state("early", queued("1"));
        h.record(&finished("a", TransferOutcome::Completed));
        state("late", queued("2"));
        let is = |h: &History, expected: [Delivery; 3]| {
            let row = h.list().remove(0);
            let got =
                ["now", "early", "late"].map(|id| row.results[&recipient_key(&to(id))].delivery);
            assert_eq!(got, expected);
        };
        use Delivery::{Cancelled, Delivered, Held, Queued};
        is(&h, [Delivered, Queued, Queued]);
        assert_eq!(
            h.list()[0].send_again_to,
            vec![to("now")],
            "the rest may still arrive"
        );

        let held = || OutboxState::Held {
            holder: crate::ContactId("pc".into()),
            holder_name: "PC".into(),
            root: String::new(),
            copies: vec![],
        };
        let lists = [entry("1", held()), entry("2", OutboxState::Queued)];
        h.outbox_changed(&lists);
        is(&h, [Delivered, Held, Queued]);
        // The holder delivered "1", recorded under its entry's id.
        h.record(&started("1"));
        h.record(&finished("1", TransferOutcome::Completed));
        let last = || h.get(&TransferId("a".into())).unwrap();
        assert_eq!(
            last().results[&recipient_key(&to("early"))].delivery,
            Delivered
        );
        h.outbox_changed(&lists);
        assert_eq!(
            last().results[&recipient_key(&to("early"))].delivery,
            Delivered
        );
        // "2" was discarded.
        h.outbox_changed(&[]);
        assert_eq!(
            last().results[&recipient_key(&to("late"))].delivery,
            Cancelled
        );
        assert_eq!(last().missed, vec![to("late")]);
        let reloaded = History::load(storage, EventBus::new());
        assert_eq!(reloaded.get(&TransferId("a".into())), Some(last()));
    }

    /// Trouble asks for attention until it is dismissed, which a restart keeps;
    /// only another recipient's trouble brings the row back (#592).
    #[test]
    fn a_row_needs_attention_until_dismissed() {
        let to = |id: &str| Recipient::Contact {
            id: crate::ContactId(id.into()),
        };
        let (h, storage) = history();
        let needs = |h: &History, id: &str| h.get(&TransferId(id.into())).unwrap().needs_attention;
        let failed = || TransferOutcome::Failed {
            error: CoreError::network("gone"),
        };
        let send = |id: &str, outcome| {
            let mut start = started(id);
            if let TransferChange::Started {
                direction,
                recipients,
                ..
            } = &mut start.change
            {
                *direction = Direction::Send;
                *recipients = vec![to("sam")];
            }
            h.record(&start);
            h.record(&finished(id, outcome));
        };
        for (id, outcome, expected) in [
            ("ok", TransferOutcome::Completed, false),
            ("no", TransferOutcome::Declined, false),
            ("stopped", TransferOutcome::Cancelled, false),
            ("late", TransferOutcome::HeldExpired, true),
            ("gone", TransferOutcome::HeldRemoved, true),
            ("bad", failed(), true),
        ] {
            send(id, outcome);
            assert_eq!(needs(&h, id), expected, "{id}");
        }
        // Nobody used the link: nothing went wrong.
        h.record(&started("link"));
        h.record(&finished("link", TransferOutcome::Expired));
        assert!(!needs(&h, "link"));

        let queued = |who: &str, entry: &str| {
            let state = RecipientState::Queued {
                entry: OutboxId(entry.into()),
            };
            h.record(&event(
                "bad",
                TransferChange::Recipient {
                    recipient: to(who),
                    state,
                },
            ));
        };
        queued("ana", "1");
        queued("lee", "2");
        h.dismiss(&TransferId("bad".into()));
        let h2 = History::load(storage, EventBus::new());
        assert!(!needs(&h2, "bad"), "kept over a restart");
        // Ana's copy arrives: no reason to bring the row back.
        send("t1", TransferOutcome::Completed);
        h.outbox_ended(&entry("1", OutboxState::Queued), &TransferId("t1".into()));
        assert!(!needs(&h, "bad"));
        // Lee's fails: that is news.
        send("t2", failed());
        h.outbox_ended(&entry("2", OutboxState::Queued), &TransferId("t2".into()));
        assert!(needs(&h, "bad"));
        // Each names the row that recorded its end.
        let ends: Vec<_> = (h.get(&TransferId("bad".into())).unwrap().queued)
            .into_iter()
            .map(|(_, id)| id.0)
            .collect();
        assert_eq!(ends, ["t1", "t2"]);
    }

    fn sending(h: &History, id: &str, delivery: &str, ends: &[(&str, RecipientState)]) {
        let to = |id: &str| Recipient::Contact {
            id: crate::ContactId(id.into()),
        };
        let change = TransferChange::Started {
            direction: Direction::Send,
            items: vec![],
            recipients: ends.iter().map(|(who, _)| to(who)).collect(),
        };
        h.record(&event(id, change));
        let source = SendItem {
            name: "a.txt".into(),
            size: 1,
            files: None,
            source: crate::ItemSource::Text { text: "a".into() },
        };
        h.remember_sources(&TransferId(id.into()), vec![source]);
        let delivery = SentDelivery {
            replacements: Default::default(),
            id: delivery.into(),
            root: "r".into(),
            files: 0,
            offered: Vec::new(),
        };
        h.remember_delivery(&TransferId(id.into()), delivery);
        h.track_send(&TransferId(id.into()));
        for (who, state) in ends {
            let change = TransferChange::Recipient {
                recipient: to(who),
                state: state.clone(),
            };
            h.record(&event(id, change));
        }
    }

    fn sent(h: &History, id: &str, delivery: &str, ends: &[(&str, RecipientState)]) {
        sending(h, id, delivery, ends);
        h.record(&finished(id, TransferOutcome::Completed));
    }

    #[test]
    fn interrupted_sender_second_standby_supersedes_the_first() {
        let (h, storage) = history();
        sent(&h, "s", "s", &[("c", failed())]);
        let id = TransferId("s".into());
        let mut h = Arc::new(h);
        for (retry, copy) in [("retry1", "copy1"), ("retry2", "copy2")] {
            assert_eq!(h.claim_failed(&id, None).unwrap().1.len(), 1);
            sending(&h, retry, "s", &[("c", RecipientState::Waiting)]);
            let mut held = entry(
                copy,
                OutboxState::Held {
                    holder: crate::ContactId("pc".into()),
                    holder_name: "PC".into(),
                    root: "root".into(),
                    copies: vec![],
                },
            );
            held.alongside = Some(TransferId(retry.into()));
            save_json(storage.as_ref(), "outbox", &[held]).unwrap();
            h = Arc::new(History::load(storage.clone(), EventBus::new()));
            let folders = crate::drop_folder::DropFolders::load(storage.clone(), EventBus::new());
            let _outbox = crate::outbox::Outbox::load(
                storage.clone(),
                EventBus::new(),
                Arc::new(folders),
                h.clone(),
            );
            let row = h.get(&id).unwrap();
            assert_eq!(
                row.results.values().next().unwrap().delivery,
                Delivery::Held
            );
            assert_eq!(row.action(), None);
            assert_eq!(row.queued.len(), 1);
            sent(&h, copy, copy, &[("c", failed())]);
        }
    }

    #[test]
    fn interrupted_sender_clear_ignores_later_events_of_the_same_send() {
        let (h, storage) = history();
        sending(
            &h,
            "s",
            "s",
            &[
                ("c", RecipientState::Waiting),
                ("other", RecipientState::Waiting),
            ],
        );
        h.clear().unwrap();
        let empty = || {
            assert!(
                History::load(Arc::new(storage.snapshot()), EventBus::new())
                    .list()
                    .is_empty()
            )
        };
        h.remember_files(&TransferId("s".into()), vec![("file".into(), 0)]);
        empty();
        h.record(&event(
            "s",
            TransferChange::Recipient {
                recipient: Recipient::Contact {
                    id: crate::ContactId("c".into()),
                },
                state: RecipientState::Done,
            },
        ));
        empty();
        h.record(&finished("s", TransferOutcome::Completed));
        empty();
    }

    #[test]
    fn interrupted_sender_drops_file_ids_after_last_confirmation() {
        let (h, storage) = history();
        sending(
            &h,
            "s",
            "s",
            &[
                ("c", RecipientState::Waiting),
                ("other", RecipientState::Waiting),
            ],
        );
        let id = TransferId("s".into());
        h.remember_files(&id, vec![("file".into(), 0)]);
        let h = History::load(storage.clone(), EventBus::new());
        let to = h.get(&id).unwrap().recipients;
        h.confirm(&id, &to[0], got_whole(), None).unwrap();
        assert_eq!(h.get(&id).unwrap().delivery.unwrap().offered.len(), 1);
        h.confirm(&id, &to[1], got_whole(), None).unwrap();
        let h = History::load(storage, EventBus::new());
        assert!(h.get(&id).unwrap().delivery.unwrap().offered.is_empty());
    }

    #[test]
    fn interrupted_sender_reports_failed_writes_until_the_next_save() {
        let storage = Arc::new(Fault::default());
        let h = History::load(storage.clone(), EventBus::new());
        storage.fail_once();
        sending(&h, "s", "s", &[("c", RecipientState::Waiting)]);
        let status = || serde_json::to_value(h.diagnostics()).unwrap()["historyNotSaved"].clone();
        assert_eq!(status(), true);
        h.remember_files(&TransferId("s".into()), vec![("file".into(), 0)]);
        assert_eq!(status(), false);
        assert_eq!(History::load(storage, EventBus::new()).list().len(), 1);
    }

    #[test]
    fn interrupted_sender_keeps_the_oldest_retry_parent() {
        let (h, storage) = history();
        sent(&h, "s", "s", &[("c", failed())]);
        let id = TransferId("s".into());
        let mut filler = h.get(&id).unwrap();
        {
            let mut doc = lock(&h.document);
            for n in 1..MAX_ENTRIES {
                filler.id = TransferId(n.to_string());
                filler.started_at_ms += 1;
                doc.entries.insert(0, filler.clone());
            }
        }
        h.claim_failed(&id, None).unwrap();
        sending(&h, "retry", "s", &[("c", RecipientState::Waiting)]);
        let h = History::load(storage, EventBus::new());
        let row = h.origin(&TransferId("retry".into())).unwrap();
        assert!(row.needs_attention);
        assert_eq!(row.id, id);
        assert_eq!(h.list().len(), MAX_ENTRIES);
        // Once the parent ages out, the attempt itself must ask for attention.
        sent(&h, "later", "later", &[("other", RecipientState::Done)]);
        assert!(
            h.origin(&TransferId("retry".into()))
                .unwrap()
                .needs_attention
        );
    }

    #[test]
    fn interrupted_sender_cap_protects_active_and_evicts_by_start_time() {
        let (h, storage) = history();
        sending(&h, "active", "active", &[("c", RecipientState::Waiting)]);
        {
            let mut doc = lock(&h.document);
            let mut seed = doc.sending[0].clone();
            for n in 1..MAX_ENTRIES {
                seed.row.id = TransferId(n.to_string());
                seed.row.started_at_ms = n as u64;
                doc.sending.insert(0, seed.clone());
            }
            doc.sending.swap(0, MAX_ENTRIES - 2);
        }
        sending(&h, "new", "new", &[("c", RecipientState::Waiting)]);
        let doc: Document = load_json(storage.as_ref(), KEY);
        assert!(doc.sending.iter().any(|e| e.row.id.0 == "active"));
        assert!(!doc.sending.iter().any(|e| e.row.id.0 == "1"));
    }

    #[test]
    fn interrupted_sender_skips_bad_rows_without_losing_good_ones() {
        let (h, storage) = history();
        sent(&h, "s", "s", &[("c", RecipientState::Done)]);
        let good = serde_json::to_value(&h.list()[0]).unwrap();
        for raw in [
            serde_json::json!({"entries":[good]}),
            serde_json::json!({"entries":[null,good],"sending":[{}]}),
            serde_json::json!([{}, good]),
        ] {
            storage.save(KEY, &raw.to_string()).unwrap();
            assert_eq!(
                History::load(storage.clone(), EventBus::new()).list(),
                h.list()
            );
        }
    }

    /// A restart at the first saved evidence of a decline, before the
    /// recipient result or Finished event reached the History row.
    fn restart_at_decline_marker(queued: bool) {
        let (h, storage) = history();
        let transfer = TransferId("try".into());
        let mut copy = entry("copy", OutboxState::Queued);
        let parent = if queued {
            sent(
                &h,
                "parent",
                "d",
                &[(
                    "c",
                    RecipientState::Queued {
                        entry: copy.id.clone(),
                    },
                )],
            );
            copy.state = OutboxState::Delivering {
                transfer: transfer.clone(),
            };
            TransferId("parent".into())
        } else {
            sending(&h, "try", "d", &[("c", RecipientState::Waiting)]);
            copy.alongside = Some(transfer.clone());
            transfer.clone()
        };
        save_json(storage.as_ref(), "outbox", &[copy.clone()]).unwrap();
        h.outbox_changed(std::slice::from_ref(&copy));
        h.declined(&transfer, &copy.contact);
        for _ in 0..2 {
            let history = Arc::new(History::load(storage.clone(), EventBus::new()));
            let folders = crate::drop_folder::DropFolders::load(storage.clone(), EventBus::new());
            let outbox = crate::outbox::Outbox::load(
                storage.clone(),
                EventBus::new(),
                Arc::new(folders),
                history.clone(),
            );
            assert!(outbox.list().is_empty());
            let row = history.get(&parent).unwrap();
            assert_eq!(
                row.results.values().next().unwrap().delivery,
                Delivery::Declined
            );
            assert_eq!(row.outcome, TransferOutcome::Declined);
            assert!(!row.needs_attention);
        }
    }

    #[test]
    fn direct_decline_marker_recovers_the_recipient_result() {
        restart_at_decline_marker(false);
    }

    #[test]
    fn queued_decline_marker_recovers_the_parent_result() {
        restart_at_decline_marker(true);
    }

    #[test]
    fn interrupted_sender_only_releases_the_unanswered_standby() {
        let (h, storage) = history();
        // A pre-upgrade document has only the in-flight per-recipient results.
        sending(
            &h,
            "s",
            "s",
            &[
                ("c", RecipientState::Declined),
                ("other", RecipientState::Waiting),
            ],
        );
        let mut copy = entry(
            "copy",
            OutboxState::Held {
                holder: crate::ContactId("pc".into()),
                holder_name: "PC".into(),
                root: "root".into(),
                copies: vec![],
            },
        );
        copy.alongside = Some(TransferId("s".into()));
        let mut other = copy.clone();
        other.id = OutboxId("other".into());
        other.contact = crate::ContactId("other".into());
        save_json(storage.as_ref(), "outbox", &[copy, other.clone()]).unwrap();
        for _ in 0..2 {
            let history = Arc::new(History::load(storage.clone(), EventBus::new()));
            let folders = crate::drop_folder::DropFolders::load(storage.clone(), EventBus::new());
            let outbox = crate::outbox::Outbox::load(
                storage.clone(),
                EventBus::new(),
                Arc::new(folders),
                history,
            );
            assert_eq!(*lock(&outbox.to_release), [other.id.clone()]);
            assert_eq!(outbox.list().len(), 1);
            let cancels = outbox.untold_cancels();
            assert_eq!(cancels.len(), 1);
            assert_eq!(cancels[0].for_device, "c");
            assert_eq!(cancels[0].holder, "pc");
        }
    }

    #[test]
    fn interrupted_sender_standby_settles_the_original() {
        let (h, storage) = history();
        sending(&h, "s", "s", &[("c", RecipientState::Waiting)]);
        let id = TransferId("s".into());
        let mut copy = entry(
            "copy",
            OutboxState::Held {
                holder: crate::ContactId("pc".into()),
                holder_name: "PC".into(),
                root: "root".into(),
                copies: vec![],
            },
        );
        copy.alongside = Some(id.clone());
        save_json(storage.as_ref(), "outbox", &[copy]).unwrap();
        let h = Arc::new(History::load(storage.clone(), EventBus::new()));
        let folders = crate::drop_folder::DropFolders::load(storage.clone(), EventBus::new());
        let _outbox =
            crate::outbox::Outbox::load(storage, EventBus::new(), Arc::new(folders), h.clone());
        let row = h.get(&id).unwrap();
        let key = recipient_key(&row.recipients[0]);
        assert_eq!(row.results[&key].delivery, Delivery::Held);
        sent(&h, "copy", "copy", &[("c", RecipientState::Done)]);
        let row = h.origin(&TransferId("copy".into())).unwrap();
        assert_eq!(row.id, id);
        assert_eq!(row.results[&key].delivery, Delivery::Delivered);
        assert_eq!(row.outcome, TransferOutcome::Completed);
        assert!(!row.needs_attention);
    }

    #[test]
    fn interrupted_sender_partial_retry_waits_for_confirmation() {
        let (h, storage) = history();
        let partial = RecipientState::Partial {
            items: crate::transfer::ItemTally {
                total: 10,
                delivered: 9,
                failed: 1,
                ..Default::default()
            },
            error: CoreError::network("cut off"),
        };
        sent(&h, "s", "s", &[("c", partial)]);
        let id = TransferId("s".into());
        assert_eq!(h.claim_failed(&id, None).unwrap().1.len(), 1);
        sending(&h, "retry", "s", &[("c", RecipientState::Transferring)]);
        let h = History::load(storage, EventBus::new());
        let row = h.get(&id).unwrap();
        let key = recipient_key(&row.recipients[0]);
        assert_eq!(row.results[&key].delivery, Delivery::Unconfirmed);
        assert_eq!(row.action(), Some(SendAction::Check));
        assert!(row.retries.to.is_empty());
        h.confirm(
            &TransferId("retry".into()),
            &row.recipients[0],
            Delivery::Failed.into(),
            None,
        )
        .unwrap();
        let row = h.get(&id).unwrap();
        assert_eq!(row.results[&key].items.unwrap().delivered, 9);
        assert_eq!(row.retries.to, row.recipients);
    }

    #[test]
    fn interrupted_sender_standby_retry_settles_both_outcomes() {
        for (state, expected) in [
            (RecipientState::Done, Delivery::Delivered),
            (failed(), Delivery::Failed),
        ] {
            let (h, storage) = history();
            let id = TransferId("s".into());
            sent(
                &h,
                "s",
                "s",
                &[("c", failed()), ("other", RecipientState::Done)],
            );
            h.claim_failed(&id, None).unwrap();
            sending(&h, "retry", "s", &[("c", RecipientState::Waiting)]);
            let h = History::load(storage.clone(), EventBus::new());
            let copy = entry(
                "copy",
                OutboxState::Held {
                    holder: crate::ContactId("pc".into()),
                    holder_name: "PC".into(),
                    root: "root".into(),
                    copies: vec![],
                },
            );
            h.recover_alongside(&TransferId("retry".into()), &copy);
            h.outbox_changed(&[copy]);
            sent(&h, "copy", "copy", &[("c", state)]);
            let h = History::load(storage, EventBus::new());
            let row = h.get(&id).unwrap();
            assert_eq!(
                row.results[&recipient_key(&row.recipients[0])].delivery,
                expected
            );
            assert_eq!(
                row.results[&recipient_key(&row.recipients[1])].delivery,
                Delivery::Delivered
            );
            assert_eq!(row.needs_attention, expected == Delivery::Failed);
            assert_eq!(h.origin(&TransferId("copy".into())).unwrap().id, id);
        }
    }

    #[test]
    fn interrupted_sender_partial_answer_keeps_uncertain_items() {
        let (h, storage) = history();
        let partial = |failed, unconfirmed| RecipientState::Partial {
            items: crate::transfer::ItemTally {
                total: 10,
                delivered: 9,
                failed,
                unconfirmed,
                ..Default::default()
            },
            error: CoreError::Unconfirmed,
        };
        sent(&h, "s", "s", &[("c", partial(1, 0)), ("other", failed())]);
        let id = TransferId("s".into());
        h.claim_failed(&id, None).unwrap();
        sending(
            &h,
            "retry",
            "s",
            &[("c", partial(0, 1)), ("other", RecipientState::Waiting)],
        );
        let h = History::load(storage, EventBus::new());
        let row = h.get(&id).unwrap();
        assert!(row.retries.to.is_empty());
        let to = &row.recipients[0];
        let items = row.results[&recipient_key(to)].items.unwrap();
        assert_eq!(
            (items.delivered, items.failed, items.unconfirmed),
            (9, 0, 1)
        );
        let (attempt, by) = h.unconfirmed(&id, to).unwrap();
        h.confirm(&attempt.id, &by, got_whole(), None).unwrap();
        assert_eq!(h.get(&id).unwrap().results[&recipient_key(to)], got_whole());
    }

    /// Waft checks a send by itself when its Contact comes online. A check the
    /// user asks for at that moment must not ask about the first attempt (#827).
    #[test]
    fn a_retry_settled_during_a_check_leaves_nothing_to_ask() {
        for _ in 0..500 {
            let (h, storage) = history();
            sent(&h, "s", "s", &[("c", failed())]);
            let id = TransferId("s".into());
            h.claim_failed(&id, None).unwrap();
            sending(&h, "retry", "s", &[("c", RecipientState::Waiting)]);
            let h = History::load(storage, EventBus::new());
            let to = &h.get(&id).unwrap().recipients[0];
            let (attempt, by) = h.unconfirmed(&id, to).unwrap();
            assert_eq!(attempt.id.0, "retry");
            std::thread::scope(|s| {
                s.spawn(|| h.confirm(&attempt.id, &by, got_whole(), None));
                while let Some((asked, _)) = h.unconfirmed(&id, to) {
                    assert_eq!(asked.id, attempt.id);
                }
            });
        }
    }

    #[derive(Default)]
    struct Fault {
        storage: MemoryStorage,
        fail_next: std::sync::atomic::AtomicBool,
    }
    impl Fault {
        fn fail_once(&self) {
            self.fail_next
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    impl Storage for Fault {
        fn load(&self, key: &str) -> Result<Option<String>> {
            self.storage.load(key)
        }
        fn save(&self, key: &str, value: &str) -> Result<()> {
            if key == KEY
                && self
                    .fail_next
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return Err(CoreError::storage("full"));
            }
            self.storage.save(key, value)
        }
    }

    #[test]
    fn interrupted_sender_failed_claim_write_recovers_the_retry() {
        let storage = Arc::new(Fault::default());
        let h = History::load(storage.clone(), EventBus::new());
        sent(&h, "s", "s", &[("c", failed())]);
        let id = TransferId("s".into());
        storage.fail_once();
        h.claim_failed(&id, None).unwrap();
        sending(&h, "retry", "s", &[("c", RecipientState::Waiting)]);
        let h = History::load(storage, EventBus::new());
        let row = h.get(&id).unwrap();
        assert!(row.retries.to.is_empty());
        assert_eq!(row.retries.rows, [TransferId("retry".into())]);
        assert_eq!(row.action(), Some(SendAction::Check));
    }

    #[test]
    fn interrupted_sender_clear_removes_failed_and_active_copies() {
        let storage = Arc::new(Fault::default());
        let h = History::load(storage.clone(), EventBus::new());
        sending(&h, "s", "s", &[("c", RecipientState::Waiting)]);
        storage.fail_once();
        h.record(&finished("s", TransferOutcome::Completed));
        h.clear().unwrap();
        assert!(
            History::load(storage.clone(), EventBus::new())
                .list()
                .is_empty()
        );
        sending(&h, "active", "active", &[("c", RecipientState::Waiting)]);
        h.clear().unwrap();
        sending(&h, "later", "later", &[("c", RecipientState::Waiting)]);
        let h = History::load(storage, EventBus::new());
        assert_eq!(h.list().len(), 1);
        assert_eq!(h.list()[0].id.0, "later");
    }

    #[test]
    fn interrupted_sender_migrates_the_legacy_keys_once() {
        let (h, _) = history();
        sent(&h, "earlier", "earlier", &[("c", RecipientState::Done)]);
        let storage = Arc::new(MemoryStorage::default());
        save_json(storage.as_ref(), KEY, &h.list()).unwrap();
        sent(
            &h,
            "later",
            "later",
            &[(
                "c",
                RecipientState::Failed {
                    error: CoreError::Unconfirmed,
                },
            )],
        );
        let legacy = vec![SendEnd {
            row: h.list().remove(0),
            taken: vec![],
        }];
        save_json(storage.as_ref(), SENDING, &legacy).unwrap();
        let h = History::load(storage.clone(), EventBus::new());
        assert_eq!(h.list().len(), 2);
        assert_eq!(h.list()[0].id.0, "later");
        assert_eq!(storage.load(SENDING).unwrap().as_deref(), Some("[]"));
        // Even a stale legacy key left by an interrupted cleanup is ignored.
        save_json(storage.as_ref(), SENDING, &legacy).unwrap();
        h.clear().unwrap();
        assert!(History::load(storage, EventBus::new()).list().is_empty());
    }

    #[test]
    fn interrupted_sender_bounds_recovery_copies() {
        let (h, storage) = history();
        sending(&h, "first", "first", &[("c", RecipientState::Waiting)]);
        // Fill the document in memory to avoid serializing 500 intermediate states.
        {
            let mut doc = lock(&h.document);
            let first = doc.sending[0].clone();
            for n in 1..MAX_ENTRIES {
                let mut copy = first.clone();
                copy.row.id = TransferId(n.to_string());
                doc.sending.push(copy);
            }
        }
        sending(&h, "latest", "latest", &[("c", RecipientState::Waiting)]);
        let doc: Document = load_json(storage.as_ref(), KEY);
        assert_eq!(doc.sending.len(), MAX_ENTRIES);
        assert_eq!(doc.sending[0].row.id.0, "latest");
        assert!(storage.load(SENDING).unwrap().is_none());
    }

    #[test]
    fn interrupted_sender_survives_failed_history_writes() {
        let storage = Arc::new(Fault::default());
        let h = History::load(storage.clone(), EventBus::new());
        sending(&h, "first", "first", &[("c", RecipientState::Done)]);
        storage.fail_once();
        h.record(&finished("first", TransferOutcome::Completed));
        storage.fail_once();
        let h = History::load(storage.clone(), EventBus::new());
        assert_eq!(h.list().len(), 1);
        sending(&h, "second", "second", &[("c", RecipientState::Waiting)]);
        let h = History::load(storage, EventBus::new());
        assert_eq!(h.list().len(), 2);
        assert_eq!(
            h.get(&TransferId("first".into())).unwrap().outcome,
            TransferOutcome::Completed
        );
    }

    #[test]
    fn interrupted_sender_keeps_answers_and_folds_an_interrupted_retry() {
        let (h, storage) = history();
        sending(
            &h,
            "s",
            "s",
            &[
                ("one", RecipientState::Done),
                ("two", RecipientState::Transferring),
            ],
        );
        assert!(h.list().is_empty());
        let h = History::load(storage.clone(), EventBus::new());
        let id = TransferId("s".into());
        let row = h.get(&id).unwrap();
        let to = &row.recipients[1];
        assert_eq!(row.results[&recipient_key(&row.recipients[0])], got_whole());
        assert_eq!(
            row.results[&recipient_key(to)].delivery,
            Delivery::Unconfirmed
        );
        h.confirm(&id, to, Delivery::Failed.into(), None).unwrap();
        assert_eq!(h.claim_failed(&id, None).unwrap().1.len(), 1);
        sending(&h, "retry", "s", &[("two", RecipientState::Connecting)]);
        let h = History::load(storage.clone(), EventBus::new());
        let retry = TransferId("retry".into());
        let row = h.get(&id).unwrap();
        assert!(row.needs_attention && row.retries.running.is_empty());
        assert_eq!(h.unconfirmed(&id, to).unwrap().0.id, retry);
        assert_eq!(h.origin(&retry).unwrap().id, id);
        h.confirm(&retry, to, got_whole(), None).unwrap();
        let h = History::load(storage, EventBus::new());
        assert_eq!(h.get(&id).unwrap().outcome, TransferOutcome::Completed);
        assert_eq!(h.get(&id).unwrap().retries.rows, [retry]);
    }

    #[test]
    fn interrupted_sender_drops_stale_browser_handles_and_keeps_normal_ends() {
        let (h, storage) = history();
        let id = TransferId("s".into());
        sending(&h, "s", "s", &[("one", RecipientState::Waiting)]);
        let mut sources = h.sources(&id);
        sources[0].source = crate::ItemSource::Browser { handle: 1 };
        h.remember_sources(&id, sources);
        h.remember_files(&id, vec![("file".into(), 0)]);
        let restart = History::load(Arc::new(storage.snapshot()), EventBus::new());
        let to = restart.get(&id).unwrap().recipients.remove(0);
        restart
            .confirm(&id, &to, Delivery::Failed.into(), None)
            .unwrap();
        assert!(restart.get(&id).unwrap().retries.to.is_empty());
        h.record(&finished("s", TransferOutcome::Cancelled));
        let h = History::load(storage, EventBus::new());
        assert_eq!(h.list().len(), 1);
        assert_eq!(h.get(&id).unwrap().outcome, TransferOutcome::Cancelled);
    }

    fn failed() -> RecipientState {
        RecipientState::Failed {
            error: CoreError::network("gone"),
        }
    }

    /// Word that the first attempt arrived comes while another runs: that
    /// one's failure doesn't take it back (#593).
    #[test]
    fn a_late_success_outlives_the_retry_that_failed() {
        let (h, _) = history();
        let unconfirmed = RecipientState::Failed {
            error: CoreError::Unconfirmed,
        };
        sent(&h, "s", "s", &[("sam", unconfirmed)]);
        let id = TransferId("s".into());
        let to = h.get(&id).unwrap().recipients;
        h.claim(&id, &to).unwrap();
        assert!(h.claim(&id, &to).is_err(), "one at a time");
        let got = Delivery::Delivered.into();
        h.confirm(&id, &to[0], got, None).unwrap();
        sent(&h, "t", "s", &[("sam", failed())]);
        let row = h.get(&id).unwrap();
        assert_eq!(row.results[&recipient_key(&to[0])], got_whole());
        assert_eq!(row.retries.rows, [TransferId("t".into())]);
        assert!(row.retries.running.is_empty() && row.retries.to.is_empty());
        assert!(!row.needs_attention);
        assert_eq!(h.origin(&TransferId("t".into())).unwrap().id, id);
    }

    /// Late word on an attempt that had ended unconfirmed leaves the one
    /// running now alone (#595).
    #[test]
    fn late_word_on_an_old_attempt_never_ends_the_new_one() {
        let (h, _) = history();
        let unconfirmed = || RecipientState::Failed {
            error: CoreError::Unconfirmed,
        };
        let id = |id: &str| TransferId(id.into());
        sent(&h, "s", "s", &[("sam", unconfirmed())]);
        let to = h.get(&id("s")).unwrap().recipients;
        h.claim(&id("s"), &to).unwrap();
        sent(&h, "t", "s", &[("sam", unconfirmed())]);
        h.claim(&id("s"), &to).unwrap();
        h.confirm(&id("t"), &to[0], Delivery::Failed.into(), None);
        assert_eq!(h.get(&id("s")).unwrap().retries.running, to);
        sent(&h, "u", "s", &[("sam", RecipientState::Done)]);
        let row = h.get(&id("s")).unwrap();
        assert_eq!(row.results[&recipient_key(&to[0])], got_whole());
    }

    /// Send again from a retry's own row counts for the send it retried (#595).
    #[test]
    fn sending_a_retry_again_settles_the_first_send() {
        let (h, _) = history();
        let id = |id: &str| TransferId(id.into());
        sent(&h, "s", "s", &[("sam", failed())]);
        let to = h.claim_failed(&id("s"), None).unwrap().0.recipients;
        sent(&h, "t", "s", &[("sam", RecipientState::Declined)]);
        h.claim(&id("t"), &to).unwrap();
        assert!(h.claim(&id("s"), &to).is_err(), "one at a time");
        h.release(&id("t"), &to);
        h.claim(&id("t"), &to).unwrap();
        sent(&h, "u", "s", &[("sam", RecipientState::Done)]);
        let row = h.get(&id("s")).unwrap();
        assert_eq!(row.results[&recipient_key(&to[0])], got_whole());
        assert_eq!(row.outcome, TransferOutcome::Completed);
    }

    fn got_whole() -> RecipientResult {
        Delivery::Delivered.into()
    }

    /// The screens' buttons read `next`: try again what failed, ask one who
    /// may have it, send again to one who said no; nothing for one who has
    /// it, nor while an attempt for them runs.
    #[test]
    fn each_recipient_has_one_next_step() {
        let (h, _) = history();
        let id = TransferId("s".into());
        let lost = RecipientState::Failed {
            error: CoreError::Unconfirmed,
        };
        let ends = [
            ("fail", failed()),
            ("lost", lost),
            ("no", RecipientState::Declined),
            ("has", RecipientState::Done),
        ];
        sent(&h, "s", "s", &ends);
        let key = |who: &str| format!("contact:{who}");
        let steps = |row: &HistoryEntry| -> Vec<(String, SendAction)> {
            row.next.clone().into_iter().collect()
        };
        let row = h.get(&id).unwrap();
        assert_eq!(
            steps(&row),
            [
                (key("fail"), SendAction::RetryFailed),
                (key("lost"), SendAction::Check),
                (key("no"), SendAction::SendAgain),
            ]
        );
        assert_eq!(row.action(), Some(SendAction::RetryFailed));

        // One attempt at a time: nothing is offered while theirs runs.
        h.claim_failed(&id, None).unwrap();
        let running = h.get(&id).unwrap();
        assert!(!running.next.contains_key(&key("fail")));
        assert_eq!(running.action(), Some(SendAction::Check));

        // Nothing to send again from: Send again isn't offered.
        let mut gone = row.clone();
        gone.sources.clear();
        gone.settle();
        assert!(!gone.next.contains_key(&key("no")));
        // A receive has no next step.
        let mut received = row;
        received.direction = Direction::Receive;
        received.settle();
        assert!(received.next.is_empty() && received.action().is_none());
    }

    /// A screen handed any id finds its row by `stands_for`: an attempt's
    /// row, and an Outbox entry a recipient waited in, lead to the send.
    #[test]
    fn a_row_says_every_id_it_counts_for() {
        let (h, _) = history();
        let id = |id: &str| TransferId(id.into());
        sent(&h, "s", "s", &[("sam", failed())]);
        h.claim_failed(&id("s"), None).unwrap();
        sent(&h, "t", "s", &[("sam", RecipientState::Done)]);
        let rows = h.list();
        let of = |id: &TransferId| rows.iter().find(|r| r.stands_for.contains(id));
        assert_eq!(of(&id("t")).unwrap().id, id("s"));
        assert_eq!(of(&id("s")).unwrap().id, id("s"));
        assert!(of(&id("nothing")).is_none());

        // An entry it waited in, on a row that was itself another's attempt.
        let mut first = rows[0].clone();
        first.id = id("first");
        first.retries.rows = vec![id("mid")];
        let mut mid = rows[0].clone();
        mid.id = id("mid");
        mid.retries.rows.clear();
        mid.queued = vec![(mid.recipients[0].clone(), OutboxId("o".into()))];
        let mut rows = [first, mid];
        stand(&mut rows);
        assert_eq!(rows[0].stands_for, [id("mid"), id("first"), id("o")]);
        assert!(rows[1].stands_for.is_empty());
        for id in &rows[0].stands_for {
            assert_eq!(origin_of(&rows, id), Some(0));
        }
    }

    /// Its retry's row, hidden until then, must not take its place (#854).
    #[test]
    fn a_removed_send_takes_its_retries_with_it() {
        let (h, storage) = history();
        let id = |id: &str| TransferId(id.into());
        sent(&h, "kept", "kept", &[("sam", failed())]);
        sent(&h, "s", "s", &[("sam", failed())]);
        h.claim_failed(&id("s"), None).unwrap();
        sent(&h, "t", "s", &[("sam", failed())]);
        assert_eq!(h.list().len(), 3);

        assert_eq!(h.remove(&id("s")), [id("t"), id("s")]);
        assert!(h.remove(&id("s")).is_empty(), "a second tap");
        let left = |h: &History| h.list().into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(left(&h), [id("kept")]);
        assert_eq!(left(&History::load(storage, EventBus::new())), [id("kept")]);
    }

    /// `stand` as it was, asking [`origin_of`] about each id in turn.
    fn stand_by_scanning(entries: &mut [HistoryEntry]) {
        let mut ids = vec![Vec::new(); entries.len()];
        for e in entries.iter() {
            let queued = e.queued.iter().map(|(_, q)| TransferId(q.0.clone()));
            for id in (e.retries.rows.iter().cloned())
                .chain(queued)
                .chain([e.id.clone()])
            {
                if let Some(i) = origin_of(entries, &id)
                    && !ids[i].contains(&id)
                {
                    ids[i].push(id);
                }
            }
        }
        for (e, ids) in entries.iter_mut().zip(ids) {
            e.stands_for = ids;
        }
    }

    /// Reading History once says what asking about each row said (#807).
    #[test]
    fn a_full_history_stands_as_it_did_row_by_row() {
        let (h, _) = history();
        sent(&h, "s", "s", &[("sam", failed()), ("ana", failed())]);
        let mut rows = tangled(vec![h.list().remove(0); MAX_ENTRIES]);
        let mut scanned = rows.clone();
        stand(&mut rows);
        stand_by_scanning(&mut scanned);
        assert_eq!(rows, scanned);
        let folded = rows.iter().filter(|r| r.stands_for.len() > 1).count();
        assert!(folded > 50, "the case has rows that fold: {folded}");

        let origins = Origins::new(&rows);
        let ids = (0..MAX_ENTRIES).flat_map(|i| [format!("r{i}"), format!("o{i}")]);
        for id in ids.chain(["nothing".to_owned()]) {
            let scanned = origin_of(&rows, &TransferId(id.clone()));
            assert_eq!(origins.of(&id), scanned, "{id}");
        }
    }

    /// An attempt discarded from the Outbox, or ended by a restart, leaves
    /// them as they were; another of their devices taking it counts (#593).
    #[test]
    fn an_attempt_ends_only_once_it_left_the_outbox() {
        let (h, storage) = history();
        sent(
            &h,
            "s",
            "s",
            &[("c", failed()), ("no", RecipientState::Declined)],
        );
        let id = TransferId("s".into());
        let eligible = |h: &History| h.get(&id).unwrap().retries.to;
        let c = eligible(&h);
        assert_eq!(c.len(), 1, "a no is kept");
        let waiting = OutboxEntry {
            delivery: Some("s".into()),
            ..entry("e", OutboxState::Queued)
        };

        assert_eq!(h.claim_failed(&id, None).unwrap().1.len(), 1);
        h.outbox_changed(&[]);
        assert!(eligible(&h).is_empty(), "not queued yet, or sent directly");
        h.outbox_changed(std::slice::from_ref(&waiting));
        let h = History::load(storage.clone(), EventBus::new());
        h.outbox_changed(std::slice::from_ref(&waiting));
        assert!(eligible(&h).is_empty(), "still waits after a restart");
        h.outbox_changed(&[]);
        assert_eq!(eligible(&h), c, "discarded");
        assert!(h.get(&id).unwrap().needs_attention);

        h.claim_failed(&id, None).unwrap();
        let h = History::load(storage, EventBus::new());
        h.outbox_changed(&[]);
        assert_eq!(eligible(&h), c, "the restart ended it");

        h.claim_failed(&id, None).unwrap();
        sent(&h, "t", "s", &[("tablet", RecipientState::Done)]);
        h.outbox_ended(&waiting, &TransferId("t".into()));
        let row = h.get(&id).unwrap();
        assert_eq!(row.results[&recipient_key(&c[0])], got_whole());
        assert_eq!(row.missed.len(), 1);
    }

    /// "The holder says" survives a restart, and the recipient's receipt then
    /// verifies that row and the send it came from (#591).
    #[test]
    fn a_receipt_after_a_restart_verifies_the_holders_word_everywhere() {
        let (h, storage) = history();
        let to = Recipient::Link;
        h.record(&started("sent"));
        let state = RecipientState::Queued {
            entry: OutboxId("held".into()),
        };
        let recipient = to.clone();
        h.record(&event(
            "sent",
            TransferChange::Recipient { recipient, state },
        ));
        h.record(&finished("sent", TransferOutcome::Completed));
        h.record(&started("held"));
        h.mark_unverified(&TransferId("held".into()), "root");
        h.record(&finished("held", TransferOutcome::Completed));

        let h = History::load(storage.clone(), EventBus::new());
        let both = |h: &History, expected| {
            for row in h.list() {
                let got = row.results[&recipient_key(&to)].delivery;
                assert_eq!(got, expected, "{}", row.id.0);
            }
        };
        both(&h, Delivery::HolderSays);
        assert_eq!(
            h.verify("root", Delivery::Delivered),
            Some(TransferId("held".into()))
        );
        assert_eq!(h.verify("root", Delivery::Delivered), None, "once");
        both(
            &History::load(storage, EventBus::new()),
            Delivery::Delivered,
        );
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
