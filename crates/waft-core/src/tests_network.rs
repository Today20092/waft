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

mod bench;
mod codes;
mod devices;
mod discovery;
mod drop_folders;
mod holders;
mod links;
mod offers;
mod pairings;
mod paused_sends;
mod queued_sends;
mod receiving;
mod relays;
mod rest;
mod sending;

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
    // This file and every file under `tests_network/`.
    let src = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src");
    let (mut files, mut dirs) = (
        vec![src.join("tests_network.rs")],
        vec![src.join("tests_network")],
    );
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { &mut dirs } else { &mut files }.push(path);
        }
    }
    let count = |file| {
        std::fs::read_to_string(file)
            .unwrap()
            .matches(needle)
            .count()
    };
    let bare: usize = files.iter().map(count).sum();
    assert_eq!(
        bare, 1,
        "a file of tests_network calls {needle} outside `nap`. To wait for something to \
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
    invite: Mutex<HeadlessInvite>,
    /// When set, the next item read waits for it: an import that takes a while.
    gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    /// Taken by the next read of its file; see [`stall_source`].
    stall: Mutex<Option<Stall>>,
    /// The push ID this device gives Contacts, as Android with Play Services would.
    pub(crate) push: Mutex<Option<String>>,
    /// The push IDs this device asked to wake: the fake push seam.
    wakes: Mutex<Vec<String>>,
    /// Sends no wakes, as the browser (#435).
    no_wake: std::sync::atomic::AtomicBool,
    /// Each call to keep the app running, in order.
    awake: Mutex<Vec<bool>>,
    /// Taken when the next picked-folder receive stops.
    pub(crate) sink_stop: WriteStop,
    /// A file another app saves into the picked folder during the next write.
    appears: Arc<Mutex<Option<String>>>,
    /// The picked folder's next file, once in place, waits here to close.
    closing: Arc<Mutex<Option<Gate>>>,
    /// Each write to the picked folder blocks for this many milliseconds.
    slow_ms: Arc<std::sync::atomic::AtomicU64>,
    opened_existing: Arc<Mutex<Vec<String>>>,
    /// The picked folder can't say which files it has.
    unlisted: Arc<std::sync::atomic::AtomicBool>,
    /// A file another app saves into the picked folder as the next file closes.
    appears_late: Arc<Mutex<Option<String>>>,
    /// Its Bluetooth and Wi-Fi, when it has them (issue #573).
    radio: Mutex<Option<Arc<dyn PeerLink>>>,
}

/// After this many bytes, wait for a signal or fail if there's no signal.
type WriteStop = Arc<Mutex<Option<(u64, Option<Arc<tokio::sync::Notify>>)>>>;

/// A file to send that stalls: once let go, it gives its first bytes and never ends.
struct Stall {
    path: String,
    bytes: u64,
    go: tokio::sync::oneshot::Receiver<()>,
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
    stop: WriteStop,
    appears: Arc<Mutex<Option<String>>>,
    closing: Arc<Mutex<Option<Gate>>>,
    slow_ms: Arc<std::sync::atomic::AtomicU64>,
    opened_existing: Arc<Mutex<Vec<String>>>,
    unlisted: Arc<std::sync::atomic::AtomicBool>,
    appears_late: Arc<Mutex<Option<String>>>,
}

impl TreeSink {
    fn another_app_saves(&self) {
        if let Some(name) = self.appears_late.lock().unwrap().take() {
            std::fs::write(self.at(&name), b"not from a peer").unwrap();
        }
    }
    fn at(&self, name: &str) -> PathBuf {
        self.dir.join(name.replace('/', "_"))
    }
    fn part(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{}.part", name.replace('/', "_")))
    }
}

impl FileSink for TreeSink {
    fn exists(&self, path: String) -> BoxFuture<Result<bool>> {
        let there = match self.unlisted.load(std::sync::atomic::Ordering::Relaxed) {
            true => Err(CoreError::storage("the folder can't be listed")),
            false => Ok(self.at(&path).exists()),
        };
        Box::pin(async move { there })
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
        if let Some((left, resume)) = stop.take() {
            if (data.len() as u64) > left {
                if let Some(resume) = resume {
                    let open = self.open.lock().unwrap();
                    let file = open.as_ref().expect("a file is open").0.try_clone();
                    return Box::pin(async move {
                        resume.notified().await;
                        file.and_then(|mut f| f.write_all(&data))
                            .map_err(CoreError::storage)
                    });
                }
                return Box::pin(async { Err(CoreError::storage("the disk is full")) });
            }
            *stop = Some((left - data.len() as u64, resume));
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
        self.another_app_saves();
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

    fn close_new(&self) -> BoxFuture<Result<Option<String>>> {
        self.another_app_saves();
        let used = (self.open.lock().unwrap().as_ref()).is_some_and(|f| self.at(&f.2).exists());
        match used {
            true => Box::pin(async { Err(CoreError::storage("the name is used")) }),
            false => self.close(),
        }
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
        self.opened_existing.lock().unwrap().push(path.clone());
        let file = std::fs::File::open(self.at(&path)).ok();
        let existing = file.and_then(|f| {
            Some(crate::Existing {
                at: format!("content://saved/{path}"),
                len: f.metadata().ok()?.len(),
                modified: f.metadata().ok()?.modified().ok(),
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
            invite: Mutex::new(HeadlessInvite::Owner),
            gate: Mutex::default(),
            stall: Mutex::default(),
            push: Mutex::default(),
            wakes: Mutex::default(),
            no_wake: Default::default(),
            awake: Mutex::default(),
            sink_stop: Arc::default(),
            appears: Arc::default(),
            closing: Arc::default(),
            slow_ms: Arc::default(),
            opened_existing: Arc::default(),
            unlisted: Arc::default(),
            appears_late: Arc::default(),
            radio: Mutex::default(),
        })
    }
}

impl Platform for TestPlatform {
    fn peer_link(&self) -> Option<Arc<dyn PeerLink>> {
        self.radio.lock().unwrap().clone()
    }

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

    fn headless_invite(&self) -> HeadlessInvite {
        if self.headless() {
            *self.invite.lock().unwrap()
        } else {
            HeadlessInvite::Closed
        }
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
        let stall = (self.stall.lock().unwrap())
            .take_if(|s| matches!(&source, ItemSource::Path { path } if *path == s.path));
        Box::pin(async move {
            if let Some(Stall { path, bytes, go }) = stall {
                let _ = go.await;
                let mut data = std::fs::read(path).unwrap();
                let size = data.len() as u64;
                data.truncate(bytes as usize);
                let (tx, chunks) = tokio::sync::mpsc::channel(1);
                tx.try_send(Ok(data)).unwrap();
                // Dropping `tx` would end the file.
                tokio::spawn(async move { tx.closed().await });
                return Ok(ItemData::Chunks { size, chunks });
            }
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
                opened_existing: self.opened_existing.clone(),
                unlisted: self.unlisted.clone(),
                appears_late: self.appears_late.clone(),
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

    /// A phone with `radio` and no mDNS, so only its radio finds others.
    pub(crate) async fn start_with_radio(name: &str, radio: Arc<peer_link::memory::Radio>) -> Self {
        let platform = TestPlatform::new(name, DeviceKind::Phone);
        *platform.radio.lock().unwrap() = Some(radio.clone());
        // The hotspot is its only network. Another route between the two, over
        // this PC's own Wi-Fi or VPN, would outlive it, and Waft rightly keeps
        // that.
        let only_hotspot: net::EndpointHook = Arc::new(move |builder, _| {
            builder
                .clear_ip_transports()
                .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0))
                .unwrap()
                .hooks(radio.only_on_wifi())
        });
        let open = Self::open(platform, Arc::default());
        let device = net::ENDPOINT_HOOK.scope(only_hotspot, open).await;
        let node = &device.core.inner.node;
        for mdns in [&node.mdns, &node.peerdrop_mdns] {
            mdns.off.store(true, std::sync::atomic::Ordering::SeqCst);
            mdns.stop();
        }
        device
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

fn nobody_answered() -> TransferOutcome {
    TransferOutcome::Failed {
        error: CoreError::NoAnswer,
    }
}

/// How long the person at `d` has to answer an offer.
fn answers_within(d: &Device, time: Duration) {
    *crate::platform::lock(&d.core.inner.transfers.prompt_wait) = time;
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

/// A bare endpoint, standing in for a hostile or fake peer.
async fn raw_endpoint(alpns: Vec<Vec<u8>>) -> iroh::Endpoint {
    iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .relay_mode(net::relay_mode())
        .alpns(alpns)
        .bind()
        .await
        .unwrap()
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
/// hanging until cancelled or the test lets the pending write finish.
pub(crate) fn stop_writes_after(a: &Device, bytes: u64, hang: bool) -> Arc<tokio::sync::Notify> {
    let resume = Arc::new(tokio::sync::Notify::new());
    *a.platform.sink_stop.lock().unwrap() = Some((bytes, hang.then(|| resume.clone())));
    resume
}

/// Makes the next read of `item` on `b` wait for the returned sender, then give
/// only its first `bytes`. The receiver can't finish the file, so a cancel wins
/// however late it takes effect (#829). Call it once the offer is there:
/// listing the files for the offer opens them too.
fn stall_source(b: &Device, item: &SendItem, bytes: u64) -> tokio::sync::oneshot::Sender<()> {
    let ItemSource::Path { path } = &item.source else {
        panic!("not a file: {item:?}")
    };
    let (let_go, go) = tokio::sync::oneshot::channel();
    *b.platform.stall.lock().unwrap() = Some(Stall {
        path: path.clone(),
        bytes,
        go,
    });
    let_go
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

fn saved_names(device: &Device) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(device.downloads_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn part_len(a: &Device, name: &str) -> Option<u64> {
    let part = a.platform.downloads.path().join(format!("{name}.part"));
    std::fs::metadata(part).ok().map(|m| m.len())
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

const ROMEO_PUSH: &str = "push-id-of-romeo-0123";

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

fn received(d: &Device) -> usize {
    d.core
        .history()
        .iter()
        .filter(|row| row.direction == Direction::Receive)
        .count()
}

/// The next offer this device is asked about.
async fn offered(a: &mut Device) -> IncomingOffer {
    a.wait(|e| match e {
        CoreEvent::IncomingOffer(o) if !o.declined => Some(o.clone()),
        _ => None,
    })
    .await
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

/// Makes `a` and `b` contacts by hand, as a link without an IP address can't pair them.
fn meet(a: &Device, b: &Device) {
    for (me, peer) in [(a, b), (b, a)] {
        let contact = Contact::new(peer.id(), &peer.platform.name, DeviceKind::Computer);
        me.core.inner.contacts.upsert(contact).unwrap();
        me.core.inner.import_paired();
    }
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
