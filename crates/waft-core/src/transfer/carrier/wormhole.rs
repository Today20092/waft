//! The Wormhole adapter: sends to whoever types a code, and receives from a
//! code, in any Magic Wormhole app. The protocol is PeerDrop's adapter crate
//! `peerdrop-wormhole` (ADR 0026); this gives it the store's files, puts what
//! arrives in the store, and turns its reports into Transfer's.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use iroh_blobs::Hash;
use iroh_blobs::api::{Store, TempTag};
use iroh_blobs::format::collection::Collection;
use n0_future::boxed::BoxFuture;
use peerdrop::wire::{DeclineReason, FailReason, Item, ItemKind, ItemResult, Status};
use peerdrop::{
    Accepted, ActivePath, Canceller, Destination, Event, Events, Intent, ItemWriter, Outgoing,
    SendEnd, SourceReader,
};
use peerdrop_wormhole::{Code, Error, Incoming, Listing, Options, Staging};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::iroh::not_saved;
use super::peerdrop::blob_source;
use super::{End, Ended, Reporter, Step, cancelled, until_cancelled};
use crate::blobs::{Blobs, Lease};
use crate::error::{CoreError, Result};
use crate::platform::lock;
use crate::text::{safe_name, safe_relative_path};
use crate::transfer::content::add_chunks;
use crate::transfer::{
    Consent, Content, ItemSummary, OfferAnswer, ReceiveSink, Recipient, Room, Route, TransferId,
    UNWRITTEN,
};
use crate::{Inner, net};

/// The most files a folder sent by code may hold.
const MAX_FILES: u64 = u16::MAX as u64;

/// The code in what someone typed or scanned; `None` when it is neither a code
/// nor a `wormhole-transfer:` link.
pub(in crate::transfer) fn parse_code(text: &str) -> Option<Result<Code>> {
    let code = peerdrop_wormhole::parse_code(text)?;
    Some(code.map_err(|error| match error {
        Error::Unsupported(what) => CoreError::invalid(format!(
            "this Wormhole link asks for something Waft can't do: {what}"
        )),
        _ => CoreError::invalid("this Wormhole link is malformed"),
    }))
}

impl Inner {
    pub(crate) fn wormhole_options(&self) -> Options {
        #[cfg(test)]
        let mut options = lock(&self.wormhole).clone();
        #[cfg(not(test))]
        let mut options = Options::default();
        // The other side is told these: not the public ones iroh learned.
        options.interfaces = net::own_ips(&self.node.endpoint);
        options.interfaces.retain(|ip| net::is_local(*ip));
        options.bundle_name = "Waft files".to_owned();
        options
    }

    /// Reports a transfer's events, until the last [`Events`] is dropped.
    /// `staged` hears how much of a folder is unpacked.
    fn wormhole_events(
        &self,
        report: &Reporter,
        staged: impl Fn(u64) + Send + Sync + 'static,
    ) -> Events {
        let (report, ours) = (report.clone(), net::own_ips(&self.node.endpoint));
        Events::new(move |event| match event {
            Event::Offered => report.report(Step::Connecting),
            Event::Accepted => report.report(Step::Transferring),
            Event::Path(path) => report.report(Step::Route(match path {
                ActivePath::Direct(addr) => net::route_of(&::iroh::TransportAddr::Ip(addr), &ours),
                _ => Route::Relay,
            })),
            Event::Progress { done, total } => {
                staged(done);
                let total = total.unwrap_or(done);
                report.report(Step::Progress { done, total });
            }
            _ => {}
        })
    }

    /// Sends `content` to whoever types a new code, reported as
    /// [`Step::WormholeCode`].
    pub(in crate::transfer) async fn send_wormhole(
        &self,
        content: &Content,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended {
        let store = self.node.blobs.serving();
        let files = async { Ended::Ok(self.stored_files(content).await?) };
        let files = until_cancelled(cancel.clone(), files).await?.into_iter();
        let files = files.map(|(name, hash, size)| Outgoing {
            item: Item {
                id: name.clone(),
                kind: ItemKind::File,
                path: Some(name),
                size: Some(size),
                blake3: Some(hash.to_string()),
                ..Item::default()
            },
            source: Some(blob_source(store, hash)),
        });
        let canceller = Canceller::default();
        let options = self.wormhole_options();
        let sending = async {
            let allocated =
                peerdrop_wormhole::allocate(files.collect(), options, canceller.token());
            let pending = allocated.await.map_err(send_error)?;
            report.report(Step::WormholeCode(pending.code.expose().to_owned()));
            report.report(Step::Waiting);
            Ended::Ok(pending.send(self.wormhole_events(report, |_| {})).await)
        };
        let sent = telling(&canceller, cancel, sending).await?;
        if sent.arrived() {
            return Ok(End::Done);
        }
        tracing::warn!(error = ?sent.error, "wormhole: send ended early");
        if sent.items.iter().any(|i| i.end == SendEnd::Unconfirmed) {
            return Err(End::Failed(CoreError::Unconfirmed));
        }
        match sent.error {
            // They said no, or stopped it on purpose.
            Some(Error::GaveUp) => Ok(End::Declined),
            Some(error) => Err(send_error(error)),
            None => Err(End::Failed(not_saved())),
        }
    }

    /// Receives from a Wormhole sender. The code is the consent, as a link is:
    /// nothing asks. A wrong code fails here with [`CoreError::WrongCode`].
    pub(in crate::transfer) async fn receive_wormhole(
        self: &Arc<Self>,
        code: Code,
        sink: ReceiveSink,
    ) -> Result<TransferId> {
        let mut options = self.wormhole_options();
        // `parse_code` let the link name it, and it is checked again as it is dialled.
        if let Some(server) = code.rendezvous() {
            options.mailbox = server.to_owned();
        }
        let canceller = Canceller::default();
        // TODO(waft): begin the transfer before joining, so a receive can be
        // cancelled while it waits for the sender (up to a minute). Today the
        // call returns the join's error, such as a wrong code, and items come
        // from the offer, so this needs a Started without items.
        let incoming = peerdrop_wormhole::receive(code, options, canceller.token())
            .await
            .map_err(|error| match error {
                Error::GaveUp => CoreError::network("the sender cancelled"),
                Error::TimedOut("the sender") => {
                    CoreError::network("nobody is sending with this code")
                }
                error => core_error(error),
            })?;
        // Every early return below drops `incoming`, which turns the offer down.
        let (name, total, staging) = match &incoming.listing {
            Listing::File { name, size } => (name_here(name), *size, None),
            Listing::Folder { name, bytes, .. } => {
                let root = (self.staging_dir())
                    .ok_or_else(|| CoreError::storage("there is nowhere to unpack a folder"))?;
                let staging = Staging::new(root, *bytes, MAX_FILES);
                (name_here(name), *bytes, Some(staging))
            }
            _ => {
                return Err(CoreError::invalid(
                    "this code sends something Waft can't take",
                ));
            }
        };
        // A folder is unpacked beside the store before it goes in.
        let needed = match &staging {
            Some(_) => total.saturating_mul(2),
            None => total,
        };
        let room = self.check_room(&sink, needed, total, false)?;
        let folders = HashSet::from_iter(staging.is_some().then(|| name.clone()));
        let items = vec![ItemSummary {
            name,
            size: total,
            text: None,
        }];
        let receive = self.begin_receive(Recipient::Wormhole, items, folders)?;
        let id = receive.id.clone();
        let (inner, task_id) = (self.clone(), id.clone());
        n0_future::task::spawn(async move {
            let (inner, task_id) = (&inner, &task_id);
            let carry = |sink: OfferAnswer, cancel| async move {
                let Ok(sink) = sink else {
                    return End::Cancelled;
                };
                let cancel = &cancel;
                let leg = |report: Reporter| async move {
                    let arriving = ToStore::new(&inner.node.blobs, room, needed);
                    let accepting =
                        inner.accept_wormhole(incoming, staging, &arriving, &canceller, &report);
                    telling(&canceller, cancel, accepting).await?;
                    // `arriving` holds the room until the files are saved.
                    let stored = std::future::ready(Ok(arriving.take(&inner.node.blobs)));
                    (inner.save_stored(task_id, total, stored, &sink, cancel, &report)).await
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

    /// Accepts a Wormhole offer; every file of it is in `arriving` at `Ok`.
    async fn accept_wormhole(
        &self,
        incoming: Incoming,
        staging: Option<Staging>,
        arriving: &ToStore,
        canceller: &Canceller,
        report: &Reporter,
    ) -> Ended<()> {
        let (unpacking, folder) = (arriving.clone(), staging.is_some());
        let mut accepted = Accepted::new(Box::new(arriving.clone()), canceller.token());
        accepted.events = self.wormhole_events(report, move |done| {
            if folder {
                unpacking.landed(|a| a.staged = done);
            }
        });
        let received = incoming.accept(accepted, staging).await;
        if received.arrived() {
            return Ok(());
        }
        tracing::warn!(error = ?received.error, "wormhole: receive ended early");
        Err(match received.error {
            Some(Error::Cancelled | Error::GaveUp) => End::Cancelled,
            Some(error) => End::Failed(core_error(error)),
            None => End::Failed(CoreError::storage(UNWRITTEN)),
        })
    }

    /// Where a folder sent by code is unpacked before its files are stored.
    fn staging_dir(&self) -> Option<PathBuf> {
        (self.platform.data_dir()).map(|dir| dir.join("wormhole-staging"))
    }

    /// Deletes what a crash left half unpacked. Called before any receive, so
    /// it lists none that is under way.
    pub(crate) fn sweep_staging(&self) {
        let left = (self.staging_dir()).and_then(|dir| std::fs::read_dir(dir).ok());
        let left: Vec<_> = left.into_iter().flatten().flatten().collect();
        if !left.is_empty() {
            tokio::task::spawn_blocking(move || {
                for folder in left {
                    let _ = std::fs::remove_dir_all(folder.path());
                }
            });
        }
    }
}

/// Runs `work` to its end, also when the transfer is cancelled: `canceller`
/// tells it, so that the other side hears of it and nothing half done is left.
async fn telling<T>(
    canceller: &Canceller,
    cancel: &watch::Receiver<bool>,
    work: impl Future<Output = T>,
) -> T {
    let mut cancel = cancel.clone();
    let mut work = std::pin::pin!(work);
    tokio::select! {
        done = &mut work => return done,
        () = cancelled(&mut cancel) => canceller.cancel(),
    }
    work.await
}

/// The name a file or folder of a sender gets here: its own where that is safe.
fn name_here(path: &str) -> String {
    let part = |part: &str| match safe_relative_path(part) {
        Ok(_) => part.to_owned(),
        Err(_) => safe_name(part),
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}

/// How a send that failed ends.
fn send_error(error: Error) -> End {
    match error {
        Error::Cancelled => End::Cancelled,
        Error::NotSaved(FailReason::HashMismatch) => End::Failed(CoreError::network(
            "the file arrived damaged at the other end",
        )),
        Error::NotSaved(_) => End::Failed(not_saved()),
        Error::Source => End::Failed(CoreError::storage("a file to send could not be read")),
        error => End::Failed(core_error(error)),
    }
}

/// The crate's errors hold no name, code or address, so its words can be shown.
fn core_error(error: Error) -> CoreError {
    match error {
        Error::WrongCode => CoreError::WrongCode,
        Error::Cancelled => CoreError::Cancelled,
        Error::CodeInUse => CoreError::invalid("this Wormhole code is already in use"),
        Error::ServerNotAllowed => {
            CoreError::invalid("this Wormhole link names a mailbox server Waft won't use")
        }
        Error::TooLarge => CoreError::invalid(format!(
            "a folder sent by code can hold at most {MAX_FILES} files, and no more than it says"
        )),
        Error::Invalid(_) | Error::Unsupported(_) => {
            CoreError::invalid(format!("with a Wormhole code, {error}"))
        }
        Error::Declined(_) | Error::NotSaved(_) | Error::Staging(_) => {
            CoreError::storage(UNWRITTEN)
        }
        error => CoreError::network(error.to_string()),
    }
}

/// Where a receive's files go: the store, which the save then moves them out of.
#[derive(Clone)]
struct ToStore {
    store: Store,
    arriving: Arc<Mutex<Arriving>>,
}

struct Arriving {
    room: Room,
    /// The bytes that will be written before the save, and those that were.
    needed: u64,
    staged: u64,
    stored: u64,
    files: Vec<(String, Hash)>,
    /// Each file's from the moment it is stored: another receive that saves
    /// the same bytes would delete them otherwise.
    lease: Lease,
}

impl ToStore {
    fn new(blobs: &Blobs, room: Room, needed: u64) -> Self {
        Self {
            store: blobs.inbox().clone(),
            arriving: Arc::new(Mutex::new(Arriving {
                room,
                needed,
                staged: 0,
                stored: 0,
                files: Vec::new(),
                lease: blobs.receive_lease(),
            })),
        }
    }

    /// Notes bytes written: they need no room any more.
    fn landed(&self, note: impl FnOnce(&mut Arriving)) {
        let mut arriving = lock(&self.arriving);
        note(&mut arriving);
        let left = (arriving.needed)
            .saturating_sub(arriving.staged)
            .saturating_sub(arriving.stored);
        arriving.room.left(left);
    }

    /// The files that arrived, for the save.
    fn take(&self, blobs: &Blobs) -> (Collection, Lease) {
        let mut arriving = lock(&self.arriving);
        let files = std::mem::take(&mut arriving.files);
        let lease = std::mem::replace(&mut arriving.lease, blobs.receive_lease());
        (files.into_iter().collect(), lease)
    }
}

impl Destination for ToStore {
    /// The room is held already ([`Inner::check_room`]).
    fn prepare(&self, _: &[Item]) -> BoxFuture<std::result::Result<(), DeclineReason>> {
        Box::pin(async { Ok(()) })
    }

    fn partial(&self, _: &Item) -> BoxFuture<Option<(u64, SourceReader)>> {
        Box::pin(async { None })
    }

    fn open(
        &self,
        item: &Item,
        _: u64,
    ) -> BoxFuture<std::result::Result<Box<dyn ItemWriter>, FailReason>> {
        let name = name_here(item.path.as_deref().unwrap_or_default());
        let to = self.clone();
        Box::pin(async move {
            let (chunks, rx) = mpsc::channel(8);
            let store = to.store.clone();
            let adding = tokio::spawn(async move { add_chunks(&store, rx).await });
            Ok(Box::new(Writer {
                to,
                name,
                chunks,
                adding,
            }) as Box<dyn ItemWriter>)
        })
    }

    /// Wormhole sends only files.
    fn dir(&self, item: &Item) -> BoxFuture<ItemResult> {
        let failed = ItemResult::failed(&item.id, FailReason::NotSaved);
        Box::pin(async { failed })
    }

    fn text(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.dir(item)
    }

    fn discard_partials(&self) -> BoxFuture<()> {
        Box::pin(async {})
    }
}

/// One file on its way into the store.
struct Writer {
    to: ToStore,
    name: String,
    chunks: mpsc::Sender<std::io::Result<bytes::Bytes>>,
    adding: JoinHandle<Result<TempTag>>,
}

impl ItemWriter for Writer {
    fn write(&mut self, bytes: bytes::Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        let (to, chunks, len) = (self.to.clone(), self.chunks.clone(), bytes.len() as u64);
        Box::pin(async move {
            // Closed: the store couldn't write.
            (chunks.send(Ok(bytes)).await).map_err(|_| FailReason::NotSaved)?;
            to.landed(|a| a.stored += len);
            Ok(())
        })
    }

    fn commit(self: Box<Self>, _: Intent) -> BoxFuture<ItemResult> {
        let Self {
            to,
            name,
            chunks,
            adding,
        } = *self;
        drop(chunks);
        Box::pin(async move {
            match adding.await {
                Ok(Ok(tag)) => {
                    let mut arriving = lock(&to.arriving);
                    let hash = arriving.lease.add(tag);
                    arriving.files.push((name, hash));
                    ItemResult::new("", Status::Received)
                }
                _ => ItemResult::failed("", FailReason::NotSaved),
            }
        })
    }

    fn keep(self: Box<Self>) -> BoxFuture<()> {
        self.discard()
    }

    fn discard(self: Box<Self>) -> BoxFuture<()> {
        Box::pin(async move {
            let cut = std::io::Error::other("the receive stopped");
            let _ = self.chunks.send(Err(cut)).await;
            let _ = self.adding.await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_network::Device;

    #[test]
    fn a_long_name_keeps_its_ending() {
        let long = format!("{}.pdf", "x".repeat(244));
        assert_eq!(name_here(&long), long);
        assert_eq!(name_here(&format!("d/{long}")), format!("d/{long}"));
        assert_eq!(name_here("d/what?.pdf"), "d/what_.pdf");
        for bad in ["..", "CON", "\u{202E}x", &"x".repeat(300)] {
            assert!(safe_relative_path(&name_here(bad)).is_ok(), "{bad:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_of_a_folder_outlives_another_receive_of_the_same_bytes() {
        let device = Device::start("A").await;
        let inner = &device.core.inner;
        let blobs = &inner.node.blobs;
        let room = inner.check_room(&ReceiveSink::DownloadDir, 1, 1, false);
        let to = ToStore::new(blobs, room.unwrap(), 1);
        let bytes = vec![7; 100_000];
        let item = Item {
            path: Some("d/a.bin".into()),
            ..Item::default()
        };
        let mut writer = to.open(&item, 0).await.unwrap();
        writer.write(bytes.clone().into()).await.unwrap();
        assert!(writer.commit(Intent::default()).await.arrived());

        // While the folder's next file arrives, another receive saves the same bytes.
        let mut other = blobs.receive_lease();
        let same = other.add(blobs.inbox().add_bytes(bytes).temp_tag().await.unwrap());
        let out = tempfile::tempdir().unwrap();
        let retiring = blobs.retiring();
        (retiring.move_out(same, &out.path().join("a.bin")))
            .await
            .unwrap();
        drop(other);
        // Waits for the delete, if nothing else holds the bytes.
        retiring.finish().await;

        let (files, _lease) = to.take(blobs);
        let (name, hash) = files.iter().next().unwrap();
        assert_eq!((name.as_str(), *hash), ("d/a.bin", same));
        assert!(blobs.inbox().blobs().has(*hash).await.unwrap());
    }
}
