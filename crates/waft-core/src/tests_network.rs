//! Two (or three) in-process Cores talking over loopback, mostly through the
//! `Core` interface (some reach `core.inner` to arrange or observe). The
//! relay never answers in tests (`net::relay_mode`), so everything here runs
//! on direct addresses, as on an offline LAN.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::broadcast;

use crate::pairing::Flow;
use crate::*;

const WAIT: Duration = Duration::from_secs(60);

// Fixed sleeps make tests flaky: on a busy CI runner "1 s is enough" stops
// being true. To wait for something to happen, use `Device::until` (state) or
// `Device::wait` (an event). Sleep only through these three, which say why,
// and `no_bare_sleeps` keeps it so.

/// The gap between checks in a polling loop that has its own timeout.
async fn poll_gap(d: Duration) {
    nap(d).await;
}

/// Proves something does *not* happen within `d`: it can only pass wrongly,
/// never fail wrongly.
pub(crate) async fn quiet_for(d: Duration) {
    nap(d).await;
}

/// Pacing that is part of the scenario: a person's delay, a slow write, a
/// timer window the test must span. Never use it to wait for a result.
async fn pause(d: Duration) {
    nap(d).await;
}

async fn nap(d: Duration) {
    tokio::time::sleep(d).await;
}

#[test]
fn no_bare_sleeps() {
    let needle = concat!("time::", "sleep");
    let bare = include_str!("tests_network.rs").matches(needle).count();
    assert_eq!(
        bare, 1,
        "tests_network.rs calls {needle} outside `nap`. To wait for something to \
         happen, use Device::until or Device::wait; a fixed sleep turns flaky on a \
         busy runner. Only to prove nothing happens, or to pace the scenario, use \
         quiet_for or pause."
    );
}

pub(crate) struct TestPlatform {
    name: String,
    kind: DeviceKind,
    secrets: Mutex<Vec<(String, Vec<u8>)>>,
    data: tempfile::TempDir,
    downloads: tempfile::TempDir,
    notes: Mutex<Vec<Notification>>,
    /// What a `ReceiveSink::Browser` receive wrote.
    sunk: Arc<Mutex<Sunk>>,
    /// Whether a VPN takes the local network, as Android reports.
    vpn: std::sync::atomic::AtomicBool,
    /// No screen, as the headless holder (issue #295).
    headless: std::sync::atomic::AtomicBool,
    /// When set, the next item read waits for it: an import that takes a while.
    gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    /// The push ID this device gives Contacts, as Android with Play Services would.
    pub(crate) push: Mutex<Option<String>>,
    /// The push IDs this device asked to wake: the fake push seam.
    wakes: Mutex<Vec<String>>,
    /// Sends no wakes, as the browser (#435).
    no_wake: std::sync::atomic::AtomicBool,
    /// Each call to keep the app running, in order.
    awake: Mutex<Vec<bool>>,
    /// The next picked-folder receive stops after this many bytes: failing
    /// (`false`) or hanging until cancelled (`true`). Taken once it stops.
    pub(crate) sink_stop: Arc<Mutex<Option<(u64, bool)>>>,
    /// A file another app saves into the picked folder during the next write.
    appears: Arc<Mutex<Option<String>>>,
    /// The picked folder's next file, once in place, waits here to close.
    closing: Arc<Mutex<Option<Gate>>>,
    /// Each write to the picked folder blocks for this many milliseconds.
    slow_ms: Arc<std::sync::atomic::AtomicU64>,
}

/// Says it was reached, then waits to be let through.
type Gate = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// A `FileSink` that keeps what it is given, and the largest piece it got.
#[derive(Default)]
struct Sunk {
    files: std::collections::BTreeMap<String, Vec<u8>>,
    open: Option<String>,
    biggest_chunk: usize,
    aborted: bool,
    finished: bool,
    taken: Vec<String>,
    /// The folder the page saved into; `None` for a download it asked for.
    folder: Option<String>,
    /// The browser refuses to finish a file.
    refuses: bool,
}

struct TestSink(Arc<Mutex<Sunk>>);

impl FileSink for TestSink {
    fn exists(&self, path: String) -> BoxFuture<Result<bool>> {
        let sunk = self.0.lock().unwrap();
        let there = sunk.taken.contains(&path) || sunk.files.contains_key(&path);
        Box::pin(async move { Ok(there) })
    }

    fn open(&self, path: String) -> BoxFuture<Result<()>> {
        let mut sunk = self.0.lock().unwrap();
        assert!(sunk.open.is_none(), "one file at a time");
        sunk.files.insert(path.clone(), Vec::new());
        sunk.open = Some(path);
        Box::pin(async { Ok(()) })
    }

    fn write_chunk(&self, data: Vec<u8>) -> BoxFuture<Result<()>> {
        let mut sunk = self.0.lock().unwrap();
        sunk.biggest_chunk = sunk.biggest_chunk.max(data.len());
        let path = sunk.open.clone().expect("a file is open");
        sunk.files.get_mut(&path).unwrap().extend(data);
        Box::pin(async { Ok(()) })
    }

    fn close(&self) -> BoxFuture<Result<Option<String>>> {
        let mut sunk = self.0.lock().unwrap();
        if sunk.refuses {
            return Box::pin(async { Err(CoreError::storage("refused")) });
        }
        sunk.open = None;
        Box::pin(async { Ok(None) })
    }

    fn abort(&self) -> BoxFuture<Result<()>> {
        let mut sunk = self.0.lock().unwrap();
        sunk.aborted = true;
        if let Some(path) = sunk.open.take() {
            sunk.files.remove(&path);
        }
        Box::pin(async { Ok(()) })
    }

    fn finish(&self) -> BoxFuture<Result<()>> {
        self.0.lock().unwrap().finished = true;
        Box::pin(async { Ok(()) })
    }

    fn landed(&self, _id: &TransferId) -> BoxFuture<Option<String>> {
        let folder = self.0.lock().unwrap().folder.clone();
        Box::pin(async { folder })
    }
}

/// Stands in for Android's picked folder: writes `<name>.part` in `dir`
/// (`/` as `_`), renamed over any file there on close, deleted on abort,
/// left for `resume` on keep. A folder whose name has `no-append` stands in
/// for a provider that can't reopen a file to append.
struct TreeSink {
    dir: PathBuf,
    /// The open file, its part, and the name it closes as.
    open: Mutex<Option<(std::fs::File, PathBuf, String)>>,
    appends: bool,
    stop: Arc<Mutex<Option<(u64, bool)>>>,
    appears: Arc<Mutex<Option<String>>>,
    closing: Arc<Mutex<Option<Gate>>>,
    slow_ms: Arc<std::sync::atomic::AtomicU64>,
}

impl TreeSink {
    fn at(&self, name: &str) -> PathBuf {
        self.dir.join(name.replace('/', "_"))
    }
    fn part(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{}.part", name.replace('/', "_")))
    }
}

impl FileSink for TreeSink {
    fn exists(&self, path: String) -> BoxFuture<Result<bool>> {
        let there = self.at(&path).exists();
        Box::pin(async move { Ok(there) })
    }

    fn open(&self, path: String) -> BoxFuture<Result<()>> {
        let part = self.part(&path);
        let file = std::fs::File::create(&part).map_err(CoreError::storage);
        let opened = file.map(|f| *self.open.lock().unwrap() = Some((f, part, path)));
        Box::pin(async move { opened })
    }

    fn write_chunk(&self, data: Vec<u8>) -> BoxFuture<Result<()>> {
        use std::io::Write;
        if let Some(name) = self.appears.lock().unwrap().take() {
            std::fs::write(self.at(&name), b"not from a peer").unwrap();
        }
        let mut stop = self.stop.lock().unwrap();
        if let Some((left, hang)) = *stop {
            if (data.len() as u64) > left {
                *stop = None;
                if hang {
                    return Box::pin(std::future::pending());
                }
                return Box::pin(async { Err(CoreError::storage("the disk is full")) });
            }
            *stop = Some((left - data.len() as u64, hang));
        }
        let mut open = self.open.lock().unwrap();
        let written = open.as_mut().expect("a file is open").0.write_all(&data);
        let slow = self.slow_ms.load(std::sync::atomic::Ordering::Relaxed);
        // Blocks the thread, so what arrives meanwhile is all seen at once, as
        // on a machine too busy to run the receive.
        std::thread::sleep(Duration::from_millis(slow));
        Box::pin(async move { written.map_err(CoreError::storage) })
    }

    fn close(&self) -> BoxFuture<Result<Option<String>>> {
        let (file, part, name) = self.open.lock().unwrap().take().expect("a file is open");
        drop(file);
        let renamed = std::fs::rename(part, self.at(&name))
            .map(|()| Some(format!("content://saved/{name}")))
            .map_err(CoreError::storage);
        let gate = self.closing.lock().unwrap().take();
        Box::pin(async move {
            if let Some((reached, go)) = gate {
                let _ = reached.send(());
                let _ = go.await;
            }
            renamed
        })
    }

    fn abort(&self) -> BoxFuture<Result<()>> {
        if let Some((file, part, _)) = self.open.lock().unwrap().take() {
            drop(file);
            let _ = std::fs::remove_file(part);
        }
        Box::pin(async { Ok(()) })
    }

    fn rename(&self, path: String) -> BoxFuture<Result<()>> {
        self.open
            .lock()
            .unwrap()
            .as_mut()
            .expect("a file is open")
            .2 = path;
        Box::pin(async { Ok(()) })
    }

    fn finish(&self) -> BoxFuture<Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn can_resume(&self) -> bool {
        true
    }

    fn resume(&self, path: String, kept: Option<String>) -> BoxFuture<Result<(u64, String)>> {
        let part = self.part(&path);
        let carried =
            kept.filter(|k| self.appends && part == std::path::Path::new(k) && part.exists());
        let file = match carried {
            Some(_) => std::fs::OpenOptions::new().append(true).open(&part),
            None => std::fs::File::create(&part),
        };
        let opened = file.map_err(CoreError::storage).and_then(|f| {
            let held = f.metadata().map_err(CoreError::storage)?.len();
            let kept = part.to_string_lossy().into_owned();
            *self.open.lock().unwrap() = Some((f, part, path));
            Ok((held, kept))
        });
        Box::pin(async move { opened })
    }

    fn keep(&self) -> BoxFuture<Result<()>> {
        drop(self.open.lock().unwrap().take());
        Box::pin(async { Ok(()) })
    }

    fn written(&self) -> BoxFuture<Result<Box<dyn std::io::Read + Send>>> {
        let part = self.open.lock().unwrap().as_ref().unwrap().1.clone();
        let file = std::fs::File::open(part).map_err(CoreError::storage);
        Box::pin(async move { Ok(Box::new(file?) as _) })
    }

    fn discard(&self, kept: String) -> BoxFuture<Result<()>> {
        let _ = std::fs::remove_file(kept);
        Box::pin(async { Ok(()) })
    }

    fn existing(&self, path: String) -> BoxFuture<Result<Option<crate::Existing>>> {
        let file = std::fs::File::open(self.at(&path)).ok();
        let existing = file.and_then(|f| {
            Some(crate::Existing {
                at: format!("content://saved/{path}"),
                len: f.metadata().ok()?.len(),
                bytes: Box::new(f),
            })
        });
        Box::pin(async move { Ok(existing) })
    }
}

impl TestPlatform {
    fn new(name: &str, kind: DeviceKind) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            kind,
            secrets: Mutex::default(),
            data: tempfile::tempdir().unwrap(),
            downloads: tempfile::tempdir().unwrap(),
            notes: Mutex::default(),
            sunk: Arc::default(),
            vpn: Default::default(),
            headless: Default::default(),
            gate: Mutex::default(),
            push: Mutex::default(),
            wakes: Mutex::default(),
            no_wake: Default::default(),
            awake: Mutex::default(),
            sink_stop: Arc::default(),
            appears: Arc::default(),
            closing: Arc::default(),
            slow_ms: Arc::default(),
        })
    }
}

impl Platform for TestPlatform {
    fn vpn_takes_lan(&self) -> bool {
        self.vpn.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn default_device_name(&self) -> String {
        self.name.clone()
    }

    fn device_kind(&self) -> DeviceKind {
        self.kind
    }

    fn headless(&self) -> bool {
        self.headless.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn load_secret(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let secrets = self.secrets.lock().unwrap();
        Ok(secrets
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, s)| s.clone()))
    }

    fn store_secret(&self, name: &str, secret: &[u8]) -> Result<()> {
        let mut secrets = self.secrets.lock().unwrap();
        secrets.push((name.into(), secret.to_vec()));
        Ok(())
    }

    fn notify(&self, note: Notification) {
        self.notes.lock().unwrap().push(note);
    }

    fn push_id(&self) -> Option<String> {
        self.push.lock().unwrap().clone()
    }

    fn wake(&self, push_id: String) {
        self.wakes.lock().unwrap().push(push_id);
    }

    fn can_wake(&self) -> bool {
        !self.no_wake.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// `fd:<path>` stands in for an Android content URI: handed over as an open file.
    fn read_item(&self, source: ItemSource) -> BoxFuture<Result<ItemData>> {
        let gate = self.gate.lock().unwrap().take();
        Box::pin(async move {
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            match source {
                // `tree:<name>` stands in for an Android tree: a folder only
                // the platform lists, of two `mem:` files.
                ItemSource::Path { path } if path.starts_with("tree:") => {
                    let file = |name: &str, text: &str| SendItem {
                        name: name.into(),
                        size: text.len() as u64,
                        files: None,
                        source: ItemSource::Path {
                            path: format!("mem:{text}"),
                        },
                    };
                    Ok(ItemData::Folder {
                        name: path["tree:".len()..].into(),
                        files: vec![file("a.txt", "aa"), file("sub/b.txt", "bbb")],
                    })
                }
                // `mem:<text>` stands in for a browser `File`.
                ItemSource::Path { path } => Ok(match path.strip_prefix("fd:") {
                    Some(path) => ItemData::File(std::fs::File::open(path).unwrap()),
                    None => match path.strip_prefix("mem:") {
                        // Read in two chunks, as a browser `File` streams.
                        Some(text) => {
                            let (tx, chunks) = tokio::sync::mpsc::channel(2);
                            let (one, two) = text.as_bytes().split_at(text.len() / 2);
                            tx.try_send(Ok(one.to_vec())).unwrap();
                            tx.try_send(Ok(two.to_vec())).unwrap();
                            ItemData::Chunks {
                                size: text.len() as u64,
                                chunks,
                            }
                        }
                        None => ItemData::Path(path.into()),
                    },
                }),
                ItemSource::Browser { .. } | ItemSource::Text { .. } => {
                    Err(CoreError::unimplemented("browser"))
                }
            }
        })
    }

    fn keep_alive(&self, on: bool) {
        self.awake.lock().unwrap().push(on);
    }

    /// The browser's page (no folder), and Android's picked folders (`content://`
    /// stands in for a tree URI, written into `downloads`).
    fn receive_sink(
        &self,
        folder: Option<String>,
        _files: usize,
    ) -> BoxFuture<Result<Option<Box<dyn FileSink>>>> {
        let sink: Option<Box<dyn FileSink>> = match folder {
            None => Some(Box::new(TestSink(self.sunk.clone()))),
            Some(f) if f.starts_with("content://") => Some(Box::new(TreeSink {
                dir: self.downloads.path().to_owned(),
                open: Mutex::default(),
                appends: !f.contains("no-append"),
                stop: self.sink_stop.clone(),
                appears: self.appears.clone(),
                closing: self.closing.clone(),
                slow_ms: self.slow_ms.clone(),
            })),
            Some(_) => None,
        };
        Box::pin(async move { Ok(sink) })
    }

    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.data.path().to_owned())
    }

    fn download_dir(&self) -> Option<PathBuf> {
        Some(self.downloads.path().to_owned())
    }
}

pub(crate) struct Device {
    pub(crate) core: Core,
    pub(crate) platform: Arc<TestPlatform>,
    storage: Arc<MemoryStorage>,
    events: broadcast::Receiver<CoreEvent>,
    /// Whom [`Self::accept_from`] answers for, kept over a restart like a
    /// person who keeps tapping Accept.
    accepting: std::sync::Mutex<Vec<ContactId>>,
}

impl Device {
    pub(crate) async fn start(name: &str) -> Self {
        Self::start_as(name, DeviceKind::Computer).await
    }

    async fn start_as(name: &str, kind: DeviceKind) -> Self {
        Self::open(TestPlatform::new(name, kind), Arc::default()).await
    }

    /// Quits and starts again on the same saved state, on a new port.
    pub(crate) async fn restart(self) -> Self {
        let Self {
            core,
            platform,
            storage,
            accepting,
            ..
        } = self;
        core.shutdown().await;
        drop(core);
        let device = Self::open(platform, storage).await;
        for from in accepting.into_inner().unwrap() {
            device.accept_from(&from);
        }
        device
    }

    async fn open(platform: Arc<TestPlatform>, storage: Arc<MemoryStorage>) -> Self {
        let core = Core::start(platform.clone(), storage.clone())
            .await
            .unwrap();
        // Nobody on the test LAN should see these devices.
        core.set_discoverability(Discoverability::ContactsOnly)
            .unwrap();
        let events = core.subscribe();
        Self {
            core,
            platform,
            storage,
            events,
            accepting: Default::default(),
        }
    }

    pub(crate) fn id(&self) -> ContactId {
        ContactId(self.core.my_device().id)
    }

    /// Waits for the first event `pick` returns something for.
    #[track_caller]
    pub(crate) fn wait<'a, T: 'a>(
        &'a mut self,
        pick: impl FnMut(&CoreEvent) -> Option<T> + 'a,
    ) -> impl std::future::Future<Output = T> + 'a {
        let at = std::panic::Location::caller();
        async move {
            match try_next_event(&mut self.events, pick).await {
                Ok(found) => found,
                Err(seen) => panic!(
                    "event in time, waited at {at}\nevents seen meanwhile:\n{seen}\n{}",
                    self.state()
                ),
            }
        }
    }

    /// What a timed-out wait prints, so a flaky failure says where it stood.
    fn state(&self) -> String {
        let core = &self.core;
        let short = |v: String| v.chars().take(4000).collect::<String>();
        format!(
            "{} at the timeout:\n  transfers: {}\n  outbox: {}\n  contacts: {}\n  history (newest 3): {}",
            self.platform.name,
            short(format!("{:?}", core.transfers())),
            short(format!("{:?}", core.outbox())),
            short(format!(
                "{:?}",
                core.contacts()
                    .iter()
                    .map(|c| (&c.name, c.online, c.holds, c.seals))
                    .collect::<Vec<_>>()
            )),
            short(format!(
                "{:?}",
                core.history().into_iter().take(3).collect::<Vec<_>>()
            )),
        )
    }

    pub(crate) async fn finished(&mut self, id: &TransferId) -> TransferOutcome {
        self.wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id: got,
                change: TransferChange::Finished { outcome },
            }) if got == id => Some(outcome.clone()),
            _ => None,
        })
        .await
    }

    /// The next incoming transfer's id.
    /// Waits until `check` holds for the current state (not for a buffered event).
    /// A timeout names the test line that waited.
    #[track_caller]
    pub(crate) fn until<'a>(
        &'a self,
        mut check: impl FnMut(&Core) -> bool + 'a,
    ) -> impl std::future::Future<Output = ()> + 'a {
        let at = std::panic::Location::caller();
        async move {
            let waited = tokio::time::timeout(WAIT, async {
                while !check(&self.core) {
                    poll_gap(Duration::from_millis(50)).await;
                }
            });
            if waited.await.is_err() {
                panic!("state in time, waited at {at}\n{}", self.state());
            }
        }
    }

    async fn conflict(&mut self) -> ReceiveConflict {
        self.wait(|e| match e {
            CoreEvent::Questions(q) => q.conflicts.first().cloned(),
            _ => None,
        })
        .await
    }

    async fn pair_request(&mut self) -> PairRequest {
        self.wait(|e| match e {
            CoreEvent::PairRequest(r) => Some(r.clone()),
            _ => None,
        })
        .await
    }

    pub(crate) async fn incoming(&mut self) -> TransferId {
        self.wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change:
                    TransferChange::Started {
                        direction: Direction::Receive,
                        ..
                    },
            }) => Some(id.clone()),
            _ => None,
        })
        .await
    }

    /// Answers yes to every offer from `from`, as a person tapping Accept:
    /// contacts always ask (#308). It ends with this Core, so a restarted
    /// Device needs it again.
    pub(crate) fn accept_from(&self, from: &ContactId) {
        self.accepting.lock().unwrap().push(from.clone());
        let inner = Arc::downgrade(&self.core.inner);
        let mut events = self.core.subscribe();
        let from = from.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(CoreEvent::IncomingOffer(o))
                        if o.from == from && !o.declined && o.instead_of.is_none() =>
                    {
                        let Some(inner) = inner.upgrade() else { return };
                        let _ = inner.transfers.respond(&o.id, true);
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => {}
                }
            }
        });
    }

    /// The offer this device is asking about now, read from its questions:
    /// unlike [`Self::offered`], one a busy event stream dropped still counts.
    pub(crate) async fn asked(&self) -> IncomingOffer {
        self.until(|core| core.questions().offers.iter().any(|o| !o.declined))
            .await;
        let offers = self.core.questions().offers;
        offers.into_iter().find(|o| !o.declined).unwrap()
    }

    /// The next offer this device is asked about. Answer offers from this,
    /// not [`Self::incoming`]: `Started` comes before an offer takes an answer.
    pub(crate) async fn offered(&mut self) -> IncomingOffer {
        self.wait(|e| match e {
            CoreEvent::IncomingOffer(o) if !o.declined => Some(o.clone()),
            _ => None,
        })
        .await
    }

    pub(crate) fn file(&self, name: &str, contents: &[u8]) -> SendItem {
        let path = self.platform.data.path().join(name);
        std::fs::write(&path, contents).unwrap();
        SendItem {
            name: name.into(),
            size: contents.len() as u64,
            files: None,
            source: ItemSource::Path {
                path: path.to_string_lossy().into_owned(),
            },
        }
    }

    /// What the page was given to keep.
    pub(crate) fn page_files(&self) -> std::collections::BTreeMap<String, Vec<u8>> {
        self.platform.sunk.lock().unwrap().files.clone()
    }

    /// The page's browser won't finish a file.
    pub(crate) fn page_refuses(&self) {
        self.platform.sunk.lock().unwrap().refuses = true;
    }

    pub(crate) fn data_dir(&self) -> &std::path::Path {
        self.platform.data.path()
    }

    pub(crate) fn downloads_dir(&self) -> &std::path::Path {
        self.platform.downloads.path()
    }

    pub(crate) fn downloaded(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.platform.downloads.path().join(name)).unwrap()
    }

    /// Shares `item` by link; the transfer and its URL.
    async fn share(&mut self, item: SendItem) -> (TransferId, String) {
        let sent = self
            .core
            .send_one(vec![item], Recipient::Link)
            .await
            .unwrap();
        let url = self
            .wait(|e| match e {
                CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::LinkReady { url, .. },
                    ..
                }) => Some(url.clone()),
                _ => None,
            })
            .await;
        (sent, url)
    }
}

async fn next_event<T>(
    events: &mut broadcast::Receiver<CoreEvent>,
    pick: impl FnMut(&CoreEvent) -> Option<T>,
) -> T {
    match try_next_event(events, pick).await {
        Ok(found) => found,
        Err(seen) => panic!("event in time; events seen meanwhile:\n{seen}"),
    }
}

/// The first event `pick` returns something for, or, after [`WAIT`], the
/// events that went by instead (the last 30, each cut short).
async fn try_next_event<T>(
    events: &mut broadcast::Receiver<CoreEvent>,
    mut pick: impl FnMut(&CoreEvent) -> Option<T>,
) -> Result<T, String> {
    let mut seen = std::collections::VecDeque::new();
    let found = tokio::time::timeout(WAIT, async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Some(found) = pick(&event) {
                        return found;
                    }
                    if seen.len() == 30 {
                        seen.pop_front();
                    }
                    seen.push_back(format!("{event:?}").chars().take(300).collect::<String>());
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    seen.push_back(format!("({n} lagged)"))
                }
                Err(e) => panic!("events closed: {e}"),
            }
        }
    })
    .await;
    found.map_err(|_| {
        seen.iter()
            .map(|e| format!("  {e}"))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

/// `a` invites, `b` joins by link; both end up with the other as a contact.
async fn paired() -> (Device, Device) {
    paired_as(DeviceKind::Computer).await
}

/// Like [`paired`], with the joining device `b` announcing itself as `kind`.
async fn paired_as(kind: DeviceKind) -> (Device, Device) {
    let mut a = Device::start("Alpha").await;
    let b = Device::start_as("Bravo", kind).await;
    pair(&mut a, &b).await;
    (a, b)
}

pub(crate) async fn pair(a: &mut Device, b: &Device) {
    let invite = a.core.create_invite_link().await.unwrap();
    assert!(
        peerdrop::v2::Code::parse(&invite.code).is_ok(),
        "{}",
        invite.code
    );
    // A link without a route can't be joined (#192): the core waits for one first.
    assert_ne!(
        link_payload(&invite.url)["addr"]["addrs"],
        serde_json::json!([])
    );
    let host = async {
        let request = a
            .wait(|e| match e {
                CoreEvent::PairRequest(r) => Some(r.clone()),
                _ => None,
            })
            .await;
        assert_eq!(request.name, b.platform.name);
        assert!(request.via_link && request.code.is_none());
        a.core.respond_to_pair_request(&request.id, true).unwrap();
        a.wait(|e| match e {
            CoreEvent::Questions(q) => q.pair_requests.is_empty().then_some(()),
            _ => None,
        })
        .await;
        assert!(
            a.core.questions().pair_requests.is_empty(),
            "the question closes once answered"
        );
    };
    let (contact, ()) = tokio::join!(b.core.pair_by_link(&invite.url), host);
    let contact = contact.unwrap();
    assert_eq!(contact.id, a.id());
    assert_eq!(
        contact.name, a.platform.name,
        "the profile name arrives on pairing"
    );
    // Both sides: after pairing, presence meets over PeerDrop.
    let (a_id, b_id) = (a.id(), b.id());
    a.until(|core| core.contacts().iter().any(|c| c.id == b_id && c.online))
        .await;
    b.until(|core| core.contacts().iter().any(|c| c.id == a_id && c.online))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_keeps_the_device_kind_its_profile_announced() {
    let (a, b) = paired_as(DeviceKind::Phone).await;
    let seen_by_a = a.core.contacts().into_iter().find(|c| c.id == b.id());
    assert_eq!(seen_by_a.unwrap().device_kind, DeviceKind::Phone);
    let seen_by_b = b.core.contacts().into_iter().find(|c| c.id == a.id());
    assert_eq!(seen_by_b.unwrap().device_kind, DeviceKind::Computer);
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_then_send_on_the_lan_and_resend_from_history() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());

    let item = b.file("hello.txt", b"hello over the lan");
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_ne!(got, sent, "the receiver mints its own transfer id");
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("hello.txt"), b"hello over the lan");
    let from_b = TransferPeer::from(a.core.contacts().remove(0));
    let hello = ContentSummary {
        kind: ContentKind::Document,
        count: 1,
        size: 18,
        names: vec!["hello.txt".into()],
    };
    a.until(|_| {
        a.platform
            .notes
            .lock()
            .unwrap()
            .contains(&Notification::Received {
                id: got.clone(),
                alert: got.clone(),
                saved: true,
                from: Some(from_b.clone()),
                content: hello.clone(),
                already_here: false,
            })
    })
    .await;

    let row = b.core.history().into_iter().find(|h| h.id == sent).unwrap();
    // Both test devices run on one host, so a path can go through the host's
    // own VPN address (Tailscale's 100.64/10), which is rightly `direct`.
    // What must hold: the bytes never went through the relay.
    assert!(
        matches!(row.route, Some(Route::Local | Route::Direct)),
        "{:?}",
        row.route
    );
    assert_eq!(row.sources, vec![item]);

    let received = a.core.history().into_iter().find(|h| h.id == got).unwrap();
    assert!(received.saved_to.as_ref().unwrap().ends_with("hello.txt"));

    // Resend: same bytes, same name, so it is the same file: nothing is asked
    // or saved again, and History points at the file already there (#400).
    let a_id = a.id();
    b.until(|core| core.contacts().iter().any(|c| c.id == a_id && c.online))
        .await;
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert!(a.core.questions().conflicts.is_empty());
    assert!(!a.platform.downloads.path().join("hello (1).txt").exists());
    let row = a.core.history().into_iter().find(|h| h.id == got).unwrap();
    assert!(row.already_here);
    assert_eq!(
        row.saved_to
            .as_deref()
            .map(std::fs::canonicalize)
            .transpose()
            .unwrap(),
        received
            .saved_to
            .as_deref()
            .map(std::fs::canonicalize)
            .transpose()
            .unwrap(),
    );
    a.until(|_| {
        a.platform
            .notes
            .lock()
            .unwrap()
            .contains(&Notification::Received {
                id: got.clone(),
                alert: got.clone(),
                saved: true,
                from: Some(from_b.clone()),
                content: hello.clone(),
                already_here: true,
            })
    })
    .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Pasted text arrives as its file and, in History, ready to copy (#142).
#[tokio::test(flavor = "multi_thread")]
async fn sent_text_arrives_ready_to_copy() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let text = "pässword: hunter2\nhttps://usewaft.app";
    let item = SendItem {
        name: "Text.txt".into(),
        size: text.len() as u64,
        files: None,
        source: ItemSource::Text { text: text.into() },
    };
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("Text.txt"), text.as_bytes());
    let received = a.core.history().into_iter().find(|h| h.id == got).unwrap();
    assert_eq!(received.items[0].text.as_deref(), Some(text));
    // The sender's History shows it too.
    let row = b.core.history().into_iter().find(|h| h.id == sent).unwrap();
    assert_eq!(row.items[0].text.as_deref(), Some(text));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Send again goes only to whoever missed the send: B declined, C got it (#221).
#[tokio::test(flavor = "multi_thread")]
async fn send_again_reaches_only_the_recipient_who_declined() {
    let (mut a, mut b) = paired().await;
    let mut c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    c.accept_from(&a.id());
    let (to_b, to_c) = (
        Recipient::Contact { id: b.id() },
        Recipient::Contact { id: c.id() },
    );
    let file = a.file("both.txt", b"both");
    let sent = a
        .core
        .send(vec![file], vec![to_b.clone(), to_c.clone()])
        .await
        .unwrap()
        .transfer
        .unwrap();
    let offer = b.offered().await;
    b.core.respond_to_offer(&offer.id, false).unwrap();
    let got = c.incoming().await;
    assert_eq!(c.finished(&got).await, TransferOutcome::Completed);
    a.finished(&sent).await;
    let row = a.core.history().into_iter().find(|h| h.id == sent).unwrap();
    assert_eq!(row.missed, vec![to_b.clone()]);

    let again = a.core.resend(&sent, None).await.unwrap();
    assert!(again.missing.is_empty());
    let again = again.transfer.unwrap();
    let offer = b.offered().await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("both.txt"), b"both");
    let row = a
        .core
        .history()
        .into_iter()
        .find(|h| h.id == again)
        .unwrap();
    assert_eq!(row.recipients, vec![to_b], "C gets nothing new");
    assert!(row.missed.is_empty());

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

fn nobody_answered() -> TransferOutcome {
    TransferOutcome::Failed {
        error: CoreError::NoAnswer,
    }
}

/// How long the person at `d` has to answer an offer.
fn answers_within(d: &Device, time: Duration) {
    *crate::platform::lock(&d.core.inner.transfers.prompt_wait) = time;
}

/// Nobody answering is not a no (#773): the sender hears which, and Send again
/// asks once more.
#[tokio::test(flavor = "multi_thread")]
async fn an_offer_nobody_answers_was_not_declined() {
    let (mut a, mut b) = paired().await;
    answers_within(&a, Duration::from_millis(300));
    let to_a = Recipient::Contact { id: a.id() };
    let file = b.file("later.txt", b"later");
    let sent = b.core.send_one(vec![file], to_a.clone()).await.unwrap();
    let offer = a.offered().await;
    assert_eq!(b.finished(&sent).await, nobody_answered());
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::NoAnswer);
    let row = row_of(&b.core, &sent);
    assert!(row.needs_attention);
    assert_eq!(row.missed, vec![to_a]);
    // Nobody here said no either, and the question is gone.
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Cancelled);
    assert!(a.core.questions().offers.is_empty());

    answers_within(&a, WAIT);
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let offer = a.offered().await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("later.txt"), b"later");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The Outbox doesn't ask someone again by itself (#773).
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_send_nobody_answers_leaves_the_outbox() {
    let (mut a, b) = paired().await;
    answers_within(&a, Duration::from_millis(300));
    let file = b.file("queued.txt", b"queued");
    b.core.enqueue(a.id(), vec![file]).unwrap();
    offered(&mut a).await;
    b.until(|core| core.outbox().is_empty()).await;
    // Its row stays, to send it again from.
    let row = &b.core.history()[0];
    assert_eq!(row.outcome, nobody_answered());
    assert_eq!(row.missed, vec![Recipient::Contact { id: a.id() }]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Nor does a holder with a copy kept beside the offer (#773).
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_beside_an_offer_nobody_answers_is_dropped() {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    // Long enough for the copy to reach its holder first.
    answers_within(&r, Duration::from_secs(5));
    let items = vec![a.file("beside.txt", b"beside")];
    let to_r = Recipient::Contact { id: r.id() };
    let sent = a.core.send_one(items, to_r).await.unwrap();
    r.offered().await;
    held_alongside(&a, &sent).await;
    assert_eq!(a.finished(&sent).await, nobody_answered());
    a.until(|core| core.outbox().is_empty()).await;
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(got_of(&a.core, &sent, &r.id()), Delivery::NoAnswer);
    assert!(r.core.questions().offers.is_empty(), "asked again");

    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

fn row_of(core: &Core, id: &TransferId) -> crate::HistoryEntry {
    (core.history().into_iter())
        .find(|h| h.id == *id)
        .expect("no History row")
}

/// What `core`'s History says `to` got of `id`.
fn got_of(core: &Core, id: &TransferId, to: &ContactId) -> Delivery {
    let key = crate::transfer::recipient_key(&Recipient::Contact { id: to.clone() });
    row_of(core, id).results[&key].delivery
}

/// Clearing a pending offer must not turn a browser download into a confirmed save.
#[tokio::test(flavor = "multi_thread")]
async fn clearing_history_keeps_a_browser_download_received_on_the_live_send() {
    let (mut sender, mut browser) = paired_as(DeviceKind::Browser).await;
    let to = Recipient::Contact { id: browser.id() };
    let files = vec![
        sender.file("one.txt", b"one"),
        sender.file("two.txt", b"two"),
    ];
    let sent = sender.core.send_one(files, to.clone()).await.unwrap();
    let offer = browser.offered().await;
    sender.core.clear_history().unwrap();
    browser
        .core
        .inner
        .transfers
        .respond_into(&offer.id, ReceiveSink::Browser)
        .unwrap();
    assert_eq!(
        browser.finished(&offer.id).await,
        TransferOutcome::Completed
    );
    assert_eq!(sender.finished(&sent).await, TransferOutcome::Completed);
    assert!(row_of(&browser.core, &offer.id).saved_to.is_none());
    assert_eq!(
        got_of(&browser.core, &offer.id, &sender.id()),
        Delivery::Received
    );
    assert!(sender.core.history().is_empty());
    let live = sender
        .core
        .transfers()
        .into_iter()
        .find(|t| t.id == sent)
        .unwrap();
    assert_eq!(
        live.results[&crate::transfer::recipient_key(&to)].delivery,
        Delivery::Received
    );
    sender.core.shutdown().await;
    browser.core.shutdown().await;
}

/// A browser that only asked for a download never reads as a confirmed save,
/// on either device, and a refused write is no arrival at all (#586).
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_download_is_received_not_saved() {
    let (mut a, mut b) = paired_as(DeviceKind::Browser).await;
    let to_b = Recipient::Contact { id: b.id() };
    let rounds = [
        (None, false, Delivery::Received, Delivery::Received),
        // Saved into the page's folder: only the browser itself knows yet.
        (
            Some("Photos"),
            false,
            Delivery::Delivered,
            Delivery::Received,
        ),
        (None, true, Delivery::Failed, Delivery::Failed),
    ];
    for (n, (folder, refuses, here, there)) in rounds.into_iter().enumerate() {
        {
            let mut sunk = b.platform.sunk.lock().unwrap();
            sunk.folder = folder.map(Into::into);
            sunk.refuses = refuses;
        }
        // Two files: nothing but the sink can say where they went.
        let files = ["x", "y"].map(|f| a.file(&format!("{f}{n}.txt"), f.as_bytes()));
        let sent = (a.core.send(files.to_vec(), vec![to_b.clone()]).await)
            .unwrap()
            .transfer
            .unwrap();
        let offer = b.offered().await;
        (b.core.inner.transfers)
            .respond_into(&offer.id, ReceiveSink::Browser)
            .unwrap();
        b.finished(&offer.id).await;
        a.finished(&sent).await;

        assert_eq!(got_of(&b.core, &offer.id, &a.id()), here, "round {n}");
        assert_eq!(row_of(&b.core, &offer.id).saved_to.as_deref(), folder);
        assert_eq!(got_of(&a.core, &sent, &b.id()), there, "round {n}");
    }
    for device in [a, b] {
        device.core.shutdown().await;
    }
}

/// One send to three: B takes it, C says no, D is offline. Nothing calls that
/// "Sent", and the row follows D's copy out of the Outbox (#584).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_three_keeps_each_result_and_follows_the_queued_one() {
    let (mut a, mut b) = paired().await;
    let mut c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    let d = Device::start("Delta").await;
    pair(&mut a, &d).await;
    d.accept_from(&a.id());
    let d_id = d.id();
    d.core.shutdown().await;
    seen_offline(&a, &d_id).await;
    b.accept_from(&a.id());

    let to = [b.id(), c.id(), d_id.clone()].map(|id| Recipient::Contact { id });
    let sent = (a.core.send(vec![a.file("all.txt", b"all")], to.to_vec()))
        .await
        .unwrap()
        .transfer
        .unwrap();
    let offer = c.offered().await;
    c.core.respond_to_offer(&offer.id, false).unwrap();
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    a.finished(&sent).await;

    let row = row_of(&a.core, &sent);
    assert_eq!(row.recipients.len(), 3, "the queued one counts too");
    assert_eq!(row.missed, vec![to[1].clone()], "D may still get it");
    assert_eq!(got_of(&a.core, &sent, &b.id()), Delivery::Delivered);
    assert_eq!(got_of(&a.core, &sent, &c.id()), Delivery::Declined);
    assert_eq!(got_of(&a.core, &sent, &d_id), Delivery::Queued);
    let ended = |notes: &[Notification]| {
        notes.iter().any(|n| {
            matches!(n, Notification::SendEnded { id, results, action: None, .. }
                if *id == sent && results.len() == 3)
        })
    };
    a.until(|_| ended(&a.platform.notes.lock().unwrap())).await;
    let sent_note = |n: &Notification| matches!(n, Notification::Sent { .. });
    assert!(!a.platform.notes.lock().unwrap().iter().any(sent_note));

    // A restart keeps it all, and the Outbox entry's end still finds the row.
    let a = a.restart().await;
    assert_eq!(got_of(&a.core, &sent, &c.id()), Delivery::Declined);
    let d = d.restart().await;
    a.until(|core| got_of(core, &sent, &d_id) == Delivery::Delivered)
        .await;
    assert_eq!(got_of(&a.core, &sent, &c.id()), Delivery::Declined);

    for device in [a, b, c, d] {
        device.core.shutdown().await;
    }
}

/// Send again sends the files still there and names the rest; with none
/// left it says the files are gone, for the UI to offer picking again (#221).
#[tokio::test(flavor = "multi_thread")]
async fn send_again_skips_moved_files_and_says_when_all_are_gone() {
    let (mut a, mut b) = paired().await;
    let kept = a.file("kept.txt", b"kept");
    let gone = a.file("gone.txt", b"gone");
    let to = Recipient::Contact { id: b.id() };
    let sent = a.core.send_one(vec![kept, gone], to).await.unwrap();
    let offer = b.offered().await;
    b.core.respond_to_offer(&offer.id, false).unwrap();
    a.finished(&sent).await;

    std::fs::remove_file(a.data_dir().join("gone.txt")).unwrap();
    let again = a.core.resend(&sent, None).await.unwrap();
    assert_eq!(again.missing, vec!["gone.txt".to_owned()]);
    let offer = b.offered().await;
    let names: Vec<_> = offer.items.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["kept.txt"]);
    b.core.respond_to_offer(&offer.id, false).unwrap();
    a.finished(&again.transfer.unwrap()).await;

    std::fs::remove_file(a.data_dir().join("kept.txt")).unwrap();
    let error = a.core.resend(&sent, None).await.unwrap_err();
    assert_eq!(error, CoreError::FilesGone);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A device that restarts on an offline LAN holds no address for its contact
/// and no relay or DNS record can supply one: mDNS is the only way back.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_restart_contacts_reconnect_over_mdns_and_send() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    // Only `b` restarts: if both did, their simultaneous dials race and the
    // first send can land on the link the other side is about to close.
    let mut b = b.restart().await;
    let a_id = a.id();
    b.until(|core| core.contacts().iter().any(|c| c.id == a_id && c.online))
        .await;

    let sent = b
        .core
        .send_one(
            vec![b.file("again.txt", b"still on the lan")],
            Recipient::Contact { id: a_id },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("again.txt"), b"still on the lan");
    let row = b.core.history().into_iter().find(|h| h.id == sent).unwrap();
    assert!(
        matches!(row.route, Some(Route::Local | Route::Direct)),
        "{:?}",
        row.route
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A Contact waiting out presence's backoff reconnects as soon as mDNS hears
/// it on the LAN, not when the wait (30 s to 10 min) ends.
#[tokio::test(flavor = "multi_thread")]
async fn mdns_brings_back_a_backed_off_contact_at_once() {
    let (a, b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    let b_peer = crate::net::parse_id(&b_id.0).unwrap();
    // `b` refuses `a`, so `a`'s redial fails and waits.
    b.core.set_contact_blocked(&a_id, true).unwrap();
    a.until(|core| core.inner.contacts.backed_off(b_peer)).await;
    // Unblocked without waking `b`'s presence (its next tick is up to 30 s
    // off): only `a` hearing `b` on mDNS can bring them together sooner.
    // mDNS between test devices is slow and drops packets under load, so
    // `a` is handed the announcement as mDNS would.
    let _ = b.core.inner.contacts.update(&a_id, |c| c.blocked = false);
    a.core.inner.discovered(b.core.inner.node.endpoint.addr());
    let online = a.until(|core| core.contacts().iter().any(|c| c.id == b_id && c.online));
    tokio::time::timeout(Duration::from_secs(10), online)
        .await
        .expect("back online well before the backoff ends");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Sending to a Contact who looks offline dials them at once, not when the
/// wait after the last failed dial ends, up to 10 minutes later.
#[tokio::test(flavor = "multi_thread")]
async fn sending_to_a_backed_off_contact_looks_for_it_at_once() {
    let (a, mut b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    b.accept_from(&a_id);
    // Bravo refuses Alpha, then takes it again without calling it: each side
    // now waits out a failed dial, as after an outage neither device noticed.
    b.core.set_contact_blocked(&a_id, true).unwrap();
    let b_peer = crate::net::parse_id(&b_id.0).unwrap();
    a.until(|core| core.inner.contacts.backed_off(b_peer)).await;
    a.core.inner.contacts.stop_looking_for(&b_id);
    b.core.inner.contacts.stop_looking_for(&a_id);
    let _ = b.core.inner.contacts.update(&a_id, |c| c.blocked = false);

    let to = Recipient::Contact { id: b_id };
    let sent = a.core.send(vec![a.file("now.txt", b"now")], vec![to]).await;
    assert_eq!(sent.unwrap().queued.len(), 1, "it looked offline");
    let got = tokio::time::timeout(Duration::from_secs(10), b.incoming())
        .await
        .expect("offered well before the wait of an hour ends");
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The first offer to a Contact doesn't wait until the files are read to their
/// end, even where a holder may get a copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_send_to_a_contact_is_not_read_ahead() {
    let (a, h) = paired().await;
    let holder = Contact {
        holds_for_contacts: true,
        ..Contact::new(ContactId("friend".into()), "Friend", DeviceKind::Computer)
    };
    h.core.inner.contacts.upsert(holder).unwrap();
    let items = [h.file("plan.txt", b"plan")];
    let read = async |to| {
        let content = h.core.inner.first_content(&items, &[to]).await.unwrap();
        content.read()
    };
    assert!(!read(Recipient::Contact { id: a.id() }).await);
    assert!(read(Recipient::Link).await, "a link serves from the store");
    a.core.shutdown().await;
    h.core.shutdown().await;
}

/// `contactsOnly` and `everyone` both advertise: switching between them keeps
/// mDNS running instead of rebuilding its sockets.
#[tokio::test(flavor = "multi_thread")]
async fn switching_between_contacts_only_and_everyone_keeps_mdns() {
    let a = Device::start("Alpha").await;
    let mdns = || a.core.inner.node.mdns.current().unwrap();
    let before = mdns();
    a.core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    a.core
        .set_discoverability(Discoverability::ContactsOnly)
        .unwrap();
    assert!(Arc::ptr_eq(&before, &mdns()), "mDNS was rebuilt");
    a.core.set_discoverability(Discoverability::Off).unwrap();
    assert!(!Arc::ptr_eq(&before, &mdns()), "off stops advertising");

    a.core.shutdown().await;
}

/// A short code carries no address: the joiner has to find the host over mDNS.
#[tokio::test(flavor = "multi_thread")]
async fn pairing_by_short_code_works_without_a_relay() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // Other software on a LAN sends mDNS packets over 1472 bytes. Windows
    // reports one as a receive error, which must not end discovery. Sent before
    // the invite exists, so the joiner can't have found its host already.
    pause(Duration::from_secs(1)).await;
    let other = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    other.set_multicast_ttl_v4(0).unwrap(); // stays on this machine
    other.send_to(&[0; 4000], "224.0.0.251:5353").unwrap();
    let invite = a.core.create_invite_link().await.unwrap();
    let confirm = async {
        let mut codes = Vec::new();
        // The joiner's person says yes first; only then is the host's asked.
        for (core, events) in [(&b.core, &mut b.events), (&a.core, &mut a.events)] {
            let request = next_event(events, |e| match e {
                CoreEvent::PairRequest(r) => Some(r.clone()),
                _ => None,
            })
            .await;
            core.respond_to_pair_request(&request.id, true).unwrap();
            codes.push(request.code.expect("a verification code"));
        }
        assert_eq!(codes[0], codes[1], "both sides show the same code");
    };
    let (contact, ()) = tokio::join!(b.core.pair_by_code(&invite.code), confirm);
    assert_eq!(contact.unwrap().id, a.id());
    let b_id = b.id();
    a.until(|core| core.contacts().iter().any(|c| c.id == b_id))
        .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_offer_keeps_its_list_of_files_from_the_gc() {
    let (mut a, mut b) = paired().await;
    let sent = b
        .core
        .send_one(
            vec![b.file("late.txt", b"still here")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    // Several inbox sweeps pass while the offer waits (it used to fail with
    // "encode error" once one deleted the listing).
    pause(Duration::from_secs(2)).await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("late.txt"), b"still here");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_untrusted_offer_waits_and_replace_overwrites() {
    let (mut a, mut b) = paired().await;
    std::fs::write(a.platform.downloads.path().join("note.txt"), b"old").unwrap();

    let sent = b
        .core
        .send_one(
            vec![b.file("note.txt", b"new")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(offer.from, b.id());
    assert_eq!(offer.items[0].name, "note.txt");
    // A page that missed the event still finds it.
    assert_eq!(a.core.questions().offers, vec![offer.clone()]);
    // An offer waiting for its answer holds back an automatic update (#163).
    assert!(a.core.busy() && b.core.busy());
    a.core.respond_to_offer(&offer.id, true).unwrap();
    // Answered (here, or from its notification): its sheet closes.
    a.wait(|e| matches!(e, CoreEvent::Questions(q) if q.offers.is_empty()).then_some(()))
        .await;
    let got = offer.id;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    // PeerDrop keeps both on collision without interrupting with a second prompt.
    assert_eq!(a.downloaded("note.txt"), b"old");
    assert_eq!(a.downloaded("note (2).txt"), b"new");

    // Link receives still ask before replacing an existing file.
    let link_sent = b
        .core
        .send_one(vec![b.file("note.txt", b"replaced")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == link_sent => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    a.conflict().await;
    a.core.resolve_conflict(&got, true).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("note.txt"), b"replaced");
    b.core.cancel_transfer(&link_sent).unwrap();
    b.finished(&link_sent).await;

    // Declining: the sender sees `declined`, the recipient "Declined", not a
    // failure (#172).
    let sent = b
        .core
        .send_one(
            vec![b.file("no.txt", b"x")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    a.wait(|e| matches!(e, CoreEvent::IncomingOffer(_)).then_some(()))
        .await;
    a.core.respond_to_offer(&got, false).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Declined);
    a.until(|core| core.history().iter().any(|h| h.id == got))
        .await;
    let row = a.core.history().into_iter().find(|h| h.id == got).unwrap();
    assert_eq!(row.outcome, TransferOutcome::Declined);
    assert!(!a.core.busy(), "nothing runs once both sends ended");
    assert!(a.core.diagnostics().recent_errors.is_empty());
    assert_eq!(b.finished(&sent).await, TransferOutcome::Declined);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The sender's next word on `sent`: declined (`Some(Declined)`), or how it
/// finished without ever being told it was declined.
async fn told(b: &mut Device, sent: &TransferId) -> std::result::Result<(), TransferOutcome> {
    b.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent { id, change }) if id == sent => match change {
            TransferChange::Recipient {
                state: RecipientState::Declined,
                ..
            } => Some(Ok(())),
            TransferChange::Finished { outcome } => Some(Err(outcome.clone())),
            _ => None,
        },
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decline_undone_in_its_window_can_still_be_accepted() {
    let (mut a, mut b) = paired().await;
    *crate::platform::lock(&a.core.inner.transfers.undo_window) = Duration::from_secs(30);
    let to = Recipient::Contact { id: a.id() };
    let sent = b
        .core
        .send_one(vec![b.file("oops.txt", b"x")], to)
        .await
        .unwrap();
    let offer = a.offered().await;
    a.core.respond_to_offer(&offer.id, false).unwrap();
    // Held: the offer stays, shown as declined, and the sender still waits.
    a.wait(|e| matches!(e, CoreEvent::IncomingOffer(o) if o.declined).then_some(()))
        .await;
    assert!(a.core.questions().offers[0].declined);
    a.core.undo_decline(&offer.id).unwrap();
    // Back exactly as it was.
    assert_eq!(a.offered().await, offer);
    assert_eq!(a.core.questions().offers, vec![offer.clone()]);
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(told(&mut b, &sent).await, Err(TransferOutcome::Completed));
    assert_eq!(a.downloaded("oops.txt"), b"x");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// What a notification's button does: it answers the question it was shown
/// for, on the transfer it was shown for, and nothing else (#588).
#[tokio::test(flavor = "multi_thread")]
async fn a_notification_answers_only_the_question_it_showed() {
    use crate::{QuestionAnswer, QuestionId};
    let (mut a, mut b) = paired().await;
    // Long enough that Undo, not the window's end, is what brings the offer back.
    *crate::platform::lock(&a.core.inner.transfers.undo_window) = Duration::from_secs(30);
    std::fs::write(a.downloads_dir().join("two.txt"), b"old").unwrap();
    for (name, bytes) in [("one.txt", b"1"), ("two.txt", b"2")] {
        let to = Recipient::Contact { id: a.id() };
        (b.core.send_one(vec![b.file(name, bytes)], to).await).unwrap();
    }
    let (first, second) = (a.offered().await, a.offered().await);
    let (one, two) = match first.items[0].name.as_str() {
        "one.txt" => (first, second),
        _ => (second, first),
    };
    let answer = |id, question: &QuestionId, with| a.core.answer_question(id, question, with);
    // The other transfer's question, one from before a restart, and an answer
    // that isn't to this kind of question.
    let gone = QuestionId("from an older run".into());
    assert!(answer(&one.id, &two.question, QuestionAnswer::Accept).is_err());
    assert!(answer(&one.id, &gone, QuestionAnswer::Accept).is_err());
    assert!(answer(&one.id, &one.question, QuestionAnswer::Replace).is_err());
    assert_eq!(a.core.questions().offers.len(), 2);

    answer(&one.id, &one.question, QuestionAnswer::Decline).unwrap();
    a.until(|core| core.questions().offers.iter().any(|o| o.declined))
        .await;
    // The same button again must not end the undo window early.
    assert!(
        a.core
            .answer_question(&one.id, &one.question, QuestionAnswer::Decline)
            .is_err()
    );
    let undo = QuestionAnswer::Undo;
    a.core
        .answer_question(&one.id, &one.question, undo)
        .unwrap();
    a.until(|core| core.questions().offers.iter().all(|o| !o.declined))
        .await;

    let accept = QuestionAnswer::Accept;
    a.core
        .answer_question(&two.id, &two.question, accept)
        .unwrap();
    assert_eq!(a.finished(&two.id).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("two.txt"), b"old");
    assert_eq!(a.downloaded("two (2).txt"), b"2");

    // Conflict questions on link receives also only accept their own QuestionId.
    let link_sent = b
        .core
        .send_one(vec![b.file("two.txt", b"3")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == link_sent => Some(url.clone()),
            _ => None,
        })
        .await;
    let link_got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let conflict = a.conflict().await;
    assert_eq!(conflict.transfer, link_got);
    assert_ne!(conflict.question, two.question);
    for (question, with) in [
        (&two.question, accept),
        (&two.question, QuestionAnswer::Replace),
        (&gone, QuestionAnswer::Replace),
    ] {
        assert!(a.core.answer_question(&link_got, question, with).is_err());
    }
    assert_eq!(a.core.questions().conflicts, vec![conflict.clone()]);
    assert_eq!(a.downloaded("two.txt"), b"old");
    let keep = QuestionAnswer::KeepBoth;
    a.core
        .answer_question(&link_got, &conflict.question, keep)
        .unwrap();
    assert_eq!(a.finished(&link_got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("two.txt"), b"old");
    assert_eq!(a.downloaded("two (1).txt"), b"3");
    b.core.cancel_transfer(&link_sent).unwrap();
    b.finished(&link_sent).await;
    // The first one still waits, untouched by all of it.
    assert_eq!(a.core.questions().offers, vec![one]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A failure's "Send again" works once, and not once everyone has it (#588).
#[tokio::test(flavor = "multi_thread")]
async fn an_old_send_again_button_sends_nothing_twice() {
    let (mut a, mut b) = paired().await;
    let to = Recipient::Contact { id: a.id() };
    let send = |name: &str| b.core.send_one(vec![b.file(name, b"x")], to.clone());
    let missed = send("no.txt").await.unwrap();
    let offer = a.offered().await;
    a.core.cancel_transfer(&offer.id).unwrap();
    b.finished(&missed).await;
    assert!(!row_of(&b.core, &missed).missed.is_empty());

    b.core.act_on_send(&missed).await.unwrap();
    assert!(b.core.act_on_send(&missed).await.is_err());
    let gone = Notification::OfferClosed { id: missed.clone() };
    assert!(b.platform.notes.lock().unwrap().contains(&gone));
    let offer = a.offered().await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    b.until(|core| got_of(core, &missed, &a.id()) == Delivery::Delivered)
        .await;
    // Delivered: nobody is left to send it to.
    assert!(b.core.act_on_send(&missed).await.is_err());

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decline_reaches_the_sender_only_when_its_window_ends() {
    let (mut a, mut b) = paired().await;
    let window = Duration::from_secs(2);
    *crate::platform::lock(&a.core.inner.transfers.undo_window) = window;
    let to = Recipient::Contact { id: a.id() };
    let sent = b
        .core
        .send_one(vec![b.file("no.txt", b"x")], to)
        .await
        .unwrap();
    let offer = a.offered().await;
    // Pairing can leave notifications behind. Only this offer's notification
    // can turn into "Declined · Undo".
    a.until(|_| {
        a.platform.notes.lock().unwrap().iter().any(|note| {
            matches!(note, Notification::IncomingOffer { id, question, .. }
                if id == &offer.id && question == &offer.question)
        })
    })
    .await;
    let declined_at = std::time::Instant::now();
    a.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(told(&mut b, &sent).await, Ok(()));
    assert!(declined_at.elapsed() >= window, "told inside the window");
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Declined);
    // Too late now.
    assert!(a.core.undo_decline(&offer.id).is_err());
    // Its notification turned into "Declined · Undo", then went away.
    let id = offer.id.clone();
    a.until(|_| {
        let notes = a.platform.notes.lock().unwrap();
        let question = offer.question.clone();
        notes.contains(&Notification::OfferDeclined {
            id: id.clone(),
            question,
        }) && notes.contains(&Notification::OfferClosed { id: id.clone() })
    })
    .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_at_the_conflict_question_drops_the_partial_download() {
    let (mut a, mut b) = paired().await;
    std::fs::write(a.platform.downloads.path().join("note.txt"), b"old").unwrap();
    // The question and the transfer both wake on cancel, so one try can pass
    // by luck.
    let sent = b
        .core
        .send_one(vec![b.file("note.txt", b"new")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == sent => Some(url.clone()),
            _ => None,
        })
        .await;
    for _ in 0..8 {
        let got = a
            .core
            .receive(
                Offer {
                    ticket: url.clone(),
                },
                ReceiveSink::DownloadDir,
            )
            .await
            .unwrap();
        a.conflict().await;
        a.core.cancel_transfer(&got).unwrap();
        assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
        assert_eq!(a.core.inner.node.blobs.partials().await, vec![]);
    }
    assert_eq!(a.downloaded("note.txt"), b"old");
    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_is_refused() {
    let mut a = Device::start("Alpha").await;
    let mut stranger = Device::start("Stranger").await;
    let invite = a.core.create_invite_link().await.unwrap();

    // Declined once, and the invite is used up: a second try is refused outright.
    let host = async {
        let request = a
            .wait(|e| match e {
                CoreEvent::PairRequest(r) => Some(r.clone()),
                _ => None,
            })
            .await;
        a.core.respond_to_pair_request(&request.id, false).unwrap();
    };
    let (first, ()) = tokio::join!(stranger.core.pair_by_link(&invite.url), host);
    assert!(first.is_err());
    assert!(stranger.core.pair_by_link(&invite.url).await.is_err());

    // A contactsOnly device takes no files from strangers.
    let sent = stranger
        .core
        .send_one(
            vec![stranger.file("spam.txt", b"spam")],
            Recipient::Nearby {
                device_id: a.id().0,
            },
        )
        .await
        .unwrap();
    assert_eq!(stranger.finished(&sent).await, TransferOutcome::Declined);
    // Visible to everyone, but the stranger isn't in this device's Nearby list.
    a.core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    let sent = stranger
        .core
        .send_one(
            vec![stranger.file("spam2.txt", b"spam")],
            Recipient::Nearby {
                device_id: a.id().0,
            },
        )
        .await
        .unwrap();
    assert_eq!(stranger.finished(&sent).await, TransferOutcome::Declined);
    assert!(a.core.contacts().is_empty());
    assert!(a.core.history().is_empty());

    a.core.shutdown().await;
    stranger.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_link_takes_a_strangers_files_until_it_expires_or_stops() {
    let a = Device::start("Alpha").await;
    let mut stranger = Device::start("Stranger").await;
    // Even hidden from Nearby: the link is the permission.
    a.core.set_discoverability(Discoverability::Off).unwrap();
    let link = a.core.create_request_link().await.unwrap();
    // Shown again until it expires.
    assert_eq!(a.core.request_link(), Some(link.clone()));
    let to = Recipient::Request {
        link: link.url.clone(),
    };

    // Taken without asking, and History names who sent it.
    let sent = stranger
        .core
        .send_one(vec![stranger.file("footage.mov", b"raw footage")], to)
        .await
        .unwrap();
    assert_eq!(stranger.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("footage.mov"), b"raw footage");
    let row = a.core.history().into_iter().next().unwrap();
    assert_eq!(row.peer_name.as_deref(), Some("Stranger"));
    // The sender's History names the asker from the link.
    let mine = stranger.core.history().into_iter().next().unwrap();
    assert_eq!(mine.peer_name.as_deref(), Some("Alpha"));

    // A made-up token is refused, and the sender hears the link is dead.
    // Everything before the token: the prefix and the device.
    let device = link.url.rsplitn(3, '.').nth(2).unwrap();
    let forged = Recipient::Request {
        link: format!("{device}.{}", peerdrop::token::Secret::generate().expose()),
    };
    let sent = stranger
        .core
        .send_one(vec![stranger.file("spam.txt", b"spam")], forged)
        .await
        .unwrap();
    assert_eq!(
        stranger.finished(&sent).await,
        TransferOutcome::Failed {
            error: CoreError::LinkExpired
        }
    );

    // So is the real one once it expires.
    *crate::platform::lock(&a.core.inner.transfers.link_lifetime) = Duration::ZERO;
    let expired = a.core.create_request_link().await.unwrap();
    let sent = stranger
        .core
        .send_one(
            vec![stranger.file("late.txt", b"late")],
            Recipient::Request { link: expired.url },
        )
        .await
        .unwrap();
    assert_eq!(
        stranger.finished(&sent).await,
        TransferOutcome::Failed {
            error: CoreError::LinkExpired
        }
    );
    assert_eq!(a.core.history().len(), 1);
    // The dead link isn't shown again; the first one still works.
    assert_eq!(a.core.request_link(), Some(link.clone()));
    assert!(a.core.contacts().is_empty());

    // Until it's stopped by hand.
    a.core.stop_request_link();
    assert_eq!(a.core.request_link(), None);
    let sent = stranger
        .core
        .send_one(
            vec![stranger.file("after.txt", b"after")],
            Recipient::Request { link: link.url },
        )
        .await
        .unwrap();
    assert_eq!(
        stranger.finished(&sent).await,
        TransferOutcome::Failed {
            error: CoreError::LinkExpired
        }
    );
    assert_eq!(a.core.history().len(), 1);

    a.core.shutdown().await;
    stranger.core.shutdown().await;
}

/// What the receiver is told about the sender: a contact's own saved name, never
/// the one the offer claims; a stranger's claimed name, marked as unverified.
#[tokio::test(flavor = "multi_thread")]
async fn an_offer_says_who_sent_it() {
    let (mut a, b) = paired().await;
    a.core.rename_contact(&b.id(), "Bobby").unwrap();
    let picture = b.core.settings().photo.expect("default animal");
    a.until(|core| {
        core.contacts()
            .iter()
            .any(|c| c.id == b.id() && c.photo.as_ref() == Some(&picture))
    })
    .await;
    b.core
        .patch_settings(SettingsPatch {
            device_name: Some("Your bank".into()),
            ..Default::default()
        })
        .unwrap();
    let items = vec![b.file("real.txt", b"twelve bytes")];
    b.core
        .send_one(items, Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(
        offer.sender,
        Some(OfferSender {
            name: "Bobby".into(),
            photo: Some(picture),
            known: true,
            app: None,
        })
    );
    a.core.respond_to_offer(&offer.id, false).unwrap();

    a.core.shutdown().await;
    b.core.shutdown().await;

    // A stranger in Nearby: its (cleaned) profile, but not vouched for.
    let (mut a, b) = nearby().await;
    let to = Recipient::Nearby {
        device_id: a.id().0,
    };
    b.core
        .send_one(vec![b.file("hi.txt", b"hi")], to)
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(
        offer.sender,
        Some(OfferSender {
            name: "Bravo".into(),
            photo: None,
            known: false,
            app: None,
        })
    );
    a.core.respond_to_offer(&offer.id, false).unwrap();

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_mid_transfer_cuts_it_off() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let big = vec![7u8; 96 * 1024 * 1024];
    let sent = b
        .core
        .send_one(
            vec![b.file("big.bin", &big)],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    drop(big);
    let got = a.incoming().await;
    a.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent {
            change: TransferChange::Progress { .. },
            id,
        }) if *id == got => Some(()),
        _ => None,
    })
    .await;
    b.core.set_contact_blocked(&a.id(), true).unwrap();
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
    assert!(!a.platform.downloads.path().join("big.bin").exists());
    assert!(
        b.core
            .send_one(vec![b.file("x", b"x")], Recipient::Contact { id: a.id() })
            .await
            .is_err(),
        "a blocked contact can't be sent to"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_share_works_when_the_relay_never_comes_online() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let mut pic = b.file("pic.jpg", b"jpeg bytes");
    let ItemSource::Path { path } = &mut pic.source else {
        unreachable!()
    };
    *path = format!("fd:{path}");
    let sent = b.core.send_one(vec![pic], Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("pic.jpg"), b"jpeg bytes");
    let row = &a.core.history()[0];
    assert_eq!(row.items[0].name, "pic.jpg");
    assert_eq!(row.items[0].size, 10);

    b.core.cancel_transfer(&sent).unwrap();
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// What the sender's screen knows of its one link share.
fn link_result(core: &Core, id: &TransferId) -> Option<Delivery> {
    let shown = core.transfers().into_iter().find(|t| t.id == *id)?;
    Some(shown.results["link"].delivery)
}

// Issue #585: a link reports no progress, so only the served request says it
// was downloaded, while the link goes on working.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_says_served_on_the_first_download_and_stays_usable() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let mut c = Device::start("Charlie").await;
    let file = b.file("empty.txt", b"");
    let (sent, url) = b.share(file).await;

    // Looking at what the link holds downloads nothing.
    let ticket = crate::transfer::parse_link(&url).unwrap();
    let endpoint = net::ephemeral_endpoint().await.unwrap();
    let conn = endpoint
        .connect(ticket.addr().clone(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let ai = &a.core.inner;
    let _listing = ai
        .fetch_files(ai.node.blobs.inbox(), &conn, ticket.hash())
        .await
        .unwrap();
    endpoint.close().await;
    assert_eq!(link_result(&b.core, &sent), Some(Delivery::Pending));

    for device in [&mut a, &mut c] {
        let offer = Offer {
            ticket: url.clone(),
        };
        let got = (device.core)
            .receive(offer, ReceiveSink::DownloadDir)
            .await
            .unwrap();
        assert_eq!(device.finished(&got).await, TransferOutcome::Completed);
        b.until(|core| link_result(core, &sent) == Some(Delivery::Served))
            .await;
        let shown = b.core.transfers().into_iter().find(|t| t.id == sent);
        assert_eq!(shown.unwrap().outcome, None, "the link still works");
    }

    b.core.cancel_transfer(&sent).unwrap();
    let mut seen = Vec::new();
    let ended = b.wait(|e| match e {
        CoreEvent::Transfers(all) => {
            let shown = all.iter().find(|t| t.id == sent)?;
            seen.push(shown.results["link"].delivery);
            shown.outcome.clone()
        }
        _ => None,
    });
    assert_eq!(ended.await, TransferOutcome::Completed);
    seen.dedup();
    assert_eq!(
        seen,
        [Delivery::Pending, Delivery::Served],
        "the second download took nothing back"
    );
    assert_eq!(link_result(&b.core, &sent), Some(Delivery::Served));
    let row = &b.core.history()[0];
    assert_eq!(row.results["link"].delivery, Delivery::Served);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_share_stops_serving_when_it_expires() {
    let mut b = Device::start("Bravo").await;
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(1);
    let before = crate::history::now_ms();
    let sent = b
        .core
        .send_one(vec![b.file("a.txt", b"hi")], Recipient::Link)
        .await
        .unwrap();
    let expires_at_ms = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { expires_at_ms, .. },
                ..
            }) => Some(*expires_at_ms),
            _ => None,
        })
        .await;
    assert!(expires_at_ms >= before + 1000);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Expired);
    let row = &b.core.history()[0];
    assert_eq!(row.outcome, TransferOutcome::Expired);
    assert_eq!(row.results["link"].delivery, Delivery::Expired);
    b.core.shutdown().await;
}

// Issue #187: ending a link used to shut down the store every send serves from.
#[tokio::test(flavor = "multi_thread")]
async fn sends_still_work_after_a_link_share_ends() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(1);
    let first = b
        .core
        .send_one(vec![b.file("a.txt", b"hi")], Recipient::Link)
        .await
        .unwrap();
    assert_eq!(b.finished(&first).await, TransferOutcome::Expired);
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(30);
    let second = b
        .core
        .send_one(vec![b.file("b.txt", b"again")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == second => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_downloaded_link_share_completes_when_it_expires() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(5);
    let sent = b
        .core
        .send_one(vec![b.file("a.txt", b"hi")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Every file under `dir` at least `size` bytes long.
fn files_of_size(dir: &std::path::Path, size: u64) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files_of_size(&path, size));
        } else if entry.metadata().unwrap().len() >= size {
            out.push(path);
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_received_file_is_moved_out_of_the_store_not_copied() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // Past the 16 KiB the store keeps inline, so it gets a data file.
    let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let sent = b.file("big.bin", &body);
    b.core.send_one(vec![sent], Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("big.bin"), body);
    assert_eq!(
        files_of_size(a.platform.data.path(), 200_000),
        Vec::<PathBuf>::new()
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_file_received_again_after_moving_the_first_copy_arrives_whole() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let (_, url) = b.share(b.file("big.bin", &body)).await;
    let got = a
        .core
        .receive(
            Offer {
                ticket: url.clone(),
            },
            ReceiveSink::DownloadDir,
        )
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    // The user moves the saved file away (or edits it) before the same file comes again.
    let saved = a.platform.downloads.path().join("big.bin");
    std::fs::rename(&saved, a.platform.data.path().join("moved.bin")).unwrap();

    let again = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("big.bin"), body);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_receives_into_one_folder_never_pick_the_same_name() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    std::fs::write(a.downloads_dir().join("photo.jpg"), "old").unwrap();
    let mut got = Vec::new();
    for body in ["one", "two"] {
        let mut item = b.file(&format!("{body}.jpg"), body.as_bytes());
        item.name = "photo.jpg".into();
        let (_, url) = b.share(item).await;
        let ticket = Offer { ticket: url };
        got.push(
            a.core
                .receive(ticket, ReceiveSink::DownloadDir)
                .await
                .unwrap(),
        );
    }
    // Both find "photo.jpg" taken and ask at once; keep both, answered back
    // to back, so both choose names at once.
    a.until(|c| c.questions().conflicts.len() == 2).await;
    for id in &got {
        a.core.resolve_conflict(id, false).unwrap();
    }
    for id in &got {
        a.until(|c| {
            c.history()
                .iter()
                .any(|h| &h.id == id && h.outcome == TransferOutcome::Completed)
        })
        .await;
    }
    let mut saved = [a.downloaded("photo (1).jpg"), a.downloaded("photo (2).jpg")];
    saved.sort();
    assert_eq!(saved, [b"one".to_vec(), b"two".to_vec()]);
    assert_eq!(a.downloaded("photo.jpg"), b"old");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_receive_into_a_folder_saves_while_another_waits_on_its_question() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    std::fs::write(a.downloads_dir().join("photo.jpg"), "old").unwrap();
    let (_, url) = b.share(b.file("photo.jpg", b"new")).await;
    let asking = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.conflict().await.transfer, asking);

    // Same folder, question still open: this one saves anyway.
    let (_, url) = b.share(b.file("other.txt", b"meanwhile")).await;
    let other = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&other).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("other.txt"), b"meanwhile");
    assert_eq!(a.core.questions().conflicts.len(), 1);

    a.core.resolve_conflict(&asking, false).unwrap();
    assert_eq!(a.finished(&asking).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("photo (1).jpg"), b"new");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_receive_streams_each_file_into_the_sink() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // Bigger than a few chunks, and not one repeated block.
    let big: Vec<u8> = (0..3_000_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    a.platform
        .sunk
        .lock()
        .unwrap()
        .taken
        .push("note.txt".into());
    let items = vec![b.file("big.bin", &big), b.file("note.txt", b"hello")];
    let (sent, url) = {
        let sent = b.core.send_one(items, Recipient::Link).await.unwrap();
        let url = b
            .wait(|e| match e {
                CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::LinkReady { url, .. },
                    ..
                }) => Some(url.clone()),
                _ => None,
            })
            .await;
        (sent, url)
    };
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::Browser)
        .await
        .unwrap();
    // `note.txt` is already there: keep both.
    a.conflict().await;
    a.core.resolve_conflict(&got, false).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);

    // The file went through, not into the blob store (in the browser, that's memory).
    let held = a
        .core
        .inner
        .node
        .blobs
        .serving()
        .blobs()
        .has(iroh_blobs::Hash::new(&big))
        .await
        .unwrap();
    assert!(!held, "the receiver kept the whole file");
    {
        let sunk = a.platform.sunk.lock().unwrap();
        assert_eq!(sunk.files["big.bin"], big);
        assert_eq!(sunk.files["note (1).txt"], b"hello");
        assert!(sunk.finished && !sunk.aborted);
        assert!(
            sunk.biggest_chunk <= 1 << 20,
            "pieces stay small, got {}",
            sunk.biggest_chunk
        );
    }

    b.core.cancel_transfer(&sent).unwrap();
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A dropped link (a network blip) comes back at once, not on the 30 s tick.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_link_reconnects_at_once() {
    let (a, b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    let peer = net::parse_id(&b_id.0).unwrap();
    let old = a.core.inner.contacts.link(peer).expect("a link to b");
    old.close(0u32.into(), b"blip");
    let back = |core: &Core, id: &ContactId| contact_of(core, id).is_some_and(|c| c.online);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let relinked = a
                .core
                .inner
                .contacts
                .link(peer)
                .is_some_and(|l| l.stable_id() != old.stable_id());
            if relinked && back(&a.core, &b_id) && back(&b.core, &a_id) {
                break;
            }
            poll_gap(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("both back online well before the next presence tick");
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_online_contact_sees_a_new_name_at_once() {
    let (a, b) = paired().await;
    let patch = SettingsPatch {
        device_name: Some("Renamed".into()),
        ..Default::default()
    };
    b.core.patch_settings(patch).unwrap();
    let b_id = b.id();
    a.until(|core| {
        core.contacts()
            .iter()
            .any(|c| c.id == b_id && c.name == "Renamed" && c.online)
    })
    .await;

    // Also once both have dialed each other again after a restart.
    let b = b.restart().await;
    let a_id = a.id();
    b.until(|core| contact_of(core, &a_id).is_some_and(|c| c.online))
        .await;
    let patch = SettingsPatch {
        device_name: Some("Again".into()),
        ..Default::default()
    };
    b.core.patch_settings(patch).unwrap();
    a.until(|core| {
        core.contacts()
            .iter()
            .any(|c| c.id == b_id && c.name == "Again" && c.online)
    })
    .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_can_offer_the_same_files_twice() {
    let (a, mut b) = paired().await;
    a.accept_from(&b.id());
    let folder = tempfile::tempdir().unwrap();
    let trip = folder.path().join("Trip");
    std::fs::create_dir_all(&trip).unwrap();
    std::fs::write(trip.join("a.jpg"), "aaa").unwrap();
    let to = Recipient::Contact { id: a.id() };
    for round in 0..2 {
        let items = b
            .core
            .describe_paths(vec![trip.display().to_string()])
            .await
            .unwrap();
        let sent = b.core.send_one(items, to.clone()).await.unwrap();
        assert_eq!(
            b.finished(&sent).await,
            TransferOutcome::Completed,
            "round {round}"
        );
        assert_eq!(a.downloaded("Trip/a.jpg"), b"aaa");
        // Moved away, so the second round has nothing to ask about.
        std::fs::remove_dir_all(a.platform.downloads.path().join("Trip")).unwrap();
    }

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn items_with_one_name_are_numbered_not_overwritten() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let mem = |name: &str, text: &str| SendItem {
        name: name.into(),
        size: text.len() as u64,
        files: None,
        source: ItemSource::Path {
            path: format!("mem:{text}"),
        },
    };
    let items = vec![
        mem("a.txt", "one"),
        mem("a.txt", "two"),
        mem("Trip/b.txt", "three"),
        mem("Trip/b.txt", "four"),
    ];
    let sent = b.core.send_one(items, Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("a.txt"), b"one");
    assert_eq!(a.downloaded("a (2).txt"), b"two");
    assert_eq!(a.downloaded("Trip/b.txt"), b"three");
    assert_eq!(a.downloaded("Trip/b (2).txt"), b"four");

    b.core.cancel_transfer(&sent).unwrap();
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_with_the_same_content_all_arrive() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let folder = tempfile::tempdir().unwrap();
    let trip = folder.path().join("Trip");
    std::fs::create_dir_all(trip.join("sub")).unwrap();
    for (name, text) in [
        ("a.jpg", "same"),
        ("sub/b.jpg", "same"),
        ("one.txt", ""),
        ("sub/two.txt", ""),
    ] {
        std::fs::write(trip.join(name), text).unwrap();
    }
    let items = b
        .core
        .describe_paths(vec![trip.display().to_string()])
        .await
        .unwrap();
    let sent = b.core.send_one(items, Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("Trip/a.jpg"), b"same");
    assert_eq!(a.downloaded("Trip/sub/b.jpg"), b"same");
    assert_eq!(a.downloaded("Trip/one.txt"), b"");
    assert_eq!(a.downloaded("Trip/sub/two.txt"), b"");

    b.core.cancel_transfer(&sent).unwrap();
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_folder_is_sent_as_one_item_with_its_paths() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let part = |name: &str, text: &str| SendItem {
        name: name.into(),
        size: text.len() as u64,
        files: None,
        source: ItemSource::Path {
            path: format!("mem:{text}"),
        },
    };
    // An Android document inside a picked folder arrives as an open file.
    let doc = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(doc.path(), b"cccc").unwrap();
    let opened = SendItem {
        source: ItemSource::Path {
            path: format!("fd:{}", doc.path().display()),
        },
        ..part("Trip/sub/c.txt", "cccc")
    };
    let (sent, url) = {
        let sent = b
            .core
            .send_one(
                vec![
                    part("Trip/a.jpg", "aaa"),
                    part("Trip/sub/b.jpg", "bb"),
                    opened,
                ],
                Recipient::Link,
            )
            .await
            .unwrap();
        let url = b
            .wait(|e| match e {
                CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::LinkReady { url, .. },
                    ..
                }) => Some(url.clone()),
                _ => None,
            })
            .await;
        (sent, url)
    };
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("Trip/a.jpg"), b"aaa");
    assert_eq!(a.downloaded("Trip/sub/b.jpg"), b"bb");
    assert_eq!(a.downloaded("Trip/sub/c.txt"), b"cccc");
    let items = &a.core.history()[0].items;
    assert_eq!(
        (items.len(), items[0].name.as_str(), items[0].size),
        (1, "Trip", 9)
    );
    // Both ends can say "folder" in a notification.
    for (device, id) in [(&a, &got), (&b, &sent)] {
        let folders = device.core.inner.transfers.folders(id);
        assert!(folders.contains("Trip"), "{folders:?}");
    }

    // A plain item can't name a path.
    let bad = SendItem {
        source: ItemSource::Path {
            path: "../x".into(),
        },
        ..part("Trip/x.jpg", "")
    };
    assert!(b.core.send_one(vec![bad], Recipient::Link).await.is_err());

    b.core.cancel_transfer(&sent).unwrap();
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_receive_into_a_picked_android_folder_reports_the_file_when_it_is_one() {
    let mut a = Device::start("Alpha").await;
    let folder = "content://tree/Pictures";
    for (names, saved_to) in [
        (vec!["one.jpg"], "content://saved/one.jpg"),
        (vec!["x.jpg", "y.jpg"], folder),
    ] {
        // A fresh sender each round (a second send from one test device fails in its store).
        let mut b = Device::start("Bravo").await;
        let items = names.iter().map(|n| b.file(n, b"pic")).collect();
        let (sent, url) = {
            let sent = b.core.send_one(items, Recipient::Link).await.unwrap();
            let url = b
                .wait(|e| match e {
                    CoreEvent::Transfer(TransferEvent {
                        change: TransferChange::LinkReady { url, .. },
                        ..
                    }) => Some(url.clone()),
                    _ => None,
                })
                .await;
            (sent, url)
        };
        let sink = ReceiveSink::Directory {
            path: folder.into(),
        };
        let got = a.core.receive(Offer { ticket: url }, sink).await.unwrap();
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        let row = a.core.history().into_iter().find(|r| r.id == got).unwrap();
        assert_eq!(row.saved_to.as_deref(), Some(saved_to));
        for n in &names {
            assert_eq!(a.downloaded(n), b"pic");
            let part = a.platform.downloads.path().join(format!("{n}.part"));
            assert!(!part.exists());
        }
        b.core.cancel_transfer(&sent).unwrap();
        b.finished(&sent).await;
        b.core.shutdown().await;
    }
    a.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_too_long_to_save_is_shortened_by_its_sender() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // A 4 MiB name would be refused by every receiver (a part over 255 bytes).
    let mut item = b.file("big", b"x");
    item.name = "n".repeat(4 << 20);
    let (_, url) = b.share(item).await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    let name = &a.core.history()[0].items[0].name;
    assert!(name.len() < 256 && name.chars().all(|c| c == 'n'), "{name}");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A folder link: a symlink, or on Windows a junction (needs no admin rights).
fn link_dir(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_saved_through_a_link_in_the_download_folder() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let outside = tempfile::tempdir().unwrap();
    link_dir(outside.path(), &a.platform.downloads.path().join("docs"));

    let folder = b.platform.data.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), b"a").unwrap();
    let item = SendItem {
        name: "docs".into(),
        size: 1,
        files: None,
        source: ItemSource::Path {
            path: folder.to_string_lossy().into_owned(),
        },
    };
    let (sent, url) = b.share(item).await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let outcome = a.finished(&got).await;
    assert!(
        matches!(&outcome, TransferOutcome::Failed { error } if error.to_string().contains("through a link")),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);

    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn folder_files_whose_names_clean_alike_both_arrive() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let folder = b.platform.data.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    // A zero-width space is cleaned to "_", so both are "a_.txt" when sent.
    std::fs::write(folder.join("a\u{200B}.txt"), b"hidden").unwrap();
    std::fs::write(folder.join("a_.txt"), b"plain").unwrap();
    let item = SendItem {
        name: "docs".into(),
        size: 11,
        files: None,
        source: ItemSource::Path {
            path: folder.to_string_lossy().into_owned(),
        },
    };
    let (sent, url) = b.share(item).await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    let mut both = [a.downloaded("docs/a_.txt"), a.downloaded("docs/a_ (2).txt")];
    both.sort();
    assert_eq!(both, [b"hidden".to_vec(), b"plain".to_vec()]);

    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn described_paths_carry_the_sizes_a_send_would() {
    let device = Device::start("Alpha").await;
    let root = device.platform.data.path();
    let folder = root.join("pics");
    std::fs::create_dir_all(folder.join("trip")).unwrap();
    std::fs::create_dir(folder.join("empty")).unwrap();
    std::fs::write(folder.join("a.jpg"), [0; 3]).unwrap();
    std::fs::write(folder.join("trip").join("b.jpg"), [0; 5]).unwrap();
    // A link inside a sent folder isn't sent, so it adds nothing.
    link_dir(&folder.join("trip"), &folder.join("again"));
    let note = root.join("note.txt");
    std::fs::write(&note, b"note").unwrap();

    let folder = folder.to_string_lossy().into_owned();
    // `fd:` is the test platform's content URI: the size comes from the open file.
    let note = format!("fd:{}", note.to_string_lossy());
    let items = device
        .core
        .describe_paths(vec![folder.clone(), note.clone()])
        .await
        .unwrap();
    let path = |path| ItemSource::Path { path };
    assert_eq!(
        items,
        [
            SendItem {
                name: "pics".into(),
                size: 8,
                files: Some(2),
                source: path(folder),
            },
            SendItem {
                name: "note.txt".into(),
                size: 4,
                files: None,
                source: path(note),
            },
        ]
    );
    assert!(
        device
            .core
            .describe_paths(vec![root.join("gone").to_string_lossy().into_owned()])
            .await
            .is_err()
    );
    device.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_the_platform_lists_is_one_item() {
    let device = Device::start("Alpha").await;
    let tree = "tree:Trip".to_owned();
    let items = device
        .core
        .describe_paths(vec![tree.clone()])
        .await
        .unwrap();
    assert_eq!(
        items,
        [SendItem {
            name: "Trip".into(),
            size: 5,
            files: Some(2),
            source: ItemSource::Path { path: tree },
        }]
    );
    let content = device.core.inner.import(&items).await.unwrap();
    assert_eq!(
        content.items,
        [ItemSummary {
            name: "Trip".into(),
            size: 5,
            text: None,
        }]
    );
    let collection = iroh_blobs::format::collection::Collection::load(
        content.root,
        device.core.inner.node.blobs.serving(),
    )
    .await
    .unwrap();
    let names: Vec<_> = collection.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Trip/a.txt", "Trip/sub/b.txt"]);
    device.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_unblocked_contacts_or_open_nearby_keep_presence() {
    let (a, b) = paired().await;
    // Test devices start with Nearby for contacts only.
    assert!(a.core.wants_presence(), "a paired contact keeps it");
    a.core.set_contact_blocked(&b.id(), true).unwrap();
    assert!(!a.core.wants_presence(), "a blocked contact doesn't");
    a.core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    assert!(a.core.wants_presence(), "Nearby for everyone does");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_outbox_delivers_when_the_contact_comes_back() {
    let (mut a, mut b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    let online = |id: &ContactId, want: bool| {
        let id = id.clone();
        move |core: &Core| {
            core.contacts()
                .iter()
                .any(|c| c.id == id && c.online == want)
        }
    };
    b.until(online(&a_id, true)).await;

    // `a` goes away (blocks `b` for a moment), so `b` sees it offline.
    a.core.set_contact_blocked(&b_id, true).unwrap();
    b.until(online(&a_id, false)).await;
    // A send to an offline Contact waits in the Outbox; no Transfer starts.
    let sent = b
        .core
        .send(
            vec![b.file("later.txt", b"queued")],
            vec![Recipient::Contact { id: a_id.clone() }],
        )
        .await
        .unwrap();
    assert_eq!(sent.transfer, None);
    let [entry] = &sent.queued[..] else {
        panic!("one entry queued: {sent:?}")
    };
    let entry = entry.clone();
    assert_eq!(b.core.outbox(), vec![entry.clone()]);
    assert_eq!(entry.state, OutboxState::Queued);
    // The Activity has it in one place: waiting, in that entry.
    let placed = b.core.activity();
    let [waits] = &placed[..] else {
        panic!("one row: {placed:?}")
    };
    assert_eq!(
        (waits.place, &waits.outbox, &waits.transfer),
        (crate::Place::Waiting, &Some(entry.id.clone()), &None)
    );

    // `a` comes back: presence reconnects and the outbox delivers.
    a.core.set_contact_blocked(&b_id, false).unwrap();
    a.accept_from(&b_id);
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("later.txt"), b"queued");
    b.wait(|e| match e {
        CoreEvent::Outbox(list) => list.iter().all(|e| e.id != entry.id).then_some(()),
        _ => None,
    })
    .await;
    // It left the Outbox: the Activity names the try that delivered it, and
    // its History row is completed.
    b.until(|core| {
        let placed = core.activity();
        let left = (placed.iter())
            .find(|p| p.place == crate::Place::Left && p.outbox.as_ref() == Some(&entry.id));
        let completed = |id: &TransferId| {
            (placed.iter())
                .any(|p| p.place == crate::Place::Completed && p.history.as_ref() == Some(id))
        };
        left.is_some_and(|p| {
            p.transfer.as_ref().is_some_and(|t| t.0 != entry.id.0)
                && p.history.as_ref().is_some_and(completed)
        })
    })
    .await;
    // The receiver's is completed too, and nothing else is listed.
    a.until(|core| matches!(&core.activity()[..], [p] if p.place == crate::Place::Completed))
        .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// #308: only my own devices send without asking; a contact always asks.
#[tokio::test(flavor = "multi_thread")]
async fn only_my_own_devices_send_without_asking() {
    let (mut a, b) = paired().await;
    let a_id = a.id();
    let send = |name: &'static str| {
        let item = b.file(name, b"x");
        let to = vec![Recipient::Contact { id: a_id.clone() }];
        let core = &b.core;
        async move { core.send(vec![item], to).await.unwrap() }
    };

    // A contact: asked.
    send("from-contact.txt").await;
    let offer = a.offered().await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);

    // My own device: saved without asking.
    make_mine(&a, &b).await;
    send("from-mine.txt").await;
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("from-mine.txt"), b"x");

    // My own device with auto-accept off: asked.
    a.core
        .patch_settings(SettingsPatch {
            auto_accept_from_my_devices: Some(false),
            ..Default::default()
        })
        .unwrap();
    send("asked-again.txt").await;
    let offer = a.offered().await;
    assert_eq!(offer.items[0].name, "asked-again.txt");
    a.core.respond_to_offer(&offer.id, false).unwrap();
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

/// #129: a send to a person goes out once one of their devices is online,
/// not only the one it names.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_person_goes_to_another_of_their_devices() {
    let (mut a, b, p) = person_with_two_devices().await;
    let (b_id, p_id) = (b.id(), p.id());
    // `b` is off (a block would sync to `a` too, ADR 0017).
    b.core.shutdown().await;
    p.until(|core| contact_of(core, &b_id).is_some_and(|c| !c.online))
        .await;
    a.accept_from(&p_id);

    p.core
        .send(
            vec![p.file("for-bravo.txt", b"either")],
            vec![Recipient::Contact { id: b_id.clone() }],
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("for-bravo.txt"), b"either");
    p.until(|core| core.outbox().is_empty()).await;
    for d in [a, p] {
        d.core.shutdown().await;
    }
}

/// Bravo's two devices, `a` and `b`, both paired with Papa (`p`), who knows
/// they are one person's.
async fn person_with_two_devices() -> (Device, Device, Device) {
    let (a, b) = paired().await;
    make_mine(&a, &b).await;
    let mut p = Device::start("Papa").await;
    pair(&mut p, &a).await;
    pair(&mut p, &b).await;
    let (a_id, b_id) = (a.id(), b.id());
    // Both links and both device lists must be in before Papa can ask both (#347).
    p.until(|core| {
        contact_of(core, &b_id)
            .is_some_and(|b| b.online && core.inner.person_reach(&b).contains(&a_id))
            && contact_of(core, &a_id).is_some_and(|a| a.online)
    })
    .await;
    (a, b, p)
}

/// #309: a send to a person asks on each of their devices online. The first
/// to answer takes it there; the other's question goes away, leaving no row.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_person_asks_each_device_and_the_first_answer_takes_it() {
    let (mut a, mut b, mut p) = person_with_two_devices().await;
    let (a_id, b_id) = (a.id(), b.id());
    let sent = (p.core)
        .send(
            vec![p.file("for-bravo.txt", b"one")],
            vec![Recipient::Contact { id: b_id.clone() }],
        )
        .await
        .unwrap();
    // Read from state: the two waits leave one event stream unread a while.
    let (on_a, on_b) = (a.asked().await, b.asked().await);
    a.core.respond_to_offer(&on_a.id, true).unwrap();
    assert_eq!(a.finished(&on_a.id).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("for-bravo.txt"), b"one");
    assert_eq!(b.finished(&on_b.id).await, TransferOutcome::Cancelled);
    assert!(b.core.questions().offers.is_empty());
    assert!(b.core.respond_to_offer(&on_b.id, true).is_err());
    // A link dropped mid-offer may leave a cancelled row; the offer Alpha took leaves none.
    let rows = b.core.history();
    assert!(
        rows.iter().all(|r| r.id != on_b.id),
        "a row for a send Alpha took: {rows:?}"
    );
    let transfer = sent.transfer.unwrap();
    assert_eq!(p.finished(&transfer).await, TransferOutcome::Completed);
    // One send on Papa's side, recorded as taken by Alpha.
    assert_eq!(p.core.transfers().len(), 1);
    let rows = p.core.history();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipients, vec![Recipient::Contact { id: a_id }]);
    assert_eq!(rows[0].peer_name.as_deref(), Some("Alpha"));
    for d in [a, b, p] {
        d.core.shutdown().await;
    }
}

/// #309: a no on one of the person's devices ends the send on all of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_on_one_of_a_persons_devices_ends_the_send_everywhere() {
    let (mut a, mut b, mut p) = person_with_two_devices().await;
    let b_id = b.id();
    eprintln!(
        "DBG a={} b={} p={}",
        a.core.inner.node.endpoint.id().fmt_short(),
        b.core.inner.node.endpoint.id().fmt_short(),
        p.core.inner.node.endpoint.id().fmt_short()
    );
    let sent = (p.core)
        .send(
            vec![p.file("declined.txt", b"no")],
            vec![Recipient::Contact { id: b_id.clone() }],
        )
        .await
        .unwrap();
    // Read from state: the two waits leave one event stream unread a while.
    let (on_a, on_b) = (a.asked().await, b.asked().await);
    b.core.respond_to_offer(&on_b.id, false).unwrap();
    assert_eq!(b.finished(&on_b.id).await, TransferOutcome::Declined);
    assert_eq!(a.finished(&on_a.id).await, TransferOutcome::Cancelled);
    assert!(a.core.history().is_empty());
    let transfer = sent.transfer.unwrap();
    assert_eq!(p.finished(&transfer).await, TransferOutcome::Declined);
    assert_eq!(p.core.history().len(), 1, "declined once");
    for d in [a, b, p] {
        d.core.shutdown().await;
    }
}

/// #309: a device of the person's that comes online while the send waits is
/// asked too, and can take it.
#[tokio::test(flavor = "multi_thread")]
async fn a_persons_device_that_comes_online_is_asked_too() {
    let (a, mut b, mut p) = person_with_two_devices().await;
    let (a_id, b_id) = (a.id(), b.id());
    // `a` is off (a block would sync to `b` too, ADR 0017).
    a.core.shutdown().await;
    p.until(|core| contact_of(core, &a_id).is_some_and(|c| !c.online))
        .await;
    let sent = (p.core)
        .send(
            vec![p.file("late.txt", b"late")],
            vec![Recipient::Contact { id: b_id.clone() }],
        )
        .await
        .unwrap();
    let on_b = b.offered().await;
    let mut a = a.restart().await;
    let on_a = a.offered().await;
    a.core.respond_to_offer(&on_a.id, true).unwrap();
    assert_eq!(a.finished(&on_a.id).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("late.txt"), b"late");
    assert_eq!(b.finished(&on_b.id).await, TransferOutcome::Cancelled);
    let transfer = sent.transfer.unwrap();
    assert_eq!(p.finished(&transfer).await, TransferOutcome::Completed);
    for d in [a, b, p] {
        d.core.shutdown().await;
    }
}

/// ADR 0016: a send queued for an offline Contact that gave a push ID wakes it
/// once at once, then not again within the Outbox's first backoff minute.
#[tokio::test(flavor = "multi_thread")]
async fn an_offline_contact_with_a_push_id_is_woken_once_per_window() {
    const PUSH: &str = "push-id-of-alpha-0123";
    // Many sweeps in a few seconds: none of them may wake again.
    crate::outbox::TEST_RETRY_TICK.set(Duration::from_millis(200));
    let mut a = Device::start("Alpha").await;
    *a.platform.push.lock().unwrap() = Some(PUSH.into());
    let b = Device::start("Bravo").await;
    pair(&mut a, &b).await;
    let (a_id, b_id) = (a.id(), b.id());
    let push_of_a = |core: &Core| {
        let contact = core.contacts().into_iter().find(|c| c.id == a_id);
        contact.and_then(|c| c.push_id)
    };
    assert_eq!(
        push_of_a(&b.core).as_deref(),
        Some(PUSH),
        "pairing gives it"
    );
    assert_eq!(push_of_a(&a.core), None);
    assert!(
        !a.core.wants_presence(),
        "push wakes it, so no always-on service"
    );

    a.core.set_contact_blocked(&b_id, true).unwrap();
    b.until(|core| core.contacts().iter().any(|c| c.id == a_id && !c.online))
        .await;
    assert!(
        b.platform.wakes.lock().unwrap().is_empty(),
        "nothing queued"
    );
    b.core
        .send(
            vec![b.file("wake.txt", b"wake up")],
            vec![Recipient::Contact { id: a_id.clone() }],
        )
        .await
        .unwrap();
    let woken = || b.platform.wakes.lock().unwrap().clone();
    tokio::time::timeout(WAIT, async {
        while woken().is_empty() {
            poll_gap(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("a wake in time");
    quiet_for(Duration::from_secs(3)).await;
    assert_eq!(woken(), vec![PUSH.to_string()], "one wake per window");

    // Turning Wake by push off tells Contacts: the ID is gone once it reconnects.
    a.core.set_contact_blocked(&b_id, false).unwrap();
    a.core
        .patch_settings(SettingsPatch {
            wake_by_push: Some(false),
            ..Default::default()
        })
        .unwrap();
    assert!(
        a.core.wants_presence(),
        "no push: the always-on service is back"
    );
    b.until(|core| push_of_a(core).is_none()).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A link or a Wormhole code goes on its own, even beside a Contact that is
/// offline (which would otherwise only be queued).
#[tokio::test(flavor = "multi_thread")]
async fn a_link_or_code_beside_an_offline_contact_is_refused() {
    let (a, b) = paired().await;
    let a_id = a.id();
    a.core.set_contact_blocked(&b.id(), true).unwrap();
    seen_offline(&b, &a_id).await;

    for (alone, error) in [
        (Recipient::Link, "a link share goes on its own"),
        (Recipient::Wormhole, "a Wormhole code goes on its own"),
    ] {
        let to = vec![alone, Recipient::Contact { id: a_id.clone() }];
        let sent = b.core.send(vec![b.file("x.txt", b"x")], to).await;
        let err = sent.expect_err("refused");
        assert!(err.to_string().contains(error), "{err}");
    }
    assert!(b.core.outbox().is_empty(), "nothing queued");
    assert!(b.core.history().is_empty(), "nothing started");

    // The same Link twice is one Link, not a Link beside somebody.
    let twice = vec![Recipient::Link, Recipient::Link];
    let sent = b.core.send(vec![b.file("y.txt", b"y")], twice).await;
    let sent = sent.expect("a repeated Link is deduplicated");
    assert!(
        sent.transfer.is_some() && sent.queued.is_empty(),
        "{sent:?}"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A Contact that comes online while a send is still importing gets its
/// Outbox entry at once, not at the next retry tick.
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_back_during_the_import_gets_its_entry_at_once() {
    // No tick during the test: only the wake after queuing can deliver in time.
    crate::outbox::TEST_RETRY_TICK.set(Duration::from_secs(600));
    let (mut a, mut b) = paired().await;
    let mut c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    for device in [&b, &c] {
        device.accept_from(&a.id());
    }
    let (b_id, c_id) = (b.id(), c.id());
    let online = |id: &ContactId, want: bool| {
        let id = id.clone();
        move |core: &Core| contact_of(core, &id).is_some_and(|c| c.online == want)
    };
    a.until(online(&b_id, true)).await;
    c.core.set_contact_blocked(&a.id(), true).unwrap();
    a.until(online(&c_id, false)).await;

    // `c` comes back while the import waits; only then does the import end.
    let (open, gate) = tokio::sync::oneshot::channel();
    *a.platform.gate.lock().unwrap() = Some(gate);
    let to = vec![
        Recipient::Contact { id: b_id.clone() },
        Recipient::Contact { id: c_id.clone() },
    ];
    let file = a.file("late.txt", b"late");
    let back = async {
        c.core.set_contact_blocked(&a.id(), false).unwrap();
        c.accept_from(&a.id());
        a.until(online(&c_id, true)).await;
        open.send(()).unwrap();
    };
    let (sent, ()) = tokio::join!(a.core.send(vec![file], to), back);
    let sent = sent.unwrap();
    let [entry] = &sent.queued[..] else {
        panic!("c was offline when the send began: {sent:?}")
    };

    // The tick is 10 minutes away: only the wake after queuing starts it.
    let delivering = |core: &Core| {
        !core
            .outbox()
            .iter()
            .any(|e| e.id == entry.id && e.state == OutboxState::Queued)
    };
    tokio::time::timeout(Duration::from_secs(1), a.until(delivering))
        .await
        .expect("delivery started without waiting for the tick");
    let got = c.incoming().await;
    assert_eq!(c.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(c.downloaded("late.txt"), b"late");
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

/// A bare endpoint, standing in for a hostile or fake peer.
async fn raw_endpoint(alpns: Vec<Vec<u8>>) -> iroh::Endpoint {
    iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .relay_mode(net::relay_mode())
        .alpns(alpns)
        .bind()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_opens_its_share_and_nothing_else() {
    let mut b = Device::start("Bravo").await;
    let other = b
        .core
        .inner
        .node
        .blobs
        .serving()
        .add_bytes(b"another transfer".to_vec())
        .temp_tag()
        .await
        .unwrap();
    let sent = b
        .core
        .send_one(vec![b.file("shared.txt", b"shared")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let ticket: iroh_blobs::ticket::BlobTicket = url.rsplit_once('#').unwrap().1.parse().unwrap();

    let holder = raw_endpoint(vec![]).await;
    let conn = holder
        .connect(ticket.addr().clone(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let mine = iroh_blobs::store::mem::MemStore::new();
    let fetch =
        |content: iroh_blobs::HashAndFormat| mine.remote().fetch(conn.clone(), content).complete();
    assert!(
        fetch(iroh_blobs::HashAndFormat::raw(other.hash()))
            .await
            .is_err(),
        "another hash in the sender's store stays closed"
    );
    fetch(iroh_blobs::HashAndFormat::hash_seq(ticket.hash()))
        .await
        .expect("the share opens");
    assert!(
        mine.blobs()
            .has(iroh_blobs::Hash::new(b"shared"))
            .await
            .unwrap(),
        "the shared file comes with it"
    );
    // The first answer: an observe that is let in would never end.
    let mut observed = Box::pin(mine.remote().observe(
        conn.clone(),
        iroh_blobs::protocol::ObserveRequest::new(other.hash()),
    ));
    let first = n0_future::StreamExt::next(&mut observed).await;
    assert!(
        matches!(first, Some(Err(_))),
        "observe is refused: {first:?}"
    );
    // Refused even for the shared hash: a link only takes plain `get`.
    let many = [ticket.hash()].into_iter().collect();
    assert!(
        mine.remote()
            .execute_get_many(conn.clone(), many)
            .complete()
            .await
            .is_err(),
        "get_many is refused"
    );
    // Bigger than a QUIC stream window, so a refusal reaches the pusher.
    let pushed = mine.add_bytes(vec![7; 8 << 20]).temp_tag().await.unwrap();
    let push = iroh_blobs::protocol::PushRequest::new(
        pushed.hash(),
        iroh_blobs::protocol::GetRequest::blob(pushed.hash()).ranges,
    );
    assert!(
        mine.remote()
            .execute_push(conn.clone(), push)
            .complete()
            .await
            .is_err(),
        "push is refused"
    );
    assert!(
        !b.core
            .inner
            .node
            .blobs
            .serving()
            .blobs()
            .has(pushed.hash())
            .await
            .unwrap(),
        "nothing lands in the sender's store"
    );

    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;
    holder.close().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nearby_follows_a_rename_and_a_device_hiding() {
    let a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    for device in [&a, &b] {
        device
            .core
            .set_discoverability(Discoverability::Everyone)
            .unwrap();
    }
    let addr = b.core.inner.node.endpoint.addr();
    // Only Bravo: other tests' devices on the LAN may be listed too.
    let b_id = b.id().0;
    let names = |core: &Core| {
        core.nearby()
            .into_iter()
            .filter(|d| d.id == b_id)
            .map(|d| d.name)
            .collect::<Vec<_>>()
    };

    assert!(a.core.inner.clone().look_up(addr.clone()).await);
    assert_eq!(names(&a.core), vec!["Bravo"]);

    b.core
        .patch_settings(SettingsPatch {
            device_name: Some("Bravo's tablet".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert!(a.core.inner.clone().look_up(addr.clone()).await);
    assert_eq!(names(&a.core), vec!["Bravo's tablet"], "renamed in place");

    b.core
        .set_discoverability(Discoverability::ContactsOnly)
        .unwrap();
    assert!(a.core.inner.clone().look_up(addr).await);
    assert!(names(&a.core).is_empty(), "a device that hides is dropped");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Lists `id` in `device`'s Nearby as the Waft device `name`, as its answer to
/// a look-up would: a device in the middle can claim any name.
fn list_nearby(device: &Device, id: iroh::EndpointId, name: &str) {
    device.core.inner.nearby.list_stranger(crate::NearbyDevice {
        id: id.to_string(),
        name: name.into(),
        photo: None,
        device_kind: DeviceKind::Computer,
        app: crate::nearby::NearbyApp::Waft,
        app_name: None,
    });
}

/// Runs `joining` while the user at `host` accepts every pair request, and
/// returns what the joiner got with the requests the host was shown.
async fn with_a_willing_host<T>(
    host: &mut Device,
    joining: impl Future<Output = T>,
) -> (T, Vec<PairRequest>) {
    tokio::pin!(joining);
    let mut asked = Vec::new();
    loop {
        tokio::select! {
            biased;
            event = host.events.recv() => {
                if let Ok(CoreEvent::PairRequest(request)) = event {
                    let _ = host.core.respond_to_pair_request(&request.id, true);
                    asked.push(request);
                }
            }
            joined = &mut joining => return (joined, asked),
            () = pause(WAIT) => panic!("pairing neither finished nor failed"),
        }
    }
}

/// A third device between a joiner and `host`: it takes the joiner's
/// PeerDrop v2 connection and passes every byte on, both ways.
async fn relay(host: iroh::EndpointAddr) -> iroh::Endpoint {
    let alpn = peerdrop::v2::ALPN;
    let middle = raw_endpoint(vec![alpn.to_vec()]).await;
    let (listener, dialer) = (middle.clone(), middle.clone());
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            let (dialer, host) = (dialer.clone(), host.clone());
            tokio::spawn(async move {
                let near = incoming.await.unwrap();
                let far = dialer.connect(host, alpn).await.unwrap();
                while let Ok((to_joiner, from_joiner)) = near.accept_bi().await {
                    let (to_host, from_host) = far.open_bi().await.unwrap();
                    tokio::spawn(pipe(from_joiner, to_host));
                    tokio::spawn(pipe(from_host, to_joiner));
                }
            });
        }
    });
    middle
}

async fn pipe(mut from: iroh::endpoint::RecvStream, mut to: iroh::endpoint::SendStream) {
    let mut buf = [0u8; 4096];
    while let Ok(Some(n)) = from.read(&mut buf).await {
        if to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
    let _ = to.finish();
}

/// What an invite link carries: the host's address and the one-time token.
fn link_payload(link: &str) -> serde_json::Value {
    let (_, payload) = link.split_once('#').unwrap();
    let bytes = data_encoding::BASE64URL_NOPAD
        .decode(payload.as_bytes())
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// `link` with its address replaced, as someone who passes it on could do.
fn redirect(link: &str, to: iroh::EndpointAddr) -> String {
    let mut payload = link_payload(link);
    payload["addr"] = serde_json::to_value(to).unwrap();
    let payload = data_encoding::BASE64URL_NOPAD.encode(payload.to_string().as_bytes());
    format!("waft://pair#{payload}")
}

/// The relay knows nothing secret; the code flow still fails through it, and
/// nobody is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_in_the_middle_of_a_code_pairing_fails() {
    let mut a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    let invite = a.core.create_invite_link().await.unwrap();
    let middle = relay(a.core.inner.node.endpoint.addr()).await;

    // As if the middle had shown the code's slot itself.
    let code = peerdrop::v2::Code::parse(&invite.code).unwrap();
    let joining = b
        .core
        .inner
        .pair_peerdrop(middle.addr(), None, Some(code), Flow::Code);
    let (joined, asked) = with_a_willing_host(&mut a, joining).await;
    let error = joined.unwrap_err().to_string();
    assert!(error.contains("verify"), "{error}");
    assert!(asked.is_empty(), "{asked:?}");
    assert!(a.core.contacts().is_empty() && b.core.contacts().is_empty());

    middle.close().await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A device in the middle that shows itself in Nearby under the host's name:
/// the two users' screens don't match, which tells them someone sits between
/// them (ticket #5). Nothing is saved once one says no.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_in_the_middle_of_a_nearby_pairing_shows_each_side_a_different_code() {
    let (mut a, mut b) = nearby().await;
    let middle = relay(a.core.inner.node.endpoint.addr()).await;
    list_nearby(&a, middle.id(), "Alpha");
    list_nearby(&b, middle.id(), "Alpha");

    let (joiner, to) = (b.core.inner.clone(), middle.addr());
    let joining =
        tokio::spawn(async move { joiner.pair_peerdrop(to, None, None, Flow::Nearby).await });
    let confirming = b.pair_request().await;
    b.core
        .respond_to_pair_request(&confirming.id, true)
        .unwrap();
    let asked = a.pair_request().await;
    let (host_sees, joiner_sees) = (asked.code.unwrap(), confirming.code.unwrap());
    assert_ne!(
        host_sees, joiner_sees,
        "each sees another device's fingerprint"
    );
    a.core.respond_to_pair_request(&asked.id, false).unwrap();

    let joined = joining.await.unwrap();
    assert!(joined.is_err(), "{joined:?}");
    assert!(a.core.contacts().is_empty() && b.core.contacts().is_empty());

    middle.close().await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_fails_and_leaves_the_invite_open() {
    let mut a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    let invite = a.core.create_invite_link().await.unwrap();
    // The right slot finds the invite; every secret word is wrong.
    let (slot, words) = invite.code.split_once('-').unwrap();
    let other = if words.starts_with("abandon-") {
        "zoo-zoo-zoo"
    } else {
        "abandon-abandon-abandon"
    };
    let wrong = format!("{slot}-{other}");

    let (joined, asked) = with_a_willing_host(&mut a, b.core.pair_by_code(&wrong)).await;
    let error = joined.unwrap_err().to_string();
    assert!(error.contains("verify"), "{error}");
    assert!(asked.is_empty(), "{asked:?}");
    // A guess that can't prove the secret doesn't burn the invite (#483):
    // its link still pairs, once.
    let (joined, _) = with_a_willing_host(&mut a, b.core.pair_by_link(&invite.url)).await;
    joined.unwrap();
    assert_eq!(a.core.contacts().len(), 1);
    let c = Device::start("Charlie").await;
    assert!(c.core.pair_by_link(&invite.url).await.is_err(), "used once");
    c.core.shutdown().await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_in_the_middle_of_a_link_pairing_fails() {
    let mut a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    let invite = a.core.create_invite_link().await.unwrap();
    let middle = relay(a.core.inner.node.endpoint.addr()).await;

    let forged = redirect(&invite.url, middle.addr());
    let (joined, asked) = with_a_willing_host(&mut a, b.core.pair_by_link(&forged)).await;
    assert!(joined.is_err(), "{joined:?}");
    assert!(
        asked.is_empty(),
        "the host's user is never asked: {asked:?}"
    );
    assert!(a.core.contacts().is_empty() && b.core.contacts().is_empty());

    middle.close().await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The code flow end to end: the joiner finds the host by the code alone.
#[tokio::test(flavor = "multi_thread")]
async fn pairing_by_code_shows_both_users_the_same_code() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let invite = a.core.create_invite_link().await.unwrap();

    let code = invite.code.to_lowercase();
    let joiner = b.core.inner.clone();
    let joining = tokio::spawn(async move { joiner.pair_by_code(&code).await });
    // The joiner's person says yes first; only then is the host's asked.
    let confirming = b.pair_request().await;
    assert!(a.core.questions().pair_requests.is_empty());
    b.core
        .respond_to_pair_request(&confirming.id, true)
        .unwrap();
    let asked = a.pair_request().await;
    assert_eq!(asked.code, confirming.code);
    assert_eq!(asked.code.unwrap().len(), 7, "123-456");
    a.core.respond_to_pair_request(&asked.id, true).unwrap();

    assert_eq!(joining.await.unwrap().unwrap().id, a.id());
    let b_id = b.id();
    a.until(|core| core.contacts().iter().any(|c| c.id == b_id))
        .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A device in the middle that runs its own exchange can accept at once, so the
/// device that asked must save nothing before its user compares the codes.
#[tokio::test(flavor = "multi_thread")]
async fn a_nearby_joiner_saves_nothing_until_its_user_confirms() {
    let (a, mut b) = nearby().await;
    let (joiner, a_id) = (b.core.inner.clone(), a.id().0);
    let joining = tokio::spawn(async move { joiner.request_nearby_pair(&a_id).await });
    let confirming = b.pair_request().await;
    assert!(b.core.contacts().is_empty());
    b.core
        .respond_to_pair_request(&confirming.id, false)
        .unwrap();

    assert!(joining.await.unwrap().is_err());
    assert!(a.core.contacts().is_empty() && b.core.contacts().is_empty());
    assert!(
        a.core.questions().pair_requests.is_empty(),
        "the host is never asked"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Two devices that list each other in Nearby.
async fn nearby() -> (Device, Device) {
    let a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    for device in [&a, &b] {
        device
            .core
            .set_discoverability(Discoverability::Everyone)
            .unwrap();
    }
    let (a_addr, b_addr) = (
        a.core.inner.node.endpoint.addr(),
        b.core.inner.node.endpoint.addr(),
    );
    assert!(a.core.inner.clone().look_up(b_addr).await);
    assert!(b.core.inner.clone().look_up(a_addr).await);
    (a, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_nearby_pairing_shows_both_users_the_same_code() {
    let (mut a, mut b) = nearby().await;
    let (joiner, a_id) = (b.core.inner.clone(), a.id().0);
    let joining = tokio::spawn(async move { joiner.request_nearby_pair(&a_id).await });
    let confirming = b.pair_request().await;
    assert_eq!(confirming.name, "Alpha", "as Nearby lists it");
    b.core
        .respond_to_pair_request(&confirming.id, true)
        .unwrap();
    let asked = a.pair_request().await;
    assert!(asked.incoming && !confirming.incoming);
    assert_eq!(asked.code, confirming.code);
    assert_eq!(asked.name, "Bravo");
    let waiting = b
        .wait(|e| match e {
            CoreEvent::PairWaiting(w) => Some(w.clone()),
            _ => None,
        })
        .await;
    assert_eq!(waiting.device_id, a.id().0);
    assert_eq!(asked.code.as_deref(), Some(waiting.code.as_str()));
    a.core.respond_to_pair_request(&asked.id, true).unwrap();

    assert_eq!(joining.await.unwrap().unwrap().id, a.id());
    let b_id = b.id();
    a.until(|core| core.contacts().iter().any(|c| c.id == b_id))
        .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Contacts paired before PeerDrop kept pairings carry over on start: each
/// is paired there under its id, since it was paired, and nobody pairs
/// again. Forgotten, it is unpaired there too.
#[tokio::test(flavor = "multi_thread")]
async fn contacts_paired_before_peerdrop_stay_paired() {
    let a = Device::start("Alpha").await;
    let state = a.core.inner.app_state.clone();
    let old = crate::contacts::Contact::new(
        ContactId(iroh::SecretKey::generate().public().to_string()),
        "Bravo",
        DeviceKind::Phone,
    );
    let mut blocked = crate::contacts::Contact::new(
        ContactId(iroh::SecretKey::generate().public().to_string()),
        "Bravo",
        DeviceKind::Phone,
    );
    blocked.blocked = true;
    a.core.inner.contacts.upsert(old.clone()).unwrap();
    a.core.inner.contacts.upsert(blocked.clone()).unwrap();
    assert!(state.paired(&old.id.0).unwrap().is_none());

    let a = a.restart().await;
    let state = a.core.inner.app_state.clone();
    let paired = state.paired(&old.id.0).unwrap().expect("carried over");
    assert_eq!(paired.label, old.id.0, "two contacts may share a name");
    assert_eq!(paired.paired_ms, old.paired_at_ms);
    assert!(state.paired(&blocked.id.0).unwrap().is_none());

    a.core.inner.import_paired();
    assert_eq!(state.paired(&old.id.0).unwrap(), Some(paired), "once");
    a.core.forget_contact(&old.id).unwrap();
    assert!(state.paired(&old.id.0).unwrap().is_none());

    a.core.shutdown().await;
}

/// A device set up again has a new key under the same name. It pairs as
/// before PeerDrop: as a new contact beside the old one, with no warning
/// and nothing refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_with_a_new_key_pairs_beside_the_old_one() {
    let (mut a, b) = paired().await;
    let again = Device::start("Bravo").await;
    pair(&mut a, &again).await;
    let names: Vec<_> = a.core.contacts().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["Bravo", "Bravo"]);
    let state = &a.core.inner.app_state;
    for device in [&b, &again] {
        assert!(state.paired(&device.id().0).unwrap().is_some());
    }

    for d in [a, b, again] {
        d.core.shutdown().await;
    }
}

// Transfer matrix: what the manual matrix in docs/testing/transfer-matrix.md
// can't repeat on every run (several recipients, Nearby, cancel, a changing
// network, resuming, size).

const MIB: usize = 1 << 20;

impl Device {
    /// A file of `mib` MiB written in chunks, so a test never holds it in
    /// memory. Chunk `i` is filled with `i % 251`.
    fn big_file(&self, name: &str, mib: usize) -> SendItem {
        use std::io::Write;
        let path = self.platform.data.path().join(name);
        let mut out = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        for i in 0..mib {
            out.write_all(&vec![(i % 251) as u8; MIB]).unwrap();
        }
        out.flush().unwrap();
        SendItem {
            name: name.into(),
            size: (mib * MIB) as u64,
            files: None,
            source: ItemSource::Path {
                path: path.to_string_lossy().into_owned(),
            },
        }
    }

    /// Bytes moved so far, once the first progress event for `id` arrives.
    async fn progress(&mut self, id: &TransferId) -> u64 {
        self.wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id: got,
                change: TransferChange::Progress { done, .. },
            }) if got == id => Some(*done),
            _ => None,
        })
        .await
    }

    /// Whether `name` in the Download folder is the same file as `sent`, read
    /// in chunks so a gigabyte never sits in memory.
    fn downloaded_matches(&self, name: &str, sent: &SendItem) -> bool {
        use std::io::Read;
        let ItemSource::Path { path } = &sent.source else {
            unreachable!()
        };
        let mut left = std::fs::File::open(path).unwrap();
        let mut right = std::fs::File::open(self.platform.downloads.path().join(name)).unwrap();
        assert_eq!(
            left.metadata().unwrap().len(),
            right.metadata().unwrap().len()
        );
        let (mut x, mut y) = (vec![0u8; MIB], vec![0u8; MIB]);
        loop {
            let n = left.read(&mut x).unwrap();
            if n == 0 {
                return true;
            }
            right.read_exact(&mut y[..n]).unwrap();
            if x[..n] != y[..n] {
                return false;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_send_reaches_two_contacts() {
    let (mut a, mut b) = paired().await;
    let mut c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    for device in [&b, &c] {
        device.accept_from(&a.id());
    }

    let (b_id, c_id) = (b.id(), c.id());
    a.until(move |core: &Core| {
        let contacts = core.contacts();
        [&b_id, &c_id]
            .iter()
            .all(|id| contacts.iter().any(|c| &&c.id == id && c.online))
    })
    .await;

    let to = vec![
        Recipient::Contact { id: b.id() },
        Recipient::Contact { id: c.id() },
    ];
    let sent = a
        .core
        .send(vec![a.file("both.txt", b"for two")], to)
        .await
        .unwrap();
    assert!(sent.queued.is_empty(), "both are online: {sent:?}");
    let sent = sent.transfer.unwrap();
    for device in [&mut b, &mut c] {
        let got = device.incoming().await;
        assert_eq!(device.finished(&got).await, TransferOutcome::Completed);
        assert_eq!(device.downloaded("both.txt"), b"for two");
    }
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    let row = a.core.history().into_iter().find(|h| h.id == sent).unwrap();
    assert_eq!(row.recipients.len(), 2);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

/// One Recipient that can't be reached fails only its own leg (#218).
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_contact_fails_only_its_own_leg() {
    let (mut a, mut b) = paired().await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    b.accept_from(&a.id());
    a.core.set_contact_blocked(&c.id(), true).unwrap();
    let b_id = b.id();
    a.until(move |core: &Core| core.contacts().iter().any(|c| c.id == b_id && c.online))
        .await;

    let blocked = Recipient::Contact { id: c.id() };
    let to = vec![Recipient::Contact { id: b.id() }, blocked.clone()];
    let sent = a
        .core
        .send(vec![a.file("one.txt", b"for one")], to)
        .await
        .expect("the reachable Contact still gets it");
    let sent = sent.transfer.unwrap();
    let failed = a
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change:
                    TransferChange::Recipient {
                        recipient,
                        state: RecipientState::Failed { .. },
                    },
            }) if *id == sent => Some(recipient.clone()),
            _ => None,
        })
        .await;
    assert_eq!(failed, blocked);
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("one.txt"), b"for one");
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

/// Nearby is for devices that aren't contacts: the receiver is asked, and
/// nothing is saved until its user accepts.
#[tokio::test(flavor = "multi_thread")]
async fn nearby_says_when_a_vpn_takes_the_local_network() {
    let a = Device::start("Alpha").await;
    a.core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    assert_eq!(a.core.nearby_unavailable(), None);
    a.platform
        .vpn
        .store(true, std::sync::atomic::Ordering::Relaxed);
    a.core.network_changed().await;
    let reason = a.core.nearby_unavailable().expect("Nearby blocked").reason;
    assert!(reason.contains("VPN"), "{reason}");
    a.platform
        .vpn
        .store(false, std::sync::atomic::Ordering::Relaxed);
    a.core.network_changed().await;
    assert_eq!(a.core.nearby_unavailable(), None);

    a.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_looks_you_up_is_listed_in_turn() {
    let a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    for device in [&a, &b] {
        device
            .core
            .set_discoverability(Discoverability::Everyone)
            .unwrap();
    }
    // Alpha stops advertising, as when its multicast never reaches Bravo:
    // Bravo can only learn of it from its lookup.
    a.core
        .inner
        .node
        .mdns
        .set(&a.core.inner.node.endpoint, false)
        .unwrap();
    let addr = b.core.inner.node.endpoint.addr();
    assert!(a.core.inner.clone().look_up(addr).await);
    let a_id = a.id();
    b.until(|core| {
        core.nearby()
            .iter()
            .any(|d| d.id == a_id.0 && d.name == "Alpha")
    })
    .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_in_nearby_sends_after_its_receiver_accepts() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    for device in [&a, &b] {
        device
            .core
            .set_discoverability(Discoverability::Everyone)
            .unwrap();
    }
    let addr = b.core.inner.node.endpoint.addr();
    assert!(a.core.inner.clone().look_up(addr).await);
    let b_id = b.id();
    assert!(a.core.nearby().iter().any(|d| d.id == b_id.0));

    let sent = b
        .core
        .send_one(
            vec![b.file("hi.txt", b"hello stranger")],
            Recipient::Nearby {
                device_id: a.id().0,
            },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(offer.from, b_id);
    assert!(!a.platform.downloads.path().join("hi.txt").exists());
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("hi.txt"), b"hello stranger");
    assert!(a.core.contacts().is_empty(), "sending doesn't pair");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn either_side_can_cancel_mid_way() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());

    // The receiver cancels: nothing is saved and no partial data is kept.
    let item = b.big_file("one.bin", 128);
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(vec![item], to.clone()).await.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    a.core.cancel_transfer(&got).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    let ended = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::Recipient { state, .. },
            }) if *id == sent
                && matches!(
                    state,
                    RecipientState::Declined | RecipientState::Failed { .. }
                ) =>
            {
                Some(state.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(
        ended,
        RecipientState::Declined,
        "a cancel is a no, not a failure"
    );
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    assert!(!a.platform.downloads.path().join("one.bin").exists());
    assert_eq!(a.core.inner.node.blobs.partials().await, vec![]);

    // The sender cancels: the receiver's download ends without a file.
    let item = b.big_file("two.bin", 128);
    let sent = b.core.send_one(vec![item], to).await.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    b.core.cancel_transfer(&sent).unwrap();
    assert_eq!(b.finished(&sent).await, TransferOutcome::Cancelled);
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    assert!(!a.platform.downloads.path().join("two.bin").exists());
    assert_eq!(a.core.inner.node.blobs.partials().await, vec![]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// #643: Check delivery asks a Waft device over PeerDrop (ADR 0020).
#[tokio::test(flavor = "multi_thread")]
async fn check_delivery_asks_over_peerdrop() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let to = Recipient::Contact { id: a.id() };
    let item = b.file("asked.txt", b"here");
    let sent = b.core.send_one(vec![item], to.clone()).await.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    // As if its last word had been lost.
    b.core.inner.history.edit(&sent, |row| {
        row.results.values_mut().next().unwrap().delivery = Delivery::Unconfirmed;
    });
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Unconfirmed);
    let checked = b.core.check_delivery(&sent, &to).await.unwrap();
    assert_eq!(checked, DeliveryCheck::Settled);
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Who presses Cancel in the tests below: the sender, or the receiver.
const SIDES: [bool; 2] = [true, false];

/// Sends `items` from `b` into `a`'s picked folder: the send and the receive.
async fn send_to_tree(
    a: &mut Device,
    b: &Device,
    items: Vec<SendItem>,
) -> (TransferId, TransferId) {
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(items, to).await.unwrap();
    (sent, a.incoming().await)
}

/// Holds `a`'s next file once it is in its folder, before its close returns:
/// resolves when it is there, and lets it go on with the sender returned.
fn hold_close(
    a: &Device,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (reached, there) = tokio::sync::oneshot::channel();
    let (go, wait) = tokio::sync::oneshot::channel();
    *a.platform.closing.lock().unwrap() = Some((reached, wait));
    (there, go)
}

/// A cancel that comes while the last file is being put in place is too late:
/// both sides say the send arrived, whoever pressed it (#587).
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_save_wins_over_a_cancel() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    for by_sender in SIDES {
        let (there, go) = hold_close(&a);
        let name = format!("late-{by_sender}.txt");
        let items = vec![b.file(&name, b"saved")];
        let (sent, got) = send_to_tree(&mut a, &b, items).await;
        there.await.unwrap();
        if by_sender {
            b.core.cancel_transfer(&sent).unwrap();
            b.until(|core| {
                core.transfers()
                    .iter()
                    .any(|t| t.id == sent && t.cancelling)
            })
            .await;
        } else {
            a.core.cancel_transfer(&got).unwrap();
            a.until(|core| core.transfers().iter().any(|t| t.id == got && t.cancelling))
                .await;
        }
        go.send(()).unwrap();
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
        assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
        assert_eq!(a.downloaded(&name), b"saved");
    }
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A cancel between two files keeps the one saved and stops the other, and
/// both sides say so (#587).
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_keeps_the_files_already_saved() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    for by_sender in SIDES {
        let name = |n: &str| format!("{n}-{by_sender}.bin");
        // The second file stops on its way in, and waits for the cancel.
        stop_writes_after(&a, 2 * MIB as u64, true);
        let items = vec![b.big_file(&name("one"), 1), b.big_file(&name("two"), 8)];
        let (sent, got) = send_to_tree(&mut a, &b, items).await;
        a.until(|_| a.platform.sink_stop.lock().unwrap().is_none())
            .await;
        if by_sender {
            b.core.cancel_transfer(&sent).unwrap();
        } else {
            a.core.cancel_transfer(&got).unwrap();
        }
        assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
        assert_eq!(b.finished(&sent).await, TransferOutcome::Cancelled);
        for (device, id) in [(&a, &got), (&b, &sent)] {
            let result = row_of(&device.core, id).results.into_values().next();
            let result = result.unwrap();
            let items = result.items.unwrap();
            assert_eq!(result.delivery, Delivery::Partial);
            assert_eq!((items.total, items.delivered), (2, 1));
            assert_eq!((items.cancelled, items.failed), (1, 0));
        }
        assert!(a.platform.downloads.path().join(name("one")).exists());
        assert!(!a.platform.downloads.path().join(name("two")).exists());
        assert!(part_len(&a, &name("two")).is_none(), "part kept");
    }
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A receiver that cancels a queued send partway ends it: the Outbox lets go,
/// so History has to say what arrived (#595).
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_send_their_cancel_stopped_partway_is_in_history() {
    let (mut a, b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    // `a` goes away: it blocks `b` for a moment.
    a.core.set_contact_blocked(&b_id, true).unwrap();
    b.until(|core| contact_of(core, &a_id).is_some_and(|c| !c.online))
        .await;
    let items = vec![b.big_file("one.bin", 1), b.big_file("two.bin", 8)];
    let to = Recipient::Contact { id: a_id };
    b.core.send(items, vec![to]).await.unwrap();
    assert_eq!(b.core.outbox().len(), 1);
    save_to_tree(&a, "content://tree/Waft");
    stop_writes_after(&a, 2 * MIB as u64, true);
    a.accept_from(&b_id);
    a.core.set_contact_blocked(&b_id, false).unwrap();
    let got = a.incoming().await;
    a.until(|_| a.platform.sink_stop.lock().unwrap().is_none())
        .await;
    a.core.cancel_transfer(&got).unwrap();
    b.until(|core| core.outbox().is_empty() && !core.history().is_empty())
        .await;
    let result = b.core.history()[0].results.values().next().cloned();
    let result = result.unwrap();
    assert_eq!(result.delivery, Delivery::Partial);
    assert_eq!(result.items.unwrap().delivered, 1);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_edited_mid_send_fails_with_send_it_again() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let item = b.big_file("live.bin", 128);
    let ItemSource::Path { path } = item.source.clone() else {
        unreachable!()
    };
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(vec![item], to).await.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    // Overwrite the tail rather than truncate: Windows refuses to shrink a file
    // the store has mapped (os error 1224).
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::End(-(MIB as i64))).unwrap();
        file.write_all(&vec![0xA5; MIB]).unwrap();
    }
    let TransferOutcome::Failed { error } = b.finished(&sent).await else {
        panic!("the send should fail");
    };
    assert!(error.to_string().contains("changed"), "{error}");
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Android calls `network_changed` when Wi-Fi or mobile data switches; a
/// transfer under way must carry on over whatever path iroh finds.
#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_carries_on_through_a_network_change() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let item = b.big_file("moving.bin", 128);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    tokio::join!(a.core.network_changed(), b.core.network_changed());
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("moving.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A cut-off link download keeps what arrived, and receiving the link again
/// carries on from there instead of starting over.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_download_resumes_when_sent_again() {
    let (mut a, mut b) = paired().await;
    let item = b.big_file("resume.bin", 128);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == sent => Some(url.clone()),
            _ => None,
        })
        .await;
    // Cut once the first bytes arrive: on a fast loopback the whole file
    // could arrive before a block from b lands (#476).
    (a.core.inner.cut_download).store(true, std::sync::atomic::Ordering::SeqCst);
    let got = a
        .core
        .receive(
            Offer {
                ticket: url.clone(),
            },
            ReceiveSink::DownloadDir,
        )
        .await
        .unwrap();
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);

    let kept = a.core.inner.node.blobs.partials().await;
    assert_eq!(kept.len(), 1, "the partial download is kept");
    let have = a
        .core
        .inner
        .node
        .blobs
        .inbox()
        .remote()
        .local(kept[0])
        .await
        .unwrap()
        .local_bytes();
    assert!(have > 0, "some bytes arrived before the cut");

    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let first = a.progress(&got).await;
    assert!(
        first >= have.min(item.size),
        "{first} < {have}: started over"
    );
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("resume.bin", &item));
    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Changes one byte in the middle of the file at `path`, keeping its ends.
/// Returns how long it is.
fn damage(path: &std::path::Path) -> u64 {
    use std::io::{Seek, SeekFrom, Write};
    let mut bytes = std::fs::read(path).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start(middle as u64)).unwrap();
    file.write_all(&bytes[middle..=middle]).unwrap();
    bytes.len() as u64
}

/// A byte of the kept part changed on disk while the transfer was cut off,
/// its first and last 64 KiB intact: the resumed file still arrives as sent,
/// on a desktop link receive and in an Android folder, one copy of it (#590).
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_part_never_reaches_the_folder() {
    for tree in [false, true] {
        let (mut a, mut b) = paired().await;
        a.accept_from(&b.id());
        let item = b.big_file("resume.bin", 64);
        if tree {
            save_to_tree(&a, "content://tree/Waft");
            let sent;
            (a, sent) = cut_off_restart(a, &mut b, vec![item.clone()]).await;
            let part = a.platform.downloads.path().join("resume.bin.part");
            assert!(
                damage(&part) > 2 * 64 * 1024 + 2,
                "a part big enough to hide it"
            );
            let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
            let got = a.incoming().await;
            assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
            assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
        } else {
            let sent = b
                .core
                .send_one(vec![item.clone()], Recipient::Link)
                .await
                .unwrap();
            let url = b
                .wait(|e| match e {
                    CoreEvent::Transfer(TransferEvent {
                        id,
                        change: TransferChange::LinkReady { url, .. },
                    }) if *id == sent => Some(url.clone()),
                    _ => None,
                })
                .await;
            (a.core.inner.cut_download).store(true, std::sync::atomic::Ordering::SeqCst);
            let got = a
                .core
                .receive(
                    Offer {
                        ticket: url.clone(),
                    },
                    ReceiveSink::DownloadDir,
                )
                .await
                .unwrap();
            assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
            a = a.restart().await;
            let ItemSource::Path { path } = &item.source else {
                unreachable!()
            };
            let hash = iroh_blobs::Hash::new(std::fs::read(path).unwrap());
            let part = (a.data_dir().join("inbox/data")).join(format!("{}.data", hash.to_hex()));
            assert!(
                damage(&part) > 2 * 64 * 1024 + 2,
                "a part big enough to hide it"
            );
            let got = a
                .core
                .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
                .await
                .unwrap();
            assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
            b.core.cancel_transfer(&sent).unwrap();
            b.finished(&sent).await;
        }
        assert!(a.downloaded_matches("resume.bin", &item), "tree {tree}");
        assert_eq!(saved_names(&a), ["resume.bin"]);

        a.core.shutdown().await;
        b.core.shutdown().await;
    }
}

/// Receives into an Android-like picked folder at `folder` from now on.
fn save_to_tree(a: &Device, folder: &str) {
    let patch = SettingsPatch {
        download_dir: Some(DownloadDir::Path {
            path: folder.into(),
        }),
        ..Default::default()
    };
    a.core.patch_settings(patch).unwrap();
}

/// Makes `a`'s next picked-folder receive stop after `bytes`: failing, or
/// hanging until cancelled.
pub(crate) fn stop_writes_after(a: &Device, bytes: u64, hang: bool) {
    *a.platform.sink_stop.lock().unwrap() = Some((bytes, hang));
}

/// Sends `items` from `b` to `a`, whose write fails 3 MiB in; returns the
/// send, for `resend`.
async fn cut_off_send(a: &mut Device, b: &mut Device, items: Vec<SendItem>) -> TransferId {
    stop_writes_after(a, 3 * MIB as u64, false);
    let sent = b
        .core
        .send_one(items, Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    sent
}

/// Sends `items` from `b` to `a`, cutting `a` off by restarting it 3 MiB in so
/// the unpublished `.part` file is kept for resume; waits for `b` to see `a`
/// back online before returning `(a, sent)` for `resend`.
async fn cut_off_restart(
    mut a: Device,
    b: &mut Device,
    items: Vec<SendItem>,
) -> (Device, TransferId) {
    let a_id = a.id();
    stop_writes_after(&a, 3 * MIB as u64, true);
    let sent = b
        .core
        .send_one(items, Recipient::Contact { id: a_id.clone() })
        .await
        .unwrap();
    let _got = a.incoming().await;
    a.until(|_| a.platform.sink_stop.lock().unwrap().is_none())
        .await;
    let a = a.restart().await;
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    b.until(|core| contact_of(core, &a_id).is_some_and(|c| c.online))
        .await;
    (a, sent)
}

/// The receiver saved one of two files: the sender says one of two, not "failed"
/// and not "sent" (#584).
#[tokio::test(flavor = "multi_thread")]
async fn a_receive_that_saves_some_of_its_files_is_delivered_in_part() {
    let (mut a, mut b) = paired().await;
    save_to_tree(&a, "content://tree/Waft");
    a.accept_from(&b.id());
    let items = vec![b.big_file("one.bin", 2), b.big_file("two.bin", 2)];
    let sent = cut_off_send(&mut a, &mut b, items).await;
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Partial);
    let row = row_of(&b.core, &sent);
    let items = row.results.into_values().next().unwrap().items.unwrap();
    assert_eq!((items.total, items.delivered, items.failed), (2, 1, 1));
    assert_eq!(row.missed, vec![Recipient::Contact { id: a.id() }]);

    for device in [a, b] {
        device.core.shutdown().await;
    }
}

fn saved_names(device: &Device) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(device.downloads_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Simulate a retry whose offer metadata no longer matches the first offer.
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_sender_checks_the_replacement_delivery() {
    let (mut a, mut b) = paired().await;
    let file = b.big_file("first.bin", 2);
    save_to_tree(&a, "content://tree/Waft");
    stop_writes_after(&a, MIB as u64, false);
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(vec![file], to.clone()).await.unwrap();
    let first = a.asked().await;
    a.core.respond_to_offer(&first.id, true).unwrap();
    let got = a.incoming().await;
    a.finished(&got).await;
    b.finished(&sent).await;
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Failed);
    let other = b.big_file("different.bin", 2);
    b.core.inner.history.edit(&sent, |row| {
        row.sources = vec![other];
        row.delivery.as_mut().unwrap().root.clear();
    });
    let retry = b.core.retry_failed(&sent, None).await.unwrap();
    let attempt = retry[0].transfer.as_ref().unwrap();
    let replacement = a.asked().await;
    b.storage = Arc::new(b.storage.snapshot());
    a.core.respond_to_offer(&replacement.id, true).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(attempt).await, TransferOutcome::Completed);
    let b = b.restart().await;
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;
    assert_eq!(
        b.core.check_delivery(&sent, &to).await.unwrap(),
        DeliveryCheck::Settled
    );
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Disconnect during the transfer. Shutdown may write a final event that a
/// killed process never would, so restart with just the writes at the cut.
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_sender_retries_only_after_a_confirmed_failure() {
    let (mut a, mut b) = paired().await;
    let to = Recipient::Contact { id: a.id() };
    a.accept_from(&b.id());
    let file = b.big_file("cut.bin", 128);
    let sent = b
        .core
        .send(vec![file.clone()], vec![to.clone()])
        .await
        .unwrap()
        .transfer
        .unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    b.storage = Arc::new(b.storage.snapshot());
    let b = b.restart().await;
    assert_eq!(b.core.history().len(), 1);
    assert!(b.core.outbox().is_empty());
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;
    assert_eq!(
        b.core.check_delivery(&sent, &to).await.unwrap(),
        DeliveryCheck::Settled
    );
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Failed);
    assert_eq!(row_of(&b.core, &sent).retries.to, [to]);
    let retry = b.core.retry_failed(&sent, None).await.unwrap();
    let id = retry[0].transfer.as_ref().unwrap();
    b.until(|core| got_of(core, &sent, &a.id()) == Delivery::Delivered)
        .await;
    assert_eq!(row_of(&b.core, id).delivery.unwrap().id, sent.0);
    assert_eq!(
        row_of(&b.core, &sent).retries.rows,
        std::slice::from_ref(id)
    );
    assert_eq!(saved_names(&a), ["cut.bin"]);
    assert!(a.downloaded_matches("cut.bin", &file));
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Restart from the writes made before the sender heard the answer (#616).
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_sender_checks_the_original_delivery() {
    let (mut a, mut b) = paired().await;
    let to = Recipient::Contact { id: a.id() };
    let file = b.file("once.txt", b"only once");
    let sent = b.core.send_one(vec![file], to.clone()).await.unwrap();
    let offer = a.asked().await;
    b.storage = Arc::new(b.storage.snapshot());
    a.core.respond_to_offer(&offer.id, true).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    a.core.shutdown().await;
    let b = b.restart().await;
    assert_eq!(b.core.history().len(), 1);
    let row = row_of(&b.core, &sent);
    assert_eq!(row.items[0].name, "once.txt");
    assert_eq!(row.recipients, std::slice::from_ref(&to));
    assert!(row.needs_attention && row.retries.to.is_empty());
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Unconfirmed);
    let a = a.restart().await;
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;
    assert_eq!(
        b.core.check_delivery(&sent, &to).await.unwrap(),
        DeliveryCheck::Settled
    );
    assert_eq!(row_of(&b.core, &sent).outcome, TransferOutcome::Completed);
    assert_eq!(saved_names(&a), ["once.txt"]);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Completes a send from `b` to `a`, then marks `b`'s History row `Unconfirmed`
/// as if the final reply had been lost after `a` saved and recorded the delivery.
async fn unconfirmed_send(a: &mut Device, b: &mut Device) -> TransferId {
    a.accept_from(&b.id());
    let to = Recipient::Contact { id: a.id() };
    let file = b.file("once.txt", b"only once");
    let sent = b.core.send_one(vec![file], to.clone()).await.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    let key = crate::transfer::recipient_key(&to);
    b.core.inner.history.edit(&sent, |row| {
        row.results.insert(key, Delivery::Unconfirmed.into());
        row.outcome = TransferOutcome::Failed {
            error: CoreError::Unconfirmed,
        };
        row.missed = vec![to.clone()];
        row.needs_attention = true;
    });
    sent
}

/// The sender asks how a send with a lost last reply ended, after both
/// devices restarted, and both then say the same (#589).
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_confirmation_is_recovered_by_asking() {
    let (mut a, mut b) = paired().await;
    let sent = unconfirmed_send(&mut a, &mut b).await;
    let a = a.restart().await;
    let b = b.restart().await;
    let to = Recipient::Contact { id: a.id() };
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;

    for _ in 0..2 {
        let checked = b.core.check_delivery(&sent, &to).await.unwrap();
        assert_eq!(checked, DeliveryCheck::Settled);
        let row = row_of(&b.core, &sent);
        assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
        assert_eq!(row.outcome, TransferOutcome::Completed);
        assert!(row.missed.is_empty());
    }
    assert_eq!(a.core.history()[0].outcome, TransferOutcome::Completed);
    assert_eq!(saved_names(&a), ["once.txt"]);
    for device in [a, b] {
        device.core.shutdown().await;
    }
}

/// Nobody has to ask: the sender checks by itself once their device comes back
/// online, and sends nothing a second time (#590).
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_confirmation_settles_by_itself() {
    let (mut a, mut b) = paired().await;
    let sent = unconfirmed_send(&mut a, &mut b).await;
    let a = a.restart().await;
    b.until(|core| got_of(core, &sent, &a.id()) == Delivery::Delivered)
        .await;
    assert_eq!(a.core.history().len(), 1, "nothing was offered again");
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Send again to a device that got it after all: it says so, and saves
/// nothing twice. Once it is known to have it, the same files are a new send.
#[tokio::test(flavor = "multi_thread")]
async fn sending_again_what_arrived_unconfirmed_saves_one_copy() {
    let (mut a, mut b) = paired().await;
    let sent = unconfirmed_send(&mut a, &mut b).await;
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
    assert_eq!(saved_names(&a), ["once.txt"]);
    assert_eq!(a.core.history().len(), 1, "nothing was received twice");

    let to = Recipient::Contact { id: a.id() };
    let anew = b.core.resend(&again, Some(vec![to])).await.unwrap();
    let anew = anew.transfer.unwrap();
    assert_eq!(b.finished(&anew).await, TransferOutcome::Completed);
    a.until(|core| core.history().len() == 2).await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A send whose receiver goes away midway waits in the Outbox and goes on by
/// itself once it is back, as the same delivery and with one copy saved (#590).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_cut_off_midway_carries_on_by_itself() {
    let (mut a, b) = paired().await;
    let a_id = a.id();
    a.accept_from(&b.id());
    let item = b.big_file("cut.bin", 32);
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send(vec![item.clone()], vec![to]).await.unwrap();
    let sent = sent.transfer.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    let (platform, storage) = off(a).await;
    // Let the sender see the interruption before the receiver comes back.
    b.until(|core| {
        contact_of(core, &a_id).is_some_and(|c| !c.online)
            && core
                .outbox()
                .iter()
                .any(|e| e.delivery() == sent.0 && e.state == OutboxState::Queued)
    })
    .await;
    let a = Device::open(platform, storage).await;
    a.accept_from(&b.id());

    // History records the end before the Outbox handles it. A confirmation
    // can also arrive after the first History row.
    b.until(|core| {
        core.outbox().is_empty()
            && core
                .history()
                .first()
                .is_some_and(|row| got_of(core, &row.id, &a_id) == Delivery::Delivered)
    })
    .await;
    let history = b.core.history();
    assert_eq!(history.len(), 1, "the cut try is no failed send");
    assert_eq!(history[0].delivery.as_ref().unwrap().id, sent.0);
    assert!(a.downloaded_matches("cut.bin", &item));
    assert_eq!(saved_names(&a), ["cut.bin"]);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// `b`'s one-file send to `a`, which can't write it: failed, for certain.
async fn failed_send(a: &mut Device, b: &mut Device, item: SendItem) -> TransferId {
    a.accept_from(&b.id());
    save_to_tree(a, "content://tree/Waft");
    stop_writes_after(a, MIB as u64, false);
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(vec![item], to.clone()).await.unwrap();
    let got = a.incoming().await;
    a.finished(&got).await;
    b.finished(&sent).await;
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Failed);
    assert_eq!(row_of(&b.core, &sent).retries.to, vec![to]);
    sent
}

/// One send to three: it arrived, failed and is unconfirmed. Retry failed goes
/// to the second only, once however often it is asked for, and the send's own
/// row says how it ended (#593).
#[tokio::test(flavor = "multi_thread")]
async fn retry_failed_goes_once_to_the_one_it_failed_for() {
    let (mut a, mut ok) = paired().await;
    let mut bad = Device::start("Bad").await;
    let mut lost = Device::start("Lost").await;
    pair(&mut a, &bad).await;
    pair(&mut a, &lost).await;
    for device in [&ok, &bad, &lost] {
        device.accept_from(&a.id());
    }
    save_to_tree(&bad, "content://tree/Waft");
    stop_writes_after(&bad, MIB as u64, false);

    let item = a.big_file("all.bin", 2);
    let to = [ok.id(), bad.id(), lost.id()].map(|id| Recipient::Contact { id });
    let sent = (a.core.send(vec![item.clone()], to.to_vec()))
        .await
        .unwrap();
    let sent = sent.transfer.unwrap();
    for device in [&mut ok, &mut bad, &mut lost] {
        let got = device.incoming().await;
        device.finished(&got).await;
    }
    a.finished(&sent).await;
    // Mark `lost` as unconfirmed (as if its final reply was lost before recording).
    let lost_key = crate::transfer::recipient_key(&to[2]);
    a.core.inner.history.edit(&sent, |row| {
        row.results.insert(lost_key, Delivery::Unconfirmed.into());
        row.delivery.as_mut().unwrap().files = 0;
        row.needs_attention = true;
    });
    let results = |core: &Core| [&ok, &bad, &lost].map(|d| got_of(core, &sent, &d.id()));
    use Delivery::{Delivered, Failed, Unconfirmed};
    assert_eq!(results(&a.core), [Delivered, Failed, Unconfirmed]);
    let row = row_of(&a.core, &sent);
    assert_eq!(row.retries.to, vec![to[1].clone()]);

    // Two taps, the notification's button and Send again, all at once.
    let everyone = Some(to.to_vec());
    let (one, two, note, again) = tokio::join!(
        a.core.retry_failed(&sent, None),
        a.core.retry_failed(&sent, everyone),
        a.core.act_on_send(&sent),
        a.core.resend(&sent, Some(vec![to[1].clone()])),
    );
    let started = one.unwrap().len() + two.unwrap().len();
    assert_eq!(started + usize::from(again.is_ok()), 1);
    // The retry was taken: what was left to do was to check the third.
    assert!(note.is_err());
    a.until(|core| got_of(core, &sent, &bad.id()) == Delivered)
        .await;
    assert_eq!(results(&a.core), [Delivered, Delivered, Unconfirmed]);

    let row = row_of(&a.core, &sent);
    assert!(row.retries.to.is_empty() && row.retries.running.is_empty());
    assert_eq!(row.retries.rows.len(), 1, "one attempt: {:?}", row.retries);
    assert!(row.needs_attention, "the third still may not have it");
    assert!(a.core.retry_failed(&sent, None).await.unwrap().is_empty());
    for (device, receives) in [(&ok, 1), (&bad, 2), (&lost, 1)] {
        device.until(|core| core.history().len() == receives).await;
        assert_eq!(saved_names(device), ["all.bin"]);
        assert!(device.downloaded_matches("all.bin", &item));
    }

    for device in [a, ok, bad, lost] {
        device.core.shutdown().await;
    }
}

/// Ten items: nine arrived and one failed. After a restart retrying sends the
/// delivery again and PeerDrop skips what already landed (#593).
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_sends_only_the_item_that_failed() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let mut items: Vec<_> = (0..9)
        .map(|n| b.file(&format!("{n}.txt"), format!("file {n}").as_bytes()))
        .collect();
    let last = b.big_file("last.bin", 8);
    items.push(last.clone());
    let sent = cut_off_send(&mut a, &mut b, items).await;
    let tally = |core: &Core| {
        let row = row_of(core, &sent);
        let items = row.results.into_values().next().unwrap().items.unwrap();
        (items.total, items.delivered, items.failed)
    };
    assert_eq!(tally(&b.core), (10, 9, 1));
    // What arrived is theirs to change: a second copy would show.
    std::fs::write(a.downloads_dir().join("2.txt"), b"edited").unwrap();

    let mut b = b.restart().await;
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;
    assert_eq!(tally(&b.core), (10, 9, 1));
    let to = Recipient::Contact { id: a.id() };
    let row = row_of(&b.core, &sent);
    assert_eq!(row.retries.to, vec![to.clone()]);
    assert_eq!(row.action(), Some(SendAction::RetryFailed));

    let retried = b.core.retry_failed(&sent, None).await.unwrap();
    let retry = retried[0].transfer.clone().unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&retry).await, TransferOutcome::Completed);

    let b = b.restart().await;
    b.until(|core| got_of(core, &sent, &a.id()) == Delivery::Delivered)
        .await;
    let row = row_of(&b.core, &sent);
    assert_eq!(row.outcome, TransferOutcome::Completed);
    assert!(!row.needs_attention);
    let mut names: Vec<_> = (0..9).map(|n| format!("{n}.txt")).collect();
    names.push("last.bin".into());
    names.sort();
    assert_eq!(saved_names(&a), names);
    assert_eq!(a.downloaded("2.txt"), b"edited");
    assert_eq!(a.downloaded("8.txt"), b"file 8");
    assert!(a.downloaded_matches("last.bin", &last));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A file moved or changed since can't be what they missed: nothing goes, and
/// the same people can still be tried (#593).
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_never_sends_other_files() {
    let (mut a, mut b) = paired().await;
    let item = b.big_file("plan.bin", 2);
    let sent = failed_send(&mut a, &mut b, item.clone()).await;
    let ItemSource::Path { path } = &item.source else {
        unreachable!()
    };
    let was = std::fs::read(path).unwrap();
    std::fs::remove_file(path).unwrap();
    let error = b.core.retry_failed(&sent, None).await.unwrap_err();
    assert_eq!(error, CoreError::FilesGone);
    std::fs::write(path, vec![7; was.len()]).unwrap();
    let error = b.core.retry_failed(&sent, None).await.unwrap_err();
    assert_eq!(error, CoreError::FilesChanged);
    let row = row_of(&b.core, &sent);
    assert!(row.needs_attention && row.retries.running.is_empty());
    assert_eq!(row.retries.to, vec![Recipient::Contact { id: a.id() }]);
    assert_eq!(a.core.history().len(), 1, "nothing was offered");

    std::fs::write(path, was).unwrap();
    assert_eq!(b.core.retry_failed(&sent, None).await.unwrap().len(), 1);
    b.until(|core| got_of(core, &sent, &a.id()) == Delivery::Delivered)
        .await;
    assert!(a.downloaded_matches("plan.bin", &item));
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Retried while they are offline, it waits in the Outbox, over a restart and
/// without a second one starting, and still ends in the send's own row (#593).
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_for_an_offline_contact_waits_and_is_not_started_twice() {
    let (mut a, mut b) = paired().await;
    let item = b.big_file("later.bin", 2);
    let sent = failed_send(&mut a, &mut b, item.clone()).await;
    let a_id = a.id();
    a.core.shutdown().await;
    seen_offline(&b, &a_id).await;

    let retried = b.core.retry_failed(&sent, None).await.unwrap();
    assert!(retried[0].entry.is_some(), "{retried:?}");
    let b = b.restart().await;
    let row = row_of(&b.core, &sent);
    assert_eq!(row.retries.running, row.recipients);
    assert!(!row.needs_attention, "it is being dealt with");
    assert!(b.core.retry_failed(&sent, None).await.unwrap().is_empty());
    assert!(b.core.resend(&sent, None).await.is_err());
    assert_eq!(b.core.outbox().len(), 1);

    let a = a.restart().await;
    b.until(|core| got_of(core, &sent, &a_id) == Delivery::Delivered)
        .await;
    assert!(row_of(&b.core, &sent).retries.running.is_empty());
    assert_eq!(saved_names(&a), ["later.bin"]);
    assert!(a.downloaded_matches("later.bin", &item));
    a.core.shutdown().await;
    b.core.shutdown().await;
}

fn part_len(a: &Device, name: &str) -> Option<u64> {
    let part = a.platform.downloads.path().join(format!("{name}.part"));
    std::fs::metadata(part).ok().map(|m| m.len())
}

/// An Android receive streams into the folder, never into the store (1x
/// disk), keeps the file it was writing when cut off, and a send of the same
/// files carries on from there: files already saved stay and don't come again.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_android_receive_carries_on_from_its_part() {
    let (a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let small = b.file("first.txt", b"saved before the cut");
    let item = b.big_file("resume.bin", 8);
    let (mut a, sent) = cut_off_restart(a, &mut b, vec![small, item.clone()]).await;

    assert_eq!(a.downloaded("first.txt"), b"saved before the cut");
    let held = part_len(&a, "resume.bin").expect("the cut-off file is kept");
    assert!(held > 0, "some bytes arrived before the cut");
    assert!(!a.platform.downloads.path().join("resume.bin").exists());
    assert!(
        a.core.inner.node.blobs.partials().await.is_empty(),
        "a streamed receive keeps nothing in the store"
    );
    let ItemSource::Path { path } = &item.source else {
        unreachable!()
    };
    let hash = iroh_blobs::Hash::new(std::fs::read(path).unwrap());
    let stored = (a.core.inner.node.blobs.inbox().remote())
        .local(iroh_blobs::HashAndFormat::raw(hash))
        .await;
    assert_eq!(
        stored.unwrap().local_bytes(),
        0,
        "the file went through the store"
    );

    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    let first = a.progress(&got).await;
    assert!(first >= held, "{first} < {held}: started over");
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("resume.bin", &item));
    assert_eq!(a.downloaded("first.txt"), b"saved before the cut");
    let mut names: Vec<_> = std::fs::read_dir(a.platform.downloads.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["first.txt", "resume.bin"], "no copies, no parts");
    let row = a.core.history().into_iter().find(|r| r.id == got).unwrap();
    assert_eq!(row.saved_to.as_deref(), Some("content://tree/Waft"));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A file an Android folder already has, byte for byte, isn't fetched or
/// written again: the receive ends as received and History points at it (#400).
#[tokio::test(flavor = "multi_thread")]
async fn an_android_receive_of_a_file_already_there_skips_it() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let item = b.big_file("same.bin", 2);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);

    // Any write now fails, so finishing proves nothing was written.
    stop_writes_after(&a, 0, false);
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert!(a.core.questions().conflicts.is_empty());
    assert!(a.downloaded_matches("same.bin", &item));
    let row = a.core.history().into_iter().find(|r| r.id == got).unwrap();
    assert!(row.already_here);
    assert_eq!(row.saved_to.as_deref(), Some("content://saved/same.bin"));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Declining a send of the same files on purpose drops the kept part, and a
/// folder that can't append starts the file afresh but still finishes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_part_goes_on_cancel_and_restarts_where_it_cant_append() {
    let (a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/no-append");
    let item = b.big_file("resume.bin", 8);
    let (mut a, sent) = cut_off_restart(a, &mut b, vec![item.clone()]).await;
    assert!(part_len(&a, "resume.bin").is_some_and(|n| n > 0));

    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    b.finished(&again).await;
    assert!(a.downloaded_matches("resume.bin", &item));
    assert!(part_len(&a, "resume.bin").is_none());

    std::fs::remove_file(a.platform.downloads.path().join("resume.bin")).unwrap();
    let (mut a, sent) = cut_off_restart(a, &mut b, vec![item.clone()]).await;
    assert!(part_len(&a, "resume.bin").is_some());
    stop_writes_after(&a, 2 * MIB as u64, true);
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    a.core.cancel_transfer(&got).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    b.finished(&again).await;
    assert!(
        part_len(&a, "resume.bin").is_none(),
        "a cancel keeps nothing"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A part nobody carried on for a week is deleted.
#[tokio::test(flavor = "multi_thread")]
async fn a_week_old_kept_part_is_swept() {
    let a = Device::start("a").await;
    let part = a.platform.downloads.path().join("old.bin.part");
    std::fs::write(&part, b"half").unwrap();
    let stale: crate::transfer::kept::Kept = serde_json::from_value(serde_json::json!({
        "root": iroh_blobs::Hash::new(b"old").to_string(),
        "folder": "content://tree/Waft",
        "touched": 1,
        "names": ["old.bin"],
        "saved": 0,
        "saved_bytes": 0,
        "part": part.to_string_lossy(),
    }))
    .unwrap();
    a.core.inner.kept.put(&stale);
    a.core.inner.sweep_kept().await;
    assert!(!part.exists());
    assert!(a.core.inner.kept.take_old().is_empty());
    a.core.shutdown().await;
}

/// 1 GiB over loopback. Slow and disk-heavy (about 3 GiB of temp files), so it
/// only runs on request: `cargo test -p waft-core a_gigabyte -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "writes about 3 GiB of temp files"]
async fn a_gigabyte_arrives_intact() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let item = b.big_file("gigabyte.bin", 1024);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("gigabyte.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// `names` reserved in `target`, as `target::names` does.
fn hold<'a>(
    inner: &'a crate::Inner,
    target: &transfer::target::Target,
    names: &[&str],
    replace: bool,
) -> transfer::target::Reservation<'a> {
    let names = || names.iter().map(|n| n.to_string());
    let replaced = names().filter(|_| replace).collect();
    inner.reservations.hold(target.folder(), names(), replaced)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_platform_write_leaves_no_file_behind() {
    let a = Device::start("a").await;
    // Not in the store, so reading it fails once the file is created.
    let missing = iroh_blobs::Hash::new(b"never stored");
    let inner = &a.core.inner;
    let sink = ReceiveSink::Directory {
        path: "content://tree/Waft".into(),
    };
    let target = inner.target(&sink, 1).await.unwrap();
    let files = vec![("photo.jpg".into(), missing)];
    let held = hold(inner, &target, &["photo.jpg"], false);
    let saved = target
        .save(
            &inner.node.blobs,
            files,
            &[None],
            None,
            &held,
            &Default::default(),
        )
        .await;
    assert!(saved.is_err(), "a failed write reported success");
    let left: Vec<_> = std::fs::read_dir(a.platform.downloads.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
    a.core.shutdown().await;
}

/// The files in `dir` whose names end in `.waft-part`.
fn part_files(dir: &std::path::Path) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n.to_string_lossy().ends_with(".waft-part"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_cancelled_midway_leaves_no_part_file() {
    let a = Device::start("a").await;
    let inner = &a.core.inner;
    let dir = tempfile::tempdir().unwrap();
    // Two names, one content: the second is copied from the first on a blocking thread.
    let tag = inner
        .node
        .blobs
        .inbox()
        .add_bytes(vec![7u8; 64 << 20])
        .temp_tag()
        .await
        .unwrap();
    let hash = tag.hash();
    let folder = ReceiveSink::Directory {
        path: dir.path().to_string_lossy().into(),
    };
    let target = inner.target(&folder, 1).await.unwrap();
    let files = vec![("a.bin".into(), hash), ("b.bin".into(), hash)];
    let held = hold(inner, &target, &["a.bin", "b.bin"], false);
    let landed = Default::default();
    let save = target.save(
        &inner.node.blobs,
        files,
        &[None, None],
        None,
        &held,
        &landed,
    );
    let mut save = Box::pin(save);
    // Cancelled once the first file is saved and the second's copy is under way.
    // Not as soon as a.bin lands: b's copy is then only queued, so its part file
    // would appear after the check below found none.
    let copying = || {
        part_files(dir.path())
            .iter()
            .any(|n| n.to_string_lossy().starts_with(".b.bin."))
    };
    let mut stopped = false;
    for _ in 0..100_000 {
        let done = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(std::future::Future::poll(save.as_mut(), cx).is_ready())
        })
        .await;
        if done {
            break;
        }
        if copying() {
            stopped = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(stopped, "the save finished before it could be cancelled");
    assert!(dir.path().join("a.bin").exists());
    drop(save);
    // The copy runs on to its end, then deletes its part file.
    a.until(|_| part_files(dir.path()).is_empty()).await;
    assert!(
        !dir.path().join("b.bin").exists(),
        "a cancelled file was saved"
    );
    a.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_rename_keeps_the_download_under_a_numbered_name() {
    let a = Device::start("a").await;
    let inner = &a.core.inner;
    let dir = tempfile::tempdir().unwrap();
    let tag = inner
        .node
        .blobs
        .inbox()
        .add_bytes(b"the only copy".to_vec())
        .temp_tag()
        .await
        .unwrap();
    // Nothing can be renamed over a folder that has something in it.
    std::fs::create_dir(dir.path().join("photo.jpg")).unwrap();
    std::fs::write(dir.path().join("photo.jpg").join("x"), b"").unwrap();
    let folder = ReceiveSink::Directory {
        path: dir.path().to_string_lossy().into(),
    };
    let target = inner.target(&folder, 1).await.unwrap();
    let files = vec![("photo.jpg".into(), tag.hash())];
    // The user said to replace it.
    let held = hold(inner, &target, &["photo.jpg"], true);
    let saved = target
        .save(
            &inner.node.blobs,
            files,
            &[None],
            None,
            &held,
            &Default::default(),
        )
        .await;
    let error = saved
        .expect_err("a failed rename reported success")
        .error
        .to_string();
    assert!(error.contains("photo (1).jpg"), "not reported: {error}");
    assert_eq!(
        std::fs::read(dir.path().join("photo (1).jpg")).unwrap(),
        b"the only copy"
    );
    assert_eq!(part_files(dir.path()), Vec::<std::ffi::OsString>::new());
    a.core.shutdown().await;
}

/// A file put in the folder between choosing names and the save, by another
/// app or a second receive path, is kept and the received one numbered (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_appears_before_a_folder_save_is_not_replaced() {
    let a = Device::start("a").await;
    let inner = &a.core.inner;
    let dir = tempfile::tempdir().unwrap();
    let add = |bytes: &'static [u8]| inner.node.blobs.inbox().add_bytes(bytes).temp_tag();
    let (one, two) = (add(b"one").await.unwrap(), add(b"two").await.unwrap());
    let folder = ReceiveSink::Directory {
        path: dir.path().to_string_lossy().into(),
    };
    let target = inner.target(&folder, 2).await.unwrap();
    let files = vec![("a.txt".into(), one.hash()), ("b.txt".into(), two.hash())];
    let held = hold(inner, &target, &["a.txt", "b.txt"], false);
    std::fs::write(dir.path().join("a.txt"), b"mine").unwrap();
    (target.save(
        &inner.node.blobs,
        files,
        &[None, None],
        None,
        &held,
        &Default::default(),
    ))
    .await
    .unwrap();
    let read = |name: &str| std::fs::read(dir.path().join(name)).unwrap();
    assert_eq!(read("a.txt"), b"mine");
    assert_eq!(read("a (1).txt"), b"one");
    assert_eq!(read("b.txt"), b"two");
    assert_eq!(part_files(dir.path()), Vec::<std::ffi::OsString>::new());
    a.core.shutdown().await;
}

/// A save the folder refuses ends with a storage error that names no local
/// path to the sender, leaves nothing that looks received, and frees its room.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_refuses_writes_fails_the_receive_and_frees_its_room() {
    let (mut a, mut b) = paired().await;
    // A file stands where the folder should be, so nothing can be made in it.
    let not_a_folder = a.data_dir().join("blocked");
    std::fs::write(&not_a_folder, b"in the way").unwrap();
    disk_has(&a, 10 * M);
    let item = b.big_file("big.bin", 8);
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = a.offered().await;
    let path = not_a_folder.to_string_lossy().into_owned();
    a.core.accept_offer_into(&offer.id, path).unwrap();
    let outcome = a.finished(&offer.id).await;
    assert!(
        matches!(&outcome, TransferOutcome::Failed { error } if matches!(error, CoreError::Storage { .. })),
        "{outcome:?}"
    );
    let told = format!("{:?}", b.finished(&sent).await);
    assert!(!told.contains("blocked"), "{told}");
    assert_eq!(std::fs::read(&not_a_folder).unwrap(), b"in the way");
    assert!(has_room(&a, 9 * M), "the failed receive still holds room");
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Android calls sync commands from its IPC thread, which has no Tokio runtime.
#[tokio::test(flavor = "multi_thread")]
async fn sync_methods_work_from_a_thread_without_a_runtime() {
    let a = Device::start("phone").await;
    let core = &a.core;
    std::thread::scope(|s| {
        s.spawn(|| {
            for value in [
                Discoverability::Everyone,
                Discoverability::Off,
                Discoverability::ContactsOnly,
            ] {
                core.set_discoverability(value).unwrap();
            }
        })
        .join()
        .expect("no panic outside the runtime");
    });
    a.core.shutdown().await;
}

// My devices (ADR 0011)

fn contact_of(core: &Core, id: &ContactId) -> Option<Contact> {
    core.contacts().into_iter().find(|c| &c.id == id)
}

fn kind_of(core: &Core, id: &ContactId) -> Option<ContactKind> {
    contact_of(core, id).map(|c| c.kind)
}

/// `a` says `b` is its device and `b` confirms.
async fn make_mine(a: &Device, b: &Device) {
    let (a_id, b_id) = (a.id(), b.id());
    a.core
        .set_contact_kind(&b_id, ContactKind::MyDevice)
        .unwrap();
    b.until(|core| {
        contact_of(core, &a_id).and_then(|c| c.my_device_request) == Some(MyDeviceRequest::Received)
    })
    .await;
    b.core
        .set_contact_kind(&a_id, ContactKind::MyDevice)
        .unwrap();
    a.until(|core| kind_of(core, &b_id) == Some(ContactKind::MyDevice))
        .await;
    b.until(|core| kind_of(core, &a_id) == Some(ContactKind::MyDevice))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_is_mine_only_once_both_sides_confirm() {
    let (a, b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    a.core
        .set_contact_kind(&b_id, ContactKind::MyDevice)
        .unwrap();
    b.until(|core| {
        contact_of(core, &a_id).and_then(|c| c.my_device_request) == Some(MyDeviceRequest::Received)
    })
    .await;
    let asked = contact_of(&a.core, &b_id).unwrap();
    assert_eq!(asked.kind, ContactKind::Person, "not mine until confirmed");
    assert_eq!(asked.my_device_request, Some(MyDeviceRequest::Sent));
    assert_eq!(kind_of(&b.core, &a_id), Some(ContactKind::Person));

    // Declining clears both sides.
    b.core.set_contact_kind(&a_id, ContactKind::Person).unwrap();
    a.until(|core| contact_of(core, &b_id).unwrap().my_device_request.is_none())
        .await;

    make_mine(&a, &b).await;
    assert!(
        contact_of(&a.core, &b_id)
            .unwrap()
            .my_device_request
            .is_none()
    );
    assert!(
        contact_of(&b.core, &a_id)
            .unwrap()
            .my_device_request
            .is_none()
    );
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn my_devices_sync_across_the_group_and_a_removal_reaches_everyone() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let (a_id, b_id, c_id) = (a.id(), b.id(), c.id());

    // b and c never paired: the group introduced them.
    b.until(|core| kind_of(core, &c_id) == Some(ContactKind::MyDevice))
        .await;
    c.until(|core| kind_of(core, &b_id) == Some(ContactKind::MyDevice))
        .await;
    b.until(|core| contact_of(core, &c_id).is_some_and(|c| c.online))
        .await;

    // Removed on b, c leaves the group everywhere.
    b.core.set_contact_kind(&c_id, ContactKind::Person).unwrap();
    a.until(|core| kind_of(core, &c_id) == Some(ContactKind::Person))
        .await;
    c.until(|core| {
        kind_of(core, &a_id) == Some(ContactKind::Person)
            && kind_of(core, &b_id) == Some(ContactKind::Person)
    })
    .await;
    assert_eq!(kind_of(&a.core, &b_id), Some(ContactKind::MyDevice));
    assert_eq!(kind_of(&b.core, &a_id), Some(ContactKind::MyDevice));
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// A stolen member stamps itself far ahead so its removal would always lose;
/// the stamp is capped on arrival and removing it still works (#346).
#[tokio::test(flavor = "multi_thread")]
async fn a_member_stamping_itself_far_ahead_can_still_be_removed() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let (a_id, b_id, c_id) = (a.id(), b.id(), c.id());
    b.until(|core| kind_of(core, &c_id) == Some(ContactKind::MyDevice))
        .await;

    let ahead = my_devices::Entry {
        id: c_id.0.clone(),
        name: "Charlie".into(),
        kind: DeviceKind::Computer,
        member: true,
        at_ms: u64::MAX,
    };
    c.core.inner.send_to(
        &a_id,
        crate::my_devices::x_waft::Request::MyDevices(vec![ahead]),
    );
    let now = crate::history::now_ms();
    a.until(|core| {
        core.inner
            .group
            .entries()
            .iter()
            .any(|e| e.id == c_id.0 && e.at_ms > now + 60_000)
    })
    .await;
    let stored = a.core.inner.group.entries();
    let stored = stored.iter().find(|e| e.id == c_id.0).unwrap();
    assert!(stored.at_ms <= now + 2 * 60 * 60 * 1000, "{stored:?}");

    a.core.set_contact_kind(&c_id, ContactKind::Person).unwrap();
    b.until(|core| kind_of(core, &c_id) == Some(ContactKind::Person))
        .await;
    assert_eq!(kind_of(&a.core, &c_id), Some(ContactKind::Person));
    assert_eq!(kind_of(&a.core, &b_id), Some(ContactKind::MyDevice));
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// Another contact lists my holder as last heard far in the future; my own
/// newer list, which says it holds, still wins (#346).
#[tokio::test(flavor = "multi_thread")]
async fn a_far_future_shared_device_does_not_beat_my_real_holder() {
    let (mut a, h) = paired().await;
    make_mine(&a, &h).await;
    let mut p = Device::start("Papa").await;
    pair(&mut a, &p).await;
    let m = Device::start("Mallory").await;
    pair(&mut p, &m).await;
    let (a_id, h_id, p_id, m_id) = (a.id(), h.id(), p.id(), m.id());
    p.until(|core| contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id)))
        .await;

    // Mallory claims to be in a's group, with h last heard at the end of time.
    let fake = |id: &ContactId| SharedDevice {
        id: id.clone(),
        name: "Fake".into(),
        device_kind: DeviceKind::Computer,
        holds: false,
        at_ms: u64::MAX,
    };
    m.core.inner.send_to(
        &p_id,
        crate::my_devices::x_waft::Request::SharedDevices(vec![fake(&h_id), fake(&a_id)]),
    );
    p.until(|core| contact_of(core, &m_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id)))
        .await;

    holds(&h, true, false);
    p.until(|core| {
        contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    let to = contact_of(&p.core, &a_id).unwrap();
    let picked = p.core.inner.person_devices(&to);
    let holder = picked.iter().find(|d| d.id == h_id).unwrap();
    assert!(holder.holds, "{picked:?}");
    for d in [a, h, p, m] {
        d.core.shutdown().await;
    }
}

/// Mallory lists Alpha's device and a made-up holder as hers. Alpha doesn't
/// list her back, so my sends to Alpha never reach Mallory, the made-up
/// device never holds for Alpha, and my sends to Mallory never reach Alpha (#347).
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_claiming_another_contacts_device_gets_none_of_its_sends() {
    let (a, mut p) = paired().await;
    let m = Device::start("Mallory").await;
    pair(&mut p, &m).await;
    let (a_id, p_id, m_id) = (a.id(), p.id(), m.id());
    let made_up = ContactId(iroh::SecretKey::generate().public().to_string());
    let claim = |id: &ContactId, holds: bool| SharedDevice {
        id: id.clone(),
        name: "Mine".into(),
        device_kind: DeviceKind::Computer,
        holds,
        at_ms: crate::history::now_ms(),
    };
    m.core.inner.send_to(
        &p_id,
        crate::my_devices::x_waft::Request::SharedDevices(vec![
            claim(&a_id, false),
            claim(&made_up, true),
        ]),
    );
    p.until(|core| contact_of(core, &m_id).is_some_and(|c| c.devices.iter().any(|d| d.id == a_id)))
        .await;

    let alpha = contact_of(&p.core, &a_id).unwrap();
    assert_eq!(p.core.inner.person_reach(&alpha), vec![a_id.clone()]);
    let devices = p.core.inner.person_devices(&alpha);
    assert!(devices.is_empty(), "{devices:?}");
    let mallory = contact_of(&p.core, &m_id).unwrap();
    assert_eq!(p.core.inner.person_reach(&mallory), vec![m_id.clone()]);
    for d in [a, p, m] {
        d.core.shutdown().await;
    }
}

/// Mallory lists a made-up device X1 as hers; X1 says hello over PeerDrop and
/// becomes my contact, here and on my other device. X1 then lists X2, but a
/// contact that was only introduced can't introduce: X2 stays a stranger on
/// both (#348).
#[tokio::test(flavor = "multi_thread")]
async fn an_introduced_contact_cannot_introduce_another() {
    use crate::my_devices::x_waft::{self, Reply, Request};
    let (mut p, b) = paired().await;
    make_mine(&p, &b).await;
    let m = Device::start("Mallory").await;
    pair(&mut p, &m).await;
    let p_id = p.id();
    let (x1, x2) = (Device::start("X1").await, Device::start("X2").await);
    let (x1_id, x2_id) = (x1.id(), x2.id());
    let claim = |id: &ContactId| SharedDevice {
        id: id.clone(),
        name: "Mine".into(),
        device_kind: DeviceKind::Computer,
        holds: false,
        at_ms: crate::history::now_ms(),
    };
    let say_hello = async |from: &Device, to: &Device| {
        let addr = to.core.inner.node.endpoint.addr();
        let (conn, session) = from
            .core
            .inner
            .waft_session(addr, false)
            .await
            .unwrap()
            .unwrap();
        let body = crate::waft_profile::body(Some(&from.core.inner.profile()));
        let reply = session
            .extension(crate::waft_profile::X_WAFT_PROFILE, body)
            .await
            .unwrap();
        (conn, session, reply)
    };

    m.core
        .inner
        .send_to(&p_id, Request::SharedDevices(vec![claim(&x1_id)]));
    p.until(|core| contact_of(core, &m.id()).is_some_and(|c| !c.devices.is_empty()))
        .await;
    let (c1, _s1, reply) = say_hello(&x1, &p).await;
    assert!(reply.is_some(), "introduced device is welcomed");
    c1.close(0u32.into(), b"done");
    assert!(contact_of(&p.core, &x1_id).unwrap().introduced);
    b.until(|core| contact_of(core, &x1_id).is_some_and(|c| c.introduced))
        .await;

    for device in [&p, &b] {
        let (c1, s1, reply) = say_hello(&x1, device).await;
        assert!(reply.is_some());
        let (kind, body) = x_waft::message(&Request::SharedDevices(vec![claim(&x2_id)])).unwrap();
        let reply = x_waft::call(&s1, kind, body).await;
        assert!(matches!(reply, Ok(Reply::Done)), "{reply:?}");
        c1.close(0u32.into(), b"done");
        let (c2, _s2, reply) = say_hello(&x2, device).await;
        assert!(reply.is_none(), "X2 must stay a stranger: {reply:?}");
        c2.close(0u32.into(), b"done");
        assert!(contact_of(&device.core, &x2_id).is_none());
    }
    for d in [x1, x2, p, b, m] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_sees_the_other_devices_in_my_group() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let p = Device::start("Papa").await;
    pair(&mut a, &p).await;
    let (a_id, b_id) = (a.id(), b.id());
    p.until(|core| contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == b_id)))
        .await;
    let shared = contact_of(&p.core, &a_id).unwrap().devices;
    assert_eq!(
        shared.len(),
        1,
        "the contact itself isn't repeated: {shared:?}"
    );
    assert_eq!(shared[0].name, "Bravo");
    assert!(!shared[0].holds);

    // A device that leaves the group leaves what contacts see.
    a.core.set_contact_kind(&b_id, ContactKind::Person).unwrap();
    p.until(|core| contact_of(core, &a_id).unwrap().devices.is_empty())
        .await;
    for d in [a, b, p] {
        d.core.shutdown().await;
    }
}

// Contacts, rules and faces (ADR 0017)

const PHOTO: &str = "data:image/png;base64,iVBORw0KGgo=";

fn sara_on(core: &Core, id: &ContactId, check: impl Fn(&Contact) -> bool) -> bool {
    contact_of(core, id).is_some_and(|c| check(&c))
}

#[tokio::test(flavor = "multi_thread")]
async fn my_devices_keep_contacts_and_rules_in_step() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    let (b_id, s_id) = (b.id(), s.id());

    // Paired on a: b has Sara too and reaches her without pairing again.
    b.until(|core| sara_on(core, &s_id, |c| c.online && c.kind == ContactKind::Person))
        .await;
    s.until(|core| contact_of(core, &b_id).is_some_and(|c| c.online))
        .await;

    a.core.rename_contact(&s_id, "Sis").unwrap();
    b.until(|core| sara_on(core, &s_id, |c| c.name == "Sis" && c.renamed))
        .await;

    // What belongs to one device stays there.
    b.core.set_contact_favorite(&s_id, true).unwrap();
    b.core
        .patch_settings(SettingsPatch {
            theme: Some(Theme::Dark),
            device_name: Some("Laptop".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert!(!contact_of(&a.core, &s_id).unwrap().favorite);
    assert_eq!(a.core.settings().theme, Theme::System);
    assert_eq!(a.core.settings().device_name, "");

    // Blocking and unblocking on b reach a.
    b.core.set_contact_blocked(&s_id, true).unwrap();
    a.until(|core| sara_on(core, &s_id, |c| c.blocked && !c.online))
        .await;
    b.core.set_contact_blocked(&s_id, false).unwrap();
    a.until(|core| sara_on(core, &s_id, |c| !c.blocked && c.online))
        .await;

    // Forgotten on a, gone from b.
    a.core.forget_contact(&s_id).unwrap();
    b.until(|core| contact_of(core, &s_id).is_none()).await;
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_was_off_catches_up_and_a_removed_one_stops_hearing() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    let t = Device::start("Tango").await;
    pair(&mut a, &t).await;
    let (a_id, c_id, s_id, t_id) = (a.id(), c.id(), s.id(), t.id());
    b.until(|core| contact_of(core, &s_id).is_some() && contact_of(core, &t_id).is_some())
        .await;
    c.until(|core| contact_of(core, &s_id).is_some()).await;

    // b is off while a renames Sara and c leaves the group.
    let Device {
        core,
        platform,
        storage,
        ..
    } = b;
    core.shutdown().await;
    drop(core);
    a.core.rename_contact(&s_id, "Sis").unwrap();
    a.core.forget_contact(&t_id).unwrap();
    c.until(|core| sara_on(core, &s_id, |c| c.name == "Sis"))
        .await;
    a.core.set_contact_kind(&c_id, ContactKind::Person).unwrap();
    c.until(|core| kind_of(core, &a_id) == Some(ContactKind::Person))
        .await;
    a.core.rename_contact(&s_id, "Sister").unwrap();

    // Back on, b takes the newer entries, and its older ones change nothing.
    let b = Device::open(platform, storage).await;
    b.until(|core| sara_on(core, &s_id, |c| c.name == "Sister"))
        .await;
    quiet_for(Duration::from_millis(500)).await;
    assert!(sara_on(&a.core, &s_id, |c| c.name == "Sister"));
    // Its old copy of a forgotten contact doesn't bring it back.
    b.until(|core| contact_of(core, &t_id).is_none()).await;
    assert!(contact_of(&a.core, &t_id).is_none());

    // c heard the rename while it was mine, and nothing after it left.
    assert!(sara_on(&c.core, &s_id, |c| c.name == "Sis"));
    for d in [a, b, c, s, t] {
        d.core.shutdown().await;
    }
}

/// Shuts a device down, keeping what it needs to start again.
async fn off(d: Device) -> (Arc<TestPlatform>, Arc<MemoryStorage>) {
    let Device {
        core,
        platform,
        storage,
        ..
    } = d;
    core.shutdown().await;
    (platform, storage)
}

/// Which entries go on reconnect is `synced::View::newer`'s, unit tested
/// there; this checks a change made while one side was off arrives both ways.
#[tokio::test(flavor = "multi_thread")]
async fn my_devices_reconnect_with_a_digest_and_send_only_what_changed() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let s = Device::start("Sara").await;
    wear(&s, PHOTO, "");
    pair(&mut a, &s).await;
    let s_id = s.id();
    b.until(|core| sara_on(core, &s_id, |c| c.photo.is_some()))
        .await;

    // Changed on one side while the other was off: it arrives.
    let (platform, storage) = off(b).await;
    a.core.rename_contact(&s_id, "Sis").unwrap();
    let b = Device::open(platform, storage).await;
    b.until(|core| sara_on(core, &s_id, |c| c.name == "Sis"))
        .await;

    // And the other way round.
    let (platform, storage) = off(a).await;
    b.core.rename_contact(&s_id, "Sister").unwrap();
    let a = Device::open(platform, storage).await;
    a.until(|core| sara_on(core, &s_id, |c| c.name == "Sister"))
        .await;
    assert!(sara_on(&b.core, &s_id, |c| c.name == "Sister"));
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_device_keeps_its_animal_and_a_removed_one_stays_removed() {
    let d = Device::start("Alice").await;
    let animal = d.core.settings().photo.expect("an animal");
    let (platform, storage) = off(d).await;
    let d = Device::open(platform, storage).await;
    assert_eq!(d.core.settings().photo, Some(animal));

    wear(&d, "", "");
    let (platform, storage) = off(d).await;
    let d = Device::open(platform, storage).await;
    let settings = d.core.settings();
    assert_eq!(
        (settings.photo, settings.face.as_deref()),
        (None, Some("device"))
    );
    d.core.shutdown().await;
}

const FOX: &str = "data:image/png;base64,Zm94";
const OWL: &str = "data:image/png;base64,b3ds";

#[tokio::test(flavor = "multi_thread")]
async fn upgrades_keep_saved_pictures_through_another_restart() {
    let mut d = Device::start("Alice").await;
    for (photo, recipe) in [(OWL, r#"{"eyes":"round"}"#), (PHOTO, ""), (FOX, "")] {
        wear(&d, photo, recipe);
        for _ in 0..2 {
            let (platform, storage) = off(d).await;
            d = Device::open(platform, storage).await;
            assert_eq!(d.core.settings().photo.as_deref(), Some(photo));
        }
    }
    d.core.shutdown().await;
}

/// Picks a face for this device, on this device.
fn wear(d: &Device, photo: &str, face: &str) {
    d.core
        .patch_settings(SettingsPatch {
            photo: Some(photo.into()),
            face: Some(face.into()),
            ..SettingsPatch::default()
        })
        .unwrap();
}

fn same_face(d: &Device, on: bool) -> Result<Settings> {
    d.core.patch_settings(SettingsPatch {
        same_face: Some(on),
        ..SettingsPatch::default()
    })
}

/// Waits until `d` wears this face and no other change waits for it on `from`.
async fn wears(d: &Device, from: &Device, photo: &str, face: Option<&str>) {
    d.until(|core| {
        let s = core.settings();
        s.photo.as_deref() == Some(photo) && s.face.as_deref() == face
    })
    .await;
    shows(from, d, photo, face).await;
}

/// Waits until `on` shows `d` with this face, worn there already.
async fn shows(on: &Device, d: &Device, photo: &str, face: Option<&str>) {
    let id = d.id();
    on.until(|core| {
        sara_on(core, &id, |c| {
            c.photo.as_deref() == Some(photo)
                && c.face.as_deref() == face
                && c.face_synced
                && !c.face_waiting
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_of_my_devices_wears_its_own_face_set_from_any_of_them() {
    let (mut a, b) = paired().await;
    wear(&b, OWL, "");
    make_mine(&a, &b).await;
    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    let (_a_id, b_id, s_id) = (a.id(), b.id(), s.id());
    s.until(|core| contact_of(core, &b_id).is_some_and(|c| c.online))
        .await;
    shows(&a, &b, OWL, None).await;

    // Picked on a for a: b keeps its own.
    wear(&a, PHOTO, "{\"v\":1}");
    shows(&b, &a, PHOTO, Some("{\"v\":1}")).await;
    assert_eq!(b.core.settings().photo.as_deref(), Some(OWL));

    // Picked on a for b: b wears it, and so b's contacts see it.
    a.core
        .set_device_face(&b_id, FOX.into(), "{\"v\":2}".into())
        .unwrap();
    wears(&b, &a, FOX, Some("{\"v\":2}")).await;
    s.until(|core| sara_on(core, &b_id, |c| c.photo.as_deref() == Some(FOX)))
        .await;
    assert_eq!(a.core.settings().photo.as_deref(), Some(PHOTO));

    // Back on b, and then no picture at all.
    wear(&b, OWL, "");
    shows(&a, &b, OWL, None).await;
    a.core
        .set_device_face(&b_id, String::new(), String::new())
        .unwrap();
    b.until(|core| core.settings().photo.is_none()).await;
    assert_eq!(b.core.settings().face.as_deref(), Some("device"));

    // A sync that lands while a pick is being saved doesn't undo it.
    let inner = &a.core.inner;
    let pick = SettingsPatch {
        photo: Some(FOX.into()),
        ..SettingsPatch::default()
    };
    let picked = inner.settings.patch(pick, None).unwrap();
    inner.follow_faces();
    inner.wore(&picked).unwrap();
    assert_eq!(a.core.settings().photo, picked.photo);
    wear(&a, PHOTO, "");

    // Only my devices, and only a picture that could be sent.
    let refused = |id, photo: &str| a.core.set_device_face(id, photo.into(), String::new());
    assert!(refused(&s_id, FOX).is_err());
    assert!(refused(&b_id, "https://example.com/a.png").is_err());
    assert_eq!(a.core.settings().photo.as_deref(), Some(PHOTO));
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}

/// My devices talk over their PeerDrop session (#646): a face too big for one
/// PeerDrop message goes in pieces. A person contact's word on the group or a
/// face is refused there.
#[tokio::test(flavor = "multi_thread")]
async fn my_devices_keep_in_step_over_peerdrop_and_refuse_a_person() {
    use crate::my_devices::x_waft::{self, Reply, Request, X_WAFT_SYNCED};
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let (a_id, b_id) = (a.id(), b.id());
    let big = format!("data:image/png;base64,{}", "A".repeat(100 * 1024));
    a.core
        .set_device_face(&b_id, big.clone(), String::new())
        .unwrap();
    // shortcut: `wears` would also wait for b's profile, and `x-waft-profile`
    // takes no photo over PeerDrop's 64 KiB control limit yet.
    b.until(|core| core.settings().photo.as_deref() == Some(big.as_str()))
        .await;
    let peer = |d: &Device| net::parse_id(&d.id().0).unwrap();

    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    s.until(|core| contact_of(core, &a_id).is_some_and(|c| c.online))
        .await;
    let Some(presence) = s.core.inner.contacts.presence(peer(&a)) else {
        panic!("Sara has no PeerDrop session to a");
    };
    let session = presence.session().clone();
    let joining = Request::MyDevices(vec![my_devices::Entry {
        id: s.id().0,
        name: "Sara".into(),
        kind: DeviceKind::Phone,
        member: true,
        at_ms: u64::MAX,
    }]);
    let (kind, body) = x_waft::message(&joining).unwrap();
    let reply = x_waft::call(&session, kind, body).await;
    assert!(matches!(reply, Ok(Reply::Refused)), "{reply:?}");
    let look = serde_json::json!({ "at_ms": u64::MAX, "photo": FOX });
    let said = serde_json::json!({ "faces": [[a_id.0.clone(), look]] });
    let said = said.as_object().cloned().unwrap();
    let reply = x_waft::call(&session, X_WAFT_SYNCED, said).await;
    assert!(matches!(reply, Ok(Reply::Refused)), "{reply:?}");
    assert_ne!(a.core.settings().photo.as_deref(), Some(FOX));
    assert_eq!(kind_of(&a.core, &s.id()), Some(ContactKind::Person));
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_face_waits_for_a_device_that_is_off_and_reaches_it_through_another() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let (a_id, b_id, c_id) = (a.id(), b.id(), c.id());
    wear(&b, OWL, "");
    shows(&a, &b, OWL, None).await;
    shows(&c, &b, OWL, None).await;

    let (platform, storage) = off(b).await;
    a.until(|core| sara_on(core, &b_id, |c| !c.online)).await;
    a.core
        .set_device_face(&b_id, FOX.into(), "{}".into())
        .unwrap();
    let waiting = |c: &Contact| c.photo.as_deref() == Some(FOX) && c.face_waiting;
    assert!(sara_on(&a.core, &b_id, waiting), "shown here at once");
    c.until(|core| sara_on(core, &b_id, waiting)).await;

    // a restarts and still says it waits, then goes off before b is back.
    let (a_platform, a_storage) = off(a).await;
    let a = Device::open(a_platform, a_storage).await;
    assert!(sara_on(&a.core, &b_id, waiting));
    let _ = off(a).await;
    let b = Device::open(platform, storage).await;
    wears(&b, &c, FOX, Some("{}")).await;

    // Taken out of the group, b keeps its face and can't be given another.
    c.core.set_contact_kind(&b_id, ContactKind::Person).unwrap();
    b.until(|core| kind_of(core, &c_id) == Some(ContactKind::Person))
        .await;
    assert!(
        c.core
            .set_device_face(&b_id, OWL.into(), String::new())
            .is_err()
    );
    assert_eq!(b.core.settings().photo.as_deref(), Some(FOX));
    assert!(contact_of(&b.core, &a_id).is_some_and(|c| !c.face_synced));
    for d in [b, c] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn my_devices_can_all_wear_the_same_face() {
    let (mut a, b) = paired().await;
    assert!(
        same_face(&a, true).is_err(),
        "no other device to share with"
    );
    assert!(!a.core.settings().same_face);
    make_mine(&a, &b).await;
    let b_id = b.id();
    wear(&a, PHOTO, "{}");
    wear(&b, OWL, "");
    shows(&a, &b, OWL, None).await;

    // b is off when it's turned on, and catches up.
    let (platform, storage) = off(b).await;
    same_face(&a, true).unwrap();
    let b = Device::open(platform, storage).await;
    wears(&b, &a, PHOTO, Some("{}")).await;
    b.until(|core| core.settings().same_face).await;

    // Any change is everyone's, and a device that joins takes it too.
    wear(&b, FOX, "");
    wears(&a, &b, FOX, None).await;
    a.core
        .set_device_face(&b_id, OWL.into(), String::new())
        .unwrap();
    wears(&a, &b, OWL, None).await;
    wears(&b, &a, OWL, None).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    wears(&c, &a, OWL, None).await;

    // Off on b: nobody's face changes, and the next pick is one device's.
    same_face(&b, false).unwrap();
    for d in [&a, &c] {
        d.until(|core| !core.settings().same_face).await;
        assert_eq!(d.core.settings().photo.as_deref(), Some(OWL));
    }
    wear(&a, FOX, "");
    shows(&b, &a, FOX, None).await;
    shows(&c, &a, FOX, None).await;
    for d in [&b, &c] {
        assert_eq!(d.core.settings().photo.as_deref(), Some(OWL));
    }
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// A member from before faces per device can't take a face, so it isn't
/// offered one, and its picture still comes from its own profile.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_member_keeps_its_own_photo() {
    let (a, b) = paired().await;
    make_mine(&a, &b).await;
    let b_id = b.id();
    wear(&b, FOX, "{}");
    shows(&a, &b, FOX, Some("{}")).await;
    b.core
        .inner
        .older
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (platform, storage) = off(a).await;
    let a = Device::open(platform, storage).await;
    wear(&b, OWL, "");
    a.until(|core| {
        sara_on(core, &b_id, |c| {
            c.online
                && c.protocol == 0
                && c.photo.as_deref() == Some(OWL)
                && c.face.is_none()
                && !c.face_synced
                && !c.face_waiting
        })
    })
    .await;
    let err = a.core.set_device_face(&b_id, FOX.into(), String::new());
    assert!(err.unwrap_err().to_string().contains("update Waft"));
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A sealed send (ADR 0012) opens in every receive target (the Download
/// folder, an Android folder, the browser's page) and only for its recipient:
/// a holder that keeps and delivers the ciphertext reads neither names nor
/// bytes, and a device it wasn't sealed for refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sealed_send_opens_only_for_its_recipient() {
    let (mut a, mut b) = paired().await;
    let c = Device::start("Charlie").await;
    pair(&mut b, &c).await;
    let a_key = net::parse_id(&a.id().0).unwrap();
    let c_key = net::parse_id(&c.id().0).unwrap();
    let big: Vec<u8> = (0..3 * crate::seal::CHUNK + 5)
        .map(|i| (i % 251) as u8)
        .collect();
    let sinks = [
        ReceiveSink::Browser,
        ReceiveSink::Directory {
            path: "content://tree/Waft".into(),
        },
        ReceiveSink::DownloadDir,
    ];
    for (round, sink) in sinks.into_iter().enumerate() {
        let (big_name, note_name) = (format!("big-{round}.bin"), format!("note-{round}.txt"));
        let items = vec![b.file(&big_name, &big), b.file(&note_name, b"")];
        let inner = &b.core.inner;
        let content = inner.import(&items).await.unwrap();
        let content = inner.seal_content(&content, &[a_key]).await.unwrap();
        let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());
        keep_for_offer(&b, &c, &a, &content).await;

        if round == 0 {
            let ci = &c.core.inner;
            let (dir, sizes) = ci.held.files(&root.to_string(), &a.id().0).unwrap();
            let files: Vec<_> = sizes
                .iter()
                .enumerate()
                .map(|(i, s)| (i.to_string(), *s))
                .collect();
            assert!(ci.open_sealed(&sealed, root, &files).is_err());
            let ct = std::fs::read(dir.join("0")).unwrap();
            assert!(!ct.windows(big.len()).any(|p| p == big.as_slice()));
            assert!(!dir.join(&big_name).exists());
        }

        let ci = &c.core.inner;
        let target = a.id();
        let deliver = ci.on_hold_link(a_key, |_, session| {
            let (header, target) = (sealed.clone(), &target.0);
            async move {
                ci.offer_held(&session, root, size, header, target, std::future::pending())
                    .await
            }
        });
        let receive = async {
            let offer = a.offered().await;
            // The prompt shows the real names and sizes, from the signed header.
            assert_eq!(offer.items[0].name, big_name);
            assert_eq!(offer.items[0].size, big.len() as u64);
            a.core
                .inner
                .transfers
                .respond_into(&offer.id, sink)
                .unwrap();
            assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
        };
        let (outcome, ()) = tokio::join!(deliver, receive);
        assert!(
            matches!(outcome, Ok((crate::held::HeldOutcome::Delivered, Some(_)))),
            "{outcome:?}"
        );
        if round == 0 {
            let sunk = a.platform.sunk.lock().unwrap();
            assert_eq!(sunk.files[&big_name], big);
            assert_eq!(sunk.files[&note_name], b"");
        } else {
            assert_eq!(a.downloaded(&big_name), big);
            assert_eq!(a.downloaded(&note_name), b"");
        }
    }

    // Sealed for Charlie only: offering it to Alpha is refused.
    let inner = &b.core.inner;
    let content = inner.import(&[b.file("x.txt", b"x")]).await.unwrap();
    let content = inner.seal_content(&content, &[c_key]).await.unwrap();
    let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());
    keep_for_offer(&b, &c, &a, &content).await;
    let ci = &c.core.inner;
    let target = a.id();
    let outcome = ci
        .on_hold_link(a_key, |_, session| {
            let (header, target) = (sealed.clone(), &target.0);
            async move {
                ci.offer_held(&session, root, size, header, target, std::future::pending())
                    .await
            }
        })
        .await;
    assert!(
        matches!(outcome, Ok((crate::held::HeldOutcome::Declined, None))),
        "{outcome:?}"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
    c.core.shutdown().await;
}

/// A holder hears that nobody answered, and doesn't take it for a break to
/// offer the send again after (#773).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_offer_nobody_answers_ends_unanswered() {
    let (mut a, h) = paired().await;
    let mut r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    answers_within(&r, Duration::from_millis(300));
    let r_key = net::parse_id(&r.id().0).unwrap();
    let ai = &a.core.inner;
    let content = ai.import(&[a.file("x.txt", b"x")]).await.unwrap();
    let content = ai.seal_content(&content, &[r_key]).await.unwrap();
    let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());
    keep_for_offer(&a, &h, &r, &content).await;
    let (hi, target) = (&h.core.inner, r.id());
    let offering = hi.on_hold_link(r_key, |_, session| {
        let (header, target) = (sealed.clone(), &target.0);
        async move {
            hi.offer_held(&session, root, size, header, target, std::future::pending())
                .await
        }
    });
    let (outcome, _) = tokio::join!(offering, r.offered());
    assert!(
        matches!(outcome, Ok((crate::held::HeldOutcome::NoAnswer, None))),
        "{outcome:?}"
    );

    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The sender of a held send that nobody answered hears just that (#773).
#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_held_send_says_so_on_the_sender() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "held.txt", b"held").await;
    let OutboxState::Held { root, .. } = entry.state.clone() else {
        unreachable!()
    };
    let which = crate::held::Which::For(&root, &r_id.0);
    (h.core.inner.held)
        .end(which, Some(crate::held::HeldOutcome::NoAnswer))
        .await
        .unwrap();
    h.core.inner.held.wake.notify_one();
    assert_eq!(held_ended(&a, &r_id).await, nobody_answered());
    assert!(a.core.outbox().is_empty());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A recipient can't pass a sealed send on as the sender's (#352): Bravo,
/// sealed a send by Alpha, wraps its header key again for Charlie, who trusts
/// Alpha, and offers it as held. The signed header doesn't name Charlie, so
/// Charlie refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sealed_send_passed_on_by_its_recipient_is_refused() {
    let (mut a, b) = paired().await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    c.accept_from(&a.id());
    let b_key = net::parse_id(&b.id().0).unwrap();
    let c_key = net::parse_id(&c.id().0).unwrap();

    let ai = &a.core.inner;
    let content = ai
        .import(&[a.file("secret.txt", b"for Bravo")])
        .await
        .unwrap();
    let content = ai.seal_content(&content, &[b_key]).await.unwrap();
    let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());

    // Bravo holds the ciphertext and, as its intended recipient, can open it.
    keep_for_offer(&a, &b, &c, &content).await;
    let bi = &b.core.inner;
    assert!(bi.open_sealed(&sealed, root, &[("0".into(), size)]).is_ok());

    let passed = crate::seal::pass_on(bi.node.endpoint.secret_key(), &sealed, c_key);
    let target = c.id();
    let outcome = bi
        .on_hold_link(c_key, |_, session| {
            let (header, target) = (passed.clone(), &target.0);
            async move {
                bi.offer_held(&session, root, size, header, target, std::future::pending())
                    .await
            }
        })
        .await;
    assert!(
        matches!(outcome, Ok((crate::held::HeldOutcome::Declined, None))),
        "Charlie took it"
    );
    assert!(!c.downloads_dir().join("secret.txt").exists());

    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// A held send whose header was sealed before headers named their
/// recipients (#377) is still refused, but as a version mismatch: the holder
/// hears "outdated", not "declined".
#[tokio::test(flavor = "multi_thread")]
async fn a_held_send_sealed_by_an_older_waft_is_refused_as_outdated() {
    let (mut a, b) = paired().await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    c.accept_from(&a.id());
    let c_key = net::parse_id(&c.id().0).unwrap();

    let ai = &a.core.inner;
    let content = ai.import(&[a.file("old.txt", b"pre-377")]).await.unwrap();
    let content = ai.seal_content(&content, &[c_key]).await.unwrap();
    let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());
    let c_secret = c.core.inner.node.endpoint.secret_key();
    let old = crate::seal::as_before_377(ai.node.endpoint.secret_key(), c_secret, &sealed);
    let refused = crate::seal::open(c_secret, &old).unwrap_err();
    assert!(crate::seal::outdated(&refused), "{refused}");

    keep_for_offer(&a, &b, &c, &content).await;
    let bi = &b.core.inner;
    let target = c.id();
    let outcome = bi
        .on_hold_link(c_key, |_, session| {
            let (header, target) = (old.clone(), &target.0);
            async move {
                bi.offer_held(&session, root, size, header, target, std::future::pending())
                    .await
            }
        })
        .await;
    assert!(
        matches!(outcome, Ok((crate::held::HeldOutcome::Outdated, None))),
        "{outcome:?}"
    );
    assert!(!c.downloads_dir().join("old.txt").exists());
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// The sender hears an outdated header's refusal as a failure saying to
/// update and send again, never as the recipient's "no" (#443).
#[tokio::test(flavor = "multi_thread")]
async fn an_outdated_held_send_fails_on_the_sender_not_declined() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    share_counts(&a);
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "old.txt", b"pre-377").await;
    let OutboxState::Held { root, .. } = entry.state.clone() else {
        unreachable!()
    };
    let which = crate::held::Which::For(&root, &r_id.0);
    (h.core.inner.held)
        .end(which, Some(crate::held::HeldOutcome::Outdated))
        .await
        .unwrap();
    h.core.inner.held.wake.notify_one();
    let TransferOutcome::Failed { error } = held_ended(&a, &r_id).await else {
        panic!("not a failure: {:?}", a.core.history());
    };
    assert!(error.to_string().contains("older version"), "{error}");
    // The daily count has it as not delivered (#325).
    counted(&a, [0, 0, 1, 1]).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

// Holding (ADR 0013)

fn holds(d: &Device, mine: bool, contacts: bool) {
    d.core
        .patch_settings(SettingsPatch {
            hold_for_my_devices: Some(mine),
            hold_for_contacts: Some(contacts),
            ..SettingsPatch::default()
        })
        .unwrap();
}

/// Put real ciphertext at the holder but leave the test to offer its own header.
async fn keep_for_offer(a: &Device, h: &Device, r: &Device, content: &crate::transfer::Content) {
    use crate::transfer::{HandOff, HoldAsk};
    holds(h, false, true);
    let ask = HoldAsk {
        standby: true,
        ..HoldAsk::default()
    };
    let held = a
        .core
        .inner
        .hand_off(
            net::parse_id(&h.id().0).unwrap(),
            content,
            net::parse_id(&r.id().0).unwrap(),
            ask,
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(held, HandOff::Held);
}

async fn seen_offline(a: &Device, id: &ContactId) {
    a.until(|core| contact_of(core, id).is_some_and(|c| !c.online))
        .await;
}

/// `a` sends `name` to `to`, who is offline, and waits until a holder has it.
async fn send_held(a: &mut Device, to: &ContactId, name: &str, body: &[u8]) -> OutboxEntry {
    let items = vec![a.file(name, body)];
    hold_items(a, to, items).await
}

/// `a` sends `items` to `to`, who is offline, and waits until a holder has them.
async fn hold_items(a: &mut Device, to: &ContactId, items: Vec<SendItem>) -> OutboxEntry {
    let sent = a
        .core
        .send(items, vec![Recipient::Contact { id: to.clone() }])
        .await
        .unwrap();
    let [entry] = &sent.queued[..] else {
        panic!("one entry queued: {sent:?}")
    };
    let held = |core: &Core| {
        core.outbox()
            .into_iter()
            .find(|e| e.id == entry.id && matches!(e.state, OutboxState::Held { .. }))
    };
    a.until(|core| held(core).is_some()).await;
    held(&a.core).unwrap()
}

/// Waits for `a`'s Outbox to empty; the newest History row's outcome.
async fn held_ended(a: &Device, to: &ContactId) -> TransferOutcome {
    a.until(|core| core.outbox().is_empty()).await;
    let row = a.core.history().into_iter().next().unwrap();
    assert_eq!(row.recipients, vec![Recipient::Contact { id: to.clone() }]);
    assert_eq!(row.direction, Direction::Send);
    row.outcome
}

/// Sender side: my desktop holds what I send until the recipient is online;
/// it never reads it, and drops it once delivered.
#[tokio::test(flavor = "multi_thread")]
async fn my_desktop_holds_what_i_send_until_the_recipient_is_online() {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let body = b"held while you were away";
    let entry = send_held(&mut a, &r_id, "away.txt", body).await;
    let OutboxState::Held {
        holder,
        holder_name,
        ..
    } = &entry.state
    else {
        unreachable!()
    };
    assert_eq!((holder, holder_name.as_str()), (&h_id, "Bravo"));
    // The holder knows who and how much, never names or contents.
    let held = h.core.holding().await.items;
    assert_eq!(held.len(), 1);
    assert_eq!(
        (&held[0].from_device, &held[0].for_device),
        (&a_id.0, &r_id.0)
    );
    let hi = &h.core.inner;
    let (dir, sizes) = hi.held.files(&held[0].id, &r_id.0).unwrap();
    let ciphertext = std::fs::read(dir.join("0")).unwrap();
    assert_eq!(sizes, [crate::seal::sealed_len(body.len() as u64)]);
    assert_eq!(ciphertext.len() as u64, sizes[0]);
    assert!(!ciphertext.windows(body.len()).any(|part| part == body));
    assert!(!dir.join("away.txt").exists());
    let plain = hi
        .node
        .blobs
        .serving()
        .blobs()
        .has(iroh_blobs::Hash::new(body))
        .await;
    assert!(!plain.unwrap(), "the holder has the plaintext");
    let header = hi.held.header(&held[0].id, &r_id.0).unwrap();
    assert!(crate::seal::open(hi.node.endpoint.secret_key(), &header).is_err());

    // Romeo comes back: the holder delivers, with Alpha's trust.
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("away.txt"), body);
    h.until(|core| core.inner.held.list().is_empty() && !dir.exists())
        .await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    // Its end carries the entry's id, so the Sending screen can follow it there.
    assert_eq!(a.core.history()[0].id.0, entry.id.0);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

const ROMEO_PUSH: &str = "push-id-of-romeo-0123";

/// Alpha with its own holder Bravo, and Romeo, a Contact who gave a push ID
/// and is now off (ADR 0013, "wake first, then hold").
async fn holder_and_wakeable_contact() -> (Device, Device, Device) {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    (a, h, r)
}

fn note_of(core: &Core) -> Option<String> {
    core.outbox().first().and_then(|e| e.note.clone())
}

fn wake_of(core: &Core) -> Option<WakeStage> {
    core.outbox().first().map(|e| e.wake)
}

/// A send to an offline phone that can be woken says so while the wake has
/// time to work, then that the phone didn't answer (#399).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_phone_says_it_is_waking_it_then_that_it_did_not_answer() {
    let mut a = Device::start("Alpha").await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let to = vec![Recipient::Contact { id: r_id }];
    let sent = a
        .core
        .send(vec![a.file("wake.txt", b"wake")], to)
        .await
        .unwrap();
    assert_eq!(sent.queued.len(), 1);
    let started = std::time::Instant::now();
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    a.until(|core| wake_of(core) == Some(WakeStage::NoAnswer))
        .await;
    assert!(started.elapsed() >= crate::outbox::WAKE_WAIT / 2, "waited");
    assert_eq!(a.core.outbox()[0].state, OutboxState::Queued);
    for d in [a, r] {
        d.core.shutdown().await;
    }
}

/// A send to an offline phone that can be woken waits for the wake before a
/// holder takes it; the holder then wakes it too, and the next send to the
/// phone that didn't wake skips the wait.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_can_be_woken_gets_a_while_before_my_holder_takes_it() {
    let (mut a, h, r) = holder_and_wakeable_contact().await;
    let r_id = r.id();
    let sent = a
        .core
        .send(
            vec![a.file("first.txt", b"first")],
            vec![Recipient::Contact { id: r_id.clone() }],
        )
        .await
        .unwrap();
    assert_eq!(sent.queued.len(), 1);
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    assert_eq!(a.platform.wakes.lock().unwrap()[0], ROMEO_PUSH);
    quiet_for(Duration::from_secs(1)).await;
    assert_eq!(
        a.core.outbox()[0].state,
        OutboxState::Queued,
        "still waiting"
    );
    assert!(h.core.holding().await.items.is_empty());

    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    assert_eq!(
        note_of(&a.core).as_deref(),
        Some("Held on Bravo · Bravo keeps waking Romeo")
    );
    // The holder wakes Romeo too, and the sender stays awake only meanwhile.
    h.until(|_| {
        h.platform
            .wakes
            .lock()
            .unwrap()
            .contains(&ROMEO_PUSH.to_string())
    })
    .await;
    let awake = a.platform.awake.lock().unwrap().clone();
    assert_eq!(awake.first(), Some(&true), "{awake:?}");
    assert_eq!(awake.last(), Some(&false), "{awake:?}");

    // Romeo didn't wake: the next send goes to the holder without the wait.
    let started = std::time::Instant::now();
    send_held(&mut a, &r_id, "second.txt", b"second").await;
    assert!(started.elapsed() < crate::outbox::WAKE_WAIT, "no wait");

    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// With my holder set to take sends right away, a send to a phone that can be
/// woken skips the wait: the holder takes it at once and both keep waking it.
#[tokio::test(flavor = "multi_thread")]
async fn my_holder_that_takes_sends_right_away_skips_the_wake_wait() {
    let (mut a, h, r) = holder_and_wakeable_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    h.core
        .patch_settings(SettingsPatch {
            hold_right_away: Some(true),
            ..SettingsPatch::default()
        })
        .unwrap();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_now))
        .await;

    let started = std::time::Instant::now();
    let entry = send_held(&mut a, &r_id, "now.txt", b"held at once").await;
    assert!(started.elapsed() < crate::outbox::WAKE_WAIT, "no wait");
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    assert_eq!(
        entry.note.as_deref(),
        Some("Held on Bravo · Bravo keeps waking Romeo")
    );
    assert_eq!(a.platform.wakes.lock().unwrap()[0], ROMEO_PUSH);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Alpha, its own holder Bravo set to take sends right away (on this network),
/// and Romeo, online, who is asked before a send.
async fn right_away_holder_and_online_contact() -> (Device, Device, Device) {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    h.core
        .patch_settings(SettingsPatch {
            hold_right_away: Some(true),
            ..SettingsPatch::default()
        })
        .unwrap();
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_now))
        .await;
    // On this network: route detection has its own tests (`net`), and under a
    // loaded test run its first report can come late. Pinned after that
    // report, so the report doesn't undo the pin.
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.route.is_some()))
        .await;
    let local = |c: &mut Contact| c.route = Some(Route::Local);
    a.core.inner.contacts.update(&h_id, local).unwrap();
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && c.seals))
        .await;
    (a, h, r)
}

/// The Outbox entry copied beside a direct offer, once its holder has it.
async fn held_alongside(a: &Device, transfer: &TransferId) -> OutboxEntry {
    let held = |core: &Core| {
        core.outbox().into_iter().find(|e| {
            e.alongside.as_ref() == Some(transfer) && matches!(e.state, OutboxState::Held { .. })
        })
    };
    let got = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(entry) = held(&a.core) {
                return entry;
            }
            poll_gap(Duration::from_millis(50)).await;
        }
    })
    .await;
    // Says why, when a loaded run misses it: the copy's state, the holder's route.
    got.unwrap_or_else(|_| {
        let holders: Vec<_> = (a.core.contacts().into_iter())
            .map(|c| (c.name, c.online, c.route, c.holds_now))
            .collect();
        panic!("no held copy: {:?}, {holders:?}", a.core.outbox())
    })
}

/// While Romeo hasn't answered, my desktop gets a copy that it keeps without
/// offering; Romeo's yes to the direct offer drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_direct_offer_waiting_for_its_answer_gets_a_copy_that_a_yes_drops() {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let r_id = r.id();
    let body = b"copied while you decide";
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("wait.txt", body)], to)
        .await
        .unwrap();
    let transfer = sent.transfer.unwrap();
    let offer = r.offered().await;
    held_alongside(&a, &transfer).await;
    let held = h.core.holding().await.items;
    assert_eq!(held.len(), 1);
    assert!(
        h.core.inner.held.standby(&held[0].id, &r_id.0),
        "kept unoffered"
    );

    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("wait.txt"), body);
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Completed);
    a.until(|core| core.outbox().is_empty()).await;
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_direct_save_and_restart_is_not_offered_again() {
    saved_before_restart(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_failed_record_survives_a_crash() {
    saved_before_restart(true).await;
}

/// The sender's app goes to the background partway, and its holder delivers the
/// copy meanwhile: back again, the send ends without a second one (#758).
#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_saved_during_a_pause_is_not_sent_again() {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let big = a.big_file("big.bin", 64);
    let to = vec![Recipient::Contact { id: r.id() }];
    let sent = a.core.send(vec![big.clone()], to).await.unwrap();
    let transfer = sent.transfer.unwrap();
    let offer = r.asked().await;
    held_alongside(&a, &transfer).await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    r.progress(&offer.id).await;
    a.core.set_backgrounded(true);
    assert_ne!(r.finished(&offer.id).await, TransferOutcome::Completed);

    let store = &h.core.inner.held;
    let copy = &store.list()[0].id;
    assert!(store.set_standby(copy, &r.id().0, &a.id().0, false));
    store.wake.notify_one();
    let held = r.asked().await;
    r.core.respond_to_offer(&held.id, true).unwrap();
    assert_eq!(r.finished(&held.id).await, TransferOutcome::Completed);

    a.core.set_backgrounded(false);
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Completed);
    assert!(r.core.questions().offers.is_empty(), "asked again");
    // The part that the pause cut off stays hidden beside it for a while.
    let mut saved = saved_names(&r);
    saved.retain(|name| !name.starts_with('.'));
    assert_eq!(saved, ["big.bin"]);
    assert!(r.downloaded_matches("big.bin", &big));
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

async fn saved_before_restart(fail: bool) {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let transfer = a
        .core
        .send(
            vec![a.file("one.txt", b"once")],
            vec![Recipient::Contact { id: r.id() }],
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let offer = r.asked().await;
    held_alongside(&a, &transfer).await;
    a.core
        .inner
        .outbox
        .stop_delivery
        .store(true, std::sync::atomic::Ordering::SeqCst);
    if fail {
        *r.storage.fail_saves.lock().unwrap() = Some(("held_direct", 2));
    }
    r.core.respond_to_offer(&offer.id, true).unwrap();
    let outcome = r.finished(&offer.id).await;
    if fail {
        assert!(matches!(
            outcome,
            TransferOutcome::Failed {
                error: CoreError::Storage { .. }
            }
        ));
    } else {
        assert_eq!(outcome, TransferOutcome::Completed);
    }
    let snapshot = r.storage.snapshot();
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("one.txt"), b"once");
    assert_eq!(h.core.inner.held.list().len(), 1);
    r.core.shutdown().await;
    let r = Device::open(r.platform.clone(), Arc::new(snapshot)).await;
    a.core.shutdown().await;
    h.until(|c| c.inner.held.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert!(
        r.core.questions().offers.is_empty(),
        "asked again after saving"
    );
    assert_eq!(r.downloaded("one.txt"), b"once");
    if !fail {
        assert_eq!(received(&r), 1);
    }
    h.core.shutdown().await;
    r.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_upgrade_keeps_a_local_decline_for_a_shared_standby() {
    check_old_decline(true).await;
    check_old_decline(false).await;
}

async fn check_old_decline(shared: bool) {
    let (mut a, r) = paired().await;
    make_mine(&a, &r).await;
    r.core
        .patch_settings(SettingsPatch {
            auto_accept_from_my_devices: Some(false),
            ..Default::default()
        })
        .unwrap();
    let h = Device::start("Holder").await;
    pair(&mut a, &h).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let attempt = TransferId::random();
    let inner = &a.core.inner;
    let plain = inner
        .import(&[a.file("upgrade.txt", b"upgrade")])
        .await
        .unwrap();
    let mut recipients = vec![target];
    if shared {
        recipients.push(net::parse_id(&h.id().0).unwrap());
    }
    let content = inner
        .seal_copy(&plain, &recipients, Some(&attempt))
        .await
        .unwrap();
    keep_for_offer(&a, &h, &r, &content).await;
    r.core.shutdown().await;
    let legacy = iroh_blobs::Hash::new(format!("{} {}", a.id().0, attempt.0));
    crate::platform::save_json(r.storage.as_ref(), "held_declined", &[legacy]).unwrap();
    let r = r.restart().await;
    let store = &h.core.inner.held;
    assert!(store.set_standby(&content.root.to_string(), &r.id().0, &a.id().0, false));
    store.wake.notify_one();
    h.until(|_| store.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert_eq!(
        r.core.questions().offers.is_empty(),
        shared,
        "only a shared standby inherits the old decline"
    );
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_expired_offer_never_reports_delivery() {
    let (mut a, r) = paired().await;
    let h = Device::start("Holder").await;
    pair(&mut a, &h).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let inner = &a.core.inner;
    let plain = inner
        .import(&[a.file("expired.txt", b"expired")])
        .await
        .unwrap();
    let content = inner.seal_content(&plain, &[target]).await.unwrap();
    keep_for_offer(&a, &h, &r, &content).await;
    let store = &h.core.inner.held;
    assert!(store.set_standby(&content.root.to_string(), &r.id().0, &a.id().0, false));
    store.wake.notify_one();
    let offer = r.asked().await;
    h.core.inner.held.expire(u64::MAX).await;
    r.until(|c| c.questions().offers.iter().all(|o| o.id != offer.id))
        .await;
    let late = r.core.respond_to_offer(&offer.id, true).unwrap_err();
    assert!(late.to_string().contains("taken or withdrawn"), "{late}");
    assert_eq!(received(&r), 0);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_decline_on_tablet_and_phone_restart_is_not_offered_again() {
    answer_on_tablet(false, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_accept_on_tablet_is_not_saved_on_phone() {
    answer_on_tablet(true, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_late_decline_withdraws_the_open_prompt() {
    answer_on_tablet(false, true).await;
}

async fn answer_on_tablet(accept: bool, late: bool) {
    let (mut a, h, mut phone) = right_away_holder_and_online_contact().await;
    let mut tablet = Device::start("Tablet").await;
    pair(&mut phone, &tablet).await;
    pair(&mut a, &tablet).await;
    make_mine(&phone, &tablet).await;
    a.until(|c| {
        contact_of(c, &phone.id()).is_some_and(|p| c.inner.person_reach(&p).contains(&tablet.id()))
    })
    .await;
    let transfer = a
        .core
        .send(
            vec![a.file("no.txt", b"no")],
            vec![Recipient::Contact { id: phone.id() }],
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let (first, other) = (phone.asked().await, tablet.asked().await);
    held_alongside(&a, &transfer).await;
    a.core
        .inner
        .outbox
        .stop_delivery
        .store(true, std::sync::atomic::Ordering::SeqCst);
    if late {
        phone.core.shutdown().await;
    }
    tablet.core.respond_to_offer(&other.id, accept).unwrap();
    let expected = if accept {
        TransferOutcome::Completed
    } else {
        TransferOutcome::Declined
    };
    assert_eq!(tablet.finished(&other.id).await, expected);
    if !late {
        assert_eq!(phone.finished(&first.id).await, TransferOutcome::Cancelled);
    }
    assert_eq!(a.finished(&transfer).await, expected);
    assert_eq!(h.core.inner.held.list().len(), 1);
    tablet.core.shutdown().await;
    let phone = phone.restart().await;
    if accept {
        // The sender missed the tablet's answer. A new direct attempt
        // must finish via the phone without another offer or a false receipt.
        a.until(|c| contact_of(c, &phone.id()).is_some_and(|p| p.online))
            .await;
        let again = a
            .core
            .inner
            .send_or_queue(
                vec![a.file("no.txt", b"no")],
                vec![Recipient::Contact { id: phone.id() }],
                None,
                Some(transfer.0.clone()),
            )
            .await
            .unwrap()
            .transfer
            .unwrap();
        assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
        assert!(phone.core.questions().offers.is_empty());
    }
    a.core.shutdown().await;
    if late {
        let prompt = phone.asked().await;
        let tablet = tablet.restart().await;
        phone
            .until(|c| {
                c.inner.held_receives.declined(&a.id().0, &transfer.0)
                    && c.questions().offers.is_empty()
            })
            .await;
        assert!(
            phone.core.respond_to_offer(&prompt.id, true).is_err(),
            "a synced decline still let us accept"
        );
        tablet.core.shutdown().await;
    }
    h.until(|c| c.inner.held.list().is_empty() || !phone.core.questions().offers.is_empty())
        .await;
    assert!(
        phone.core.questions().offers.is_empty(),
        "asked again after answering elsewhere"
    );
    // An interrupted direct question can have its own row after restart.
    assert!(
        phone
            .core
            .history()
            .iter()
            .all(|row| late && row.id == first.id),
        "{:?}",
        phone.core.history()
    );
    assert!(!phone.platform.downloads.path().join("no.txt").exists());
    h.core.shutdown().await;
    phone.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_on_day_29_expires_before_a_decline_can_be_forgotten() {
    let (a, mut h, r, _) = missed_decline(false).await;
    r.core.shutdown().await;
    let second = own_holder(&mut h, "Second").await;
    second
        .core
        .patch_settings(SettingsPatch {
            hold_keep_days: Some(30),
            ..Default::default()
        })
        .unwrap();
    // Put the first holder's snapshot on day 29 of a 30-day hold.
    let day = 86_400_000;
    let store = &h.core.inner.held;
    let day_29 = history::now_ms();
    store.set_deadline(&store.list()[0], day_29 + day);
    let held = &store.list()[0];
    let to = net::parse_id(&second.id().0).unwrap();
    let answer = h.core.inner.copy_to_holder(held, to).await.unwrap();
    assert_eq!(answer, crate::transfer::HandOff::Held);
    let copy = second.core.inner.held.list().remove(0);
    assert_eq!(
        second.core.inner.held.deadlines(&copy.id, &copy.for_device),
        Some((day_29 + day, day_29 + day))
    );
    second.core.inner.held.expire(day_29).await;
    assert_eq!(second.core.inner.held.list().len(), 1);
    second.core.inner.held.expire(held.expires_at_ms).await;
    assert!(
        second.core.inner.held.list().is_empty(),
        "a day-29 copy outlived the decline"
    );
    assert_eq!(copy.expires_at_ms, held.expires_at_ms);
    for d in [a, h, second] {
        d.core.shutdown().await;
    }
}

/// Neither holder knows of the other, so no end notice can hide a repeat.
#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_declining_the_first_holder_is_not_offered_again() {
    let (mut a, mut r) = paired().await;
    let h = Device::start("First").await;
    let second = Device::start("Second").await;
    pair(&mut a, &h).await;
    pair(&mut a, &second).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let inner = &a.core.inner;
    let plain = inner.import(&[a.file("held.txt", b"no")]).await.unwrap();
    let content = inner.seal_content(&plain, &[target]).await.unwrap();
    for holder in [&h, &second] {
        keep_for_offer(&a, holder, &r, &content).await;
    }
    let release = |holder: &Device| {
        let store = &holder.core.inner.held;
        assert!(store.set_standby(
            &content.root.to_string(),
            &target.to_string(),
            &a.id().0,
            false
        ));
        store.wake.notify_one();
    };
    // An upgraded holder knows only its own short expiry. Its independent
    // sibling may relay on day 29, even if this is the only refusal.
    let now = history::now_ms();
    let day = 86_400_000;
    h.core
        .inner
        .held
        .set_deadline(&h.core.inner.held.list()[0], now + day);
    release(&h);
    let offer = r.asked().await;
    r.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Declined);
    h.until(|c| c.inner.held.list().is_empty()).await;
    let r = r.restart().await;
    r.core.inner.held_receives.prune(now + 39 * day);
    release(&second);
    second
        .until(|c| c.inner.held.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert!(
        r.core.questions().offers.is_empty(),
        "asked again by another holder"
    );
    for d in [a, r, h, second] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_resealed_after_restart_is_saved_once() {
    let (mut a, mut r) = paired().await;
    let h = Device::start("First").await;
    let second = Device::start("Second").await;
    pair(&mut a, &h).await;
    pair(&mut a, &second).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let inner = &a.core.inner;
    let mut plain = inner.import(&[a.file("held.txt", b"once")]).await.unwrap();
    plain.delivery = Some(TransferId::random().0);
    let first = inner.seal_content(&plain, &[target]).await.unwrap();
    let next = inner.seal_content(&plain, &[target]).await.unwrap();
    assert_ne!(first.root, next.root);
    keep_for_offer(&a, &h, &r, &first).await;
    keep_for_offer(&a, &second, &r, &next).await;
    let release = |holder: &Device| {
        let store = &holder.core.inner.held;
        let copy = &store.list()[0];
        assert!(store.set_standby(&copy.id, &target.to_string(), &a.id().0, false));
        store.wake.notify_one();
    };
    release(&h);
    let offer = r.asked().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    h.until(|c| c.inner.held.list().is_empty()).await;
    let r = r.restart().await;
    assert_eq!(r.downloaded("held.txt"), b"once");
    release(&second);
    second
        .until(|c| c.inner.held.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert!(
        r.core.questions().offers.is_empty(),
        "asked again by another holder"
    );
    for d in [a, r, h, second] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_confirmation_matches_each_retry_and_its_contents() {
    let (mut a, mut r) = paired().await;
    let item = a.file("edit.txt", b"old");
    let to = vec![Recipient::Contact { id: r.id() }];
    // With a delivery named, the send carries its hash, as one a holder may get does.
    let delivery = TransferId::random();
    let first = a
        .core
        .inner
        .send_or_queue(
            vec![item.clone()],
            to.clone(),
            None,
            Some(delivery.0.clone()),
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let q = r.asked().await;
    r.core.respond_to_offer(&q.id, true).unwrap();
    assert_eq!(r.finished(&q.id).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&first).await, TransferOutcome::Completed);

    let peer = net::parse_id(&r.id().0).unwrap();
    let presence = a.core.inner.contacts.presence(peer).unwrap();
    let root = a.core.inner.import(&[item]).await.unwrap().root;
    let checks = (0..20).map(|i| {
        let body = serde_json::json!({
            "delivery_id": delivery.0, "attempt": format!("try-{i}"), "plain": root.to_string()
        });
        presence
            .session()
            .extension("x-waft-attempt", body.as_object().unwrap().clone())
    });
    for reply in n0_future::join_all(checks).await {
        assert_eq!(
            reply.unwrap().unwrap().get("saved"),
            Some(&serde_json::Value::Bool(true))
        );
    }
    // Same name, delivery and length. A different payload still needs consent.
    let again = a
        .core
        .inner
        .send_or_queue(vec![a.file("edit.txt", b"new")], to, None, Some(delivery.0))
        .await
        .unwrap()
        .transfer
        .unwrap();
    let q = r.asked().await;
    r.core.respond_to_offer(&q.id, true).unwrap();
    assert_eq!(r.finished(&q.id).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("edit (2).txt"), b"new");
    a.core.shutdown().await;
    r.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_for_a_separately_selected_device_keeps_its_own_answer() {
    let (mut a, h, phone) = right_away_holder_and_online_contact().await;
    make_mine(&a, &phone).await;
    let mut tablet = Device::start("Tablet").await;
    pair(&mut a, &tablet).await;
    make_mine(&a, &tablet).await;
    phone
        .until(|c| kind_of(c, &tablet.id()) == Some(ContactKind::MyDevice))
        .await;
    tablet
        .until(|c| {
            contact_of(c, &phone.id()).is_some_and(|v| v.kind == ContactKind::MyDevice && v.online)
        })
        .await;
    for d in [&phone, &tablet] {
        d.core
            .patch_settings(SettingsPatch {
                auto_accept_from_my_devices: Some(false),
                ..Default::default()
            })
            .unwrap();
    }
    let id = a
        .core
        .send(
            vec![a.file("both.txt", b"both")],
            vec![
                Recipient::Contact { id: phone.id() },
                Recipient::Contact { id: tablet.id() },
            ],
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let (q, t) = (phone.asked().await, tablet.asked().await);
    let holder = contact_of(&a.core, &h.id()).unwrap();
    a.core
        .inner
        .copy_alongside(&id, &phone.id(), &holder)
        .unwrap();
    h.until(|c| {
        c.inner
            .held
            .list()
            .iter()
            .any(|x| x.for_device == phone.id().0)
    })
    .await;
    a.core
        .inner
        .outbox
        .stop_delivery
        .store(true, std::sync::atomic::Ordering::SeqCst);
    tablet.core.respond_to_offer(&t.id, false).unwrap();
    assert_eq!(tablet.finished(&t.id).await, TransferOutcome::Declined);
    assert!(
        phone
            .core
            .questions()
            .offers
            .iter()
            .any(|offer| offer.id == q.id)
    );
    phone.core.shutdown().await;
    tablet.core.shutdown().await;
    a.core.shutdown().await;
    let phone = phone.restart().await;
    h.until(|c| {
        !c.inner
            .held
            .list()
            .iter()
            .any(|x| x.for_device == phone.id().0)
            || !phone.core.questions().offers.is_empty()
    })
    .await;
    assert!(
        !phone.core.questions().offers.is_empty(),
        "the tablet answered for a separate target"
    );
    for d in [h, phone] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_refusal_extends_an_earlier_decline() {
    let (mut a, r) = paired().await;
    let h = Device::start("Holder").await;
    pair(&mut a, &h).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let inner = &a.core.inner;
    let plain = inner.import(&[a.file("late.txt", b"no")]).await.unwrap();
    let content = inner.seal_content(&plain, &[target]).await.unwrap();
    // This older sender supplies no deadline. The first holder kept its
    // copy for only one day, but this one keeps it for thirty.
    h.core
        .patch_settings(SettingsPatch {
            hold_keep_days: Some(30),
            ..Default::default()
        })
        .unwrap();
    keep_for_offer(&a, &h, &r, &content).await;
    let store = &h.core.inner.held;
    let copy = &store.list()[0];
    let attempt = format!("held {}", copy.id);
    let answers = &r.core.inner.held_receives;
    let key = iroh_blobs::Hash::new(format!("{} {attempt}", a.id().0));
    answers
        .merge_answers(&[(key, history::now_ms() + 86_400_000)], &[])
        .unwrap();
    let before = answers.declines()[0].1;
    assert!(store.set_standby(&copy.id, &copy.for_device, &a.id().0, false));
    store.wake.notify_one();
    h.until(|c| c.inner.held.list().is_empty()).await;
    let until = answers.declines()[0].1;
    assert!(
        until > before && until > copy.expires_at_ms,
        "forgot before the later copy expired"
    );
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_storage_failure_cannot_report_a_completed_receive() {
    let (a, mut r) = paired().await;
    *r.storage.fail_saves.lock().unwrap() = Some(("held_direct", 2));
    a.core
        .send(
            vec![a.file("one.txt", b"once")],
            vec![Recipient::Contact { id: r.id() }],
        )
        .await
        .unwrap();
    let q = r.asked().await;
    r.core.respond_to_offer(&q.id, true).unwrap();
    let outcome = r.finished(&q.id).await;
    assert!(
        matches!(
            outcome,
            TransferOutcome::Failed {
                error: CoreError::Storage { .. }
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(r.storage.fail_saves.lock().unwrap().unwrap().1, 0);
    assert_eq!(r.downloaded("one.txt"), b"once");
    for d in [a, r] {
        d.core.shutdown().await;
    }
}

/// Stop just the delivery loop, so the real decline reaches History but
/// neither its recipient event nor its final event can settle the Outbox.
async fn missed_decline(queued: bool) -> (Device, Device, Device, TransferId) {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let items = vec![a.file("declined.txt", b"no thanks")];
    let transfer = if queued {
        let entry = a.core.enqueue(r.id(), items).unwrap();
        a.wait(|event| {
            let CoreEvent::Outbox(entries) = event else {
                return None;
            };
            let e = entries.iter().find(|e| e.id == entry.id)?;
            match &e.state {
                OutboxState::Delivering { transfer } => Some(transfer.clone()),
                _ => None,
            }
        })
        .await
    } else {
        a.core
            .send(items, vec![Recipient::Contact { id: r.id() }])
            .await
            .unwrap()
            .transfer
            .unwrap()
    };
    let offer = r.offered().await;
    a.until(|core| {
        core.outbox().iter().any(|e| {
            e.alongside.as_ref() == Some(&transfer) && matches!(e.state, OutboxState::Held { .. })
        })
    })
    .await;
    assert_eq!(h.core.inner.held.list().len(), 1);
    a.core
        .inner
        .outbox
        .stop_delivery
        .store(true, std::sync::atomic::Ordering::SeqCst);
    if queued {
        a.core.clear_history().unwrap();
    }
    r.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Declined);
    assert_eq!(a.core.outbox().len(), if queued { 2 } else { 1 });
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Declined);
    (a, h, r, transfer)
}

async fn restart_after_decline(queued: bool) {
    let (mut a, h, r, transfer) = missed_decline(queued).await;
    a.storage = Arc::new(a.storage.snapshot());
    let a = a.restart().await;
    if queued {
        assert!(a.core.history().is_empty());
        assert!(
            !a.core
                .outbox()
                .iter()
                .any(|e| !matches!(e.state, OutboxState::Held { .. })),
            "queued offer survived its decline"
        );
    } else {
        assert_eq!(got_of(&a.core, &transfer, &r.id()), Delivery::Declined);
    }
    assert!(a.core.outbox().is_empty(), "standby survived its decline");
    h.until(|core| core.inner.held.list().is_empty()).await;
    a.until(|core| core.inner.outbox.untold_cancels().is_empty())
        .await;
    assert!(r.core.questions().offers.is_empty());
    assert_eq!(r.core.history().len(), 1);
    assert_eq!(r.core.history()[0].outcome, TransferOutcome::Declined);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_after_decline_cancels_the_standby() {
    restart_after_decline(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_after_decline_drops_the_queued_offer_even_with_history_cleared() {
    restart_after_decline(true).await;
}

/// The holder can notice the sender went away before the sender restarts
/// and tells it to cancel. The recipient must still remember their answer.
async fn standby_after_decline(a: Device, h: Device, r: Device) {
    let r = r.restart().await;
    a.core.shutdown().await;
    h.until(|core| core.inner.held.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert!(
        r.core.questions().offers.is_empty(),
        "a second prompt from the holder"
    );
    assert_eq!(r.core.history().len(), 1);
    h.core.shutdown().await;
    r.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_standby_cannot_offer_a_declined_send_while_the_sender_is_down() {
    let (a, h, r, _) = missed_decline(false).await;
    standby_after_decline(a, h, r).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_decline_stops_the_standby_while_the_sender_is_down() {
    // The direct attempt has a different id from the queued delivery.
    let (a, h, r, _) = missed_decline(true).await;
    standby_after_decline(a, h, r).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn send_again_after_decline_keeps_its_own_standby() {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let first = a
        .core
        .send(
            vec![a.file("again.txt", b"another try")],
            vec![Recipient::Contact { id: r.id() }],
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let offer = r.offered().await;
    a.until(|core| {
        core.outbox()
            .iter()
            .any(|e| matches!(e.state, OutboxState::Held { .. }))
    })
    .await;
    r.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&first).await, TransferOutcome::Declined);
    h.until(|core| core.inner.held.list().is_empty()).await;
    let second = a.core.resend(&first, None).await.unwrap().transfer.unwrap();
    let prompt = r.offered().await;
    a.until(|core| {
        core.outbox().iter().any(|e| {
            e.alongside.as_ref() == Some(&second) && matches!(e.state, OutboxState::Held { .. })
        })
    })
    .await;
    assert_eq!(
        a.core.inner.history.delivery(&second),
        Some(first.0.clone())
    );
    a.core.shutdown().await;
    h.until(|core| {
        core.inner.held.list().is_empty()
            || r.core.questions().offers.iter().any(|o| o.id != prompt.id)
    })
    .await;
    let copy = r
        .core
        .questions()
        .offers
        .into_iter()
        .find(|o| o.id != prompt.id)
        .expect("the previous decline discarded the new standby");
    r.core.respond_to_offer(&copy.id, true).unwrap();
    assert_eq!(r.finished(&copy.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("again.txt"), b"another try");
    h.until(|core| core.inner.held.list().is_empty()).await;
    h.core.shutdown().await;
    r.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn later_declines_never_displace_an_outstanding_standby() {
    let (a, h, r, _) = missed_decline(false).await;
    for i in 0..500 {
        r.core
            .inner
            .held_receives
            .remember_decline(&a.id().0, &format!("other-{i}"))
            .unwrap();
    }
    standby_after_decline(a, h, r).await;
}

/// A v0.9 holder would offer a copy kept beside an open prompt at once,
/// asking Romeo twice: it gets none, and the direct offer goes on (#442).
#[tokio::test(flavor = "multi_thread")]
async fn an_older_holder_gets_no_copy_beside_a_waiting_offer() {
    let (mut a, h) = paired().await;
    // Level 0 and not taking sends right away: v0.9, as far as Alpha can tell.
    (h.core.inner.older).store(true, std::sync::atomic::Ordering::SeqCst);
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds && c.protocol == 0))
        .await;
    let mut r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && c.seals))
        .await;
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let file = a.file("wait.txt", b"one prompt");
    let transfer = a.core.send(vec![file], to).await.unwrap().transfer.unwrap();
    let offer = r.offered().await;
    let waiting = HandOver::Waiting {
        transfer: transfer.clone(),
        contact: r_id.clone(),
    };
    let err = a.core.hand_to_holder(waiting).unwrap_err();
    assert!(err.to_string().contains("older Waft"), "{err}");
    assert!(a.core.outbox().is_empty(), "no copy queued");

    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Completed);
    assert!(h.core.inner.held.list().is_empty(), "never held");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A held copy that its holder offers while the same direct prompt is still
/// open doesn't ask again: one prompt, one file.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_copy_of_an_open_prompt_is_not_asked_again() {
    let (a, h, mut r) = right_away_holder_and_online_contact().await;
    let (a_id, r_id) = (a.id(), r.id());
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("once.txt", b"one prompt")], to)
        .await
        .unwrap();
    let transfer = sent.transfer.unwrap();
    let offer = r.offered().await;
    held_alongside(&a, &transfer).await;
    // As an older holder would: it offers the copy at once.
    let id = h.core.holding().await.items[0].id.clone();
    assert!(h.core.inner.held.set_standby(&id, &r_id.0, &a_id.0, false));
    h.core.inner.held.wake.notify_one();
    let again = tokio::time::timeout(Duration::from_secs(4), r.offered()).await;
    assert!(again.is_err(), "asked twice: {again:?}");

    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    a.until(|core| core.outbox().is_empty()).await;
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Closing Waft before Romeo answers: my desktop, which kept the copy, offers
/// it once I'm gone, and Romeo gets it.
#[tokio::test(flavor = "multi_thread")]
async fn closing_waft_before_the_answer_leaves_the_send_with_my_desktop() {
    let (a, h, mut r) = right_away_holder_and_online_contact().await;
    let r_id = r.id();
    let body = b"delivered after you left";
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("left.txt", body)], to)
        .await
        .unwrap();
    let direct = r.offered().await;
    held_alongside(&a, &sent.transfer.unwrap()).await;
    a.core.shutdown().await;

    // The holder can lose its link and offer again. A queued event may
    // name a withdrawn offer. Once the direct question is gone, answer
    // the one Romeo can see now.
    r.until(|core| !core.questions().offers.iter().any(|o| o.id == direct.id))
        .await;
    let offer = r.asked().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("left.txt"), body);
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [h, r] {
        d.core.shutdown().await;
    }
}

/// "Hand to Bravo" on a send waking its recipient: my holder takes it now,
/// without the wake wait, though Bravo takes sends right away only when asked.
#[tokio::test(flavor = "multi_thread")]
async fn handing_a_queued_send_to_my_holder_skips_the_wake_wait() {
    let (a, h, r) = holder_and_wakeable_contact().await;
    let r_id = r.id();
    let started = std::time::Instant::now();
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("hand.txt", b"take it")], to)
        .await
        .unwrap();
    let id = sent.queued[0].id.clone();
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    a.core.hand_to_holder(HandOver::Queued { id }).unwrap();
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    assert!(started.elapsed() < crate::outbox::WAKE_WAIT, "no wait");
    assert_eq!(h.core.holding().await.items.len(), 1);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A woken phone that comes online during the wait gets the send direct, and
/// no holder is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_woken_phone_that_comes_online_in_the_wait_gets_the_send_direct() {
    let (a, h, r) = holder_and_wakeable_contact().await;
    let r_id = r.id();
    let sent = a
        .core
        .send(
            vec![a.file("direct.txt", b"straight to you")],
            vec![Recipient::Contact { id: r_id.clone() }],
        )
        .await
        .unwrap();
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("direct.txt"), b"straight to you");
    a.until(|core| core.outbox().is_empty()).await;
    assert!(h.core.holding().await.items.is_empty(), "no holder asked");
    // A held send's end would carry the entry's id; a direct one has its own.
    assert_ne!(a.core.history()[0].id.0, sent.queued[0].id.0, "sent direct");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A send made just after the recipient stopped, while it still looked online,
/// goes to the Outbox and is held instead of failing (#173).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_device_that_just_stopped_is_held() {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let mut r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && c.seals))
        .await;

    // Romeo is asked, then stops before answering.
    let body = b"sent as you left";
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("late.txt", body)], to)
        .await
        .unwrap();
    assert!(sent.queued.is_empty() && sent.transfer.is_some());
    r.incoming().await;
    r.core.shutdown().await;

    let held = |core: &Core| {
        core.outbox()
            .iter()
            .any(|e| e.contact == r_id && matches!(e.state, OutboxState::Held { .. }))
    };
    a.until(held).await;
    let failed = |core: &Core| {
        core.history()
            .iter()
            .any(|h| matches!(h.outcome, TransferOutcome::Failed { .. }))
    };
    assert!(!failed(&a.core), "{:?}", a.core.history());

    // Romeo comes back: the holder delivers.
    let mut r = r.restart().await;
    // An offer withdrawn before the answer is offered again: take the live one.
    let got = loop {
        let got = r.offered().await.id;
        if r.core.respond_to_offer(&got, true).is_ok() {
            break got;
        }
    };
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("late.txt"), body);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(!failed(&a.core), "{:?}", a.core.history());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Alpha with its own holder Bravo, paired with Romeo, who shows online but
/// whom Alpha can't connect to for a send (#162).
async fn online_but_cut_off(holder_holds: bool) -> (Device, Device, Device) {
    let (mut a, h) = paired().await;
    holds(&h, holder_holds, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds == holder_holds))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online))
        .await;
    let peer = crate::net::parse_id(&r_id.0).unwrap();
    crate::platform::lock(&a.core.inner.cut_off).insert(peer);
    (a, h, r)
}

/// A send to Romeo, who shows online; it lands in the Outbox (#173).
async fn send_unreachable(a: &mut Device, to: &ContactId, name: &str, body: &[u8]) -> OutboxEntry {
    let file = a.file(name, body);
    let sent = a
        .core
        .send(vec![file], vec![Recipient::Contact { id: to.clone() }])
        .await
        .unwrap();
    assert!(sent.queued.is_empty(), "online, so sent at once: {sent:?}");
    a.wait(|event| match event {
        CoreEvent::Outbox(entries) => entries.first().cloned(),
        _ => None,
    })
    .await
}

/// A contact who shows online but can't be reached from here gets the send
/// through my own holder, which can reach them (#162).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_an_online_contact_i_cant_reach_goes_through_my_holder() {
    let (mut a, h, mut r) = online_but_cut_off(true).await;
    let r_id = r.id();

    let body = b"through my desktop";
    let entry = send_unreachable(&mut a, &r_id, "via.txt", body).await;
    let held = |core: &Core| {
        core.outbox()
            .into_iter()
            .find(|e| e.id == entry.id && matches!(e.state, OutboxState::Held { .. }))
    };
    a.until(|core| held(core).is_some()).await;
    let entry = held(&a.core).unwrap();
    assert!(
        contact_of(&a.core, &r_id).unwrap().online,
        "Romeo still shows online"
    );
    let note = entry.note.expect("the row says why it is held");
    assert!(
        note.contains("Couldn't reach Romeo") && note.contains("Bravo"),
        "{note}"
    );
    // The tries that missed left no "Failed" row: the Outbox row says it (#466).
    assert!(a.core.history().is_empty(), "{:?}", a.core.history());

    // Romeo answers only now: taken unasked, it could leave the Outbox before
    // the wait above saw it held (#580).
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("via.txt"), body);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// An unreachable contact's entry goes between queued and delivering while it
/// waits; after a lost "Done" the retry still offers the same sealed send, so
/// the recipient gets it once (#162, #209).
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_done_then_a_delivery_retry_still_delivers_once() {
    let (mut a, h, mut r) = online_but_cut_off(true).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    let lose = &h.core.inner.lose_hold_done;
    lose.store(true, std::sync::atomic::Ordering::SeqCst);

    let body = b"done lost, tried again";
    let entry = send_unreachable(&mut a, &r_id, "again.txt", body).await;
    a.until(|_| !lose.load(std::sync::atomic::Ordering::SeqCst))
        .await;
    // A delivery try runs while the holding loop looks, then the entry is queued again.
    let ai = &a.core.inner;
    let transfer = TransferId("a try that ended".into());
    ai.outbox
        .set_state(&entry.id, OutboxState::Delivering { transfer });
    ai.outbox.wake.notify_one();
    pause(Duration::from_secs(1)).await;
    ai.outbox.set_state(&entry.id, OutboxState::Queued);

    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("again.txt"), body);
    // Sealed again, a second offer would wait on a name conflict and never end.
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(received(&r), 1, "delivered twice");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A "no" is final: a send the recipient declined is never handed to a holder,
/// even after failed connections (#162).
#[tokio::test(flavor = "multi_thread")]
async fn a_declined_send_is_never_handed_to_a_holder() {
    let (a, h, mut r) = online_but_cut_off(true).await;
    let r_id = r.id();
    // An entry with one failed connection behind it, and Romeo reachable for
    // the one retry. Set up by hand: a real miss raced the retry loop, which
    // could count a second miss before the cut-off lifted and hold the send.
    crate::platform::lock(&a.core.inner.cut_off).clear();
    let entry = a
        .core
        .enqueue(r_id.clone(), vec![a.file("no.txt", b"no thanks")])
        .unwrap();
    a.core.inner.outbox.missed(&entry.id);
    assert!(
        !a.core.inner.outbox.unreachable(&entry.id),
        "one miss so far"
    );
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, false).unwrap();
    // Dropped: with the entry gone, no holder can take it later.
    a.until(|core| core.outbox().is_empty()).await;
    assert!(h.core.holding().await.items.is_empty(), "nothing was held");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// With no holder willing, a send to an unreachable contact stays queued and
/// keeps retrying, as before (#162).
#[tokio::test(flavor = "multi_thread")]
async fn with_no_willing_holder_an_unreachable_send_stays_queued() {
    let (mut a, h, r) = online_but_cut_off(false).await;
    let r_id = r.id();
    let entry = send_unreachable(&mut a, &r_id, "wait.txt", b"still here").await;
    a.until(|core| core.inner.outbox.unreachable(&entry.id))
        .await;
    // Long enough for the holding loop to look (HOLD_TICK, HOLD_RETRY: 5 s).
    quiet_for(Duration::from_secs(11)).await;
    let [entry] = &a.core.outbox()[..] else {
        panic!("one entry: {:?}", a.core.outbox())
    };
    assert_eq!(entry.state, OutboxState::Queued);
    assert!(h.core.holding().await.items.is_empty());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A send queued while no holder was online goes to my holder as soon as it
/// comes online, not after the wait between offers to holders (#416).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_queued_with_no_holder_online_goes_to_one_that_comes_online() {
    // Ten minutes between offers: only the holder's return hands it on in time.
    crate::outbox::TEST_HOLD_RETRY.set(Duration::from_secs(600));
    let (a, h, r) = holder_and_offline_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    h.core.shutdown().await;
    seen_offline(&a, &h_id).await;
    let to = vec![Recipient::Contact { id: r_id }];
    let file = a.file("later.txt", b"held later");
    let sent = a.core.send(vec![file], to).await.unwrap();
    assert_eq!(sent.queued.len(), 1);
    // The Outbox looks while no holder is online.
    quiet_for(Duration::from_secs(3)).await;
    assert_eq!(a.core.outbox()[0].state, OutboxState::Queued);

    let h = h.restart().await;
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder that wakes the device a held send is for, a stranger to it, tries
/// it again within the couple of minutes it stays awake, not on its next
/// tick (#416).
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_tries_again_soon_after_waking_the_recipient() {
    // No holder tick during the test: only the tries after the wake deliver.
    crate::holding::TEST_HOLD_TICK.set(Duration::from_secs(600));
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    send_held(&mut a, &r_id, "woken.txt", b"woken").await;
    // Its first try, while Romeo is off, has ended (a held dial: 10 s).
    quiet_for(Duration::from_secs(11)).await;
    // A contact's desktop learns no push ID; given here, as an own holder would.
    let held = h.core.inner.held.list().remove(0);
    (h.core.inner.held).set_push(&held.id, &r_id.0, ROMEO_PUSH.into());
    h.core.inner.held.wake.notify_one();
    let push = ROMEO_PUSH.to_string();
    h.until(|_| h.platform.wakes.lock().unwrap().contains(&push))
        .await;

    // Woken, Romeo comes online; the holder doesn't hear of it, but tries.
    let mut r = r.restart().await;
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("woken.txt"), b"woken");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder that wakes a device it has as an offline contact dials it in the
/// minutes it stays awake, though presence still says offline (#435).
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_dials_a_woken_recipient_it_lists_as_offline() {
    // No holder tick during the test: only the tries after the wake deliver.
    crate::holding::TEST_HOLD_TICK.set(Duration::from_secs(600));
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    // The holder has Romeo as a contact, offline, as a synced one would be.
    let romeo = Contact::new(r_id.clone(), "Romeo", DeviceKind::Computer);
    h.core.inner.contacts.upsert(romeo).unwrap();

    send_held(&mut a, &r_id, "woken.txt", b"woken").await;
    let held = h.core.inner.held.list().remove(0);
    (h.core.inner.held).set_push(&held.id, &r_id.0, ROMEO_PUSH.into());
    h.core.inner.held.wake.notify_one();
    let push = ROMEO_PUSH.to_string();
    h.until(|_| h.platform.wakes.lock().unwrap().contains(&push))
        .await;

    // Woken, Romeo comes online; the holder doesn't hear of it, but dials.
    let mut r = r.restart().await;
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("woken.txt"), b"woken");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder neither wakes nor offers a held send to a device it blocked,
/// awake or not (#435, #438).
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_neither_wakes_nor_dials_a_blocked_recipient() {
    crate::holding::TEST_HOLD_TICK.set(Duration::from_secs(600));
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let mut romeo = Contact::new(r_id.clone(), "Romeo", DeviceKind::Computer);
    romeo.blocked = true;
    h.core.inner.contacts.upsert(romeo).unwrap();

    send_held(&mut a, &r_id, "blocked.txt", b"blocked").await;
    let held = h.core.inner.held.list().remove(0);
    (h.core.inner.held).set_push(&held.id, &r_id.0, ROMEO_PUSH.into());
    h.core.inner.held.wake.notify_one();

    let mut r = r.restart().await;
    let offered = tokio::time::timeout(Duration::from_secs(4), r.offered()).await;
    assert!(offered.is_err(), "a blocked device was offered the send");
    assert!(h.platform.wakes.lock().unwrap().is_empty(), "woken");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A send to a person's offline laptop, which gave no push ID, wakes their
/// offline phone, which did (#435).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_persons_laptop_wakes_their_phone() {
    let (phone, laptop) = paired().await;
    *phone.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    make_mine(&phone, &laptop).await;
    let mut p = Device::start("Papa").await;
    pair(&mut p, &phone).await;
    pair(&mut p, &laptop).await;
    let (phone_id, laptop_id) = (phone.id(), laptop.id());
    p.until(|core| {
        contact_of(core, &phone_id).is_some_and(|c| c.push_id.is_some())
            && contact_of(core, &laptop_id)
                .is_some_and(|c| core.inner.person_reach(&c).contains(&phone_id))
    })
    .await;
    phone.core.shutdown().await;
    laptop.core.shutdown().await;
    seen_offline(&p, &phone_id).await;
    seen_offline(&p, &laptop_id).await;

    let to = vec![Recipient::Contact { id: laptop_id }];
    let sent = p.core.send(vec![p.file("x.txt", b"x")], to).await.unwrap();
    assert_eq!(sent.queued.len(), 1);
    p.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    assert_eq!(
        *p.platform.wakes.lock().unwrap(),
        vec![ROMEO_PUSH.to_string()]
    );
    p.core.shutdown().await;
}

/// Where this device sends no wakes (the browser), a send to a phone that
/// could be woken neither says it is waking it nor waits before my holder
/// takes it (#435).
#[tokio::test(flavor = "multi_thread")]
async fn without_wakes_a_send_skips_the_wake_wait() {
    let (mut a, h, r) = holder_and_wakeable_contact().await;
    a.platform
        .no_wake
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    let entry = send_held(&mut a, &r.id(), "now.txt", b"no wake").await;
    assert!(started.elapsed() < crate::outbox::WAKE_WAIT, "no wait");
    assert_eq!(entry.wake, WakeStage::None);
    assert!(a.platform.wakes.lock().unwrap().is_empty());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// My desktop turning holding on after my devices were shared still reaches my
/// contacts: the device they know relays the change (found by hand, #128).
#[tokio::test(flavor = "multi_thread")]
async fn contacts_hear_when_my_other_device_starts_holding() {
    let (mut b, h) = paired().await;
    make_mine(&b, &h).await;
    let a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let (b_id, h_id) = (b.id(), h.id());
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && !d.holds))
    })
    .await;
    holds(&h, true, false);
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// A contact picks my holder from the newest list any of my devices shared:
/// my phone is off when my desktop starts holding, my laptop relays it (#128).
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_picks_a_holder_another_of_my_devices_relayed() {
    let (mut b, h) = paired().await;
    make_mine(&b, &h).await;
    let x = Device::start("Xray").await;
    pair(&mut b, &x).await;
    make_mine(&b, &x).await;
    let mut c = Device::start("Charlie").await;
    pair(&mut b, &c).await;
    let (b_id, c_id, h_id, x_id) = (b.id(), c.id(), h.id(), x.id());
    // x has c from b (ADR 0017), and c takes x as b's device.
    c.until(|core| contact_of(core, &x_id).is_some_and(|c| c.online))
        .await;
    x.until(|core| kind_of(core, &h_id) == Some(ContactKind::MyDevice))
        .await;
    c.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && !d.holds))
    })
    .await;
    b.accept_from(&c_id);
    b.core.shutdown().await;
    seen_offline(&c, &b_id).await;

    holds(&h, true, false);
    c.until(|core| {
        contact_of(core, &x_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    // Online, my laptop would take the send itself (#129).
    x.core.shutdown().await;
    seen_offline(&c, &x_id).await;
    let entry = send_held(&mut c, &b_id, "relayed.txt", b"via the laptop").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    for d in [b, c, h] {
        d.core.shutdown().await;
    }
}

/// Recipient side: my desktop holds a contact's send for my phone while it's
/// off; the contact found it in my shared My devices.
#[tokio::test(flavor = "multi_thread")]
async fn my_desktop_holds_sends_for_my_phone_while_it_is_off() {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let (a_id, b_id) = (a.id(), b.id());
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.accept_from(&a_id);
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;

    let entry = send_held(&mut a, &b_id, "for-phone.txt", b"from a friend").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    let mut b = b.restart().await;
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("for-phone.txt"), b"from a friend");
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&a, &b_id).await, TransferOutcome::Completed);
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// A holder paired again over a live link still asks to join My devices:
/// the new link replaces the old one without a greeting, yet the ask (#427)
/// must go out.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_paired_again_over_a_live_link_still_asks_to_join() {
    let platform = TestPlatform::new("Holder", DeviceKind::Computer);
    let headless = platform.clone();
    let mut h = Device::open(platform, Arc::default()).await;
    let h_id = h.id();
    let phone = Device::start_as("Phone", DeviceKind::Phone).await;
    pair(&mut h, &phone).await;
    phone
        .until(|core| contact_of(core, &h_id).is_some_and(|c| c.online))
        .await;
    assert_eq!(
        contact_of(&phone.core, &h_id).unwrap().my_device_request,
        None
    );

    headless
        .headless
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let invite = h.core.create_invite_link().await.unwrap();
    phone.core.pair_by_link(&invite.url).await.unwrap();
    phone
        .until(|core| {
            contact_of(core, &h_id).and_then(|c| c.my_device_request)
                == Some(MyDeviceRequest::Received)
        })
        .await;
}

/// The headless holder (issue #295): nobody answers on it, so a pairing by
/// its short code is refused, while one through its own invite link pairs and
/// asks to join My devices. Confirmed on the phone, it holds the phone's send
/// for the offline laptop and delivers it when the laptop is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_headless_holder_pairs_only_by_its_link_and_holds_for_my_devices() {
    let platform = TestPlatform::new("Holder", DeviceKind::Computer);
    platform
        .headless
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let h = Device::open(platform, Arc::default()).await;
    // Hidden from strangers, LocalSend closed, no direct sends auto-accepted (#487).
    let settings = h.core.settings();
    assert_eq!(settings.discoverability, Discoverability::ContactsOnly);
    assert!(!settings.auto_accept_from_my_devices);
    assert_eq!(h.core.inner.localsend.port(), None);
    holds(&h, true, false);
    let h_id = h.id();

    let mut stranger = Device::start("Mallory").await;
    let invite = h.core.create_invite_link().await.unwrap();
    assert!(invite.code.is_empty(), "a holder takes no codes");
    // Without its link's secret, as from Nearby.
    let addr = h.core.inner.node.endpoint.addr();
    let joiner = stranger.core.inner.clone();
    let joining = joiner.pair_peerdrop(addr, None, None, Flow::Nearby);
    // Mallory says yes if asked. The holder can refuse before a prompt appears.
    let (joined, _) = with_a_willing_host(&mut stranger, joining).await;
    assert!(
        matches!(joined, Err(CoreError::InvalidInput { .. })),
        "{joined:?}"
    );
    assert!(stranger.core.contacts().is_empty());
    assert!(h.core.contacts().is_empty());
    assert!(h.core.questions().pair_requests.is_empty());

    let mut phone = Device::start_as("Phone", DeviceKind::Phone).await;
    let invite = h.core.create_invite_link().await.unwrap();
    phone.core.pair_by_link(&invite.url).await.unwrap();
    let p_id = phone.id();
    phone
        .until(|core| {
            contact_of(core, &h_id).and_then(|c| c.my_device_request)
                == Some(MyDeviceRequest::Received)
        })
        .await;
    phone
        .core
        .set_contact_kind(&h_id, ContactKind::MyDevice)
        .unwrap();
    h.until(|core| kind_of(core, &p_id) == Some(ContactKind::MyDevice))
        .await;
    phone
        .until(|core| {
            contact_of(core, &h_id).is_some_and(|c| c.kind == ContactKind::MyDevice && c.holds)
        })
        .await;

    let laptop = Device::start("Laptop").await;
    pair(&mut phone, &laptop).await;
    make_mine(&phone, &laptop).await;
    let l_id = laptop.id();
    laptop.core.shutdown().await;
    seen_offline(&phone, &l_id).await;

    let body = b"held on the headless holder";
    let entry = send_held(&mut phone, &l_id, "away.txt", body).await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    let mut laptop = laptop.restart().await;
    let got = laptop.incoming().await;
    assert_eq!(laptop.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(laptop.downloaded("away.txt"), body);
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&phone, &l_id).await, TransferOutcome::Completed);
    for d in [phone, laptop, h, stranger] {
        d.core.shutdown().await;
    }
}

/// A held send offered while the recipient starts up leaves one History row,
/// not a "Cancelled" one per offer the start-up cut short (#128).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_offer_at_startup_leaves_no_cancelled_rows() {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let b_id = b.id();
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;
    send_held(&mut a, &b_id, "asked.txt", b"ask first").await;

    let b = b.restart().await;
    b.until(|core| !core.questions().offers.is_empty()).await;
    // Long enough for holders to retry (HOLD_TICK) while the question waits.
    quiet_for(Duration::from_secs(12)).await;
    let cancelled = |core: &Core| {
        core.history()
            .iter()
            .filter(|r| r.outcome == TransferOutcome::Cancelled)
            .count()
    };
    assert_eq!(cancelled(&b.core), 0, "{:?}", b.core.history());
    // Accepting from the sender takes the next offer without a question to race.
    b.accept_from(&a.id());
    assert_eq!(held_ended(&a, &b_id).await, TransferOutcome::Completed);
    assert_eq!(cancelled(&b.core), 0, "{:?}", b.core.history());
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// For contacts: a contact's desktop holds my send to anyone; the recipient
/// is asked, as for a direct send from me.
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_desktop_holds_my_send_for_anyone() {
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    send_held(&mut a, &r_id, "hi.txt", b"hello").await;
    let mut r = r.restart().await;
    // Asked: Romeo is asked, naming Alpha (the signer), not the holder.
    let offer = r.offered().await;
    assert_eq!(offer.sender.as_ref().unwrap().name, "Alpha");
    assert_eq!(offer.items[0].name, "hi.txt");
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("hi.txt"), b"hello");
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A held send that is cancelled, dropped, expired, or whose recipient the
/// holder removes is deleted, and its sender is told. Only a cancel ends it
/// there: the others put it back in the sender's queue (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_send_ends_when_cancelled_dropped_expired_or_removed() {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let b_id = b.id();
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;
    let held_here = |n: usize| move |core: &Core| core.inner.held.list().len() == n;

    // Cancelled by the sender: the holder deletes it, and History says so.
    let entry = send_held(&mut a, &b_id, "one.txt", b"1").await;
    h.until(held_here(1)).await;
    a.core.cancel_outbox(&entry.id).unwrap();
    h.until(held_here(0)).await;
    let row = a.core.history().into_iter().next().unwrap();
    assert_eq!(row.id.0, entry.id.0);
    assert_eq!(row.outcome, TransferOutcome::Cancelled);

    // Dropped by the holder.
    let entry = send_held(&mut a, &b_id, "two.txt", b"2").await;
    let held = &h.core.holding().await.items[0];
    (h.core
        .drop_held(held.id.clone(), held.for_device.clone())
        .await)
        .unwrap();
    back_in_queue(&a, &entry).await;
    a.core.cancel_outbox(&entry.id).unwrap();
    h.until(held_here(0)).await;

    // Kept past its time.
    let entry = send_held(&mut a, &b_id, "three.txt", b"3").await;
    h.core.inner.held.expire(u64::MAX).await;
    h.until(held_here(0)).await;
    back_in_queue(&a, &entry).await;
    a.core.cancel_outbox(&entry.id).unwrap();
    h.until(held_here(0)).await;

    // The phone leaves My devices: what the desktop held for it goes.
    let entry = send_held(&mut a, &b_id, "four.txt", b"4").await;
    h.core.set_contact_kind(&b_id, ContactKind::Person).unwrap();
    h.until(held_here(0)).await;
    back_in_queue(&a, &entry).await;
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// Waits until `held`'s copy ended and the entry left that copy behind,
/// still waiting in the Outbox with no History row (#321).
async fn back_in_queue(a: &Device, held: &OutboxEntry) {
    let OutboxState::Held { root, .. } = &held.state else {
        panic!("held: {held:?}")
    };
    a.until(|core| {
        (core.outbox().iter()).any(|e| {
            e.id == held.id && !matches!(&e.state, OutboxState::Held { root: r, .. } if r == root)
        })
    })
    .await;
    let rows = a.core.history();
    assert!(rows.iter().all(|r| r.id.0 != held.id.0), "{rows:?}");
}

/// Alpha with its own holder Bravo and Romeo, a Contact who is now off.
async fn holder_and_offline_contact() -> (Device, Device, Device) {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    (a, h, r)
}

/// Romeo never met Alpha's holder and Alpha's holder has given up looking for
/// Romeo for now. Back online, Romeo calls it, so the send comes at once
/// instead of after the holder's next look, up to 10 minutes later (#682).
#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_back_calls_a_holder_it_never_met() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    assert!(contact_of(&r.core, &h_id).is_none(), "met already");
    send_held(&mut a, &r_id, "waiting.txt", b"hello").await;
    h.core.inner.contacts.stop_looking_for(&r_id);

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert!(contact_of(&r.core, &h_id).unwrap().introduced);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The holder of `held` stops holding and its copy expires: the entry is
/// back in Alpha's queue, saying why (#321).
async fn expire_only_copy(a: &Device, h: &Device, held: &OutboxEntry) {
    let h_id = h.id();
    holds(h, false, false);
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| !c.holds))
        .await;
    h.core.inner.held.expire(u64::MAX).await;
    back_in_queue(a, held).await;
    let entry = a.core.outbox().remove(0);
    assert_eq!(entry.state, OutboxState::Queued);
    let note = entry.note.unwrap_or_default();
    assert!(note.contains("expired"), "{note}");
}

/// The only holder's copy expires before the recipient is back, while the
/// sender is online: the send goes back to the queue and arrives (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_whose_only_held_copy_expires_is_queued_again_and_arrives() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let body = b"expired on the desktop, sent anyway";
    let entry = send_held(&mut a, &r_id, "again.txt", body).await;
    expire_only_copy(&a, &h, &entry).await;

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("again.txt"), body);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A held send queued again whose file was moved or deleted meanwhile says
/// so, and isn't tried again until the user keeps it (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_send_whose_file_is_gone_says_so_and_stops_trying() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "gone.txt", b"soon gone").await;
    std::fs::remove_file(a.data_dir().join("gone.txt")).unwrap();
    expire_only_copy(&a, &h, &entry).await;

    // Romeo is back: the send would go direct, but its file is gone.
    let r = r.restart().await;
    a.until(|core| {
        core.outbox()
            .first()
            .is_some_and(|e| e.state == OutboxState::Stale)
    })
    .await;
    assert!(a.core.outbox()[0].files_gone);
    quiet_for(Duration::from_secs(3)).await;
    assert_eq!(a.core.outbox()[0].state, OutboxState::Stale, "tried again");
    assert_eq!(received(&r), 0);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder that says a send was delivered, without the recipient's signed
/// receipt or with one it signed itself, doesn't close it: its word only
/// says its copy is gone, so the send is held again (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_holders_word_without_the_recipients_receipt_leaves_the_send_open() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let (a_id, r_id) = (a.id(), r.id());
    // Holder and recipient both sign receipts: an older holder's word would stand (#443).
    let h_id = h.id();
    a.until(|core| {
        [&h_id, &r_id]
            .iter()
            .all(|id| contact_of(core, id).is_some_and(|c| c.receipts))
    })
    .await;
    let alpha = crate::net::parse_id(&a_id.0).unwrap();
    let mut entry = send_held(&mut a, &r_id, "open.txt", b"not yet").await;
    let forged = |root: &str| {
        crate::held::Receipt::sign(h.core.inner.node.endpoint.secret_key(), root, &r_id.0)
    };
    for forge in [false, true] {
        let OutboxState::Held { root, .. } = entry.state.clone() else {
            unreachable!()
        };
        let said = crate::holding::x_hold::HoldRequest::Ended {
            root: root.clone(),
            for_device: r_id.0.clone(),
            outcome: crate::held::HeldOutcome::Delivered,
            receipt: forge.then(|| forged(&root)),
            outdated: false,
        };
        let reply = h.core.inner.call_hold(alpha, &said).await.unwrap();
        assert!(
            matches!(reply, crate::holding::x_hold::HoldReply::Done),
            "{reply:?}"
        );
        back_in_queue(&a, &entry).await;
        // The lying holder keeps its copy; drop it so Romeo gets one.
        let which = crate::held::Which::For(&root, &r_id.0);
        h.core.inner.held.end(which, None).await.unwrap();
        // Held again, under a new root.
        a.until(|core| {
            (core.outbox().iter())
                .any(|e| matches!(&e.state, OutboxState::Held { root: r, .. } if *r != root))
        })
        .await;
        entry = a.core.outbox().remove(0);
    }

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert_eq!(received(&r), 1);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The recipient tells the sender its receipt itself: that closes the send
/// when the holder's word never arrives, and the holder's late word, with
/// the same receipt, changes nothing (#321).
#[tokio::test(flavor = "multi_thread")]
async fn the_recipients_own_receipt_closes_a_held_send_the_holder_never_reports() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "told.txt", b"told by Romeo").await;
    let mute = &h.core.inner.mute_notices;
    mute.store(true, std::sync::atomic::Ordering::SeqCst);

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(!a.core.history()[0].unverified);
    r.until(|core| core.inner.held.notices().is_empty()).await;
    assert_eq!(
        h.core.inner.held.notices().len(),
        1,
        "the holder's word waits"
    );

    mute.store(false, std::sync::atomic::Ordering::SeqCst);
    h.core.inner.held.wake.notify_one();
    h.until(|core| core.inner.held.notices().is_empty()).await;
    let rows = a.core.history();
    assert_eq!(rows.iter().filter(|row| row.id.0 == entry.id.0).count(), 1);
    assert_eq!(rows[0].outcome, TransferOutcome::Completed);
    assert!(a.core.outbox().is_empty());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Holding's messages ride the PeerDrop session two devices keep (#647): the
/// holder's `x-hold-ended`, with the recipient's receipt, closes the send, and
/// one that doesn't read is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_holders_end_with_its_receipt_rides_x_hold() {
    use crate::holding::x_hold;
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "x.txt", b"over x-hold").await;
    let OutboxState::Held { root, .. } = entry.state.clone() else {
        panic!("held: {entry:?}")
    };
    let alpha = crate::net::parse_id(&a.id().0).unwrap();
    let Some(presence) = h.core.inner.contacts.presence(alpha) else {
        panic!("the holder has no PeerDrop session to Alpha");
    };
    let session = presence.session().clone();
    let ended = |root: &str, receipt| crate::holding::x_hold::HoldRequest::Ended {
        root: root.to_owned(),
        for_device: r_id.0.clone(),
        outcome: crate::held::HeldOutcome::Delivered,
        receipt,
        outdated: false,
    };
    let (kind, mut body) = x_hold::message(&ended(&root, None)).unwrap();
    body.insert("outcome".into(), "lost".into());
    assert_eq!(session.extension(kind, body).await.unwrap(), None);
    let receipt =
        crate::held::Receipt::sign(r.core.inner.node.endpoint.secret_key(), &root, &r_id.0);
    let (kind, body) = x_hold::message(&ended(&root, Some(receipt))).unwrap();
    assert!(session.extension(kind, body).await.unwrap().is_some());
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(!a.core.history()[0].unverified);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Romeo's signed receipt for `held`, told by `from`, as it arrives at `a`.
fn receipt_arrives(a: &Device, from: &ContactId, r: &Device, held: &OutboxEntry) {
    let OutboxState::Held { root, .. } = &held.state else {
        panic!("held: {held:?}")
    };
    let r_id = r.id().0;
    let receipt = crate::held::Receipt::sign(r.core.inner.node.endpoint.secret_key(), root, &r_id);
    let delivered = crate::held::HeldOutcome::Delivered;
    let inner = &a.core.inner;
    assert!(
        inner.settle_held(&from.0, root, &r_id, delivered, Some(receipt)),
        "told again and again"
    );
}

/// A receipt later than its copy's end closes the send that went back to the
/// queue, also after a restart: it isn't sent a second time (#591).
#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_after_the_copy_expired_closes_the_queued_send() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "late.txt", b"it had arrived").await;
    expire_only_copy(&a, &h, &entry).await;

    let a = a.restart().await;
    receipt_arrives(&a, &r_id, &r, &entry);
    assert!(a.core.outbox().is_empty(), "{:?}", a.core.outbox());
    let id = TransferId(entry.id.0.clone());
    assert_eq!(got_of(&a.core, &id, &r_id), Delivery::Delivered);
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// The same receipt when the send is held again by then: the new copy goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_for_an_ended_copy_drops_the_copy_held_since() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let first = send_held(&mut a, &r_id, "again.txt", b"held twice over").await;
    h.core.inner.held.expire(u64::MAX).await;
    back_in_queue(&a, &first).await;
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;

    receipt_arrives(&a, &r_id, &r, &first);
    assert!(a.core.outbox().is_empty(), "{:?}", a.core.outbox());
    h.until(|core| core.inner.held.list().is_empty()).await;
    let id = TransferId(first.id.0.clone());
    assert_eq!(got_of(&a.core, &id, &r_id), Delivery::Delivered);
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// A cancel that lost the race: the recipient's own receipt turns the
/// cancelled row into a delivered one, whether the send was held or back in
/// the queue, and the holder's later word doesn't announce it again (#591).
#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_after_a_cancel_says_delivered_once() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    let held = send_held(&mut a, &r_id, "held.txt", b"cancelled too late").await;
    a.core.cancel_outbox(&held.id).unwrap();
    let queued = send_held(&mut a, &r_id, "queued.txt", b"cancelled in the queue").await;
    expire_only_copy(&a, &h, &queued).await;
    a.core.cancel_outbox(&queued.id).unwrap();

    let a = a.restart().await;
    for entry in [&held, &queued] {
        let id = TransferId(entry.id.0.clone());
        assert_eq!(got_of(&a.core, &id, &r_id), Delivery::Cancelled);
        receipt_arrives(&a, &r_id, &r, entry);
        assert_eq!(got_of(&a.core, &id, &r_id), Delivery::Delivered);
    }
    receipt_arrives(&a, &h_id, &r, &held);
    let sent = |a: &Device| {
        let notes = a.platform.notes.lock().unwrap();
        (notes.iter())
            .filter(|n| matches!(n, Notification::Sent { .. }))
            .count()
    };
    a.until(|_| sent(&a) >= 2).await;
    quiet_for(Duration::from_secs(1)).await;
    assert_eq!(sent(&a), 2, "each delivery is announced once");
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// A try of a queued send their device can't save stays quiet: the Outbox
/// still has it, so History and the notifications don't call it failed (#591).
/// It isn't tried over and over: it waits until the user keeps trying (#590).
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_sends_failed_try_is_no_final_failure() {
    let (a, mut b) = paired().await;
    let b_id = b.id();
    b.accept_from(&a.id());
    save_to_tree(&b, "content://tree/Waft");
    stop_writes_after(&b, MIB as u64, false);
    a.until(|core| contact_of(core, &b_id).is_some_and(|c| c.online))
        .await;
    let file = a.big_file("big.bin", 4);
    a.core.enqueue(b_id, vec![file]).unwrap();
    let got = b.incoming().await;
    assert_ne!(b.finished(&got).await, TransferOutcome::Completed);
    a.until(|core| core.outbox()[0].state == OutboxState::Stale)
        .await;
    assert!(a.core.outbox()[0].not_saved);
    assert!(a.core.history().is_empty(), "{:?}", a.core.history());
    quiet_for(Duration::from_secs(1)).await;
    assert_eq!(received(&b), 1, "it was tried once");
    let notes = a.platform.notes.lock().unwrap().clone();
    let failed = |n: &Notification| matches!(n, Notification::TransferFailed { .. });
    assert!(!notes.iter().any(failed), "{notes:?}");
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

/// A recipient from before #321 signs no receipt: its holder's word still
/// closes the send, marked as the holder's word.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_recipients_held_send_closes_on_the_holders_word_marked_unverified() {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let mut r = Device::start("Romeo").await;
    (r.core.inner.older).store(true, std::sync::atomic::Ordering::SeqCst);
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && !c.receipts))
        .await;
    r.accept_from(&a_id);
    // Out of Alpha's reach, so Bravo delivers it.
    let peer = crate::net::parse_id(&r_id.0).unwrap();
    crate::platform::lock(&a.core.inner.cut_off).insert(peer);

    send_unreachable(&mut a, &r_id, "old.txt", b"no receipt").await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(a.core.history()[0].unverified);
    assert!(
        r.core.inner.held.notices().is_empty(),
        "it sends no receipt"
    );
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder from v0.10.0 asks the recipient for no receipt, so its word
/// closes the send even to a recipient that signs one, marked as the
/// holder's word, not held again or sent twice. The recipient's own receipt,
/// arriving later, makes the row say delivered (#443).
#[tokio::test(flavor = "multi_thread")]
async fn an_older_holders_word_closes_a_held_send_until_the_recipients_receipt_verifies_it() {
    older_holders_word_then_receipt(DeviceKind::Computer, Delivery::Delivered).await;
}

/// A browser signs the same receipt after only asking for a download (#586).
#[tokio::test(flavor = "multi_thread")]
async fn a_browsers_receipt_never_says_saved() {
    older_holders_word_then_receipt(DeviceKind::Browser, Delivery::Received).await;

    // The same when its receipt is the first word of the held send's end.
    let (a, b) = paired_as(DeviceKind::Browser).await;
    let to = Recipient::Contact { id: b.id() };
    let end = TransferOutcome::Completed;
    let file = vec![a.file("held.txt", b"held")];
    let entry = OutboxId("e".into());
    (a.core.inner).record_held_end(entry, "e".into(), file, to, true, end);
    let got = got_of(&a.core, &TransferId("e".into()), &b.id());
    assert_eq!(got, Delivery::Received);
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

async fn older_holders_word_then_receipt(kind: DeviceKind, proven: Delivery) {
    let (mut a, h) = paired().await;
    (h.core.inner.older).store(true, std::sync::atomic::Ordering::SeqCst);
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds && !c.receipts))
        .await;
    let mut r = Device::start_as("Romeo", kind).await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && c.receipts))
        .await;
    r.accept_from(&a_id);
    // Out of Alpha's reach, so Bravo delivers it; Romeo's own word waits.
    let peer = crate::net::parse_id(&r_id.0).unwrap();
    crate::platform::lock(&a.core.inner.cut_off).insert(peer);
    let mute = r.core.inner.clone();
    let mute = &mute.mute_notices;
    mute.store(true, std::sync::atomic::Ordering::SeqCst);

    send_unreachable(&mut a, &r_id, "old-holder.txt", b"no receipt asked").await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(a.core.history()[0].unverified);
    assert_eq!(r.core.inner.held.notices().len(), 1, "its receipt waits");

    mute.store(false, std::sync::atomic::Ordering::SeqCst);
    r.core.inner.held.wake.notify_one();
    a.until(|core| !core.history()[0].unverified).await;
    let got = got_of(&a.core, &a.core.history()[0].id, &r_id);
    assert_eq!(got, proven);
    // The Send screen, still open on it, says the same.
    let id = a.core.history()[0].id.clone();
    let shown = |core: &Core| {
        let status = core.transfers().into_iter().find(|t| t.id == id);
        status.map(|t| t.results == row_of(core, &id).results)
    };
    a.until(|core| shown(core) == Some(true)).await;
    // Beside the direct try that couldn't connect, one row: the held send's.
    let rows = a.core.history();
    let held: Vec<_> = (rows.iter())
        .filter(|row| row.route == Some(Route::Held))
        .collect();
    assert_eq!(held.len(), 1, "{rows:?}");
    assert_eq!(held[0].outcome, TransferOutcome::Completed);
    assert!(a.core.outbox().is_empty());
    assert_eq!(received(&r), 1);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A cancel its holder missed is saved and told again, also after a restart,
/// so the holder doesn't deliver it later. A send that had already arrived
/// turns its cancelled row into a delivered one.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_the_holder_missed_is_told_again_later() {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let b_id = b.id();
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;
    let entry = send_held(&mut a, &b_id, "one.txt", b"1").await;
    h.until(|core| core.inner.held.list().len() == 1).await;
    let OutboxState::Held { holder, root, .. } = a.core.outbox()[0].state.clone() else {
        panic!("held");
    };

    // Cancelled while the holder couldn't hear it: only saved.
    a.core.inner.outbox.cancel(&entry.id).unwrap();
    a.core.inner.outbox.change_cancels(|c| {
        c.push(crate::outbox::PendingCancel {
            holder: holder.0.clone(),
            root: root.clone(),
            for_device: b_id.0.clone(),
            entry: Some(entry.id.clone()),
            told: false,
            at_ms: crate::history::now_ms(),
        });
    });
    // The holder can't save the end at first: it says so, and is told again.
    *h.storage.fail_saves.lock().unwrap() = Some(("held", 1));
    let a = a.restart().await;
    h.until(|core| core.inner.held.list().is_empty()).await;
    a.until(|core| core.inner.outbox.untold_cancels().is_empty())
        .await;
    assert_eq!(h.storage.fail_saves.lock().unwrap().unwrap().1, 0);

    // The holder had delivered it before the cancel arrived.
    let to = Recipient::Contact { id: b_id.clone() };
    let id = TransferId(entry.id.0.clone());
    a.core.inner.record_held_end(
        entry.id.clone(),
        entry.id.0.clone(),
        entry.items.clone(),
        to,
        true,
        TransferOutcome::Cancelled,
    );
    // With the recipient's receipt, which the holder passes on (#321).
    let receipt =
        crate::held::Receipt::sign(b.core.inner.node.endpoint.secret_key(), &root, &b_id.0);
    assert!(a.core.inner.settle_held(
        &holder.0,
        &root,
        &b_id.0,
        crate::held::HeldOutcome::Delivered,
        Some(receipt),
    ));
    let rows: Vec<_> = a
        .core
        .history()
        .into_iter()
        .filter(|r| r.id == id)
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, TransferOutcome::Completed);
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// A (the sender), B (away) and B's holder H, which holds `mib` MiB of
/// `big.bin` from A for B, as the Outbox entry returned.
async fn held_for_later(mib: usize) -> (Device, Device, Device, crate::OutboxEntry) {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let (a_id, b_id) = (a.id(), b.id());
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.accept_from(&a_id);
    save_to_tree(&b, "content://tree/Waft");
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;
    let item = a.big_file("big.bin", mib);
    let to = vec![Recipient::Contact { id: b_id.clone() }];
    let sent = a.core.send(vec![item], to).await.unwrap();
    let entry = sent.queued[0].clone();
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    h.until(|core| core.inner.held.list().len() == 1).await;
    (a, b, h, entry)
}

/// Its sender cancels a held send while the recipient downloads it: the
/// recipient stops and saves nothing, as for a direct send.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_a_held_download_stops_it() {
    let (a, b, h, entry) = held_for_later(8).await;
    // Back online, the phone takes it from the desktop and stalls 1 MiB in.
    stop_writes_after(&b, MIB as u64, true);
    let mut b = b.restart().await;
    let got = b.incoming().await;
    b.progress(&got).await;

    a.core.cancel_outbox(&entry.id).unwrap();
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Cancelled);
    assert!(!b.platform.downloads.path().join("big.bin").exists());
    // Cancelled on purpose: the folder's part goes at once, not in a week.
    assert!(part_len(&b, "big.bin").is_none(), "part kept");
    let row = a.core.history().into_iter().next().unwrap();
    assert_eq!(row.outcome, TransferOutcome::Cancelled);
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// The same with nothing stalled and a recipient too busy to look up, so the
/// cancel crosses progress reports and the end of the data on its way: the
/// data stays until the recipient can read why it stops, so it never says the
/// send failed (#526).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_download_cut_by_a_cancel_never_says_failed() {
    let (a, b, h, entry) = held_for_later(16).await;
    (b.platform.slow_ms).store(40, std::sync::atomic::Ordering::Relaxed);
    let mut b = b.restart().await;
    let got = b.incoming().await;
    b.until(|_| part_len(&b, "big.bin").is_some_and(|n| n > 0))
        .await;
    a.core.cancel_outbox(&entry.id).unwrap();
    let outcome = b.finished(&got).await;
    let there = b.platform.downloads.path().join("big.bin").exists();
    match outcome {
        TransferOutcome::Cancelled => assert!(!there),
        // It was quicker than the cancel.
        TransferOutcome::Completed => assert!(there),
        other => panic!("{other:?}"),
    }
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// A holder refuses strangers, sends its switches don't cover, and a send
/// that doesn't fit, which the sender then keeps.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_refuses_strangers_switched_off_groups_and_sends_that_dont_fit() {
    let (mut a, h) = paired().await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let stranger = Device::start("Sierra").await;
    let (h_key, r_key) = (
        net::parse_id(&h.id().0).unwrap(),
        net::parse_id(&r.id().0).unwrap(),
    );
    let sealed = |d: &Device| {
        let inner = d.core.inner.clone();
        // A new file each time: rewriting one a send still reads in place races it.
        let item = d.file(&format!("{}.txt", TransferId::random().0), b"x");
        async move {
            let content = inner.import(&[item]).await.unwrap();
            inner.seal_content(&content, &[r_key]).await.unwrap()
        }
    };
    let ask = |d: &Device, content| {
        let inner = d.core.inner.clone();
        // A stranger finds the holder over mDNS, which may take a moment.
        async move {
            tokio::time::timeout(WAIT, async {
                loop {
                    if let Ok(answer) = inner
                        .hand_off(
                            h_key,
                            &content,
                            r_key,
                            crate::transfer::HoldAsk::default(),
                            |_| {},
                        )
                        .await
                    {
                        return answer;
                    }
                    poll_gap(Duration::from_millis(200)).await;
                }
            })
            .await
            .expect("the holder answers")
        }
    };
    use crate::transfer::HandOff;
    // Switches off: a contact is refused.
    assert_eq!(ask(&a, sealed(&a).await).await, HandOff::Refused);
    // On for contacts: a stranger still is.
    holds(&h, true, true);
    assert_eq!(
        ask(&stranger, sealed(&stranger).await).await,
        HandOff::Refused
    );
    assert!(h.core.inner.held.list().is_empty());

    // Full: refused, nothing older dropped, and the sender keeps the send.
    let limit = h.core.settings().hold_limit_bytes;
    h.core
        .inner
        .held
        .admit(
            "old".into(),
            "x".into(),
            "y".into(),
            limit - crate::held::OVERHEAD,
            HeldFor::Contacts,
            7,
            limit,
            None,
            Vec::new(),
        )
        .unwrap();
    assert_eq!(ask(&a, sealed(&a).await).await, HandOff::Full);
    assert_eq!(h.core.inner.held.list().len(), 1);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    a.core
        .send(
            vec![a.file("big.txt", b"big")],
            vec![Recipient::Contact { id: r_id }],
        )
        .await
        .unwrap();
    a.until(|core| {
        core.outbox().iter().any(|e| {
            e.state == OutboxState::Queued
                && e.note.as_deref() == Some("Bravo is full, kept on this device instead")
        })
    })
    .await;
    for d in [a, h, r, stranger] {
        d.core.shutdown().await;
    }
}

// Copies and collecting elsewhere (ADR 0013, decisions 7 and 8)

/// A desktop of `a`'s own that holds for My devices, which `a` knows holds.
async fn own_holder(a: &mut Device, name: &str) -> Device {
    let h = Device::start(name).await;
    pair(a, &h).await;
    holds(&h, true, false);
    make_mine(a, &h).await;
    let h_id = h.id();
    a.until(|core| {
        contact_of(core, &h_id).is_some_and(|c| c.holds && c.kind == ContactKind::MyDevice)
    })
    .await;
    h
}

fn received(d: &Device) -> usize {
    d.core
        .history()
        .iter()
        .filter(|row| row.direction == Direction::Receive)
        .count()
}

/// Two of my desktops each keep a copy; the recipient gets it from the second
/// while the first is off, once, and both copies go.
#[tokio::test(flavor = "multi_thread")]
async fn two_own_holders_keep_a_copy_each_and_deliver_once() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h2 = own_holder(&mut a, "Holder2").await;
    let (h1_id, h2_id) = (h1.id(), h2.id());
    // The holders meet through the group: each can tell the other it ended.
    h1.until(|core| contact_of(core, &h2_id).is_some()).await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let body = b"kept twice";
    let entry = send_held(&mut a, &r_id, "twice.txt", body).await;
    let OutboxState::Held { holder, copies, .. } = &entry.state else {
        unreachable!()
    };
    let mut holders = vec![holder.clone(), copies[0].holder.clone()];
    holders.sort_by(|x, y| x.0.cmp(&y.0));
    let mut want = vec![h1_id.clone(), h2_id.clone()];
    want.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(holders, want);
    for (h, other) in [(&h1, &h2_id), (&h2, &h1_id)] {
        h.until(|core| {
            core.inner
                .held
                .list()
                .first()
                .is_some_and(|s| s.copies == vec![other.0.clone()])
        })
        .await;
    }

    // The first holder is off: Romeo gets it from the second.
    h1.core.shutdown().await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("twice.txt"), body);
    h2.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);

    // Back on, the first holder hears it ended and drops its copy, unoffered.
    let h1 = h1.restart().await;
    h1.until(|core| core.inner.held.list().is_empty()).await;
    // Any offer it began before hearing has ended, on both sides.
    for d in [&h1, &r] {
        d.until(|core| !core.busy()).await;
    }
    assert_eq!(received(&r), 1, "delivered twice");
    let sent = a
        .core
        .history()
        .iter()
        .filter(|row| row.direction == Direction::Send)
        .count();
    assert_eq!(sent, 1, "the sender sees one outcome");
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// Cancelling a send two of my desktops keep deletes both copies.
#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_send_kept_twice_deletes_both_copies() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h2 = own_holder(&mut a, "Holder2").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let entry = send_held(&mut a, &r_id, "twice.txt", b"kept twice").await;
    assert!(matches!(&entry.state, OutboxState::Held { copies, .. } if copies.len() == 1));
    for h in [&h1, &h2] {
        h.until(|core| core.inner.held.list().len() == 1).await;
    }
    a.core.cancel_outbox(&entry.id).unwrap();
    assert!(a.core.outbox().is_empty());
    for h in [&h1, &h2] {
        h.until(|core| core.inner.held.list().is_empty()).await;
    }
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
}

// A holder copies to a second own holder that comes online later (#322)

/// Longer than two holding ticks in tests (5 s each): enough for a holder to
/// have tried a copy if it was going to.
const COPY_QUIET: Duration = Duration::from_secs(12);

/// `a` with own holders `names`, each known to the first as one that holds,
/// then all but the first switched off, and Romeo (accepts `a`, off).
async fn first_holder_only(names: &[&str]) -> (Device, Vec<Device>, Device) {
    let mut a = Device::start("Alpha").await;
    let mut holders = Vec::new();
    for name in names {
        holders.push(own_holder(&mut a, name).await);
    }
    for h in &holders[1..] {
        let id = h.id();
        (holders[0])
            .until(|core| contact_of(core, &id).is_some_and(|c| c.holds))
            .await;
    }
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    r.accept_from(&a.id());
    for h in &holders[1..] {
        h.core.shutdown().await;
        seen_offline(&a, &h.id()).await;
    }
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    (a, holders, r)
}

/// Whether `d` holds one send, from `from`, with `copies` as its other holders.
fn holds_one(d: &Core, from: &ContactId, copies: &[&ContactId]) -> bool {
    let copies: Vec<String> = copies.iter().map(|c| c.0.clone()).collect();
    let list = d.inner.held.list();
    list.len() == 1 && list[0].from_device == from.0 && list[0].copies == copies
}

/// The second holder was off during the hand-off and the sender went: once
/// on, it gets a copy from the first holder, and delivers after the first
/// drops its own. The sender, back, sees one delivered send.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_copies_a_send_to_my_other_holder_that_comes_online_later() {
    let (mut a, holders, r) = first_holder_only(&["Holder1", "Holder2"]).await;
    let [h1, h2] = <[Device; 2]>::try_from(holders).ok().unwrap();
    let (a_id, r_id, h1_id, h2_id) = (a.id(), r.id(), h1.id(), h2.id());
    let body = b"copied later";
    let entry = send_held(&mut a, &r_id, "later.txt", body).await;
    assert!(matches!(&entry.state,
        OutboxState::Held { holder, copies, .. } if *holder == h1_id && copies.is_empty()));
    a.core.shutdown().await;

    let h2 = h2.restart().await;
    h2.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    h1.until(|core| holds_one(core, &a_id, &[&h2_id])).await;

    // The first copy goes; Romeo gets the send from the second.
    let id = h1.core.inner.held.list()[0].id.clone();
    h1.core.drop_held(id, r_id.0.clone()).await.unwrap();
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("later.txt"), body);
    h2.until(|core| core.inner.held.list().is_empty()).await;

    // Back on, the sender hears of the copy, then of both ends: one row.
    let a = a.restart().await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    let history = a.core.history();
    let sent = history
        .iter()
        .filter(|row| row.direction == Direction::Send);
    assert_eq!(sent.count(), 1, "the sender sees one outcome");
    assert_eq!(received(&r), 1, "delivered once");
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// The copy delivers before the sender heard of it: the first holder tells
/// the sender, with the recipient's receipt, so the send closes as delivered
/// instead of going back to the queue (#321, #322).
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_delivered_before_the_sender_heard_of_it_passes_on_the_receipt() {
    let (mut a, holders, r) = first_holder_only(&["Holder1", "Holder2"]).await;
    let [h1, h2] = <[Device; 2]>::try_from(holders).ok().unwrap();
    let (a_id, r_id, h1_id, h2_id) = (a.id(), r.id(), h1.id(), h2.id());
    let entry = send_held(&mut a, &r_id, "relayed.txt", b"receipt relayed").await;
    a.core.shutdown().await;
    let h2 = h2.restart().await;
    h2.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    h1.until(|core| holds_one(core, &a_id, &[&h2_id])).await;

    // Let Holder2 get the receipt, then take Romeo offline so Holder1
    // can only get it from Holder2 when it comes back.
    h1.core.shutdown().await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    h2.until(|core| core.inner.held.notices().iter().any(|n| n.to == h1_id.0))
        .await;
    r.core.shutdown().await;

    // A holder removes the send before it queues the notice (#683). Its first
    // save fails: the copy's end still reaches the sender.
    *h1.storage.fail_saves.lock().unwrap() = Some(("held", 1));
    let h1 = h1.restart().await;
    h1.until(|core| core.inner.held.notices().iter().any(|n| n.to == a_id.0))
        .await;
    for h in [&h1, &h2] {
        assert!(h.core.inner.held.list().is_empty());
    }
    let to_sender = h1.core.inner.held.notices();
    let to_sender = to_sender.iter().find(|n| n.to == a_id.0);
    assert!(
        to_sender.is_some_and(|n| n.receipt.is_some()),
        "Holder1 passes on the receipt"
    );

    let a = a.restart().await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    let row = a
        .core
        .history()
        .into_iter()
        .find(|row| row.id.0 == entry.id.0);
    assert!(row.is_some_and(|row| !row.unverified));
    assert!(a.core.outbox().is_empty(), "not queued again");
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
}

/// A full holder is skipped without a note, the next gets the copy, the
/// sender learns its name, and no copy is copied on.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_copies_once_and_skips_a_full_holder() {
    let (mut a, holders, r) = first_holder_only(&["Holder1", "Holder2", "Holder3"]).await;
    let [h1, h2, h3] = <[Device; 3]>::try_from(holders).ok().unwrap();
    let (a_id, r_id, h1_id, h3_id) = (a.id(), r.id(), h1.id(), h3.id());
    let entry = send_held(&mut a, &r_id, "once.txt", b"one more copy").await;
    a.core.shutdown().await;

    let h2 = h2.restart().await;
    let limit = h2.core.settings().hold_limit_bytes;
    (h2.core.inner.held)
        .admit(
            "filler".into(),
            "x".into(),
            "y".into(),
            limit - crate::held::OVERHEAD,
            HeldFor::Contacts,
            7,
            limit,
            None,
            Vec::new(),
        )
        .unwrap();
    quiet_for(COPY_QUIET).await;
    assert!(
        holds_one(&h1.core, &a_id, &[]),
        "nothing copied to a full holder"
    );
    assert_eq!(h2.core.inner.held.list().len(), 1, "only the filler");

    let h3 = h3.restart().await;
    h3.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    h1.until(|core| holds_one(core, &a_id, &[&h3_id])).await;
    let a = a.restart().await;
    let want = vec![HeldCopy {
        holder: h3_id.clone(),
        holder_name: "Holder3".into(),
    }];
    a.until(|core| {
        core.outbox().iter().any(|e| {
            e.id == entry.id
                && matches!(&e.state, OutboxState::Held { copies, .. } if *copies == want)
        })
    })
    .await;

    // Room on Holder2 now: still two copies, none copied on.
    let filler = held::Which::For("filler", "y");
    h2.core.inner.held.end(filler, None).await.unwrap();
    quiet_for(COPY_QUIET).await;
    assert!(h2.core.inner.held.list().is_empty(), "a copy is made once");
    assert!(holds_one(&h1.core, &a_id, &[&h3_id]));
    assert!(holds_one(&h3.core, &a_id, &[&h1_id]));
    for d in [a, h1, h2, h3] {
        d.core.shutdown().await;
    }
    drop(r);
}

/// Holder2 runs v0.10.0, which can't take another holder's copy: Holder1
/// keeps the only one rather than ask it (#442). Newer, it gets the copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_copies_nothing_to_an_older_holder() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h2 = Device::start("Holder2").await;
    (h2.core.inner.older).store(true, std::sync::atomic::Ordering::SeqCst);
    pair(&mut a, &h2).await;
    make_mine(&a, &h2).await;
    let (a_id, h1_id, h2_id) = (a.id(), h1.id(), h2.id());
    h1.until(|core| contact_of(core, &h2_id).is_some_and(|c| c.online && c.protocol == 0))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    send_held(&mut a, &r_id, "older.txt", b"kept once").await;
    a.core.shutdown().await;

    // Holding now, still at level 0.
    holds(&h2, true, false);
    h1.until(|core| contact_of(core, &h2_id).is_some_and(|c| c.holds && c.protocol == 0))
        .await;
    quiet_for(COPY_QUIET).await;
    assert!(holds_one(&h1.core, &a_id, &[]), "the only copy");
    assert!(h2.core.inner.held.list().is_empty(), "never asked");

    (h2.core.inner.older).store(false, std::sync::atomic::Ordering::SeqCst);
    holds(&h2, true, true);
    h2.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// Cancelled once the copy is made, before the sender heard of it, both
/// copies go: the first holder passes the cancel on.
#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_send_a_holder_copied_deletes_both_copies() {
    let (mut a, holders, r) = first_holder_only(&["Holder1", "Holder2"]).await;
    let [h1, h2] = <[Device; 2]>::try_from(holders).ok().unwrap();
    let (a_id, r_id, h1_id, h2_id) = (a.id(), r.id(), h1.id(), h2.id());
    let entry = send_held(&mut a, &r_id, "gone.txt", b"cancelled").await;
    a.core.shutdown().await;
    let h2 = h2.restart().await;
    h2.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    h1.until(|core| holds_one(core, &a_id, &[&h2_id])).await;
    // The sender never hears of the copy, so only the first holder can tell it.
    let OutboxState::Held { root, .. } = &entry.state else {
        unreachable!()
    };
    assert!(h1.core.inner.held.take_copy_notice(root, &r_id.0));

    let a = a.restart().await;
    let only_h1 = |core: &Core| {
        core.outbox().iter().any(|e| {
            e.id == entry.id
                && matches!(&e.state, OutboxState::Held { copies, .. } if copies.is_empty())
        })
    };
    assert!(only_h1(&a.core), "the sender doesn't list the copy");
    a.core.cancel_outbox(&entry.id).unwrap();
    for h in [&h1, &h2] {
        h.until(|core| core.inner.held.list().is_empty()).await;
    }
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
    drop(r);
}

/// A contact's desktop keeps a contact's send to itself: it never copies it
/// to its owner's other holder, and never takes a copy from another holder.
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_desktop_neither_makes_nor_takes_a_copy() {
    let (mut a, mut c) = paired().await;
    holds(&c, false, true);
    let c_id = c.id();
    a.until(|core| contact_of(core, &c_id).is_some_and(|x| x.holds_for_contacts))
        .await;
    // Bravo's own holder, which Alpha doesn't know.
    let d = own_holder(&mut c, "Delta").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    send_held(&mut a, &r_id, "theirs.txt", b"a contact's").await;
    quiet_for(COPY_QUIET).await;
    assert!(holds_one(&c.core, &a.id(), &[]), "the only copy");
    assert!(d.core.inner.held.list().is_empty(), "never copied");

    // Alpha shares Bravo with its holder and introduces the holder to Bravo.
    // Wait for that connection instead of racing it with a second pairing.
    let h = own_holder(&mut a, "Holder").await;
    let h_id = h.id();
    h.until(|core| {
        contact_of(core, &c_id).is_some_and(|c| c.online && c.kind == ContactKind::Person)
    })
    .await;
    c.until(|core| {
        contact_of(core, &h_id).is_some_and(|c| c.online && c.kind == ContactKind::Person)
    })
    .await;
    let mine = send_held(&mut a, &r_id, "mine.txt", b"mine").await;
    let OutboxState::Held { root, .. } = &mine.state else {
        unreachable!()
    };
    let held = h.core.inner.held.list();
    let held = held.iter().find(|s| s.id == *root).unwrap();
    let to = net::parse_id(&c_id.0).unwrap();
    let answer = h.core.inner.copy_to_holder(held, to).await;
    assert!(
        matches!(answer, Ok(crate::transfer::HandOff::Refused)),
        "{answer:?}"
    );
    assert_eq!(c.core.inner.held.list().len(), 1, "no copy taken");
    for d in [a, c, d, h] {
        d.core.shutdown().await;
    }
}

/// A held send's History row is recorded before its entry leaves the Outbox,
/// so the Send screen never sees it gone with its end unknown.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_end_reaches_history_before_the_entry_leaves() {
    let mut a = Device::start("Alpha").await;
    let h = own_holder(&mut a, "Holder").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let entry = send_held(&mut a, &r_id, "late.txt", b"late").await;
    let mut events = a.core.subscribe();
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);

    let row = TransferId(entry.id.0.clone());
    let mut recorded = false;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap() {
                CoreEvent::History(rows) if rows.iter().any(|h| h.id == row) => recorded = true,
                CoreEvent::Outbox(entries) if entries.iter().all(|e| e.id != entry.id) => {
                    assert!(recorded, "the entry left before its History row");
                    return;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("the held send ends");
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The holder's "Done" is lost after it pulled the send: the retry hands it the
/// same sealed send, which it already has, so it is held and delivered once.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_done_reply_still_holds_and_delivers_once() {
    let mut a = Device::start("Alpha").await;
    let h = own_holder(&mut a, "Holder").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    use std::sync::atomic::Ordering::SeqCst;
    let hi = &h.core.inner;
    hi.lose_hold_done.store(true, SeqCst);
    // The retry's pull fails too: the whole copy from the first try stays (#438).
    hi.fail_hold_retry.store(true, SeqCst);
    let body = b"done got lost";
    let sent = a.core.send(
        vec![a.file("lost.txt", body)],
        vec![Recipient::Contact { id: r_id.clone() }],
    );
    sent.await.unwrap();
    h.until(|core| core.inner.held.list().len() == 1 && !hi.lose_hold_done.load(SeqCst))
        .await;
    let first = hi.held.list();
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    assert!(!hi.fail_hold_retry.load(SeqCst), "the failed retry ran");
    assert_eq!(hi.held.list(), first, "dropped and held again");
    // A lagged UI catches up on held sends too.
    assert!(h.core.snapshot().contains(&CoreEvent::Held(first)));

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("lost.txt"), body);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(received(&r), 1, "delivered twice");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The holder kept the send, its "Done" got lost, and then the send was
/// cancelled: the holder hears it and never delivers it (#726).
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_reaches_a_copy_whose_done_was_lost() {
    let (a, h, r) = holder_and_offline_contact().await;
    let hi = &h.core.inner;
    use std::sync::atomic::Ordering::SeqCst;
    hi.lose_hold_done.store(true, SeqCst);
    let sent = a.core.send(
        vec![a.file("lost.txt", b"changed my mind")],
        vec![Recipient::Contact { id: r.id() }],
    );
    sent.await.unwrap();
    h.until(|_| !hi.lose_hold_done.load(SeqCst)).await;
    assert_eq!(hi.held.list().len(), 1);
    // No second try tells the sender that it is held.
    holds(&h, false, false);
    let queued = |core: &Core| core.outbox()[0].state == OutboxState::Queued;
    a.until(queued).await;

    let a = a.restart().await;
    a.core.cancel_outbox(&a.core.outbox()[0].id).unwrap();
    assert_eq!(held_ended(&a, &r.id()).await, TransferOutcome::Cancelled);
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder that is off for good never says what became of a send. Removing it
/// takes the send back, and it hears so if it does return (#726).
async fn removing_takes_back(mine: bool, remove: impl FnOnce(&Core, &ContactId)) {
    let (mut a, h) = paired().await;
    // Mine, it holds for My devices only, or as a person it would be handed it again.
    holds(&h, true, !mine);
    if mine {
        make_mine(&a, &h).await;
    }
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds || c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let entry = send_held(&mut a, &r_id, "one.txt", b"1").await;
    h.core.shutdown().await;
    seen_offline(&a, &h_id).await;

    remove(&a.core, &h_id);
    back_in_queue(&a, &entry).await;
    let waiting = a.core.outbox().remove(0);
    assert_eq!(waiting.state, OutboxState::Queued);
    assert!(waiting.note.is_some());

    let h = h.restart().await;
    a.core.inner.tell_cancels();
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_my_holder_takes_back_what_it_held() {
    removing_takes_back(true, |core, h| {
        core.set_contact_kind(h, ContactKind::Person).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forgetting_a_contact_takes_back_what_they_held() {
    removing_takes_back(false, |core, h| core.forget_contact(h).unwrap()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_a_contact_takes_back_what_they_held() {
    removing_takes_back(false, |core, h| core.set_contact_blocked(h, true).unwrap()).await;
}

/// A peer that takes a fetch's request and then sends nothing, while QUIC
/// keeps the connection open, fails the fetch once it stalls (#483).
#[tokio::test(flavor = "multi_thread")]
async fn a_fetch_from_a_silent_peer_times_out() {
    let a = Device::start("Alpha").await;
    let fake = raw_endpoint(vec![iroh_blobs::ALPN.to_vec()]).await;
    let listener = fake.clone();
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            tokio::spawn(async move {
                let conn = incoming.await.unwrap();
                while let Ok(_streams) = conn.accept_bi().await {
                    std::future::pending::<()>().await;
                }
            });
        }
    });
    let inner = &a.core.inner;
    let conn = inner
        .node
        .endpoint
        .connect(fake.addr(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let root = iroh_blobs::Hash::new(b"never sent");
    let fetch = inner.fetch_files(inner.node.blobs.inbox(), &conn, root);
    // Tests stall after 5 s.
    let ended = tokio::time::timeout(Duration::from_secs(20), fetch).await;
    let error = ended.expect("it hung on").unwrap_err();
    assert!(error.to_string().contains("stopped sending"), "{error}");
    a.core.shutdown().await;
}

/// Receives under way hold their room: two can't each count the same free
/// space, and it is free again once one ends (#483).
#[tokio::test(flavor = "multi_thread")]
async fn receives_together_hold_their_room() {
    let a = Device::start("Alpha").await;
    let inner = &a.core.inner;
    let sink = ReceiveSink::Directory {
        path: a.data_dir().to_string_lossy().into_owned(),
    };
    let free = transfer::free_space(a.data_dir()).expect("a disk with free space");
    let most = free / 10 * 6;
    let first = inner.check_room(&sink, most, most, false).unwrap();
    assert!(inner.check_room(&sink, most, most, false).is_err());
    drop(first);
    drop(inner.check_room(&sink, most, most, false).unwrap());
    a.core.shutdown().await;
}

/// Tests say every disk has `bytes` free.
fn disk_has(a: &Device, bytes: u64) {
    *a.core.inner.transfers.free.lock().unwrap() = Some(bytes);
}

/// Whether a receive of `bytes` more into the Download folder has room.
fn has_room(a: &Device, bytes: u64) -> bool {
    let sink = ReceiveSink::DownloadDir;
    a.core.inner.check_room(&sink, bytes, bytes, false).is_ok()
}

const M: u64 = MIB as u64;

/// What landed has left the disk's free space already, so only what is still
/// to come counts against the next receive; a cancel gives that back too (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_receive_holds_room_only_for_what_is_still_to_come() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    stop_writes_after(&a, 6 * M, true);
    let item = b.big_file("big.bin", 8);
    b.core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    a.until(|_| part_len(&a, "big.bin") >= Some(5 * M)).await;

    disk_has(&a, 4 * M);
    assert!(has_room(&a, M), "2 MiB to come and 1 more fit in 4");
    assert!(!has_room(&a, 3 * M), "2 MiB to come and 3 more don't");
    a.core.cancel_transfer(&got).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    assert!(has_room(&a, 3 * M), "a cancelled receive holds nothing");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Two sends that each fit but not together: the second fails with the sizes
/// and leaves nothing, and goes through once the first let go (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_second_receive_that_no_longer_fits_is_refused_until_the_first_ends() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    disk_has(&a, 12 * M);
    stop_writes_after(&a, 0, true);
    let to = Recipient::Contact { id: a.id() };
    let first = b.big_file("first.bin", 8);
    b.core.send_one(vec![first], to.clone()).await.unwrap();
    let first = a.incoming().await;
    a.until(|_| a.platform.sink_stop.lock().unwrap().is_none())
        .await;

    let item = b.big_file("second.bin", 7);
    let sent = b.core.send_one(vec![item.clone()], to).await.unwrap();
    let second = a.incoming().await;
    let TransferOutcome::Failed { error } = a.finished(&second).await else {
        panic!("both were let in");
    };
    assert!(matches!(error, CoreError::Storage { .. }), "{error:?}");
    assert!(error.to_string().contains("not enough free space"));
    assert_eq!(part_len(&a, "second.bin"), None, "nothing was started");
    b.finished(&sent).await;

    a.core.cancel_transfer(&first).unwrap();
    a.finished(&first).await;
    b.core.resend(&sent, None).await.unwrap();
    let again = a.incoming().await;
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("second.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A cut-off file carries on when the disk has room for the rest, though not
/// for the whole file again (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_receive_needs_room_only_for_the_rest() {
    let (a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let item = b.big_file("resume.bin", 8);
    let (mut a, sent) = cut_off_restart(a, &mut b, vec![item.clone()]).await;
    let held = part_len(&a, "resume.bin").unwrap();
    assert!(held >= 2 * M, "{held}");

    disk_has(&a, 7 * M);
    b.core.resend(&sent, None).await.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("resume.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A file that takes the name while a receive runs was never asked about: it
/// stays, and the received one is numbered (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_appears_during_a_receive_is_not_replaced() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    *a.platform.appears.lock().unwrap() = Some("photo.jpg".into());
    let item = b.big_file("photo.jpg", 3);
    b.core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("photo.jpg"), b"not from a peer");
    assert!(a.downloaded_matches("photo (1).jpg", &item));
    assert_eq!(part_len(&a, "photo.jpg"), None);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A replacement cut off midway leaves the old file as it was, and the retry
/// still replaces it when told to (#594).
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_replacement_leaves_the_old_file() {
    let (mut a, mut b) = paired().await;
    save_to_tree(&a, "content://tree/Waft");
    std::fs::write(a.downloads_dir().join("photo.jpg"), b"old").unwrap();
    stop_writes_after(&a, 2 * M, false);
    let item = b.big_file("photo.jpg", 4);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == sent => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(
            Offer {
                ticket: url.clone(),
            },
            ReceiveSink::DownloadDir,
        )
        .await
        .unwrap();
    let conflict = a.conflict().await.transfer;
    assert_eq!(conflict, got);
    a.core.resolve_conflict(&got, true).unwrap();
    let ended = a.finished(&got).await;
    assert!(
        matches!(
            &ended,
            TransferOutcome::Failed {
                error: CoreError::Storage { .. }
            }
        ),
        "{ended:?}"
    );
    assert_eq!(a.downloaded("photo.jpg"), b"old");

    let again = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let conflict = a.conflict().await.transfer;
    assert_eq!(conflict, again);
    a.core.resolve_conflict(&again, true).unwrap();
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("photo.jpg", &item));
    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Blocking the sender while its offer waits takes the question away; a late
/// tap on Accept (an old notification) is refused and nothing is saved (#594).
#[tokio::test(flavor = "multi_thread")]
async fn blocking_takes_back_a_waiting_offer_and_a_late_accept_saves_nothing() {
    let (mut a, mut b) = paired().await;
    let sent = b
        .core
        .send_one(
            vec![b.file("photo.jpg", b"x")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    a.core.set_contact_blocked(&b.id(), true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Cancelled);
    assert!(a.core.questions().offers.is_empty());
    assert!(a.core.respond_to_offer(&offer.id, true).is_err());
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read_dir(a.downloads_dir()).unwrap().count(), 0);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A folder of many small and empty files arrives whole on both kinds of
/// folder and leaves no part, partial download or held room (#594).
#[tokio::test(flavor = "multi_thread")]
async fn many_small_and_empty_files_arrive_and_leave_nothing_behind() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    for tree in [false, true] {
        let name = if tree { "tree" } else { "folder" };
        if tree {
            save_to_tree(&a, "content://tree/Waft");
        }
        let items = (0..300)
            .map(|n| b.file(&format!("{name} {n}.txt"), "x".repeat(n % 3).as_bytes()))
            .collect();
        b.core
            .send_one(items, Recipient::Contact { id: a.id() })
            .await
            .unwrap();
        let got = a.incoming().await;
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        for n in 0..300 {
            let saved = a.downloaded(&format!("{name} {n}.txt"));
            assert_eq!(saved, "x".repeat(n % 3).as_bytes());
        }
    }
    let left = std::fs::read_dir(a.downloads_dir()).unwrap().count();
    assert_eq!(left, 600, "no parts");
    assert!(a.core.inner.node.blobs.partials().await.is_empty());
    disk_has(&a, 100);
    assert!(has_room(&a, 100), "no room is held");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Parts a crash left are swept at start from every folder receives save to,
/// not only the Download folder (#594).
#[tokio::test(flavor = "multi_thread")]
async fn old_parts_are_swept_from_a_contacts_folder_at_start() {
    let (a, b) = paired().await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_string_lossy().into_owned();
    (a.core.set_contact_save_dir(&b.id(), Some(folder))).unwrap();
    let part = dir.path().join(".a.jpg.0011223344556677.waft-part");
    let old = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    let file = std::fs::File::create(&part).unwrap();
    file.set_modified(old).unwrap();
    drop(file);
    let a = a.restart().await;
    a.until(|_| !part.exists()).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A contact's desktop keeps the only copy, even when another would take one.
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_desktop_keeps_one_copy_only() {
    let (mut a, h1) = paired().await;
    let h2 = Device::start("Charlie").await;
    pair(&mut a, &h2).await;
    for h in [&h1, &h2] {
        holds(h, false, true);
        let id = h.id();
        a.until(|core| contact_of(core, &id).is_some_and(|c| c.holds_for_contacts))
            .await;
    }
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let entry = send_held(&mut a, &r_id, "once.txt", b"one copy").await;
    assert!(matches!(&entry.state, OutboxState::Held { copies, .. } if copies.is_empty()));
    let held = h1.core.inner.held.list().len() + h2.core.inner.held.list().len();
    assert_eq!(held, 1);
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
}

/// Held sends move to another folder: copied whole, used after the restart,
/// and the old store deleted (#178).
#[tokio::test(flavor = "multi_thread")]
async fn held_sends_move_to_another_folder() {
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    send_held(&mut a, &r_id, "moved.txt", b"kept elsewhere").await;
    let before = h.core.holding().await.items;
    assert_eq!(before.len(), 1);

    let folder = h.data_dir().join("elsewhere");
    let moved = h
        .core
        .move_held_dir(Some(folder.to_string_lossy().into_owned()));
    assert!(moved.await.unwrap());
    let h = h.restart().await;
    // The folder in use already: nothing moves, so the shell doesn't restart.
    let again = h
        .core
        .move_held_dir(Some(folder.to_string_lossy().into_owned()));
    assert!(!again.await.unwrap());
    let inner = &h.core.inner;
    let dir = folder.join(crate::blobs::HELD_STORE);
    assert_eq!(inner.node.blobs.held_dir(), Some(dir.as_path()));
    let (files, sizes) = inner.held.files(&before[0].id, &r_id.0).unwrap();
    assert!(files.starts_with(&dir));
    assert_eq!(sizes, [before[0].size]);
    assert_eq!(files.join("0").metadata().unwrap().len(), before[0].size);
    assert_eq!(h.core.holding().await.items, before);
    assert!(
        !h.data_dir().join("blobs").exists(),
        "the old store is gone"
    );
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// A held-sends folder that isn't there pauses holding, not the app, and
/// keeps what is held (#178).
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_held_folder_pauses_holding() {
    let mut a = Device::start("Alpha").await;
    let h = own_holder(&mut a, "Holder").await;
    let gone = h.data_dir().join("unplugged");
    h.core
        .inner
        .settings
        .set_held_dir(Some(gone.to_string_lossy().into_owned()))
        .unwrap();
    let h = h.restart().await;
    assert!(h.core.holding().await.folder_missing);
    assert!(!gone.exists(), "a missing folder is never recreated");
    assert!(!h.core.inner.profile().holds_mine);
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// A full second holder is skipped: one copy, and no "full" note.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_second_holder_just_skips() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h2 = own_holder(&mut a, "Holder2").await;
    for h in [&h1, &h2] {
        let limit = h.core.settings().hold_limit_bytes;
        // One holder fills up; which one is tried first doesn't matter here.
        if h.id() == h2.id() {
            h.core
                .inner
                .held
                .admit(
                    "filler".into(),
                    "x".into(),
                    "y".into(),
                    limit - crate::held::OVERHEAD,
                    HeldFor::MyDevices,
                    7,
                    limit,
                    None,
                    Vec::new(),
                )
                .unwrap();
        }
    }
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let entry = send_held(&mut a, &r_id, "skip.txt", b"one").await;
    let OutboxState::Held { holder, copies, .. } = &entry.state else {
        unreachable!()
    };
    assert_eq!(holder, &h1.id());
    assert!(copies.is_empty());
    assert_eq!(entry.note, None);
    assert_eq!(h2.core.inner.held.list().len(), 1, "nothing evicted");
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
}

/// Bravo's phone (off) and laptop (off, trusts Alpha), and Bravo's desktop
/// that holds; Alpha knows the phone and the laptop.
async fn phone_laptop_and_holder() -> (Device, Device, Device, Device) {
    // Bravo's phone and laptop, and Bravo's desktop that holds.
    let mut phone = Device::start("Phone").await;
    let h = Device::start("Desk").await;
    pair(&mut phone, &h).await;
    holds(&h, true, false);
    make_mine(&phone, &h).await;
    let laptop = Device::start("Laptop").await;
    pair(&mut phone, &laptop).await;
    make_mine(&phone, &laptop).await;
    let laptop_id = laptop.id();
    h.until(|core| kind_of(core, &laptop_id) == Some(ContactKind::MyDevice))
        .await;
    // Alpha knows the phone and the laptop. Both must have shared their devices
    // before they go off, or the laptop isn't the phone's to Alpha (#347).
    let mut a = Device::start("Alpha").await;
    pair(&mut phone, &a).await;
    pair(&mut a, &laptop).await;
    let (a_id, phone_id, h_id) = (a.id(), phone.id(), h.id());
    a.until(|core| {
        contact_of(core, &phone_id).is_some_and(|c| {
            let devices = core.inner.person_devices(&c);
            devices.iter().any(|d| d.id == h_id && d.holds)
                && devices.iter().any(|d| d.id == laptop_id)
        })
    })
    .await;
    // Accepted on the laptop, still asked: the send was for another device.
    laptop.accept_from(&a_id);
    laptop.core.shutdown().await;
    phone.core.shutdown().await;
    seen_offline(&a, &phone_id).await;
    seen_offline(&h, &laptop_id).await;

    (a, phone, h, laptop)
}

/// A holder that is one of the recipient's own devices can't sign the
/// receipt itself: only the device that got the send can (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_recipients_own_holder_cannot_sign_its_receipt() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let (a_id, phone_id) = (a.id(), phone.id());
    let entry = send_held(&mut a, &phone_id, "own.txt", b"not by the desk").await;
    let OutboxState::Held { root, .. } = entry.state.clone() else {
        unreachable!()
    };
    let me = h.core.inner.node.endpoint.secret_key();
    let said = crate::holding::x_hold::HoldRequest::Ended {
        root: root.clone(),
        for_device: phone_id.0.clone(),
        outcome: crate::held::HeldOutcome::Delivered,
        receipt: Some(crate::held::Receipt::sign(me, &root, &phone_id.0)),
        outdated: false,
    };
    let alpha = crate::net::parse_id(&a_id.0).unwrap();
    let reply = h.core.inner.call_hold(alpha, &said).await.unwrap();
    assert!(
        matches!(reply, crate::holding::x_hold::HoldReply::Done),
        "{reply:?}"
    );
    back_in_queue(&a, &entry).await;
    for d in [a, phone, h, laptop] {
        d.core.shutdown().await;
    }
}

/// A send held for my phone is offered to my laptop when the laptop comes on
/// first; taken there, the phone doesn't get it again.
#[tokio::test(flavor = "multi_thread")]
async fn another_of_my_devices_can_take_a_held_send() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let phone_id = phone.id();
    send_held(&mut a, &phone_id, "either.txt", b"wherever you are").await;
    // Renamed since it joined the group: the offer names it as it is now.
    let rename = |c: &mut Contact| c.name = "Pocket".into();
    laptop
        .core
        .inner
        .contacts
        .update(&phone_id, rename)
        .unwrap();
    let mut laptop = laptop.restart().await;
    let offer = laptop.offered().await;
    assert_eq!(offer.instead_of.as_deref(), Some("Pocket"));
    assert_eq!(offer.sender.as_ref().unwrap().name, "Alpha");
    laptop.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(laptop.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(laptop.downloaded("either.txt"), b"wherever you are");
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&a, &phone_id).await, TransferOutcome::Completed);

    let phone = phone.restart().await;
    // The holder sees the phone back with nothing left to offer it.
    h.until(|core| contact_of(core, &phone_id).is_some_and(|c| c.online))
        .await;
    for d in [&a, &h, &phone] {
        d.until(|core| !core.busy()).await;
    }
    assert_eq!(received(&phone), 0, "delivered twice");
    for d in [a, h, laptop, phone] {
        d.core.shutdown().await;
    }
}

/// Not a check: CI's iOS job runs it beside the Simulator, which shares the
/// Mac's network, to send the app a real file (docs/ios.md). It writes a
/// `waft://receive#` link to `$WAFT_CI_LINK` and serves it for ten minutes.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "CI's iOS job runs it"]
async fn ci_serves_a_link_to_the_simulator() {
    let Ok(out) = std::env::var("WAFT_CI_LINK") else {
        return;
    };
    let mut mac = Device::start("CI Mac").await;
    // Several seconds at the Simulator's 2 to 6 MB/s: it starts in the
    // foreground and ends within iOS's ~30 s of background time.
    let file = mac.file("waft-ci.bin", &vec![7; 40 << 20]);
    mac.core
        .send_one(vec![file], Recipient::Link)
        .await
        .unwrap();
    let url = mac
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let (_, ticket) = url.rsplit_once("receive#").unwrap();
    std::fs::write(out, format!("waft://receive#{ticket}")).unwrap();
    pause(Duration::from_secs(600)).await;
}

/// The laptop's prompt for a send held for my phone; nobody answers it.
async fn take_it_here_waiting(laptop: Device) -> (Device, IncomingOffer) {
    let mut laptop = laptop.restart().await;
    let offer = laptop.offered().await;
    assert_eq!(offer.instead_of.as_deref(), Some("Phone"));
    (laptop, offer)
}

/// The phone, back while the laptop's "Take it here instead?" waits, is
/// offered the send within seconds, and the laptop's prompt goes (#164).
#[tokio::test(flavor = "multi_thread")]
async fn the_device_a_held_send_is_for_is_offered_it_as_soon_as_it_is_back() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let phone_id = phone.id();
    send_held(&mut a, &phone_id, "back.txt", b"for the phone").await;
    let (laptop, offer) = take_it_here_waiting(laptop).await;
    let mut phone = phone.restart().await;
    h.until(|core| contact_of(core, &phone_id).is_some_and(|c| c.online))
        .await;
    let to_phone = tokio::time::timeout(Duration::from_secs(3), phone.offered())
        .await
        .expect("the phone is offered it at once");
    assert_eq!(to_phone.instead_of, None);
    laptop
        .until(|core| core.questions().offers.iter().all(|o| o.id != offer.id))
        .await;
    for d in [a, h, laptop, phone] {
        d.core.shutdown().await;
    }
}

/// The phone, back but busy taking the send from another holder, isn't routed
/// around: the laptop isn't asked again, a late "Take it here" hears the offer
/// was withdrawn, and the phone gets the send once it's free (#164).
#[tokio::test(flavor = "multi_thread")]
async fn a_busy_target_is_waited_for_not_routed_around() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let phone_id = phone.id();
    send_held(&mut a, &phone_id, "busy.txt", b"wait for the phone").await;
    let root = h.core.inner.held.list()[0].id.clone();
    let (mut laptop, offer) = take_it_here_waiting(laptop).await;
    let mut phone = phone.restart().await;
    // As if another holder's offer of the same send were under way there.
    let receives = &phone.core.inner.held_receives;
    let busy = receives.begin(&root, &phone_id.0, true).ok().unwrap();
    laptop
        .until(|core| core.questions().offers.iter().all(|o| o.id != offer.id))
        .await;
    let late = laptop.core.respond_to_offer(&offer.id, true).unwrap_err();
    assert!(late.to_string().contains("taken or withdrawn"), "{late}");
    let again = tokio::time::timeout(Duration::from_secs(4), laptop.offered()).await;
    assert!(again.is_err(), "the laptop was asked again: {again:?}");
    drop(busy);
    let to_phone = phone.offered().await;
    phone.core.respond_to_offer(&to_phone.id, true).unwrap();
    assert_eq!(
        phone.finished(&to_phone.id).await,
        TransferOutcome::Completed
    );
    assert_eq!(phone.downloaded("busy.txt"), b"wait for the phone");
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(received(&laptop), 0, "delivered twice");
    for d in [a, h, laptop, phone] {
        d.core.shutdown().await;
    }
}

/// Delivered by another holder, the laptop's prompt goes, and a late "Take it
/// here" hears it was already delivered (#164).
#[tokio::test(flavor = "multi_thread")]
async fn a_take_it_here_prompt_goes_once_delivered_elsewhere() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let phone_id = phone.id();
    send_held(&mut a, &phone_id, "gone.txt", b"taken elsewhere").await;
    let (laptop, offer) = take_it_here_waiting(laptop).await;
    // What hearing "delivered" from the other holder does (decision 9).
    let [held] = &h.core.inner.held.list()[..] else {
        panic!("one held send")
    };
    h.core
        .inner
        .held
        .end(held::Which::For(&held.id, &held.for_device), None)
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(3),
        laptop.until(|core| core.questions().offers.iter().all(|o| o.id != offer.id)),
    )
    .await
    .expect("the prompt is withdrawn");
    let late = laptop.core.respond_to_offer(&offer.id, true).unwrap_err();
    assert!(late.to_string().contains("Already delivered"), "{late}");
    // Accepting into a folder hears the same, not "offer not found" (#356).
    let into = laptop
        .core
        .accept_offer_into(&offer.id, "C:/anywhere".into())
        .unwrap_err();
    assert_eq!(into.to_string(), late.to_string());
    for d in [a, h, laptop, phone] {
        d.core.shutdown().await;
    }
}

/// A holder that takes the connection but never answers the hold request
/// doesn't hold the send up: the sender moves on within seconds (#164).
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_that_never_answers_is_given_up_on_quickly() {
    let a = Device::start("Alpha").await;
    let r = raw_endpoint(vec![]).await;
    let fake = raw_endpoint(vec![peerdrop::v2::ALPN.to_vec()]).await;
    let listener = fake.clone();
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            tokio::spawn(async move {
                let conn = incoming.await.unwrap();
                while let Ok((_send, _recv)) = conn.accept_bi().await {
                    std::future::pending::<()>().await;
                }
            });
        }
    });
    let inner = a.core.inner.clone();
    // Teaches `a` the fake's address, as mDNS would.
    let known = inner
        .node
        .endpoint
        .connect(fake.addr(), peerdrop::v2::ALPN)
        .await
        .unwrap();
    let content = inner.import(&[a.file("h.txt", b"x")]).await.unwrap();
    let content = inner.seal_content(&content, &[r.id()]).await.unwrap();
    let asked = tokio::time::timeout(
        Duration::from_secs(20),
        inner.hand_off(
            fake.id(),
            &content,
            r.id(),
            crate::transfer::HoldAsk::default(),
            |_| {},
        ),
    )
    .await
    .expect("given up on within seconds");
    assert!(asked.is_err(), "{asked:?}");
    drop(known);
    fake.close().await;
    r.close().await;
    a.core.shutdown().await;
}

/// What `a` has received, by name, from History.
fn received_names(a: &Device) -> Vec<String> {
    let mut names: Vec<String> = a
        .core
        .history()
        .into_iter()
        .filter(|h| h.direction == Direction::Receive)
        .flat_map(|h| h.items.into_iter().map(|i| i.name))
        .collect();
    names.sort();
    names
}

/// `b` watches a new folder for `to`, and gives the watcher time to see what
/// is already in it.
async fn drop_folder(b: &Device, to: &ContactId) -> PathBuf {
    let dir = b.data_dir().join("Scans");
    std::fs::create_dir_all(&dir).unwrap();
    let folder = b
        .core
        .add_drop_folder(to, dir.to_string_lossy().into_owned())
        .unwrap();
    // Watching once its starting record is kept: files saved from now on go.
    b.until(|core| core.inner.drop_folders.sent(&folder.id).is_some())
        .await;
    assert_eq!(b.core.drop_folders(), vec![folder]);
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_sends_each_settled_file_once_and_survives_a_restart() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = b.data_dir().join("Scans");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("already.txt"), b"there before").unwrap();
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("scan.txt"), b"saved into the folder").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("scan.txt"), b"saved into the folder");

    // A slow, chunked write: nothing goes until it stops growing, even after
    // a stall long enough to settle (a busy disk), while it waits to go (#392).
    let mut slow = std::fs::File::create(dir.join("slow.bin")).unwrap();
    for chunk in 0..6 {
        std::io::Write::write_all(&mut slow, &[7u8; 1000]).unwrap();
        slow.sync_all().unwrap();
        let stall = if chunk == 0 { 1200 } else { 300 };
        pause(Duration::from_millis(stall)).await;
    }
    drop(slow);
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("slow.bin"), vec![7u8; 6000]);

    // Still watched after a restart.
    let b = b.restart().await;
    assert_eq!(b.core.drop_folders().len(), 1);
    // Written before or after the watcher's first look, it is new to the kept record.
    std::fs::write(dir.join("after.txt"), b"after the restart").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("after.txt"), b"after the restart");

    // Each once; the file already there isn't sent.
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(received_names(&a), ["after.txt", "scan.txt", "slow.bin"]);

    // Removed: later files stay put.
    let id = b.core.drop_folders()[0].id.clone();
    b.core.remove_drop_folder(&id).unwrap();
    assert!(b.core.drop_folders().is_empty());
    std::fs::write(dir.join("unsent.txt"), b"not watched").unwrap();
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(received_names(&a).len(), 3);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_catches_up_after_a_restart_and_never_sends_twice() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;
    std::fs::write(dir.join("sent.txt"), b"first").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);

    // Saved while Waft is closed: it goes on the next start, and the file
    // already sent doesn't go again.
    let Device {
        core,
        platform,
        storage,
        ..
    } = b;
    core.shutdown().await;
    drop(core);
    std::fs::write(dir.join("while-closed.txt"), b"saved while closed").unwrap();
    let b = Device::open(platform, storage).await;
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("while-closed.txt"), b"saved while closed");

    // Edited: the new version goes, once, beside the old one (PeerDrop
    // numbers a name that is taken).
    std::fs::write(dir.join("sent.txt"), b"second version").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("sent (2).txt"), b"second version");

    // Renamed: the receiver has its bytes, so they don't go again.
    std::fs::rename(dir.join("while-closed.txt"), dir.join("renamed.txt")).unwrap();
    // Rescans with nothing new send nothing.
    quiet_for(Duration::from_secs(3)).await;
    assert_eq!(
        received_names(&a),
        ["sent.txt", "sent.txt", "while-closed.txt"]
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_file_whose_send_fails_goes_on_a_later_scan() {
    let (mut a, b) = paired().await;
    let a_id = a.id();
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a_id).await;

    // Blocked on the sender's side: the send can't start or queue.
    b.core.set_contact_blocked(&a_id, true).unwrap();
    std::fs::write(dir.join("retry.txt"), b"not lost").unwrap();
    quiet_for(Duration::from_secs(3)).await;
    assert!(received_names(&a).is_empty());
    assert!(b.core.outbox().is_empty());

    // Not recorded as sent, so it goes once sending works again.
    b.core.set_contact_blocked(&a_id, false).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("retry.txt"), b"not lost");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_file_reaches_an_offline_contact_through_the_outbox() {
    let (mut a, b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    let dir = drop_folder(&b, &a_id).await;

    a.core.set_contact_blocked(&b_id, true).unwrap();
    seen_offline(&b, &a_id).await;
    std::fs::write(dir.join("later.txt"), b"queued").unwrap();
    b.until(|core| core.outbox().len() == 1).await;
    // Its offer will name the folder, so an accepted one stays unasked.
    assert_eq!(
        b.core.outbox()[0].drop_folder,
        Some(b.core.drop_folders()[0].id.clone())
    );

    a.core.set_contact_blocked(&b_id, false).unwrap();
    a.accept_from(&b_id);
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("later.txt"), b"queued");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsent_drop_folder_file_never_leaves_and_goes_once_edited() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("oops.txt"), b"wrong file").unwrap();
    b.until(|core| !core.drop_folder_pending().is_empty()).await;
    let pending = b.core.drop_folder_pending();
    assert_eq!(pending[0].name, "oops.txt");
    assert_eq!(pending[0].folder, b.core.drop_folders()[0].id);
    b.core
        .unsend_drop_file(&pending[0].folder, &pending[0].path)
        .unwrap();
    assert!(b.core.drop_folder_pending().is_empty());

    // It never leaves, it stays in the folder, and later scans skip it.
    quiet_for(Duration::from_secs(4)).await;
    assert!(received_names(&a).is_empty());
    assert!(b.core.outbox().is_empty());
    assert_eq!(std::fs::read(dir.join("oops.txt")).unwrap(), b"wrong file");

    // Edited later: the new version goes.
    std::fs::write(dir.join("oops.txt"), b"right file").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("oops.txt"), b"right file");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_drop_folder_sends_nothing_then_the_files_saved_meanwhile_go_once() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;
    let id = b.core.drop_folders()[0].id.clone();

    b.core.set_drop_folder_paused(&id, true).unwrap();
    let folder = &b.core.drop_folders()[0];
    assert!(folder.paused && !folder.declined, "told apart from a no");
    std::fs::write(dir.join("one.txt"), b"one").unwrap();
    std::fs::write(dir.join("two.txt"), b"two").unwrap();
    quiet_for(Duration::from_secs(4)).await;
    assert!(received_names(&a).is_empty());
    assert!(b.core.drop_folder_pending().is_empty());

    b.core.set_drop_folder_paused(&id, false).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    quiet_for(Duration::from_secs(4)).await;
    assert_eq!(received_names(&a), ["one.txt", "two.txt"]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_waiting_when_its_folder_pauses_can_still_be_unsent_after_resuming() {
    let (a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;
    let id = b.core.drop_folders()[0].id.clone();

    std::fs::write(dir.join("oops.txt"), b"wrong file").unwrap();
    b.until(|core| !core.drop_folder_pending().is_empty()).await;
    b.core.set_drop_folder_paused(&id, true).unwrap();
    // Paused for longer than the unsend delay.
    pause(Duration::from_secs(3)).await;

    b.core.set_drop_folder_paused(&id, false).unwrap();
    // Past a watcher tick: its delay starts again, so it hasn't gone yet.
    quiet_for(Duration::from_millis(500)).await;
    let pending = b.core.drop_folder_pending();
    assert_eq!(pending.len(), 1, "still waiting after resume");
    b.core
        .unsend_drop_file(&pending[0].folder, &pending[0].path)
        .unwrap();
    quiet_for(Duration::from_secs(3)).await;
    assert!(received_names(&a).is_empty());

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_drop_folder_without_a_record_still_catches_up_after_restarts() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;

    // As a folder added before records were kept: no record in storage.
    let Device {
        core,
        platform,
        storage,
        ..
    } = b;
    core.shutdown().await;
    drop(core);
    storage.save("drop_folders_sent", "{}").unwrap();
    // The watcher builds a starting record from the empty folder and keeps it.
    let b = Device::open(platform, storage).await;
    let id = b.core.drop_folders()[0].id.clone();
    b.until(|core| core.inner.drop_folders.sent(&id).is_some())
        .await;
    let Device {
        core,
        platform,
        storage,
        ..
    } = b;
    core.shutdown().await;
    drop(core);

    std::fs::write(dir.join("while-closed.txt"), b"saved while closed").unwrap();
    let b = Device::open(platform, storage).await;
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("while-closed.txt"), b"saved while closed");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The next offer this device is asked about.
async fn offered(a: &mut Device) -> IncomingOffer {
    a.wait(|e| match e {
        CoreEvent::IncomingOffer(o) if !o.declined => Some(o.clone()),
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_asks_once_then_its_files_arrive_unasked_where_chosen() {
    let (mut a, b) = paired().await;
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.drop_folder.as_deref(), Some("Scans"));
    let chosen = a.data_dir().join("From B");
    std::fs::create_dir_all(&chosen).unwrap();
    a.core
        .accept_offer_into(&offer.id, chosen.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(chosen.join("one.txt")).unwrap(), b"first");
    let accepted = contact_of(&a.core, &b.id()).unwrap().accepted_drop_folders;
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0].id, b.core.drop_folders()[0].id);
    assert_eq!(accepted[0].name, "Scans");

    // Unasked from now on: nobody answers, and it still completes.
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(chosen.join("two.txt")).unwrap(), b"second");

    // A one-off send from the same contact is still asked.
    let item = b.file("once.txt", b"one-off");
    b.core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.drop_folder, None);
    a.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Declined);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// `a` saves `b`'s files into a new folder of its own; returns it.
fn save_from(a: &Device, b: &Device, name: &str) -> PathBuf {
    let dir = a.data_dir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    a.core
        .set_contact_save_dir(&b.id(), Some(dir.to_string_lossy().into_owned()))
        .unwrap();
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_save_folder_takes_its_files_asked_or_not_and_survives_a_restart() {
    let (mut a, mut b) = paired().await;
    let mine = save_from(&a, &b, "From B");

    // Asked: a yes saves into the contact's folder.
    let item = b.file("asked.txt", b"asked first");
    b.core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = offered(&mut a).await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(
        std::fs::read(mine.join("asked.txt")).unwrap(),
        b"asked first"
    );
    assert!(!a.downloads_dir().join("asked.txt").exists());

    // Accepted from now on: the same folder, after a restart.
    a.accept_from(&b.id());
    let mut a = a.restart().await;
    let saved = contact_of(&a.core, &b.id()).unwrap().save_dir;
    assert_eq!(saved, Some(mine.to_string_lossy().into_owned()));
    let a_id = a.id();
    b.until(|core| core.contacts().iter().any(|c| c.id == a_id && c.online))
        .await;
    let sent = b
        .core
        .send_one(
            vec![b.file("auto.txt", b"unasked")],
            Recipient::Contact { id: a_id.clone() },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(mine.join("auto.txt")).unwrap(), b"unasked");

    // Reset: back to the normal save folder.
    a.core.set_contact_save_dir(&b.id(), None).unwrap();
    b.core
        .send_one(
            vec![b.file("normal.txt", b"downloads")],
            Recipient::Contact { id: a_id },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("normal.txt"), b"downloads");
    assert!(
        a.core
            .set_contact_save_dir(&b.id(), Some(" ".into()))
            .is_err()
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_contact_folder_saves_to_the_normal_one_and_says_so() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let gone = save_from(&a, &b, "Unplugged");
    std::fs::remove_dir(&gone).unwrap();

    b.core
        .send_one(
            vec![b.file("safe.txt", b"not lost")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    let missing = a
        .wait(|e| match e {
            CoreEvent::SaveFolderMissing(m) => Some(m.clone()),
            _ => None,
        })
        .await;
    assert_eq!(missing.contact, b.id());
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("safe.txt"), b"not lost");
    assert!(!gone.exists(), "the missing folder isn't made again");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_accepted_drop_folder_saves_where_chosen_over_the_contacts_folder() {
    let (mut a, mut b) = paired().await;
    let mine = save_from(&a, &b, "From B");
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    let chosen = a.data_dir().join("Scans from B");
    std::fs::create_dir_all(&chosen).unwrap();
    a.core
        .accept_offer_into(&offer.id, chosen.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(chosen.join("two.txt")).unwrap(), b"second");
    assert!(!mine.join("two.txt").exists());

    // A one-off send from the same contact goes to its folder.
    let item = b.file("once.txt", b"one-off");
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = offered(&mut a).await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(mine.join("once.txt")).unwrap(), b"one-off");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn declining_a_drop_folder_pauses_it_and_one_off_sends_still_ask() {
    let (mut a, b) = paired().await;
    let dir = drop_folder(&b, &a.id()).await;
    let id = b.core.drop_folders()[0].id.clone();

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    a.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Declined);
    b.until(|core| core.drop_folders()[0].declined).await;
    assert!(
        contact_of(&a.core, &b.id())
            .unwrap()
            .accepted_drop_folders
            .is_empty()
    );

    // Paused: a file saved now waits, and a one-off send is asked as usual.
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    pause(Duration::from_secs(2)).await;
    let item = b.file("once.txt", b"one-off");
    b.core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.drop_folder, None, "nothing from the paused folder");
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);

    // An entry queued for it waits too, and goes once it is tried again.
    let item = b.file("queued.txt", b"queued");
    (b.core.inner.outbox)
        .enqueue(a.id(), vec![item], Some(id.clone()))
        .unwrap();
    (b.core.inner.events).emit(CoreEvent::Contacts(b.core.contacts()));
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(b.core.outbox()[0].state, OutboxState::Queued);

    // Tried again: what was saved meanwhile goes, and it asks again.
    b.core.resume_drop_folder(&id).unwrap();
    let mut names = Vec::new();
    for _ in 0..2 {
        let offer = offered(&mut a).await;
        assert_eq!(offer.drop_folder.as_deref(), Some("Scans"));
        names.push(offer.items[0].name.clone());
    }
    names.sort();
    assert_eq!(names, ["queued.txt", "two.txt"]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_an_accepted_drop_folder_makes_it_ask_again() {
    let (mut a, b) = paired().await;
    let dir = drop_folder(&b, &a.id()).await;
    let id = b.core.drop_folders()[0].id.clone();

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("one.txt"), b"first");

    a.core.stop_drop_folder(&b.id(), &id).unwrap();
    assert!(a.core.stop_drop_folder(&b.id(), &id).is_err());
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.drop_folder.as_deref(), Some("Scans"));
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);

    // Blocking forgets the yes too.
    a.core.set_contact_blocked(&b.id(), true).unwrap();
    assert!(
        contact_of(&a.core, &b.id())
            .unwrap()
            .accepted_drop_folders
            .is_empty()
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_refused_for_too_many_waiting_offers_stays_active() {
    let (mut a, mut b) = paired().await;
    let dir = drop_folder(&b, &a.id()).await;

    // Two prompts left open fill this sender's place; the third is refused
    // without anyone saying no.
    for name in ["one.txt", "two.txt"] {
        std::fs::write(dir.join(name), name).unwrap();
        offered(&mut a).await;
    }
    std::fs::write(dir.join("three.txt"), b"three").unwrap();
    b.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent {
            change: TransferChange::Finished { outcome },
            ..
        }) => Some(outcome.clone()),
        _ => None,
    })
    .await;
    assert!(!b.core.drop_folders()[0].declined);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Only a person's no pauses a Drop folder (#773).
#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_nobody_answers_stays_active() {
    let (mut a, b) = paired().await;
    answers_within(&a, Duration::from_millis(300));
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Cancelled);
    b.until(|core| core.history().first().map(|h| &h.outcome) == Some(&nobody_answered()))
        .await;
    assert!(!b.core.drop_folders()[0].declined);

    // So the next file is offered, without Try again.
    answers_within(&a, WAIT);
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.items[0].name, "two.txt");
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The holder's offer and ciphertext travel together over PeerDrop (#647).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_send_needs_no_blob_connection() {
    let (a, h, r) = holder_and_offline_contact().await;
    let body = vec![42; 2 * 65536 + 1];
    a.core
        .send(
            vec![a.file("empty.txt", b""), a.file("chunks.bin", &body)],
            vec![Recipient::Contact { id: r.id() }],
        )
        .await
        .unwrap();
    a.until(|core| {
        core.outbox()
            .iter()
            .any(|e| matches!(e.state, OutboxState::Held { .. }))
    })
    .await;

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("empty.txt"), b"");
    assert_eq!(r.downloaded("chunks.bin"), body);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Connections each step opens, summed over both devices. Every new QUIC
/// connection costs a handshake (at least one round trip), so these counts are
/// what `pnpm bench counts` holds to a budget (bench/budgets.json).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "pnpm bench counts runs it"]
async fn bench_counts() {
    let opened = |devices: &[&Device]| -> u64 {
        devices
            .iter()
            .map(|d| {
                d.core
                    .inner
                    .node
                    .endpoint
                    .metrics()
                    .socket
                    .num_conns_opened
                    .get()
            })
            .sum()
    };
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // Nearby asks a device it finds for its name, over one more connection. It
    // finds none where a network blocks mDNS, so it stays out of the count.
    for d in [&a, &b] {
        let node = &d.core.inner.node;
        for mdns in [&node.mdns, &node.peerdrop_mdns] {
            mdns.off.store(true, std::sync::atomic::Ordering::SeqCst);
            mdns.stop();
        }
    }
    pair(&mut a, &b).await;
    // Pairing ends with a shared-devices exchange that `pair` doesn't wait for:
    // let it go quiet, so its activity counts here and not in the send.
    poll_gap(Duration::from_millis(300)).await;
    let pair_conns = opened(&[&a, &b]);

    a.accept_from(&b.id());
    let item = b.file("hello.txt", b"hello");
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    let send_conns = opened(&[&a, &b]) - pair_conns;

    println!(
        "BENCH {}",
        serde_json::json!({
            "counts.pair.connections": pair_conns,
            "counts.send.connections": send_conns,
            "counts.pair.messages": 0u64,
            "counts.send.messages": 0u64,
        })
    );
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A bench size from the environment, or `default`.
fn bench_env(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// A small seeded generator: a soak failure prints its seed, and the same seed
/// runs the same schedule again.
struct Schedule(u64);

impl Schedule {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

/// Soak (#325): Alpha, its own holder Hotel and its Contact Romeo go off, come
/// back and restart in a seeded random order while Alpha keeps sending. The
/// relay is down throughout (`net::relay_mode` names a closed port). Presence
/// settles between steps, but a hand-off or a delivery may still be under way
/// when the next step stops a device. In the end every send has arrived exactly
/// once, and Alpha's row for it is proven: delivered, not on a holder's word.
/// Alpha's daily count has each send that went through its Outbox once. Sizes:
/// SOAK_SEED (325), SOAK_ROUNDS (24; History keeps 500 rows, so at most about
/// 900).
#[tokio::test(flavor = "multi_thread")]
async fn soak_every_send_arrives_once_through_restarts_and_a_holder() {
    const NAMES: [&str; 3] = ["Alpha", "Hotel", "Romeo"];
    let seed = bench_env("SOAK_SEED", 325) as u64;
    let rounds = bench_env("SOAK_ROUNDS", 24);
    let mut schedule = Schedule(seed);

    let (mut a, h, r) = holder_and_offline_contact().await;
    share_counts(&a);
    let ids = [a.id(), h.id(), r.id()];
    // Each send's name, its bytes, and its Transfer if it went direct.
    let mut sent: Vec<(String, Vec<u8>, Option<TransferId>)> = Vec::new();
    // Whatever the schedule does, one send goes through the holder.
    let first = b"held before the schedule starts".to_vec();
    send_held(&mut a, &ids[2], "soak-first.txt", &first).await;
    sent.push(("soak-first.txt".into(), first, None));
    let mut devices = [Some(a), Some(h), Some(r)];
    let mut on = [true, true, false];
    let mut steps = vec![format!("seed {seed}")];

    // Alpha and each of the others agree on who is online; Hotel and Romeo
    // aren't Contacts, so the holder finds Romeo on its own tick.
    async fn settle(devices: &[Option<Device>; 3], ids: &[ContactId; 3], on: &[bool; 3]) {
        for (x, y) in [(0, 1), (1, 0), (0, 2), (2, 0)] {
            if on[x] {
                let d = devices[x].as_ref().unwrap();
                d.until(|core| contact_of(core, &ids[y]).is_some_and(|c| c.online == on[y]))
                    .await;
            }
        }
    }

    for round in 0..rounds {
        // Half the steps send; the rest stop, start or restart one device.
        let step = schedule.below(8);
        if step < 4 {
            if !on[0] {
                devices[0] = Some(devices[0].take().unwrap().restart().await);
                on[0] = true;
                settle(&devices, &ids, &on).await;
            }
            let a = devices[0].as_ref().unwrap();
            let name = format!("soak-{round}.txt");
            let body = format!("soak send {round} of seed {seed}").into_bytes();
            let went = a
                .core
                .send(
                    vec![a.file(&name, &body)],
                    vec![Recipient::Contact { id: ids[2].clone() }],
                )
                .await
                .unwrap();
            steps.push(format!("{round}: send {name} (Romeo on: {})", on[2]));
            // A direct send is a Transfer, not an Outbox entry: let it end, or
            // fall back to the Outbox, before a device stops under it.
            if let Some(id) = &went.transfer {
                a.until(|core| !core.inner.transfers.is_running(id)).await;
            }
            sent.push((name, body, went.transfer));
            continue;
        }
        let i = schedule.below(3) as usize;
        let d = devices[i].take().unwrap();
        // Step 4 or 5 flips the device; 6 or 7 restarts it (starts it if off).
        if step < 6 && on[i] {
            d.core.shutdown().await;
            devices[i] = Some(d);
            on[i] = false;
            steps.push(format!("{round}: {} off", NAMES[i]));
        } else {
            devices[i] = Some(d.restart().await);
            steps.push(format!(
                "{round}: {} (re)starts, was on: {}",
                NAMES[i], on[i]
            ));
            on[i] = true;
        }
        settle(&devices, &ids, &on).await;
    }

    // Everyone is back: the Outbox empties by itself.
    for i in 0..3 {
        if !on[i] {
            devices[i] = Some(devices[i].take().unwrap().restart().await);
            on[i] = true;
        }
    }
    settle(&devices, &ids, &on).await;
    let [a, h, r] = devices.map(Option::unwrap);
    let log = steps.join("\n");
    let all_here = |d: &Device| {
        sent.iter()
            .all(|(name, ..)| d.downloads_dir().join(name).exists())
    };
    let done = tokio::time::timeout(3 * WAIT, async {
        // A stale entry waits for a person: it will never arrive by itself.
        let stuck = |core: &Core| core.outbox().iter().any(|e| e.state == OutboxState::Stale);
        // Done when nothing waits at Alpha, Romeo has it all and Hotel
        // keeps no copy that it could still deliver a second time.
        let settled =
            || a.core.outbox().is_empty() && all_here(&r) && h.core.inner.held.list().is_empty();
        while !settled() && !stuck(&a.core) {
            poll_gap(Duration::from_millis(50)).await;
        }
    });
    if done.await.is_err() || !a.core.outbox().is_empty() {
        let missing: Vec<_> = sent
            .iter()
            .filter(|(name, ..)| !r.downloads_dir().join(name).exists())
            .map(|(name, ..)| name)
            .collect();
        let rows: Vec<_> = a
            .core
            .history()
            .into_iter()
            .filter(|row| row.items.iter().any(|i| missing.contains(&&i.name)))
            .map(|row| (row.items[0].name.clone(), row.outcome, row.results))
            .collect();
        panic!(
            "Romeo never got {missing:?}.\n{log}\nAlpha's rows for them: {rows:#?}\nAlpha's Outbox: {:#?}\nHotel still holds: {:#?}",
            a.core.outbox(),
            h.core.inner.held.list()
        );
    }

    // A second arrival would land beside the first under another name.
    let landed = std::fs::read_dir(r.downloads_dir()).unwrap().count();
    assert_eq!(landed, sent.len(), "a send arrived twice\n{log}");
    let (sender_rows, recipient_rows) = (a.core.history(), r.core.history());
    let named = |rows: &[HistoryEntry], name: &str, direction: Direction| -> Vec<HistoryEntry> {
        (rows.iter())
            .filter(|row| row.direction == direction && row.items[0].name == name)
            .cloned()
            .collect()
    };
    let unconfirmed = TransferOutcome::Failed {
        error: CoreError::Unconfirmed,
    };
    for (name, body, direct) in &sent {
        assert_eq!(&r.downloaded(name), body, "{name}\n{log}");
        // Romeo took it once: a repeat of the same bytes would leave no
        // second file, only a second row.
        let got = named(&recipient_rows, name, Direction::Receive);
        let saved = got
            .iter()
            .filter(|row| row.outcome == TransferOutcome::Completed);
        assert_eq!(saved.count(), 1, "{name} at Romeo\n{log}\n{got:#?}");
        // Alpha has one row for it, proven. Only a send that went direct may
        // say "not confirmed" though it arrived (#680).
        let rows = named(&sender_rows, name, Direction::Send);
        let [row] = &rows[..] else {
            panic!("one row for {name} at Alpha\n{log}\n{rows:#?}")
        };
        let proven = row.outcome == TransferOutcome::Completed && !row.unverified
            || row.outcome == unconfirmed && direct.as_ref() == Some(&row.id);
        assert!(proven, "{name} at Alpha\n{log}\n{row:#?}");
    }
    // A send that went direct is in the count only if it fell back to the Outbox.
    let queued = sent.iter().filter(|(.., direct)| direct.is_none()).count();
    a.until(|core| core.usage_preview().delivered_7d as usize >= queued)
        .await;
    let count = a.core.usage_preview();
    assert!(
        (queued..=sent.len()).contains(&(count.delivered_7d as usize)),
        "{queued} of {} sends were queued\n{log}\n{count:#?}",
        sent.len()
    );
    assert_eq!(count.undelivered, 0, "{log}");
    assert!(count.via_holder >= 1, "{log}\n{count:#?}");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Alpha agrees to the anonymous daily count.
fn share_counts(a: &Device) {
    let patch = SettingsPatch {
        usage_counts: Some(true),
        ..Default::default()
    };
    a.core.patch_settings(patch).unwrap();
}

/// What the next daily count says of sends through the Outbox: delivered
/// within a minute and within a week, undelivered, and through a holder.
fn arrivals(core: &Core) -> [u32; 4] {
    let r = core.usage_preview();
    [r.delivered_1m, r.delivered_7d, r.undelivered, r.via_holder]
}

/// The entry leaves the Outbox just before the count has it.
async fn counted(a: &Device, expected: [u32; 4]) {
    a.until(|core| arrivals(core) == expected).await;
}

/// The daily count's arrivals (#325): a held send counts once when its receipt
/// is here, a declined and a cancelled one never, and nothing without consent.
#[tokio::test(flavor = "multi_thread")]
async fn the_daily_count_has_each_waiting_send_once_when_it_ends() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    // Before the yes: not counted.
    send_held(&mut a, &r_id, "early.txt", b"early").await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert_eq!(arrivals(&a.core), [0; 4]);

    share_counts(&a);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let cancelled = send_held(&mut a, &r_id, "cancelled.txt", b"no").await;
    a.core.cancel_outbox(&cancelled.id).unwrap();
    h.until(|core| core.inner.held.list().is_empty()).await;
    send_held(&mut a, &r_id, "held.txt", b"yes").await;
    assert_eq!(arrivals(&a.core), [0; 4], "still waiting");
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    counted(&a, [1, 1, 0, 1]).await;

    // Kept over a restart.
    let a = a.restart().await;
    assert_eq!(arrivals(&a.core), [1, 1, 0, 1]);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Alpha stops after History has the send's end and before the delivery loop
/// saw it: the next start counts it, once, and never a declined one (#325).
#[tokio::test(flavor = "multi_thread")]
async fn the_daily_count_has_a_send_that_ended_just_before_a_restart() {
    for (accept, expected) in [(true, [1, 1, 0, 0]), (false, [0; 4])] {
        let (a, mut r) = paired().await;
        share_counts(&a);
        let r_id = r.id();
        a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online))
            .await;
        let entry = a.core.enqueue(r_id, vec![a.file("late.txt", b"late")]);
        let id = entry.unwrap().id;
        let offer = r.asked().await;
        let stop = &a.core.inner.outbox.stop_delivery;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        r.core.respond_to_offer(&offer.id, accept).unwrap();
        r.finished(&offer.id).await;
        let ended = |e: &HistoryEntry| {
            let ends = [TransferOutcome::Completed, TransferOutcome::Declined];
            e.direction == Direction::Send && ends.contains(&e.outcome)
        };
        a.until(|core| core.history().iter().any(ended)).await;
        assert_eq!(a.core.outbox().first().map(|e| &e.id), Some(&id));
        assert_eq!(arrivals(&a.core), [0; 4]);

        let a = a.restart().await;
        assert!(a.core.outbox().is_empty());
        a.until(|core| contact_of(core, &r.id()).is_some_and(|c| c.online))
            .await;
        counted(&a, expected).await;
        for d in [a, r] {
            d.core.shutdown().await;
        }
    }
}

/// `pnpm bench net`, held sends: Alpha hands `items` to its own holder for
/// Romeo, who is off, then Romeo comes back. Milliseconds until the holder has
/// it, from Romeo's start until Romeo has it, from Romeo's start until
/// Alpha's Outbox closes it on Romeo's receipt, and from the holder's offer
/// until Romeo has it (the bytes alone, without the wait for the holder).
async fn timed_held(name: &str, mib: usize) -> (f64, f64, f64, f64) {
    let ms = |since: std::time::Instant| since.elapsed().as_secs_f64() * 1000.0;
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let item = match mib {
        0 => a.file(name, b"hello"),
        mib => a.big_file(name, mib),
    };
    let started = std::time::Instant::now();
    hold_items(&mut a, &r_id, vec![item]).await;
    let hand_off = ms(started);

    let started = std::time::Instant::now();
    let mut r = r.restart().await;
    let got = r.incoming().await;
    let offered = std::time::Instant::now();
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    let (deliver, fetch) = (ms(started), ms(offered));
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    let receipt = ms(started);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
    (hand_off, deliver, receipt, fetch)
}

/// Timings for `pnpm bench net`: each run starts two fresh devices on this host
/// and times finding each other over mDNS, pairing, a tiny send, a big send and
/// a send of many small files (each also split into import, wire, save and
/// confirm), and a restart until a tiny send gets through again. Prints every
/// sample; the script takes medians.
/// Then a tiny and a big send through a holder to a recipient who is off
/// (`timed_held`).
/// Sizes: BENCH_RUNS (3), BENCH_SEND_MIB (256), BENCH_FILES (10000),
/// BENCH_HELD_MIB (64).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "pnpm bench net runs it"]
async fn bench_timings() {
    use std::time::Instant;
    let (runs, mib, count) = (
        bench_env("BENCH_RUNS", 3),
        bench_env("BENCH_SEND_MIB", 256),
        bench_env("BENCH_FILES", 10_000),
    );
    let held_mib = bench_env("BENCH_HELD_MIB", 64);
    let ms = |since: Instant| since.elapsed().as_secs_f64() * 1000.0;
    let mut samples: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
    let mut push = |metric: &str, value: f64| {
        samples.entry(metric.to_owned()).or_default().push(value);
    };
    for _ in 0..runs {
        let mut a = Device::start("Alpha").await;
        let mut b = Device::start("Bravo").await;

        // Over real mDNS, not a lookup: multicast may not reach on some hosts
        // (CI runners), and then the sample is missing rather than wrong.
        let started = Instant::now();
        for device in [&a, &b] {
            device
                .core
                .set_discoverability(Discoverability::Everyone)
                .unwrap();
        }
        let b_id = b.id().0;
        while started.elapsed() < Duration::from_secs(15) {
            if a.core.nearby().iter().any(|d| d.id == b_id) {
                push("net.discovery.ms", ms(started));
                break;
            }
            poll_gap(Duration::from_millis(10)).await;
        }

        let started = Instant::now();
        pair(&mut a, &b).await;
        push("net.pair.ms", ms(started));
        a.accept_from(&b.id());

        let tiny = vec![b.file("tiny.txt", b"hello")];
        push("net.tiny_send.ms", timed_send(&mut a, &mut b, tiny).await);
        let big = vec![b.big_file("big.bin", mib)];
        let big = timed_phases(&mut a, &mut b, big).await;
        push("net.big_send.mib_per_s", mib as f64 / (big.total / 1000.0));
        let many = (0..count)
            .map(|i| b.file(&format!("f{i}.txt"), &[b'x'; 1024]))
            .collect();
        let many = timed_phases(&mut a, &mut b, many).await;
        push("net.many_files.ms", many.total);
        for (name, phases) in [("big_send", big), ("many_files", many)] {
            push(&format!("net.{name}.import.ms"), phases.import);
            push(&format!("net.{name}.wire.ms"), phases.wire);
            push(&format!("net.{name}.save.ms"), phases.save);
            push(&format!("net.{name}.confirm.ms"), phases.confirm);
        }

        // Only Bravo restarts, as in after_a_restart_contacts_reconnect_over_mdns_and_send.
        // It finds Alpha again over mDNS: where multicast doesn't reach, no sample.
        let started = Instant::now();
        let mut b = b.restart().await;
        let a_id = a.id();
        let online = |b: &Device| b.core.contacts().iter().any(|c| c.id == a_id && c.online);
        while !online(&b) && started.elapsed() < Duration::from_secs(15) {
            poll_gap(Duration::from_millis(10)).await;
        }
        if online(&b) {
            let tiny = vec![b.file("again.txt", b"hello")];
            timed_send(&mut a, &mut b, tiny).await;
            push("net.reconnect.ms", ms(started));
        }

        a.core.shutdown().await;
        b.core.shutdown().await;

        let (hand_off, deliver, receipt, _) = timed_held("held.txt", 0).await;
        push("net.held.hand_off.ms", hand_off);
        push("net.held.deliver.ms", deliver);
        push("net.held.receipt.ms", receipt);
        let (hand_off, _, _, fetch) = timed_held("held.bin", held_mib).await;
        let per_s = |ms: f64| held_mib as f64 / (ms / 1000.0);
        push("net.held.big_hand_off.mib_per_s", per_s(hand_off));
        push("net.held.big_deliver.mib_per_s", per_s(fetch));
    }
    push("net.peak_memory.bytes", peak_memory() as f64);
    println!("BENCH {}", serde_json::json!(samples));
}

/// Timings for `pnpm bench wan`: two devices that reach each other only over
/// the in-memory transport with a set round trip (and loss), then only through
/// a relay on this host. Each times a tiny send and a big send's speed, offline.
/// Sizes: BENCH_RUNS (3), BENCH_WAN_MIB (32; at most 1 on the lossy link,
/// which runs near 0.14 MiB/s, as loss-based congestion control predicts).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "pnpm bench wan runs it"]
async fn bench_wan() {
    // Windows wakes timers every 15.6 ms by default, which would add up to
    // that to each delayed datagram; 1 ms keeps the round trip as set.
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::Media::timeBeginPeriod(1);
    }
    let (runs, wan_mib) = (bench_env("BENCH_RUNS", 3), bench_env("BENCH_WAN_MIB", 32));
    let (relay_map, relay_url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
    let relayed: net::EndpointHook = Arc::new(move |builder, _id| {
        builder
            .clear_ip_transports()
            .relay_mode(iroh::RelayMode::Custom(relay_map.clone()))
            .ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify())
            .clear_address_lookup()
            .address_lookup(memory_transport::AtRelay(relay_url.clone()))
    });
    // (name, one-way delay in ms, lose every n-th datagram, most MiB to send)
    let links = [
        ("rtt50", 25, 0, usize::MAX),
        ("rtt100", 50, 0, usize::MAX),
        ("rtt100_loss1", 50, 100, 1),
    ];
    let mut samples: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
    for _ in 0..runs {
        let mut hooks: Vec<(&str, usize, net::EndpointHook)> = links
            .iter()
            .map(|&(name, delay, drop_every, most)| {
                let memory =
                    memory_transport::Memory::with_link(Duration::from_millis(delay), drop_every);
                let hook: net::EndpointHook =
                    Arc::new(move |builder, id| memory.only_transport(builder, id));
                (name, wan_mib.min(most), hook)
            })
            .collect();
        hooks.push(("relay", wan_mib, relayed.clone()));
        for (name, mib, hook) in hooks {
            let mut a = net::ENDPOINT_HOOK
                .scope(hook.clone(), Device::start("Alpha"))
                .await;
            let mut b = net::ENDPOINT_HOOK.scope(hook, Device::start("Bravo")).await;
            meet(&a, &b);
            a.accept_from(&b.id());
            let tiny = vec![b.file("tiny.txt", b"hello")];
            let took = timed_send(&mut a, &mut b, tiny).await;
            samples
                .entry(format!("wan.{name}.tiny_send.ms"))
                .or_default()
                .push(took);
            let big = vec![b.big_file("big.bin", mib)];
            let took = timed_send(&mut a, &mut b, big).await;
            samples
                .entry(format!("wan.{name}.big_send.mib_per_s"))
                .or_default()
                .push(mib as f64 / (took / 1000.0));
            if name == "relay" {
                let row = b.core.history().into_iter().next().unwrap();
                assert_eq!(row.route, Some(Route::Relay), "the relay carried it");
            }
            a.core.shutdown().await;
            b.core.shutdown().await;
        }
    }
    println!("BENCH {}", serde_json::json!(samples));
}

/// Makes `a` and `b` contacts by hand, as a link without an IP address can't pair them.
fn meet(a: &Device, b: &Device) {
    for (me, peer) in [(a, b), (b, a)] {
        let contact = Contact::new(peer.id(), &peer.platform.name, DeviceKind::Computer);
        me.core.inner.contacts.upsert(contact).unwrap();
        me.core.inner.import_paired();
    }
}

/// Milliseconds for `b` to send `items` to `a`, which accepts it, until both finish.
async fn timed_send(a: &mut Device, b: &mut Device, items: Vec<SendItem>) -> f64 {
    timed_phases(a, b, items).await.total
}

/// Where one send's time goes, in milliseconds.
struct Phases {
    /// The sender reads and hashes the files (`send_one` returns).
    import: f64,
    /// The offer, its answer and the bytes, until the receiver has them all.
    wire: f64,
    /// The receiver moves the files into its folder and finishes.
    save: f64,
    /// The sender hears that the files arrived and finishes too.
    confirm: f64,
    /// Until both ends finish.
    total: f64,
}

async fn timed_phases(a: &mut Device, b: &mut Device, items: Vec<SendItem>) -> Phases {
    let ms = |since: std::time::Instant| since.elapsed().as_secs_f64() * 1000.0;
    let started = std::time::Instant::now();
    let sent = b
        .core
        .send_one(items, Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let import = ms(started);
    let got = a.incoming().await;
    // The fetch ends with a last report of every byte.
    a.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent {
            id,
            change: TransferChange::Progress { done, total, .. },
        }) if *id == got && done == total => Some(()),
        _ => None,
    })
    .await;
    let fetched = ms(started);
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    let saved = ms(started);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    let total = ms(started);
    Phases {
        import,
        wire: fetched - import,
        save: saved - fetched,
        confirm: total - saved,
        total,
    }
}

/// The most memory this process has held, in bytes.
fn peak_memory() -> u64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size);
        counters.PeakWorkingSetSize as u64
    }
    #[cfg(unix)]
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        // Linux reports kilobytes, macOS bytes.
        let max = usage.ru_maxrss as u64;
        if cfg!(target_os = "macos") {
            max
        } else {
            max * 1024
        }
    }
}

/// n0's DNS down for both: a restarted device finds its contact through the
/// Mainline DHT, and a send completes (issue #312).
#[tokio::test(flavor = "multi_thread")]
async fn contacts_find_each_other_through_the_dht_while_dns_is_down() {
    use crate::net::dht::{FOUND, TEST_NET, TestNet};
    let net = TestNet::start().await;
    let mut a = TEST_NET.scope(net.clone(), Device::start("Alpha")).await;
    let b = TEST_NET.scope(net.clone(), Device::start("Bravo")).await;
    // Off: mDNS doesn't advertise, so only the DHT can say where a device is.
    a.core.set_discoverability(Discoverability::Off).unwrap();
    b.core.set_discoverability(Discoverability::Off).unwrap();
    pair(&mut a, &b).await;
    a.accept_from(&b.id());

    // Alpha's record reaches the DHT once its relay is up and n0 refuses it.
    let alpha = a.core.inner.node.endpoint.id();
    tokio::time::timeout(WAIT, async {
        while net.on_dht(alpha).await.is_none() {
            poll_gap(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("Alpha on the DHT in time");

    let found = FOUND.load(std::sync::atomic::Ordering::Relaxed);
    // A restart forgets where Alpha is.
    let mut b = TEST_NET.scope(net.clone(), b.restart()).await;
    b.core.set_discoverability(Discoverability::Off).unwrap();
    let item = b.file("dht.txt", b"found through the dht");
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("dht.txt"), b"found through the dht");
    assert!(FOUND.load(std::sync::atomic::Ordering::Relaxed) > found);
}

/// Two Cores that reach each other only through an in-memory iroh custom
/// transport carry PeerDrop v2 presence (`x-waft-profile`) and file sends:
/// issue #253 (ADR 0018) and #649 (ADR 0022). They meet as contacts set by
/// hand, since an invite link needs an IP or relay address.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_crosses_a_custom_transport_alone() {
    let memory = memory_transport::Memory::default();
    let hook: net::EndpointHook = {
        let memory = memory.clone();
        Arc::new(move |builder, id| memory.only_transport(builder, id))
    };
    let mut a = net::ENDPOINT_HOOK
        .scope(hook.clone(), Device::start("Alpha"))
        .await;
    let mut b = net::ENDPOINT_HOOK.scope(hook, Device::start("Bravo")).await;
    for me in [&a, &b] {
        let addr = me.core.inner.node.endpoint.addr();
        assert!(addr.addrs.is_empty(), "no IP or relay path: {addr:?}");
    }
    meet(&a, &b);
    a.accept_from(&b.id());
    a.core.inner.contacts.wake();
    b.core.inner.contacts.wake();

    let b_id = b.id();
    let b_peer = net::parse_id(&b_id.0).unwrap();
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.online && c.route == Some(Route::Local))
    })
    .await;
    assert!(
        a.core.inner.contacts.presence(b_peer).is_some(),
        "presence over custom transport uses PeerDrop v2"
    );

    let contents: Vec<u8> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
    let item = b.file("photo.bin", &contents);
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("photo.bin"), contents);
    assert!(memory.carried() > contents.len() as u64);
    let row = b.core.history().into_iter().find(|h| h.id == sent).unwrap();
    assert_eq!(
        row.route,
        Some(Route::Local),
        "custom transport is Local, not Relay"
    );

    // Profile updates propagate via `x-waft-profile` over the custom transport.
    b.core
        .patch_settings(SettingsPatch {
            device_name: Some("Bravo Offline".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    a.until(|core| contact_of(core, &b_id).is_some_and(|c| c.own_name == "Bravo Offline"))
        .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Unpaired devices over an iroh custom transport (ADR 0018) answer PeerDrop
/// v2 probes and accept listed Nearby stranger sends without IP or relay.
#[tokio::test(flavor = "multi_thread")]
async fn stranger_probe_and_nearby_send_cross_a_custom_transport() {
    let memory = memory_transport::Memory::default();
    let hook: net::EndpointHook = {
        let memory = memory.clone();
        Arc::new(move |builder, id| memory.only_transport(builder, id))
    };
    let mut a = net::ENDPOINT_HOOK
        .scope(hook.clone(), Device::start("Alpha"))
        .await;
    let mut b = net::ENDPOINT_HOOK.scope(hook, Device::start("Bravo")).await;
    for device in [&a, &b] {
        device
            .core
            .set_discoverability(Discoverability::Everyone)
            .unwrap();
    }

    let b_peer = b.core.inner.node.endpoint.id();
    let a_id = a.id();
    let b_id = b.id();

    // PeerDrop v2 `probe` succeeds over the custom transport when visible.
    let probe_conn = a
        .core
        .inner
        .node
        .endpoint
        .connect(iroh::EndpointAddr::new(b_peer), peerdrop::v2::ALPN)
        .await
        .unwrap();
    let probed = peerdrop::v2::probe(&probe_conn)
        .await
        .unwrap()
        .expect("custom transport probe answered when Discoverability::Everyone");
    assert_eq!(probed.profile.device_name, "Bravo");

    // `x-waft-profile` lookup lists Bravo on Alpha and Alpha on Bravo (`look_back`).
    assert!(
        a.core
            .inner
            .clone()
            .look_up(iroh::EndpointAddr::new(b_peer))
            .await
    );
    assert!(a.core.nearby().iter().any(|d| d.id == b_id.0));
    b.until(|core| core.nearby().iter().any(|d| d.id == a_id.0))
        .await;

    // Bravo sends to Alpha as a Nearby stranger over the custom transport.
    let sent = b
        .core
        .send_one(
            vec![b.file("awdl.txt", b"stranger over custom transport")],
            Recipient::Nearby { device_id: a_id.0 },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(offer.from, b_id);
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("awdl.txt"), b"stranger over custom transport");
    assert!(a.core.contacts().is_empty(), "sending doesn't pair");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Offline hotspot / direct-IP link (`RelayMode::Disabled`, no DNS/DHT/test_lan):
/// invite-link pairing, `x-waft-profile` presence, file + `x-text` sends and
/// `network_changed()` all run over PeerDrop v2 with zero relay (#649).
#[tokio::test(flavor = "multi_thread")]
async fn offline_hotspot_carries_peerdrop_v2_pairing_presence_and_send() {
    let offline: net::EndpointHook = Arc::new(|builder, _| {
        builder
            .relay_mode(iroh::RelayMode::Disabled)
            .clear_address_lookup()
    });
    let mut a = net::ENDPOINT_HOOK
        .scope(offline.clone(), Device::start("Alpha"))
        .await;
    let mut b = net::ENDPOINT_HOOK
        .scope(offline, Device::start("Bravo"))
        .await;
    // No mDNS either: only direct IP addresses (like joining an offline Android hotspot).
    for device in [&a, &b] {
        device.core.inner.node.mdns.stop();
        device.core.inner.node.peerdrop_mdns.stop();
        assert!(
            device
                .core
                .inner
                .node
                .endpoint
                .addr()
                .relay_urls()
                .next()
                .is_none(),
            "no relay configured"
        );
    }

    let invite = a.core.create_invite_link().await.unwrap();
    let joining = tokio::spawn({
        let joiner = b.core.inner.clone();
        let url = invite.url.clone();
        async move { joiner.pair_by_link(&url).await }
    });
    let ask = a.pair_request().await;
    assert!(ask.via_link);
    a.core.respond_to_pair_request(&ask.id, true).unwrap();
    let paired = joining.await.unwrap().unwrap();
    assert_eq!(paired.id, a.id());

    let b_id = b.id();
    let b_peer = net::parse_id(&b_id.0).unwrap();
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.online && c.route == Some(Route::Local))
    })
    .await;
    assert!(
        a.core.inner.contacts.presence(b_peer).is_some(),
        "offline hotspot presence uses PeerDrop v2"
    );

    a.accept_from(&b_id);
    let text = "offline hotspot message";
    let items = vec![
        b.file("offline.bin", b"direct hotspot bytes"),
        SendItem {
            name: "Note.txt".into(),
            size: text.len() as u64,
            files: None,
            source: ItemSource::Text { text: text.into() },
        },
    ];
    let sent = b
        .core
        .send_one(items, Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("offline.bin"), b"direct hotspot bytes");
    assert_eq!(a.downloaded("Note.txt"), text.as_bytes());
    let received = a.core.history().into_iter().find(|h| h.id == got).unwrap();
    assert_eq!(received.route, Some(Route::Local));
    assert!(
        received
            .items
            .iter()
            .any(|i| i.text.as_deref() == Some(text)),
        "x-text arrived over offline link"
    );

    // Hotspot/interface change keeps PeerDrop v2 `x-waft-profile` working.
    tokio::join!(a.core.network_changed(), b.core.network_changed());
    b.core
        .patch_settings(SettingsPatch {
            device_name: Some("Bravo Hotspot".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    a.until(|core| contact_of(core, &b_id).is_some_and(|c| c.own_name == "Bravo Hotspot"))
        .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Offline link with one-way multicast (`RelayMode::Disabled`, no address lookup):
/// Bravo learns Alpha only via `look_back(heard_from(conn))` when Alpha probes it,
/// yet Bravo can both send to Alpha in Nearby and pair with Alpha over PeerDrop v2.
#[tokio::test(flavor = "multi_thread")]
async fn offline_one_way_multicast_nearby_send_and_pair_over_peerdrop_v2() {
    let offline: net::EndpointHook = Arc::new(|builder, _| {
        builder
            .relay_mode(iroh::RelayMode::Disabled)
            .clear_address_lookup()
    });
    let mut a = net::ENDPOINT_HOOK
        .scope(offline.clone(), Device::start("Alpha"))
        .await;
    let mut b = net::ENDPOINT_HOOK
        .scope(offline, Device::start("Bravo"))
        .await;
    for device in [&a, &b] {
        device
            .core
            .set_discoverability(Discoverability::Everyone)
            .unwrap();
        device.core.inner.node.mdns.stop();
        device.core.inner.node.peerdrop_mdns.stop();
    }

    // Alpha has Bravo's direct hotspot IP; Bravo has no address lookup for Alpha.
    let b_addr = peerdrop::nearby::on_this_network(b.core.inner.node.endpoint.addr());
    assert!(a.core.inner.clone().look_up(b_addr).await);
    let a_id = a.id();
    let b_id = b.id();
    b.until(|core| core.nearby().iter().any(|d| d.id == a_id.0))
        .await;
    assert!(
        b.core
            .inner
            .nearby
            .waft_addr(a.core.inner.node.endpoint.id())
            .is_some(),
        "look_back kept Alpha's direct address"
    );

    // Bravo sends to Alpha in Nearby using that cached direct address, with no relay.
    let sent = b
        .core
        .send_one(
            vec![b.file("oneway.txt", b"hello over one-way hotspot")],
            Recipient::Nearby {
                device_id: a_id.0.clone(),
            },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(offer.from, b_id);
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("oneway.txt"), b"hello over one-way hotspot");

    // Bravo pairs with Alpha from Nearby using that cached direct address, with no relay.
    let joiner = b.core.inner.clone();
    let target = a_id.0.clone();
    let joining = tokio::spawn(async move { joiner.request_nearby_pair(&target).await });
    let confirming = b.pair_request().await;
    b.core
        .respond_to_pair_request(&confirming.id, true)
        .unwrap();
    let asked = a.pair_request().await;
    assert_eq!(asked.code, confirming.code);
    a.core.respond_to_pair_request(&asked.id, true).unwrap();
    assert_eq!(joining.await.unwrap().unwrap().id, a_id);
    a.until(|core| contact_of(core, &b_id).is_some_and(|c| c.online))
        .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// An in-memory iroh custom transport: one port per endpoint, named by its
/// id, with datagrams between ports over channels, and the address lookup
/// that finds them (iroh 1.6 neither reports nor publishes custom addresses).
/// Shaped after iroh's own `test_utils::test_transport` (MIT OR Apache-2.0).
mod memory_transport {
    use std::collections::HashMap;
    use std::io;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, ready};
    use std::time::Duration;

    use bytes::Bytes;
    use iroh::address_lookup::{AddressLookup, EndpointData, EndpointInfo, Error, Item};
    use iroh::endpoint::Builder;
    use iroh::endpoint::transports::{
        CustomEndpoint, CustomSender, CustomTransport, RecvInfo, Transmit,
    };
    use iroh::{EndpointId, TransportAddr};
    use iroh_base::CustomAddr;
    use n0_future::boxed::BoxStream;
    use tokio::sync::mpsc;
    use tokio::time::{Instant, Sleep, sleep_until};

    const ID: u64 = 0x57;

    /// When it arrives, who sent it, and what it carries.
    type Packet = (Instant, CustomAddr, Bytes);

    fn addr_of(id: EndpointId) -> CustomAddr {
        CustomAddr::from_parts(ID, id.as_bytes())
    }

    #[derive(Debug, Clone, Default)]
    pub(crate) struct Memory(Arc<Ports>);

    #[derive(Debug, Default)]
    struct Ports {
        inboxes: Mutex<HashMap<CustomAddr, mpsc::Sender<Packet>>>,
        /// Bytes delivered across all ports.
        carried: AtomicU64,
        /// Datagrams handed to the transport, for `drop_every`.
        sent: AtomicU64,
        /// Each datagram arrives this long after it was sent.
        delay: Duration,
        /// Every n-th datagram is lost (0: none): the same loss on every run.
        drop_every: u64,
    }

    impl Memory {
        /// A link with `delay` each way (half the round trip) that loses
        /// every `drop_every`-th datagram (0: none), like a far-off peer.
        pub(crate) fn with_link(delay: Duration, drop_every: u64) -> Self {
            Self(Arc::new(Ports {
                delay,
                drop_every,
                ..Default::default()
            }))
        }

        /// Puts endpoint `id` on this transport, with no IP or relay path.
        pub(crate) fn only_transport(&self, builder: Builder, id: EndpointId) -> Builder {
            builder
                .clear_ip_transports()
                .clear_relay_transports()
                .add_custom_transport(Arc::new(Transport {
                    me: addr_of(id),
                    ports: self.0.clone(),
                }))
                .address_lookup(self.clone())
        }

        pub(crate) fn carried(&self) -> u64 {
            self.0.carried.load(Ordering::Relaxed)
        }
    }

    /// Finds every endpoint at one relay: the bench's local relay.
    #[derive(Debug, Clone)]
    pub(crate) struct AtRelay(pub(crate) iroh::RelayUrl);

    impl AddressLookup for AtRelay {
        fn publish(&self, _data: &EndpointData) {}

        fn resolve(&self, id: EndpointId) -> Option<BoxStream<Result<Item, Error>>> {
            let data = EndpointData::from_iter([TransportAddr::Relay(self.0.clone())]);
            let item = Item::new(EndpointInfo::from_parts(id, data), "relay", None);
            Some(Box::pin(n0_future::stream::once(Ok(item))))
        }
    }

    impl AddressLookup for Memory {
        fn publish(&self, _data: &EndpointData) {}

        fn resolve(&self, id: EndpointId) -> Option<BoxStream<Result<Item, Error>>> {
            let addr = addr_of(id);
            if !self.0.inboxes.lock().unwrap().contains_key(&addr) {
                return None;
            }
            let data = EndpointData::from_iter([TransportAddr::Custom(addr)]);
            let item = Item::new(EndpointInfo::from_parts(id, data), "memory", None);
            Some(Box::pin(n0_future::stream::once(Ok(item))))
        }
    }

    #[derive(Debug)]
    struct Transport {
        me: CustomAddr,
        ports: Arc<Ports>,
    }

    impl CustomTransport for Transport {
        fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
            // A delayed link holds a round trip of data in flight: room for it.
            let room = if self.ports.delay.is_zero() {
                256
            } else {
                1 << 16
            };
            let (tx, inbox) = mpsc::channel(room);
            self.ports
                .inboxes
                .lock()
                .unwrap()
                .insert(self.me.clone(), tx);
            Ok(Box::new(Port {
                addrs: n0_watcher::Watchable::new(vec![self.me.clone()]),
                me: self.me.clone(),
                ports: self.ports.clone(),
                inbox,
                held: None,
                timer: Box::pin(sleep_until(Instant::now())),
            }))
        }
    }

    #[derive(Debug)]
    struct Port {
        me: CustomAddr,
        addrs: n0_watcher::Watchable<Vec<CustomAddr>>,
        ports: Arc<Ports>,
        inbox: mpsc::Receiver<Packet>,
        /// The next datagram, taken from `inbox` before it was due.
        held: Option<Packet>,
        timer: std::pin::Pin<Box<Sleep>>,
    }

    impl CustomEndpoint for Port {
        fn watch_local_addrs(&self) -> n0_watcher::Direct<Vec<CustomAddr>> {
            self.addrs.watch()
        }

        fn create_sender(&self) -> Arc<dyn CustomSender> {
            Arc::new(Sender {
                me: self.me.clone(),
                ports: self.ports.clone(),
            })
        }

        fn poll_recv(
            &mut self,
            cx: &mut Context,
            bufs: &mut [io::IoSliceMut<'_>],
            metas: &mut [noq_udp::RecvMeta],
            recv_infos: &mut [RecvInfo],
        ) -> Poll<io::Result<usize>> {
            let (Some(buf), Some(meta), Some(info)) =
                (bufs.first_mut(), metas.first_mut(), recv_infos.first_mut())
            else {
                return Poll::Ready(Ok(0));
            };
            // One datagram per poll keeps this short; QUIC polls again.
            let (at, from, data) = match self.held.take() {
                Some(packet) => packet,
                None => match ready!(self.inbox.poll_recv(cx)) {
                    Some(packet) => packet,
                    None => return Poll::Ready(Err(io::Error::other("transport closed"))),
                },
            };
            if at > Instant::now() {
                self.timer.as_mut().reset(at);
                if self.timer.as_mut().poll(cx).is_pending() {
                    self.held = Some((at, from, data));
                    return Poll::Pending;
                }
            }
            buf[..data.len()].copy_from_slice(&data);
            meta.len = data.len();
            meta.stride = data.len();
            *info = RecvInfo::new(from, Some(self.me.clone()));
            self.ports
                .carried
                .fetch_add(data.len() as u64, Ordering::Relaxed);
            Poll::Ready(Ok(1))
        }
    }

    #[derive(Debug)]
    struct Sender {
        me: CustomAddr,
        ports: Arc<Ports>,
    }

    impl CustomSender for Sender {
        fn is_valid_send_addr(&self, addr: &CustomAddr) -> bool {
            addr.id() == ID
        }

        fn poll_send(
            &self,
            _cx: &mut Context,
            dst: &CustomAddr,
            _src: Option<&CustomAddr>,
            transmit: &Transmit<'_>,
        ) -> Poll<io::Result<()>> {
            let Some(inbox) = self.ports.inboxes.lock().unwrap().get(dst).cloned() else {
                return Poll::Ready(Err(io::Error::other("no such port")));
            };
            let size = transmit.segment_size.unwrap_or(transmit.contents.len());
            let at = Instant::now() + self.ports.delay;
            for datagram in transmit.contents.chunks(size) {
                let n = self.ports.sent.fetch_add(1, Ordering::Relaxed) + 1;
                if self.ports.drop_every > 0 && n.is_multiple_of(self.ports.drop_every) {
                    continue;
                }
                // A full inbox drops the datagram, like a busy radio; QUIC resends.
                let _ = inbox.try_send((at, self.me.clone(), Bytes::copy_from_slice(datagram)));
            }
            Poll::Ready(Ok(()))
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lagged_subscriber_catches_up_from_the_snapshot() {
    let a = Device::start("A").await;
    let mut events = a.core.subscribe();
    // More changes than the channel holds, so the subscriber misses the early ones.
    for n in 0..300 {
        a.core
            .patch_settings(SettingsPatch {
                device_name: Some(format!("Name {n}")),
                ..Default::default()
            })
            .unwrap();
    }
    assert!(matches!(
        events.recv().await,
        Err(broadcast::error::RecvError::Lagged(_))
    ));
    let snapshot = a.core.snapshot();
    assert!(snapshot.contains(&CoreEvent::Settings(a.core.settings())));
    assert!(snapshot.contains(&CoreEvent::Contacts(a.core.contacts())));
    assert!(snapshot.contains(&CoreEvent::Transfers(a.core.transfers())));
    assert!(snapshot.contains(&CoreEvent::Questions(a.core.questions())));
    assert_eq!(a.core.settings().device_name, "Name 299");
}

// Holding races, group removal and contact sync (#438)

/// Removed from My devices, a holder drops what it holds for the group and
/// its sender takes the send back; a contact that was off then hears that it
/// no longer shares the group's devices.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_removed_from_my_devices_drops_their_sends_and_tells_contacts_later() {
    let (mut a, mut h, r) = holder_and_offline_contact().await;
    let (a_id, h_id, r_id) = (a.id(), h.id(), r.id());
    let p = Device::start("Papa").await;
    pair(&mut h, &p).await;
    let shares_a = |c: &Contact| c.devices.iter().any(|d| d.id == a_id);
    p.until(|core| contact_of(core, &h_id).is_some_and(|c| shares_a(&c)))
        .await;
    let p_id = p.id();
    p.core.shutdown().await;
    seen_offline(&h, &p_id).await;

    let entry = send_held(&mut a, &r_id, "back.txt", b"taken back").await;
    a.core.set_contact_kind(&h_id, ContactKind::Person).unwrap();
    h.until(|core| core.inner.held.list().is_empty()).await;
    back_in_queue(&a, &entry).await;

    let p = p.restart().await;
    p.until(|core| contact_of(core, &h_id).is_some_and(|c| c.online && c.devices.is_empty()))
        .await;
    for d in [a, h, r, p] {
        d.core.shutdown().await;
    }
}

/// Forgetting one of my own devices forgets it here only: it isn't synced to
/// my other devices as a forgotten contact.
#[tokio::test(flavor = "multi_thread")]
async fn forgetting_my_device_is_not_synced_as_a_forgotten_contact() {
    let (a, b) = paired().await;
    make_mine(&a, &b).await;
    let b_id = b.id();
    a.core.forget_contact(&b_id).unwrap();
    assert_eq!(kind_of(&a.core, &b_id), None);
    assert!(!(a.core.inner.synced.removed().iter()).any(|(id, _)| *id == b_id.0));
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

/// My device forgotten here stays forgotten, though my other device keeps it
/// as a person and syncs a change to it (#438).
#[tokio::test(flavor = "multi_thread")]
async fn a_forgotten_device_of_mine_does_not_come_back_as_a_contact() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let b_id = b.id();
    c.until(|core| kind_of(core, &b_id) == Some(ContactKind::MyDevice))
        .await;

    a.core.forget_contact(&b_id).unwrap();
    c.until(|core| kind_of(core, &b_id) == Some(ContactKind::Person))
        .await;
    // The rule itself is `synced`'s, unit tested there.
    c.core.rename_contact(&b_id, "Old laptop").unwrap();
    quiet_for(Duration::from_millis(500)).await;
    assert_eq!(kind_of(&a.core, &b_id), None, "forgotten, then back");
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// A contact met here whose link was cut off (no clean disconnect, so no
/// last seen) keeps what it told me over what my other device syncs (#438).
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_met_here_keeps_its_push_id_over_a_synced_one() {
    let (mut a, h) = paired().await;
    make_mine(&a, &h).await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.push_id.is_some()))
        .await;
    h.until(|core| contact_of(core, &r_id).is_some()).await;
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    h.until(|core| contact_of(core, &r_id).is_some_and(|c| !c.online))
        .await;
    // My other device has no push ID for it; here the link was cut off.
    (h.core.inner.contacts)
        .update(&r_id, |c| c.push_id = None)
        .unwrap();
    (a.core.inner.contacts)
        .update(&r_id, |c| c.last_seen_ms = None)
        .unwrap();

    h.core.rename_contact(&r_id, "Rome").unwrap();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.name == "Rome"))
        .await;
    let push = contact_of(&a.core, &r_id).unwrap().push_id;
    assert_eq!(push.as_deref(), Some(ROMEO_PUSH));
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// My device renamed: a contact sees the new name among my devices (#438).
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_sees_my_device_renamed() {
    let (mut a, h) = paired().await;
    make_mine(&a, &h).await;
    let p = Device::start("Papa").await;
    pair(&mut a, &p).await;
    let (a_id, h_id) = (a.id(), h.id());
    let named = |core: &Core, name: &str| {
        contact_of(core, &a_id)
            .is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.name == name))
    };
    p.until(|core| contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id)))
        .await;

    h.core
        .patch_settings(SettingsPatch {
            device_name: Some("Hub".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    p.until(|core| named(core, "Hub")).await;
    for d in [a, h, p] {
        d.core.shutdown().await;
    }
}

/// A contact met on my other device, never reached from here, is held for
/// and woken at once; and one paired here directly can still introduce,
/// whatever my other device says of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_synced_from_my_other_device_is_held_for_and_woken_at_once() {
    let (mut a, mut h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut h, &r).await;
    let x = Device::start("Xray").await;
    pair(&mut a, &x).await;
    let (h_id, r_id, x_id) = (h.id(), r.id(), x.id());
    r.core.shutdown().await;
    seen_offline(&h, &r_id).await;
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.seals && c.push_id.is_some()))
        .await;
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;

    // My other device says Xray was introduced, in a newer change.
    h.until(|core| contact_of(core, &x_id).is_some()).await;
    let at = crate::history::now_ms() + 1000;
    let introduced = |c: &mut Contact| {
        c.introduced = true;
        c.changed_ms = at;
    };
    h.core.inner.contacts.update(&x_id, introduced).unwrap();
    h.core.inner.sync_contact(&x_id);
    a.until(|core| contact_of(core, &x_id).is_some_and(|c| c.changed_ms == at))
        .await;
    assert!(!contact_of(&a.core, &x_id).unwrap().introduced);

    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a.core.send(vec![a.file("met.txt", b"met elsewhere")], to);
    assert_eq!(sent.await.unwrap().queued.len(), 1);
    let woken = || {
        a.platform
            .wakes
            .lock()
            .unwrap()
            .contains(&ROMEO_PUSH.into())
    };
    a.until(|_| woken()).await;
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == h_id))
        .await;
    for d in [a, h, r, x] {
        d.core.shutdown().await;
    }
}

/// A send a full holder turned away goes to my other desktop as soon as it
/// turns holding on, not on the next try.
#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_turning_holding_on_takes_a_waiting_send_at_once() {
    crate::outbox::TEST_HOLD_RETRY.set(Duration::from_secs(600));
    let (mut a, h1, r) = holder_and_offline_contact().await;
    let h2 = Device::start("Charlie").await;
    pair(&mut a, &h2).await;
    make_mine(&a, &h2).await;
    let limit = h1.core.settings().hold_limit_bytes;
    (h1.core.inner.held)
        .admit(
            "filler".into(),
            "x".into(),
            "y".into(),
            limit - crate::held::OVERHEAD,
            HeldFor::Contacts,
            7,
            limit,
            None,
            Vec::new(),
        )
        .unwrap();
    let to = vec![Recipient::Contact { id: r.id() }];
    let sent = a.core.send(vec![a.file("turned.txt", b"turned away")], to);
    sent.await.unwrap();
    a.until(|core| note_of(core).is_some_and(|n| n.contains("is full")))
        .await;

    holds(&h2, true, false);
    let h2_id = h2.id();
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == h2_id))
        .await;
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// My desktop switched to take sends right away while a send waits for a
/// phone's wake: it takes the send then, not when the wait ends.
#[tokio::test(flavor = "multi_thread")]
async fn turning_right_away_on_ends_a_wake_wait_at_once() {
    let (a, h, r) = holder_and_wakeable_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    let started = std::time::Instant::now();
    let to = vec![Recipient::Contact { id: r_id }];
    a.core
        .send(vec![a.file("soon.txt", b"soon")], to)
        .await
        .unwrap();
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    let right_away = SettingsPatch {
        hold_right_away: Some(true),
        ..SettingsPatch::default()
    };
    h.core.patch_settings(right_away).unwrap();
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == h_id))
        .await;
    assert!(
        started.elapsed() < crate::outbox::WAKE_WAIT,
        "waited the wake out"
    );
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A send that waited because the recipient's own holder was off goes to it
/// as soon as it is back, not on the next try.
#[tokio::test(flavor = "multi_thread")]
async fn a_recipients_own_holder_coming_online_takes_a_waiting_send_at_once() {
    crate::outbox::TEST_HOLD_RETRY.set(Duration::from_secs(600));
    let (mut a, mut r) = paired().await;
    let rh = Device::start("Desk").await;
    pair(&mut r, &rh).await;
    holds(&rh, true, false);
    make_mine(&r, &rh).await;
    pair(&mut a, &rh).await;
    let (r_id, rh_id) = (r.id(), rh.id());
    // Both are Contacts, so the sender needs each to list the other.
    // Desk's list may arrive after the recipient's.
    a.until(|core| {
        contact_of(core, &r_id).is_some_and(|c| {
            core.inner
                .person_devices(&c)
                .iter()
                .any(|d| d.id == rh_id && d.holds)
        })
    })
    .await;
    rh.core.shutdown().await;
    seen_offline(&a, &rh_id).await;
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a.core.send(vec![a.file("desk.txt", b"for the desk")], to);
    sent.await.unwrap();
    // An offline holder can fail between two polls. Observe the attempt even
    // if the send is already back in the queue when we start waiting.
    a.wait(|event| match event {
        CoreEvent::Outbox(entries) => entries.iter().find_map(|entry| match &entry.state {
            OutboxState::Copying { holder, .. } if *holder == rh_id => Some(()),
            _ => None,
        }),
        _ => None,
    })
    .await;
    a.until(|core| core.outbox()[0].state == OutboxState::Queued)
        .await;

    let rh = rh.restart().await;
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == rh_id))
        .await;
    for d in [a, r, rh] {
        d.core.shutdown().await;
    }
}

/// "Hand to my desktop" never asks the desktop a send is for to hold it for
/// itself, and says why a recipient on an older Waft can't be held for.
#[tokio::test(flavor = "multi_thread")]
async fn handing_to_a_holder_skips_the_target_and_refuses_an_older_recipient() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h1_id = h1.id();
    let waiting = |contact: &ContactId| HandOver::Waiting {
        transfer: TransferId("no such send".into()),
        contact: contact.clone(),
    };
    let only = a.core.hand_to_holder(waiting(&h1_id));
    assert!(
        matches!(only, Err(CoreError::InvalidInput { .. })),
        "{only:?}"
    );
    // Another holder is picked: then what's missing is the made-up send.
    let h2 = own_holder(&mut a, "Holder2").await;
    let other = a.core.hand_to_holder(waiting(&h1_id));
    assert!(
        matches!(other, Err(CoreError::NotFound { .. })),
        "{other:?}"
    );

    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let older = |c: &mut Contact| c.seals = false;
    a.core.inner.contacts.update(&r_id, older).unwrap();
    let entry = a
        .core
        .enqueue(r_id, vec![a.file("old.txt", b"old")])
        .unwrap();
    let refused = a.core.hand_to_holder(HandOver::Queued { id: entry.id });
    assert!(
        matches!(refused, Err(CoreError::InvalidInput { .. })),
        "{refused:?}"
    );
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// My phone tells my idle desktop to hold sends (#571): the desktop starts, and
/// says which device asked; it takes the waiting send and delivers it with the
/// phone closed.
#[tokio::test(flavor = "multi_thread")]
async fn my_phone_turns_holding_on_at_my_desktop_and_hands_it_a_send() {
    let mut a = Device::start_as("Phone", DeviceKind::Phone).await;
    let h = Device::start("Desk").await;
    pair(&mut a, &h).await;
    make_mine(&a, &h).await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, h_id, r_id) = (a.id(), h.id(), r.id());
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.can_hold && !c.holds))
        .await;
    h.until(|core| contact_of(core, &a_id).is_some_and(|c| !c.can_hold))
        .await;
    r.accept_from(&a_id);
    // Romeo learns the desk is the phone's, so it takes the held send from it.
    r.until(|core| contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id)))
        .await;
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let to = vec![Recipient::Contact { id: r_id }];
    let sent = a.core.send(vec![a.file("tap.txt", b"one tap")], to);
    sent.await.unwrap();
    let id = a.core.outbox()[0].id.clone();
    a.core.turn_on_holding(&h_id).await.unwrap();
    let settings = h.core.settings();
    assert!(settings.hold_for_my_devices && !settings.hold_for_contacts);
    assert!(!settings.hold_right_away);
    assert_eq!(settings.hold_turned_on_by.as_deref(), Some("Phone"));
    a.core.hand_to_holder(HandOver::Queued { id }).unwrap();
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == h_id))
        .await;
    a.core.shutdown().await;

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("tap.txt"), b"one tap");

    // Switching it off on the desktop is the desktop's own change.
    holds(&h, false, false);
    assert_eq!(h.core.settings().hold_turned_on_by, None);
    for d in [h, r] {
        d.core.shutdown().await;
    }
}

/// Only My devices may turn holding on (#571), and only where it can be.
#[tokio::test(flavor = "multi_thread")]
async fn only_my_devices_turn_holding_on_and_only_at_a_desktop() {
    let (a, h) = paired().await;
    let h_id = h.id();
    let refused = a.core.turn_on_holding(&h_id).await;
    assert!(
        matches!(refused, Err(CoreError::InvalidInput { .. })),
        "{refused:?}"
    );
    assert!(!h.core.settings().hold_for_my_devices);

    let mut mine = a;
    let phone = Device::start_as("Phone", DeviceKind::Phone).await;
    pair(&mut mine, &phone).await;
    make_mine(&mine, &phone).await;
    let failed = mine.core.turn_on_holding(&phone.id()).await;
    assert!(
        matches!(&failed, Err(CoreError::InvalidInput { reason }) if reason.contains("can't hold")),
        "{failed:?}"
    );
    assert!(!phone.core.settings().hold_for_my_devices);

    // A desktop from before this says nothing of it, so it's never offered.
    let older = serde_json::json!({ "name": "Old", "kind": "computer", "photo": null });
    assert!(
        !serde_json::from_value::<crate::waft_profile::Profile>(older)
            .unwrap()
            .can_hold
    );
    for d in [mine, h, phone] {
        d.core.shutdown().await;
    }
}

/// Reads `items`'s listing from a link share on `from` into `to`'s inbox.
async fn read_listing(
    to: &Device,
    from: &mut Device,
    items: Vec<SendItem>,
) -> (Vec<(String, u64)>, iroh_blobs::api::TempTag) {
    let sent = from.core.send_one(items, Recipient::Link).await.unwrap();
    let url = from
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == sent => Some(url.clone()),
            _ => None,
        })
        .await;
    let ticket = crate::transfer::parse_link(&url).unwrap();
    let endpoint = net::ephemeral_endpoint().await.unwrap();
    let conn = endpoint
        .connect(ticket.addr().clone(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let ti = &to.core.inner;
    let res = ti
        .fetch_files(ti.node.blobs.inbox(), &conn, ticket.hash())
        .await
        .unwrap();
    endpoint.close().await;
    from.core.cancel_transfer(&sent).unwrap();
    from.finished(&sent).await;
    res
}

/// A link's listing comes in one request (#411): it proves every size and
/// keeps small files whole, so the download after a yes skips them.
#[tokio::test(flavor = "multi_thread")]
async fn a_listing_keeps_small_files_and_proves_big_ones() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let small = vec![1u8; 1000];
    let block = vec![2u8; 1024];
    let over = vec![4u8; 1025];
    let big = vec![3u8; 100 * 1024];
    let items = vec![
        b.file("small.txt", &small),
        b.file("block.bin", &block),
        b.file("over.bin", &over),
        b.file("empty.txt", b""),
        b.file("big.bin", &big),
    ];
    let (files, _listing) = read_listing(&a, &mut b, items).await;
    let sizes: Vec<_> = files.iter().map(|(n, s)| (n.as_str(), *s)).collect();
    assert_eq!(
        sizes,
        [
            ("small.txt", 1000),
            ("block.bin", 1024),
            ("over.bin", 1025),
            ("empty.txt", 0),
            ("big.bin", 100 * 1024)
        ]
    );
    let inbox = a.core.inner.node.blobs.inbox().blobs();
    for kept in [&small, &block] {
        assert!(inbox.has(iroh_blobs::Hash::new(kept)).await.unwrap());
    }
    for proven in [&over, &big] {
        assert!(!inbox.has(iroh_blobs::Hash::new(proven)).await.unwrap());
    }
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A link listing keeps at most 16 MiB of its small files (64 KiB in tests),
/// so a stranger can't fill the disk; every size is still proven.
#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_offer_keeps_no_more_than_its_cap() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let count = 70usize;
    let bodies: Vec<Vec<u8>> = (0..count)
        .map(|i| {
            let mut body = vec![0u8; 1024];
            body[..8].copy_from_slice(&(i as u64).to_le_bytes());
            body
        })
        .collect();
    let items: Vec<_> = bodies
        .iter()
        .enumerate()
        .map(|(i, body)| b.file(&format!("f{i}.bin"), body))
        .collect();
    let (files, _listing) = read_listing(&a, &mut b, items).await;
    assert_eq!(files.len(), count);
    assert!(files.iter().all(|(_, s)| *s == 1024));
    let inbox = a.core.inner.node.blobs.inbox().blobs();
    let mut kept = 0u64;
    for body in &bodies {
        if inbox.has(iroh_blobs::Hash::new(body)).await.unwrap() {
            kept += body.len() as u64;
        }
    }
    assert_eq!(kept, 64 << 10, "kept more or less than the cap");
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A link whose listing was read but whose files never were isn't served:
/// it expires (#411).
#[tokio::test(flavor = "multi_thread")]
async fn a_link_only_listed_still_expires() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(3);
    let big = b.big_file("big.bin", 2);
    let sent = b.core.send_one(vec![big], Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let ticket = crate::transfer::parse_link(&url).unwrap();
    let endpoint = net::ephemeral_endpoint().await.unwrap();
    let conn = endpoint
        .connect(ticket.addr().clone(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let ai = &a.core.inner;
    let (files, _listing) = ai
        .fetch_files(ai.node.blobs.inbox(), &conn, ticket.hash())
        .await
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Expired);
    endpoint.close().await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A closed phone woken by push reconnects over PeerDrop, receives the queued
/// direct send over PeerDrop, and saves it (#648).
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_phone_woken_over_peerdrop_takes_a_direct_send() {
    let mut a = Device::start("Alpha").await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| {
        contact_of(core, &r_id)
            .is_some_and(|c| c.online && c.push_id.as_deref() == Some(ROMEO_PUSH))
    })
    .await;
    assert!(
        !r.core.wants_presence(),
        "push wakes the phone, so no always-on foreground service"
    );

    // Phone is closed; Alpha queues a send and wakes it.
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let sent = a
        .core
        .send(
            vec![a.file("wake-direct.txt", b"woken direct over peerdrop")],
            vec![Recipient::Contact { id: r_id.clone() }],
        )
        .await
        .unwrap();
    assert_eq!(sent.queued.len(), 1);
    a.until(|_| {
        a.platform
            .wakes
            .lock()
            .unwrap()
            .contains(&ROMEO_PUSH.to_string())
    })
    .await;

    // Woken by push, the phone starts up, connects over PeerDrop and takes the send.
    let mut r = r.restart().await;
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(
        r.downloaded("wake-direct.txt"),
        b"woken direct over peerdrop"
    );
    a.until(|core| core.outbox().is_empty()).await;
    for d in [a, r] {
        d.core.shutdown().await;
    }
}

/// A recipient's own holder receives the phone's push ID in `x-hold`, triggers
/// its wake callback, and delivers the held send over PeerDrop once the closed
/// phone wakes up (#648).
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_phone_woken_by_its_own_holder_takes_a_held_send_over_x_hold() {
    let (r, h) = paired().await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    holds(&h, true, false);
    make_mine(&r, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut a, &r).await;
    let (r_id, h_id) = (r.id(), h.id());
    a.until(|core| {
        contact_of(core, &r_id).is_some_and(|c| {
            c.online
                && c.push_id.as_deref() == Some(ROMEO_PUSH)
                && c.devices.iter().any(|d| d.id == h_id && d.holds)
        })
    })
    .await;

    // Phone closes; Alpha sends and hands off to Romeo's own holder over x-hold.
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let entry = send_held(&mut a, &r_id, "wake-held.txt", b"woken held over x-hold").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    let held = h.core.inner.held.list();
    assert_eq!(held.len(), 1);
    assert_eq!(
        h.core.inner.held.push(&held[0].id, &r_id.0).as_deref(),
        Some(ROMEO_PUSH),
        "authorized own holder keeps the push ID from x-hold"
    );
    h.until(|_| {
        h.platform
            .wakes
            .lock()
            .unwrap()
            .contains(&ROMEO_PUSH.to_string())
    })
    .await;

    // Woken by its holder, the phone wakes up, takes the held send and signs the receipt.
    let mut r = r.restart().await;
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("wake-held.txt"), b"woken held over x-hold");
    a.until(|core| core.outbox().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A contact's desktop (not the sender's or recipient's own device) never
/// receives a push ID from a sender, and refuses to keep or wake on one even if
/// a peer includes `push` in `x-hold` (#648).
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_desktop_never_learns_or_wakes_with_a_push_id_over_x_hold() {
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| {
        contact_of(core, &r_id).is_some_and(|c| c.push_id.as_deref() == Some(ROMEO_PUSH))
    })
    .await;
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    // Normal hand-off to a contact's desktop omits the push ID.
    let entry = send_held(&mut a, &r_id, "no-push.txt", b"no push").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    assert!(
        entry.note.is_none(),
        "not waking through a contact's desktop"
    );
    let held = h.core.inner.held.list();
    assert_eq!(held.len(), 1);
    assert_eq!(h.core.inner.held.push(&held[0].id, &r_id.0), None);
    assert!(h.platform.wakes.lock().unwrap().is_empty());

    // Even if a sender explicitly includes `push` in `x-hold`, a HeldFor::Contacts
    // holder ignores it and never triggers a wake.
    let target = net::parse_id(&r_id.0).unwrap();
    let plain = a
        .core
        .inner
        .import(&[a.file("forced-push.txt", b"forced")])
        .await
        .unwrap();
    let sealed = a.core.inner.seal_content(&plain, &[target]).await.unwrap();
    let ask = crate::transfer::HoldAsk {
        push: Some(ROMEO_PUSH.into()),
        ..crate::transfer::HoldAsk::default()
    };
    let hand = a
        .core
        .inner
        .hand_off(
            net::parse_id(&h_id.0).unwrap(),
            &sealed,
            target,
            ask,
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(hand, crate::transfer::HandOff::Held);
    assert_eq!(
        h.core.inner.held.push(&sealed.root.to_string(), &r_id.0),
        None,
        "a contact's desktop must ignore push in x-hold"
    );
    quiet_for(Duration::from_secs(2)).await;
    assert!(
        h.platform.wakes.lock().unwrap().is_empty(),
        "contact's desktop never wakes the recipient"
    );

    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// First launch after moving from `waft/control/1` to PeerDrop v2 (#650):
/// Contacts, My devices, pairings, History, Drop folders, rules, app tokens
/// and blob-backed held sends all carry over intact, and the migrated held
/// send delivers over PeerDrop v2.
#[tokio::test(flavor = "multi_thread")]
async fn existing_install_migrates_everything_on_first_launch() {
    let sender = Device::start("Sender").await;
    let mut recipient = Device::start("Recipient").await;
    let blocked_key = iroh::SecretKey::generate().public();
    let mine_key = iroh::SecretKey::generate().public();
    let (sender_id, recipient_id) = (sender.id(), recipient.id());
    let mine_id = ContactId(mine_key.to_string());
    let blocked_id = ContactId(blocked_key.to_string());

    // Prepare a real sealed send in a pre-v2 holder's blob store (files: None).
    let holder_platform = TestPlatform::new("OldHolder", DeviceKind::Computer);
    let state_dir = holder_platform.data.path().join("state");
    let storage = Arc::new(crate::FileStorage::new(state_dir).unwrap());
    let holder_secret = iroh::SecretKey::generate();
    holder_platform
        .store_secret("device-key", &holder_secret.to_bytes())
        .unwrap();
    let holder_id = ContactId(holder_secret.public().to_string());

    // Seal a file on `sender` for `recipient`, then write its ciphertext
    // collection directly into the holder's serving blob store with a legacy
    // `waft-held-*` tag, as a pre-PeerDrop-v2 holder did.
    let plain_body = b"carried over from waft/control/1";
    let plain = sender
        .core
        .inner
        .import(&[sender.file("migrated.txt", plain_body)])
        .await
        .unwrap();
    let recipient_key = net::parse_id(&recipient_id.0).unwrap();
    let sealed = sender
        .core
        .inner
        .seal_content(&plain, &[recipient_key])
        .await
        .unwrap();
    let header = sealed.sealed.clone().unwrap();
    let legacy_root = sealed.root;
    let legacy_size = sealed.total;

    // Copy the ciphertext collection into the holder's pre-v2 blob store.
    {
        let blobs = crate::blobs::Blobs::open(holder_platform.data_dir(), None)
            .await
            .unwrap();
        let src = sender.core.inner.node.blobs.serving();
        let col = iroh_blobs::format::collection::Collection::load(legacy_root, src)
            .await
            .unwrap();
        let mut dst_col = iroh_blobs::format::collection::Collection::default();
        for (name, hash) in col.iter() {
            let bytes = src.get_bytes(*hash).await.unwrap();
            let added = blobs.serving().add_bytes(bytes).temp_tag().await.unwrap();
            dst_col.push(name.clone(), added.hash());
        }
        let stored = dst_col.store(blobs.serving()).await.unwrap();
        assert_eq!(stored.hash(), legacy_root);
        let tag_name = format!(
            "waft-held-{}",
            blake3::hash(format!("{legacy_root}\0{}", recipient_id.0).as_bytes()).to_hex()
        );
        blobs
            .serving()
            .tags()
            .set(tag_name, iroh_blobs::HashAndFormat::hash_seq(legacy_root))
            .await
            .unwrap();
        blobs.shutdown().await;
    }

    // Write pre-v2 persisted state files directly to `FileStorage`.
    let drop_dir = tempfile::tempdir().unwrap();
    let save_dir = tempfile::tempdir().unwrap();
    let save_dir_str = save_dir.path().to_string_lossy().into_owned();
    let drop_dir_str = drop_dir.path().to_string_lossy().into_owned();

    let now = crate::history::now_ms();
    let contacts_json = serde_json::json!([
        {
            "id": mine_id.0,
            "name": "My Phone",
            "kind": "myDevice",
            "seals": true,
            "protocol": 3,
            "appVersion": "0.14.0",
            "blocked": false,
            "online": false,
            "pairedAtMs": now - 10_000,
            "deviceKind": "phone"
        },
        {
            "id": recipient_id.0,
            "name": "Recipient",
            "kind": "person",
            "seals": true,
            "protocol": 3,
            "blocked": false,
            "online": false,
            "pairedAtMs": now - 9_000,
            "deviceKind": "computer",
            "saveDir": save_dir_str,
            "acceptedDropFolders": [{ "id": "df-in", "name": "Scans", "saveTo": { "kind": "directory", "path": save_dir_str } }]
        },
        {
            "id": blocked_id.0,
            "name": "Blocked",
            "kind": "person",
            "seals": true,
            "protocol": 3,
            "blocked": true,
            "online": false,
            "pairedAtMs": now - 8_000,
            "deviceKind": "computer"
        }
    ]);
    storage
        .save("contacts", &contacts_json.to_string())
        .unwrap();

    let my_devices_json = serde_json::json!([
        { "id": holder_id.0, "name": "OldHolder", "kind": "computer", "member": true, "at_ms": now - 5_000 },
        { "id": mine_id.0, "name": "My Phone", "kind": "phone", "member": true, "at_ms": now - 5_000 }
    ]);
    storage
        .save("my_devices", &my_devices_json.to_string())
        .unwrap();

    let settings_json = serde_json::json!({
        "deviceName": "Migrated Desk",
        "discoverability": "contactsOnly",
        "autoAcceptFromMyDevices": false,
        "holdForMyDevices": true,
        "holdForContacts": true
    });
    storage
        .save("settings", &settings_json.to_string())
        .unwrap();

    let history_json = serde_json::json!([
        {
            "id": "legacy-tx-1",
            "direction": "send",
            "items": [{ "name": "old-report.pdf", "size": 4096 }],
            "recipients": [{ "kind": "contact", "id": recipient_id.0 }],
            "route": null,
            "outcome": { "kind": "completed" },
            "startedAtMs": now - 65_000,
            "finishedAtMs": now - 60_000
        }
    ]);
    storage.save("history", &history_json.to_string()).unwrap();

    let drop_folders_json = serde_json::json!([
        {
            "id": "df-out-1",
            "contact": recipient_id.0,
            "path": drop_dir_str,
            "name": "OutboxDrop",
            "paused": false,
            "declined": false,
            "sent": 3
        }
    ]);
    storage
        .save("drop_folders", &drop_folders_json.to_string())
        .unwrap();

    // Legacy held send record: `HeldSend` is flattened, and `files` is absent
    // (pre-PeerDrop-v2 blob-backed hold).
    let held_json = serde_json::json!([
        {
            "id": legacy_root.to_string(),
            "fromDevice": sender_id.0,
            "forDevice": recipient_id.0,
            "size": legacy_size,
            "group": "contacts",
            "expiresAtMs": now + 7 * 24 * 60 * 60 * 1000,
            "header": header,
            "also": [],
            "standby": false
        }
    ]);
    storage.save("held", &held_json.to_string()).unwrap();

    // Legacy PeerDrop app token file on disk.
    let token_state = crate::app_tokens::open(holder_platform.data_dir()).unwrap();
    let mut app_token = peerdrop::token::Token::new(
        peerdrop::token::Grant::Push(save_dir_str.clone()),
        peerdrop::token::Policy::AutoAccept,
    );
    app_token.label = Some("Legacy CLI".into());
    let app_token_id = app_token.id();
    token_state.issue(&app_token).unwrap();
    drop(token_state);

    // Pair `sender` and `recipient` so `recipient` accepts the migrated held send signed by `sender`,
    // and add `holder` to `recipient`'s contacts (as on a pre-v2 install where both had paired).
    pair(&mut recipient, &sender).await;
    recipient.accept_from(&sender_id);
    recipient
        .core
        .inner
        .save_paired(holder_secret.public(), "OldHolder", DeviceKind::Computer)
        .unwrap();

    // First launch after upgrade!
    let holder = Core::start(holder_platform.clone(), storage.clone())
        .await
        .unwrap();
    assert_eq!(holder.my_device().id, holder_id.0);
    assert_eq!(holder.my_device().name, "Migrated Desk");
    assert!(!holder.settings().auto_accept_from_my_devices);
    assert!(holder.settings().hold_for_my_devices);
    assert!(holder.settings().hold_for_contacts);

    // Contacts, My devices, save_dir, accepted Drop folders, History, Drop folders, app tokens.
    let contacts = holder.contacts();
    assert_eq!(contacts.len(), 3);
    assert!(
        contacts
            .iter()
            .any(|c| c.id == mine_id && c.kind == ContactKind::MyDevice)
    );
    let rec_contact = contacts.iter().find(|c| c.id == recipient_id).unwrap();
    assert_eq!(rec_contact.save_dir.as_deref(), Some(save_dir_str.as_str()));
    assert_eq!(rec_contact.accepted_drop_folders.len(), 1);
    assert_eq!(holder.history().len(), 1);
    assert_eq!(holder.history()[0].id.0, "legacy-tx-1");
    assert_eq!(holder.drop_folders().len(), 1);
    assert_eq!(holder.drop_folders()[0].id, "df-out-1");
    let tokens = holder.app_tokens().unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].id, app_token_id);
    assert_eq!(tokens[0].label, "Legacy CLI");

    // Existing unblocked contacts are imported as PeerDrop paired peers; blocked ones are not.
    assert!(holder.inner.app_state.paired(&mine_id.0).unwrap().is_some());
    assert!(
        holder
            .inner
            .app_state
            .paired(&recipient_id.0)
            .unwrap()
            .is_some()
    );
    assert!(
        holder
            .inner
            .app_state
            .paired(&blocked_id.0)
            .unwrap()
            .is_none()
    );
    // Unblocking a pre-existing blocked contact imports its pairing too.
    holder.set_contact_blocked(&blocked_id, false).unwrap();
    assert!(
        holder
            .inner
            .app_state
            .paired(&blocked_id.0)
            .unwrap()
            .is_some()
    );

    // The legacy blob-backed held send migrated to files and delivers over PeerDrop v2!
    let (dir, sizes) = holder
        .inner
        .held
        .files(&legacy_root.to_string(), &recipient_id.0)
        .expect("legacy held send migrated to files");
    assert_eq!(sizes.len(), 1);
    assert!(dir.join("0").exists());

    // Let the holder's background holding loop deliver the migrated held send to `recipient`.
    recipient
        .until(|_| recipient.downloads_dir().join("migrated.txt").exists())
        .await;
    assert_eq!(recipient.downloaded("migrated.txt"), plain_body);

    holder.shutdown().await;
    sender.core.shutdown().await;
    recipient.core.shutdown().await;
}

/// An older Waft connecting on `waft/control/1` gets a framed `Unsupported`
/// reply and `"update Waft"` close reason instead of hanging or failing
/// silently, and the new Waft flags that known contact as outdated (#650).
#[tokio::test(flavor = "multi_thread")]
async fn an_older_waft_on_waft_control_1_is_told_to_update() {
    let (a, older_peer) = paired().await;
    make_mine(&a, &older_peer).await;
    let older_id = older_peer.id();
    let older_secret = older_peer.core.inner.node.endpoint.secret_key().clone();
    older_peer.core.shutdown().await;
    seen_offline(&a, &older_id).await;
    // Clear `last_seen_ms` and give it a pre-v2 protocol so we can verify
    // `OutdatedControl` marks it seen as older.
    a.core
        .inner
        .contacts
        .update(&older_id, |c| {
            c.last_seen_ms = None;
            c.protocol = 3;
        })
        .unwrap();

    // Dial `a` with `older_peer`'s device key on the retired `waft/control/1` ALPN.
    let legacy = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(older_secret)
        .relay_mode(net::relay_mode())
        .bind()
        .await
        .unwrap();
    let conn = legacy
        .connect(a.core.inner.node.endpoint.addr(), b"waft/control/1")
        .await
        .unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    let probe = b"\"Probe\"";
    send.write_all(&(probe.len() as u32).to_be_bytes())
        .await
        .unwrap();
    send.write_all(probe).await.unwrap();
    let _ = send.finish();

    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await.unwrap();
    let len = u32::from_be_bytes(len_buf) as usize;
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await.unwrap();
    assert_eq!(body, b"\"Unsupported\"");

    let reason = conn.closed().await;
    assert!(
        matches!(
            &reason,
            iroh::endpoint::ConnectionError::ApplicationClosed(close)
                if close.reason.as_ref() == b"update Waft"
        ),
        "expected update Waft close reason, got {reason:?}"
    );
    a.until(|core| {
        contact_of(core, &older_id).is_some_and(|c| {
            c.last_seen_ms.is_some() && c.protocol < crate::waft_profile::PROTOCOL_VERSION
        })
    })
    .await;

    legacy.close().await;
    a.core.shutdown().await;
}

/// Meeting an older Waft (an endpoint that only speaks `waft/control/1`, or
/// an older invite/request link without a `pdt_` token) tells the user to
/// update Waft instead of hanging or failing silently (#650).
#[tokio::test(flavor = "multi_thread")]
async fn meeting_an_older_waft_endpoint_or_link_says_to_update() {
    let mut a = Device::start("Alpha").await;
    let old = raw_endpoint(vec![b"waft/control/1".to_vec()]).await;
    let listener = old.clone();
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            let _ = incoming.await;
        }
    });
    // Teach `a` the old endpoint's direct address so the QUIC handshake reaches it.
    let known = a
        .core
        .inner
        .node
        .endpoint
        .connect(old.addr(), b"waft/control/1")
        .await
        .unwrap();

    // 1. Direct send to an older Waft endpoint fails with an update-Waft message.
    let sent = a
        .core
        .send_one(
            vec![a.file("hi.txt", b"hello")],
            Recipient::Nearby {
                device_id: old.id().to_string(),
            },
        )
        .await
        .unwrap();
    let TransferOutcome::Failed { error } = a.finished(&sent).await else {
        panic!("expected failure talking to older Waft");
    };
    assert!(
        error.to_string().contains("older version of Waft")
            && error.to_string().contains("update Waft"),
        "{error}"
    );

    // 2. Joining an old-format invite link (no `pdt_` token) says to update Waft.
    let old_invite_payload = serde_json::json!({
        "addr": old.addr(),
        "token": "deadbeef12345678",
    });
    let encoded = data_encoding::BASE64URL_NOPAD.encode(old_invite_payload.to_string().as_bytes());
    let old_invite = format!("waft://pair#{encoded}");
    let err = a.core.pair_by_link(&old_invite).await.unwrap_err();
    assert!(
        err.to_string().contains("older version of Waft")
            && err.to_string().contains("update Waft"),
        "{err}"
    );

    // 3. Sending to an old-format request link (no `pdt_` token) says to update Waft.
    let old_req = format!(
        "https://usewaft.app/request#{}.oldtoken123.OldDesk",
        old.id()
    );
    let sent = a
        .core
        .send_one(
            vec![a.file("req.txt", b"hi")],
            Recipient::Request { link: old_req },
        )
        .await
        .unwrap();
    let TransferOutcome::Failed { error } = a.finished(&sent).await else {
        panic!("expected failure on old request link");
    };
    assert!(
        error.to_string().contains("older version of Waft")
            && error.to_string().contains("update Waft"),
        "{error}"
    );

    drop(known);
    old.close().await;
    a.core.shutdown().await;
}
