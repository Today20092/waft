//! How bytes move: Transfer's private seam (ADR 0009), one adapter per
//! protocol. An adapter moves one leg's bytes (one Recipient, or a receive's
//! sender), says what happens through a [`Reporter`] and ends with an [`End`].
//! Adapters never write Transfer state, History or events: the state machine
//! in `transfer.rs` turns their reports into those, and their ends into the
//! outcome.

use tokio::sync::{mpsc, watch};

use super::{ItemEnd, ItemTally, Route};
use crate::error::CoreError;

pub(super) mod iroh;
#[cfg(not(target_family = "wasm"))]
pub(super) mod localsend;
pub(super) mod peerdrop;
#[cfg(not(target_family = "wasm"))]
pub(super) mod wormhole;

/// What an adapter reports while its leg runs.
#[derive(Debug)]
pub(super) enum Step {
    Connecting,
    /// Waiting on the person at the other end.
    Waiting,
    Transferring,
    Route(Route),
    Progress {
        done: u64,
        total: u64,
    },
    /// A link share is up.
    LinkReady {
        url: String,
        expires_at_ms: u64,
    },
    /// A Wormhole code is ready to pass on.
    #[cfg(not(target_family = "wasm"))]
    WormholeCode(String),
    /// Someone finished downloading a link share, which goes on serving.
    Served,
    /// A receive's items were saved here (`None`: nowhere to reveal).
    Saved(Option<String>),
    /// Done will mean their device has the files; nothing confirms a save.
    ReceivedOnly,
    /// A send to a person was answered on this device of theirs (#309).
    Taken {
        by: crate::ContactId,
        name: Option<String>,
    },
}

/// The offers of one send to a person's devices (#309): the first device to
/// answer takes it, and the others' offers are withdrawn.
pub(super) struct Race(watch::Sender<Option<::iroh::EndpointId>>);

impl Default for Race {
    fn default() -> Self {
        Self(watch::channel(None).0)
    }
}

impl Race {
    /// True if `peer` answered first (or already had).
    pub(super) fn claim(&self, peer: ::iroh::EndpointId) -> bool {
        let mut won = false;
        self.0.send_if_modified(|winner| {
            won = winner.is_none_or(|w| w == peer);
            let first = winner.is_none();
            if first {
                *winner = Some(peer);
            }
            first
        });
        won
    }

    pub(super) fn winner(&self) -> Option<::iroh::EndpointId> {
        *self.0.borrow()
    }

    /// Resolves once some device answered.
    pub(super) async fn decided(&self) {
        let _ = self.0.subscribe().wait_for(Option::is_some).await;
    }
}

/// How a leg ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum End {
    Done,
    /// The other end said no, or its person stopped the transfer on purpose.
    Declined,
    /// Cancelled here, or a receive's sender gave up. Nothing was saved, or
    /// it ends [`End::Partial`] with [`CoreError::Cancelled`].
    Cancelled,
    /// A link share reached its time limit without being used.
    Expired,
    Failed(CoreError),
    /// Some of the items were saved before it failed; how each one ended.
    Partial(CoreError, Vec<ItemEnd>),
    /// As [`End::Partial`], from a protocol whose receiver can also leave
    /// items out: how many ended each way.
    Tallied(CoreError, ItemTally),
    /// The device went away before it answered the offer: a direct send to a
    /// Contact waits in the Outbox instead (#173).
    Unreachable(CoreError),
    /// Moved to the Outbox, to this entry: this leg no longer counts in the outcome.
    Queued(crate::OutboxId),
}

impl From<CoreError> for End {
    fn from(error: CoreError) -> Self {
        Self::Failed(error)
    }
}

/// A leg's work: `Err` ends the leg early, as `?` does with a [`CoreError`].
pub(super) type Ended<T = End> = std::result::Result<T, End>;

/// Where an adapter reports. Cheap to clone; never blocks.
#[derive(Clone)]
pub(super) struct Reporter {
    steps: mpsc::UnboundedSender<Step>,
    /// The other end took the offer.
    accepted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Every byte was reported sent.
    #[cfg(not(target_family = "wasm"))]
    all_sent: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Reporter {
    pub(super) fn new() -> (Self, mpsc::UnboundedReceiver<Step>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let reporter = Self {
            steps: tx,
            accepted: Default::default(),
            #[cfg(not(target_family = "wasm"))]
            all_sent: Default::default(),
        };
        (reporter, rx)
    }

    pub(super) fn report(&self, step: Step) {
        if matches!(step, Step::Transferring) {
            (self.accepted).store(true, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(not(target_family = "wasm"))]
        if matches!(step, Step::Progress { done, total } if done >= total) {
            (self.all_sent).store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let _ = self.steps.send(step);
    }

    pub(super) fn accepted(&self) -> bool {
        self.accepted.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// `ended`, for a protocol that can't be asked to stop: a cancel once
    /// every byte was sent may come after their app saved it, so it isn't
    /// called cancelled.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn unless_all_sent(&self, ended: Ended) -> Ended {
        let all_sent = self.all_sent.load(std::sync::atomic::Ordering::Relaxed);
        match ended {
            Err(End::Cancelled) if all_sent => Err(End::Failed(CoreError::Unconfirmed)),
            // Those it didn't say it has stay unknown.
            Err(End::Partial(error, mut items)) if all_sent => {
                items.retain(|i| i.saved);
                Err(End::Partial(error, items))
            }
            ended => ended,
        }
    }
}

/// Waits until `cancel` fires.
pub(super) async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    if cancel.wait_for(|c| *c).await.is_err() {
        // The transfer was dropped without cancelling; never fire.
        std::future::pending::<()>().await;
    }
}

/// Runs `work` unless the transfer is cancelled first.
pub(super) async fn until_cancelled<T>(
    mut cancel: watch::Receiver<bool>,
    work: impl Future<Output = Ended<T>>,
) -> Ended<T> {
    tokio::select! {
        r = work => r,
        () = cancelled(&mut cancel) => Err(End::Cancelled),
    }
}

/// Which adapter reaches a Recipient.
pub(super) enum Carrier {
    /// Waft devices: PeerDrop v2 over iroh.
    Iroh(::iroh::EndpointId),
    /// Any app that speaks PeerDrop (ADR 0022).
    PeerDrop(peerdrop::Peer),
    /// LocalSend devices: their HTTPS upload API.
    #[cfg(not(target_family = "wasm"))]
    LocalSend(crate::localsend::Peer),
    /// Any Magic Wormhole app: a code, then classic transit.
    #[cfg(not(target_family = "wasm"))]
    Wormhole,
}

/// The files of imported content, for the adapters that send file by file.
#[cfg(not(target_family = "wasm"))]
impl crate::Inner {
    async fn stored_files(
        &self,
        content: &super::Content,
    ) -> crate::error::Result<Vec<(String, iroh_blobs::Hash, u64)>> {
        use iroh_blobs::api::proto::BlobStatus;
        use iroh_blobs::format::collection::Collection;
        let store = self.node.blobs.serving();
        let collection = Collection::load(content.root, store)
            .await
            .map_err(CoreError::storage)?;
        let mut files = Vec::new();
        for (name, hash) in collection.iter() {
            let BlobStatus::Complete { size } =
                store.status(*hash).await.map_err(CoreError::storage)?
            else {
                return Err(CoreError::storage("an item is missing from the store"));
            };
            files.push((name.clone(), *hash, size));
        }
        Ok(files)
    }
}
