//! Receives whose sender paused (#886). Its app left the screen, and its next
//! offer of the same delivery carries the same transfer on, unasked.

use std::collections::HashMap;
use std::sync::Mutex;

use n0_future::time::Instant;
use peerdrop::token::Token;
use peerdrop::wire::{DeclineReason, Item, Status};
use peerdrop::{Accepted, Incoming, ReceiveReport};
use tokio::sync::{mpsc, oneshot};

use super::{Heard, Outcome};
use crate::platform::lock;
use crate::transfer::WITHDRAWN_KEEP;

/// The sender, as the transport proved it, and its delivery.
type Key = (String, String);

/// An offer, and what answers and follows it.
pub(super) struct Attempt {
    pub offer: Incoming,
    pub answer: mpsc::Sender<Result<Accepted, DeclineReason>>,
    pub outcome: oneshot::Receiver<Outcome>,
    pub heard: Heard,
}

/// What ends the wait for a paused sender.
pub(super) enum Again {
    Offer(Box<Attempt>),
    /// The files came another way, such as from a holder.
    Saved,
}

enum State {
    Running,
    Paused,
    /// The person here stopped it since: the sender's next offer hears a no.
    Stopped(Instant),
}

struct Entry {
    state: State,
    /// What the person said yes to, by item id.
    items: HashMap<String, Item>,
    token: Option<Token>,
    contact: bool,
    to: mpsc::UnboundedSender<Again>,
}

/// Every receive that a paused sender could go on with.
#[derive(Default)]
pub(crate) struct PausedReceives(Mutex<HashMap<Key, Entry>>);

/// One of them, until dropped.
pub(super) struct Following<'a> {
    of: &'a PausedReceives,
    key: Key,
    to: mpsc::UnboundedSender<Again>,
    again: mpsc::UnboundedReceiver<Again>,
}

impl PausedReceives {
    /// Follows the receive of `offer`, which was accepted. `contact`: its
    /// sender is one.
    pub(super) fn follow(&self, offer: &Incoming, contact: bool) -> Following<'_> {
        let key = (offer.peer.clone(), offer.delivery_id.clone());
        let (to, again) = mpsc::unbounded_channel();
        let items = offer.items.iter().map(|i| (i.id.clone(), i.clone()));
        let entry = Entry {
            state: State::Running,
            items: items.collect(),
            token: offer.token.clone(),
            contact,
            to: to.clone(),
        };
        let mut entries = lock(&self.0);
        entries.retain(|_, e| match e.state {
            State::Stopped(at) => at.elapsed() < WITHDRAWN_KEEP,
            _ => true,
        });
        entries.insert(key.clone(), entry);
        Following {
            of: self,
            key,
            to,
            again,
        }
    }

    /// Notes a receive that ended paused. Called before its sender hears the
    /// result, so its next offer finds this.
    pub(super) fn ended(&self, report: &ReceiveReport) {
        if is_paused(report)
            && let Some(entry) =
                lock(&self.0).get_mut(&(report.peer.clone(), report.delivery_id.clone()))
        {
            entry.state = State::Paused;
        }
    }

    /// Hands `attempt` to the receive it carries on. Given back when there is
    /// none: then it is an offer like any other. The person's yes covers only
    /// the files they were shown, from the same sender with the same rights.
    pub(super) fn go_on(&self, attempt: Attempt, contact: bool) -> Option<Attempt> {
        let offer = &attempt.offer;
        let key = (offer.peer.clone(), offer.delivery_id.clone());
        let mut entries = lock(&self.0);
        let Some(entry) = entries.get_mut(&key) else {
            return Some(attempt);
        };
        // The rest of a token's record can change as it is used.
        let rights = |t: &Option<Token>| t.clone().map(|t| (t.secret, t.grant, t.policy));
        let same = entry.contact == contact
            && rights(&entry.token) == rights(&offer.token)
            && (offer.items.iter()).all(|i| entry.items.get(&i.id) == Some(i));
        match entry.state {
            State::Paused if same => {
                entry.state = State::Running;
                match entry.to.send(Again::Offer(Box::new(attempt))) {
                    Err(mpsc::error::SendError(Again::Offer(attempt))) => Some(*attempt),
                    _ => None,
                }
            }
            State::Stopped(_) => {
                entries.remove(&key);
                let _ = attempt.answer.try_send(Err(DeclineReason::UserDeclined));
                None
            }
            _ => Some(attempt),
        }
    }

    /// The files of `delivery` came another way: a receive that waits for the
    /// rest of them is over.
    pub(super) fn settle(&self, peer: &str, delivery: &str) {
        if let Some(entry) = lock(&self.0).get(&(peer.to_owned(), delivery.to_owned()))
            && matches!(entry.state, State::Paused)
        {
            let _ = entry.to.send(Again::Saved);
        }
    }
}

impl Following<'_> {
    pub(super) async fn next(&mut self) -> Again {
        match self.again.recv().await {
            Some(again) => again,
            None => std::future::pending().await, // `to` is here: never
        }
    }

    /// The person here stopped it while its sender was away.
    pub(super) fn stop(&self) {
        if let Some(entry) = lock(&self.of.0).get_mut(&self.key)
            && entry.to.same_channel(&self.to)
        {
            entry.state = State::Stopped(Instant::now());
        }
    }
}

impl Drop for Following<'_> {
    fn drop(&mut self) {
        let mut entries = lock(&self.of.0);
        if (entries.get(&self.key))
            .is_some_and(|e| e.to.same_channel(&self.to) && !matches!(e.state, State::Stopped(_)))
        {
            entries.remove(&self.key);
        }
    }
}

/// Whether its sender may go on with it later.
pub(super) fn is_paused(report: &ReceiveReport) -> bool {
    !report.cancelled && (report.items.iter()).any(|i| i.result.status == Status::Paused)
}
