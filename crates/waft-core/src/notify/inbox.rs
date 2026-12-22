//! One wake for a burst. Snapshot changes need one read, regardless of
//! their count. Keep irreversible moments in order, without owning file
//! lists or text bodies, and detach each batch before processing it.
use super::*;
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Debug)]
pub(crate) enum Input {
    Reconcile,
    InView(bool),
    Offer(TransferId, crate::ContactId, Option<String>),
    Started(TransferId, Direction, ContentSummary, Option<Recipient>),
    Transfer(TransferEvent),
    /// `Core::send_announced` started this transfer, perhaps for another program.
    Announced(TransferId, bool),
    /// `Core::send_announced` left this one waiting in the Outbox.
    AnnouncedQueued(TransferId, ContentSummary, Recipient, bool),
}

#[derive(Debug, Default)]
pub(super) struct Batch {
    pub events: Vec<Input>,
    pub reconcile: bool,
    pub history: bool,
    pub hide: bool,
    #[cfg(test)]
    pub waiters: Vec<tokio::sync::oneshot::Sender<()>>,
}

#[derive(Debug, Clone)]
pub(crate) struct Inbox {
    pending: Arc<Mutex<Batch>>,
    wake: mpsc::Sender<()>,
}
pub(crate) struct Reader {
    pending: Arc<Mutex<Batch>>,
    wake: mpsc::Receiver<()>,
}

impl Inbox {
    pub(crate) fn new() -> (Self, Reader) {
        let (wake, rx) = mpsc::channel(1);
        let pending = Arc::new(Mutex::new(Batch::default()));
        (
            Self {
                pending: pending.clone(),
                wake,
            },
            Reader { pending, wake: rx },
        )
    }
    fn push(&self, change: impl FnOnce(&mut Batch)) {
        let mut batch = lock(&self.pending);
        change(&mut batch);
        // Full means this batch already has its wake.
        let _ = self.wake.try_send(());
    }
    pub(crate) fn view(&self, visible: bool) {
        self.push(|batch| batch.events.push(Input::InView(visible)));
    }
    pub(crate) fn announce(&self, input: Input) {
        self.push(|batch| batch.events.push(input));
    }
    pub(crate) fn publish(&self, event: &CoreEvent, folders: &HashSet<String>) {
        let input = match event {
            CoreEvent::Questions(_) | CoreEvent::Contacts(_) => {
                return self.push(|b| b.reconcile = true);
            }
            CoreEvent::Settings(s) => {
                return self.push(|b| {
                    b.reconcile = true;
                    b.hide |= s.notify_private;
                });
            }
            // Only a wake: a send said to be waiting may not be any more.
            CoreEvent::Outbox(_) => return self.push(|_| {}),
            CoreEvent::History(_) => return self.push(|b| b.history = true),
            CoreEvent::IncomingOffer(o) => Input::Offer(
                o.id.clone(),
                o.from.clone(),
                o.sender.as_ref().map(|s| s.name.clone()),
            ),
            CoreEvent::Transfer(t) => match &t.change {
                TransferChange::Started {
                    direction,
                    items,
                    recipients,
                } => Input::Started(
                    t.id.clone(),
                    *direction,
                    summarize(items, folders),
                    match &recipients[..] {
                        [one] => Some(one.clone()),
                        _ => None,
                    },
                ),
                TransferChange::Finished { .. }
                | TransferChange::Recipient {
                    recipient: Recipient::Link,
                    state: RecipientState::Done,
                } => Input::Transfer(t.clone()),
                _ => return,
            },
            _ => return,
        };
        self.push(|b| b.events.push(input));
    }
    #[cfg(test)]
    pub(crate) async fn settled(&self) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.push(|b| b.waiters.push(tx));
        rx.await.unwrap();
    }
}
impl Reader {
    pub(super) async fn next(&mut self) -> Option<Batch> {
        self.wake.recv().await?;
        let mut batch = std::mem::take(&mut *lock(&self.pending));
        if batch.reconcile {
            batch.events.push(Input::Reconcile);
        }
        Some(batch)
    }
    #[cfg(test)]
    pub(super) fn pending(&self) -> usize {
        self.wake.len()
    }
}
