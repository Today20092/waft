//! Two (or three) in-process Cores talking over loopback, through the `Core`
//! interface only. The relay never answers in tests (`net::relay_mode`), so
//! everything here runs on direct addresses, as on an offline LAN.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::broadcast;

use crate::*;

const WAIT: Duration = Duration::from_secs(60);

struct TestPlatform {
    name: String,
    secrets: Mutex<Vec<(String, Vec<u8>)>>,
    data: tempfile::TempDir,
    downloads: tempfile::TempDir,
    notes: Mutex<Vec<String>>,
}

impl TestPlatform {
    fn new(name: &str) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            secrets: Mutex::default(),
            data: tempfile::tempdir().unwrap(),
            downloads: tempfile::tempdir().unwrap(),
            notes: Mutex::default(),
        })
    }
}

impl Platform for TestPlatform {
    fn default_device_name(&self) -> String {
        self.name.clone()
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
        self.notes.lock().unwrap().push(note.title);
    }

    /// `fd:<path>` stands in for an Android content URI: handed over as an open file.
    fn read_item(&self, source: ItemSource) -> BoxFuture<Result<ItemData>> {
        Box::pin(async move {
            match source {
                ItemSource::Path { path } => Ok(match path.strip_prefix("fd:") {
                    Some(path) => ItemData::File(std::fs::File::open(path).unwrap()),
                    None => ItemData::Path(path.into()),
                }),
                ItemSource::Browser { .. } => Err(CoreError::unimplemented("browser")),
            }
        })
    }

    fn keep_alive(&self, _: bool) {}

    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.data.path().to_owned())
    }

    fn download_dir(&self) -> Option<PathBuf> {
        Some(self.downloads.path().to_owned())
    }
}

struct Device {
    core: Core,
    platform: Arc<TestPlatform>,
    events: broadcast::Receiver<CoreEvent>,
}

impl Device {
    async fn start(name: &str) -> Self {
        let platform = TestPlatform::new(name);
        let core = Core::start(platform.clone(), Arc::new(MemoryStorage::default()))
            .await
            .unwrap();
        // Nobody on the test LAN should see these devices.
        core.set_discoverability(Discoverability::ContactsOnly)
            .unwrap();
        let events = core.subscribe();
        Self {
            core,
            platform,
            events,
        }
    }

    fn id(&self) -> ContactId {
        ContactId(self.core.my_device().id)
    }

    /// Waits for the first event `pick` returns something for.
    async fn wait<T>(&mut self, mut pick: impl FnMut(&CoreEvent) -> Option<T>) -> T {
        tokio::time::timeout(WAIT, async {
            loop {
                match self.events.recv().await {
                    Ok(event) => {
                        if let Some(found) = pick(&event) {
                            return found;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(e) => panic!("events closed: {e}"),
                }
            }
        })
        .await
        .expect("event in time")
    }

    async fn finished(&mut self, id: &TransferId) -> TransferOutcome {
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
    async fn until(&self, mut check: impl FnMut(&Core) -> bool) {
        tokio::time::timeout(WAIT, async {
            while !check(&self.core) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("state in time");
    }

    async fn conflict(&mut self) -> ReceiveConflict {
        self.wait(|e| match e {
            CoreEvent::ReceiveConflict(c) => Some(c.clone()),
            _ => None,
        })
        .await
    }

    async fn incoming(&mut self) -> TransferId {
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

    fn file(&self, name: &str, contents: &[u8]) -> SendItem {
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

    fn downloaded(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.platform.downloads.path().join(name)).unwrap()
    }

    /// Shares `item` by link; the transfer and its URL.
    async fn share(&mut self, item: SendItem) -> (TransferId, String) {
        let sent = self.core.send(vec![item], Recipient::Link).await.unwrap();
        let url = self
            .wait(|e| match e {
                CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::LinkReady { url },
                    ..
                }) => Some(url.clone()),
                _ => None,
            })
            .await;
        (sent, url)
    }
}

/// `a` invites, `b` joins by link; both end up with the other as a contact.
async fn paired() -> (Device, Device) {
    let mut a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    let invite = a.core.create_invite_link().await.unwrap();
    assert_eq!(invite.code.len(), 9, "XXXX-XXXX");
    let host = async {
        let request = a
            .wait(|e| match e {
                CoreEvent::PairRequest(r) => Some(r.clone()),
                _ => None,
            })
            .await;
        assert_eq!(request.name, "Bravo");
        assert!(request.via_link && request.code.is_none());
        a.core.respond_to_pair_request(&request.id, true).unwrap();
        let closed = a
            .wait(|e| match e {
                CoreEvent::PairRequestClosed(id) => Some(id.clone()),
                _ => None,
            })
            .await;
        assert_eq!(closed, request.id, "the sheet closes once answered");
    };
    let (contact, ()) = tokio::join!(b.core.pair_by_link(&invite.url), host);
    let contact = contact.unwrap();
    assert_eq!(contact.id, a.id());
    assert_eq!(contact.name, "Alpha", "the profile name arrives on pairing");
    let b_id = b.id();
    a.until(|core| core.contacts().iter().any(|c| c.id == b_id && c.online))
        .await;
    (a, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_then_send_on_the_lan_and_resend_from_history() {
    let (mut a, mut b) = paired().await;
    a.core.set_contact_trusted(&b.id(), true).unwrap();

    let item = b.file("hello.txt", b"hello over the lan");
    let sent = b
        .core
        .send(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_ne!(got, sent, "the receiver mints its own transfer id");
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("hello.txt"), b"hello over the lan");
    a.until(|_| {
        a.platform
            .notes
            .lock()
            .unwrap()
            .contains(&"Received".to_owned())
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
    assert!(received.saved_to.unwrap().ends_with("hello.txt"));

    // Resend: same bytes, same name, so the receiver is asked about the conflict.
    let again = b.core.resend(&sent).await.unwrap();
    let got = a.incoming().await;
    let conflict = a.conflict().await;
    assert_eq!(conflict.transfer, got);
    assert_eq!(conflict.names, vec!["hello.txt".to_owned()]);
    a.core.resolve_conflict(&got, false).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("hello (1).txt"), b"hello over the lan");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_untrusted_offer_waits_and_replace_overwrites() {
    let (mut a, mut b) = paired().await;
    std::fs::write(a.platform.downloads.path().join("note.txt"), b"old").unwrap();

    let sent = b
        .core
        .send(
            vec![b.file("note.txt", b"new")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let offer = a
        .wait(|e| match e {
            CoreEvent::IncomingOffer(o) => Some(o.clone()),
            _ => None,
        })
        .await;
    assert_eq!(offer.from, b.id());
    assert_eq!(offer.items[0].name, "note.txt");
    a.core.respond_to_offer(&offer.id, true).unwrap();
    let got = offer.id;
    a.conflict().await;
    a.core.resolve_conflict(&got, true).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("note.txt"), b"new");

    // Declining: the sender sees `declined`.
    let sent = b
        .core
        .send(
            vec![b.file("no.txt", b"x")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    a.wait(|e| matches!(e, CoreEvent::IncomingOffer(_)).then_some(()))
        .await;
    a.core.respond_to_offer(&got, false).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    assert!(matches!(
        b.finished(&sent).await,
        TransferOutcome::Failed { .. }
    ));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_at_the_conflict_question_drops_the_partial_download() {
    let (mut a, b) = paired().await;
    a.core.set_contact_trusted(&b.id(), true).unwrap();
    std::fs::write(a.platform.downloads.path().join("note.txt"), b"old").unwrap();
    // The question and the transfer both wake on cancel, so one try can pass
    // by luck.
    for _ in 0..16 {
        let item = b.file("note.txt", b"new");
        let to = Recipient::Contact { id: a.id() };
        b.core.send(vec![item], to).await.unwrap();
        let got = a.incoming().await;
        a.conflict().await;
        a.core.cancel_transfer(&got).unwrap();
        assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
        let tags = a.core.inner.node.store.tags();
        let partials = tags.list_prefix("waft-recv-").await.unwrap();
        assert_eq!(n0_future::StreamExt::count(partials).await, 0);
    }
    assert_eq!(a.downloaded("note.txt"), b"old");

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
        .send(
            vec![stranger.file("spam.txt", b"spam")],
            Recipient::Nearby {
                device_id: a.id().0,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        stranger.finished(&sent).await,
        TransferOutcome::Failed { .. }
    ));
    // Visible to everyone, but the stranger isn't in this device's Nearby list.
    a.core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    let sent = stranger
        .core
        .send(
            vec![stranger.file("spam2.txt", b"spam")],
            Recipient::Nearby {
                device_id: a.id().0,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        stranger.finished(&sent).await,
        TransferOutcome::Failed { .. }
    ));
    assert!(a.core.contacts().is_empty());
    assert!(a.core.history().is_empty());

    a.core.shutdown().await;
    stranger.core.shutdown().await;
}

/// Offers `items` from `b` to `to` by hand, claiming `claimed` as the list
/// (and `addr` as the fallback address), and returns the first reply.
async fn raw_offer(
    b: &Device,
    to: &ContactId,
    items: &[SendItem],
    claimed: Vec<ItemSummary>,
    addr: Option<iroh::EndpointAddr>,
) -> String {
    let peer = net::parse_id(&to.0).unwrap();
    let content = b.core.inner.import(items).await.unwrap();
    b.core.inner.node.guests.invite(content.root, peer);
    let conn = b.core.inner.control_conn(peer).await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    let offer = wire::Request::Offer(wire::OfferMsg {
        transfer: TransferId::random(),
        items: claimed,
        root: content.root.to_string(),
        addr: addr.unwrap_or_else(|| b.core.inner.node.endpoint.addr()),
    });
    wire::write(&mut send, &offer).await.unwrap();
    let reply: wire::Reply = wire::read(&mut recv).await.unwrap();
    format!("{reply:?}")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forged_offer_is_refused() {
    let (mut a, b) = paired().await;
    let a_id = a.id();
    let items = vec![b.file("real.txt", b"twelve bytes")];
    let lie = |name: &str, size| {
        vec![ItemSummary {
            name: name.into(),
            size,
        }]
    };
    assert_eq!(
        raw_offer(&b, &a_id, &items, lie("real.txt", 1), None).await,
        "Refused"
    );
    assert_eq!(
        raw_offer(&b, &a_id, &items, lie("cute.jpg", 12), None).await,
        "Refused"
    );
    assert_eq!(
        raw_offer(&b, &a_id, &items, lie("CON.txt", 12), None).await,
        "Refused"
    );
    let elsewhere: iroh::EndpointAddr = iroh::SecretKey::generate().public().into();
    assert_eq!(
        raw_offer(&b, &a_id, &items, lie("real.txt", 12), Some(elsewhere)).await,
        "Refused",
        "the fallback address must be the sender's"
    );
    assert!(a.core.history().is_empty());

    // The truth is asked about, with the verified list and a local id.
    let asked = async {
        let offer = a
            .wait(|e| match e {
                CoreEvent::IncomingOffer(o) => Some(o.clone()),
                _ => None,
            })
            .await;
        a.core.respond_to_offer(&offer.id, false).unwrap();
        offer
    };
    let (offer, reply) = tokio::join!(
        asked,
        raw_offer(&b, &a_id, &items, lie("real.txt", 12), None)
    );
    assert_eq!(reply, "Refused", "declined by the user");
    assert_eq!(offer.items, lie("real.txt", 12));
    assert_eq!(offer.from, b.id());

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_mid_transfer_cuts_it_off() {
    let (mut a, mut b) = paired().await;
    a.core.set_contact_trusted(&b.id(), true).unwrap();
    let big = vec![7u8; 96 * 1024 * 1024];
    let sent = b
        .core
        .send(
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
            .send(vec![b.file("x", b"x")], Recipient::Contact { id: a.id() })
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
    let sent = b.core.send(vec![pic], Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url },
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

#[tokio::test(flavor = "multi_thread")]
async fn a_link_with_an_oversized_list_of_files_is_refused() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // One name alone passes the 4 MiB a receiver reads for a share's names.
    let mut item = b.file("big", b"x");
    item.name = "n".repeat(4 << 20);
    let (_, url) = b.share(item).await;
    let received = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await;
    assert_eq!(
        received,
        Err(CoreError::InvalidInput {
            reason: "this share's list of files is unusable".into()
        })
    );
    assert!(a.core.history().is_empty());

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
    let entry = b
        .core
        .enqueue(a_id.clone(), vec![b.file("later.txt", b"queued")])
        .unwrap();
    assert_eq!(b.core.outbox()[0].state, OutboxState::Queued);

    // `a` comes back: presence reconnects and the outbox delivers.
    a.core.set_contact_blocked(&b_id, false).unwrap();
    a.core.set_contact_trusted(&b_id, true).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("later.txt"), b"queued");
    b.wait(|e| match e {
        CoreEvent::Outbox(list) => list.iter().all(|e| e.id != entry.id).then_some(()),
        _ => None,
    })
    .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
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

/// Sends to a fake device that answers the offer with `replies`; the error the
/// transfer finishes with, which is also the failure notification's text.
async fn send_to_hostile_receiver(replies: Vec<serde_json::Value>) -> CoreError {
    let mut b = Device::start("Bravo").await;
    let fake = raw_endpoint(vec![CONTROL_ALPN.to_vec()]).await;
    let listener = fake.clone();
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            let replies = replies.clone();
            tokio::spawn(async move {
                let conn = incoming.await.unwrap();
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    if wire::read::<wire::Request>(&mut recv).await.is_ok() {
                        for reply in &replies {
                            wire::write(&mut send, reply).await.unwrap();
                        }
                    }
                    let _ = send.finish();
                    let _ = send.stopped().await;
                }
            });
        }
    });
    // Teaches `b` the fake's address, as mDNS would.
    let known = b
        .core
        .inner
        .node
        .endpoint
        .connect(fake.addr(), CONTROL_ALPN)
        .await
        .unwrap();
    let to = Recipient::Nearby {
        device_id: fake.id().to_string(),
    };
    let item = b.file("a.txt", b"a");
    let sent = b.core.send(vec![item], to).await.unwrap();
    let outcome = b.finished(&sent).await;
    drop(known);
    fake.close().await;
    b.core.shutdown().await;
    match outcome {
        TransferOutcome::Failed { error } => error,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_receivers_own_words_never_reach_the_error() {
    use serde_json::json;
    const WORDS: &str = "Your bank needs you";
    let hostile = [
        vec![json!({ "Failed": { "reason": WORDS } })],
        vec![json!({ "Reveal": { "nonce": WORDS } })],
        vec![json!("Accepted"), json!({ "Reveal": { "nonce": WORDS } })],
        vec![json!("Accepted"), json!({ "Failed": { "reason": WORDS } })],
        // An unknown message: the parser's error would quote it.
        vec![json!({ WORDS: null })],
        vec![json!("Accepted"), json!({ WORDS: null })],
    ];
    for replies in hostile {
        assert_eq!(
            send_to_hostile_receiver(replies.clone()).await,
            CoreError::Network {
                reason: "the receiving device stopped".into()
            },
            "{replies:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_opens_its_share_and_nothing_else() {
    let mut b = Device::start("Bravo").await;
    let other = b
        .core
        .inner
        .node
        .store
        .add_bytes(b"another transfer".to_vec())
        .temp_tag()
        .await
        .unwrap();
    let sent = b
        .core
        .send(vec![b.file("shared.txt", b"shared")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url },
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
            .store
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
async fn a_hidden_device_says_nothing_to_mdns_strangers() {
    use iroh::endpoint::Connection;
    let a = Device::start("Alpha").await; // contactsOnly
    let fake = raw_endpoint(vec![CONTROL_ALPN.to_vec()]).await;
    let heard = Arc::new(Mutex::new(Vec::<String>::new()));
    let (listener, log) = (fake.clone(), heard.clone());
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            let Ok(conn): std::result::Result<Connection, _> = async { incoming.await }.await
            else {
                continue;
            };
            let log = log.clone();
            tokio::spawn(async move {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    if let Ok(request) = wire::read::<wire::Request>(&mut recv).await {
                        log.lock().unwrap().push(format!("{request:?}"));
                    }
                    let _ = wire::write(&mut send, &wire::Reply::Refused).await;
                }
            });
        }
    });

    a.core.inner.clone().look_up(fake.addr()).await;
    for off in [Discoverability::Off, Discoverability::ContactsOnly] {
        a.core.set_discoverability(off).unwrap();
        a.core.inner.clone().look_up(fake.addr()).await;
    }
    assert!(heard.lock().unwrap().is_empty(), "no hello while hidden");

    a.core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    a.core.inner.clone().look_up(fake.addr()).await;
    let heard = heard.lock().unwrap().clone();
    assert!(heard.iter().any(|r| r.contains("Alpha")), "{heard:?}");

    fake.close().await;
    a.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn old_partial_downloads_are_swept() {
    let device = Device::start("Alpha").await;
    let inner = &device.core.inner;
    let tags = inner.node.store.tags();
    let root = iroh_blobs::Hash::new(b"partial");
    let content = iroh_blobs::HashAndFormat::hash_seq(root);
    let old = format!("waft-recv-1-{root}");
    let fresh = format!("waft-recv-{}-{root}", crate::history::now_ms());
    tags.set(&old, content).await.unwrap();
    tags.set(&fresh, content).await.unwrap();
    tags.set("waft-recv-garbage", content).await.unwrap();
    inner.sweep_partials().await;
    let left: Vec<String> = n0_future::StreamExt::collect::<Vec<_>>(tags.list().await.unwrap())
        .await
        .into_iter()
        .map(|t| String::from_utf8_lossy(t.unwrap().name.as_ref()).into_owned())
        .collect();
    assert_eq!(left, vec![fresh]);
    device.core.shutdown().await;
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
    let names = |core: &Core| {
        core.nearby()
            .into_iter()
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
