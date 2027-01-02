//! LocalSend over loopback, through Nearby's and Transfer's interfaces. The
//! other device is PeerDrop's crate used on its own, or another Waft. What
//! goes over the wire, and what a stranger may do, is tested in the crate.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use peerdrop::wire::{DeclineReason, DeviceKind as Kind, Item, ItemKind};
use peerdrop::{Canceller, Events, Outgoing, SendEnd, Source, SourceReader};
use peerdrop_localsend::{Identity, Peer, Profile, Seen, SendReport};
use tokio::io::AsyncWriteExt;
use tokio::task::JoinHandle;

use crate::tests_network::Device;
use crate::*;

/// A device visible to everyone, with its LocalSend listener up.
async fn visible(name: &str) -> Device {
    let device = Device::start(name).await;
    everyone(&device).await;
    device
}

async fn everyone(device: &Device) {
    device
        .core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    device.until(|c| c.inner.localsend.port().is_some()).await;
}

fn peer(device: &Device) -> Peer {
    let localsend = &device.core.inner.localsend;
    Peer {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, localsend.port().unwrap())),
        fingerprint: localsend.fingerprint.clone(),
    }
}

/// Lists `b` in `a`'s Nearby as a LocalSend device: a real Waft device would be
/// skipped there, as mDNS lists it.
fn list(a: &Device, b: &Device) -> Recipient {
    let seen = Seen {
        peer: peer(b),
        info: phone(&b.core.inner.device_name()),
        proven: true,
    };
    let device_id = a.core.inner.nearby.saw_localsend(&seen);
    Recipient::Nearby { device_id }
}

fn phone(alias: &str) -> Profile {
    Profile {
        alias: alias.into(),
        model: Some("Pixel".into()),
        kind: Kind::Phone,
    }
}

/// A LocalSend app on another device.
struct App {
    device: peerdrop_localsend::LocalSend,
    fingerprint: String,
}

impl App {
    fn new() -> Self {
        let identity = Identity::generate().unwrap();
        Self {
            fingerprint: identity.fingerprint().to_owned(),
            device: peerdrop_localsend::LocalSend::new(identity),
        }
    }

    /// Sends `files` to `to`. Cancelled by what comes with it.
    fn send(&self, to: &Device, files: Vec<Outgoing>) -> (JoinHandle<SendReport>, Canceller) {
        let (app, to, canceller) = (self.device.clone(), peer(to), Canceller::default());
        let cancel = canceller.token();
        let sending = async move {
            let me = phone("Phone");
            (app.send(&me, &to, None, files, cancel, Events::default())).await
        };
        (tokio::spawn(sending), canceller)
    }
}

fn outgoing(path: &str, size: u64, source: Source) -> Outgoing {
    Outgoing {
        item: Item {
            id: path.into(),
            kind: ItemKind::File,
            path: Some(path.into()),
            size: Some(size),
            ..Item::default()
        },
        source: Some(source),
    }
}

fn file(path: &str, data: &'static [u8]) -> Outgoing {
    let source = Source::new(move || Box::pin(async move { Ok(Box::pin(data) as SourceReader) }));
    outgoing(path, data.len() as u64, source)
}

/// A file whose bytes come from what comes with it.
fn piped(path: &str, size: u64) -> (Outgoing, tokio::io::DuplexStream) {
    let (ours, theirs) = tokio::io::duplex(1024);
    let theirs = std::sync::Mutex::new(Some(theirs));
    let source = Source::new(move || {
        let pipe = theirs.lock().unwrap().take().expect("opened once");
        Box::pin(async move { Ok(Box::pin(pipe) as SourceReader) })
    });
    (outgoing(path, size, source), ours)
}

async fn next_offer(device: &mut Device) -> IncomingOffer {
    device
        .wait(|e| match e {
            CoreEvent::IncomingOffer(offer) if !offer.declined => Some(offer.clone()),
            _ => None,
        })
        .await
}

fn ends(report: &SendReport) -> Vec<SendEnd> {
    report.items.iter().map(|item| item.end).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_localsend_app_sends_a_file_and_a_folder() {
    let mut b = visible("Bravo").await;
    let app = App::new();

    // Declined. The question names the sender, which Nearby lists.
    let (sending, _app) = app.send(&b, vec![file("a.txt", b"hello")]);
    let offer = next_offer(&mut b).await;
    assert_eq!(offer.from.0, format!("localsend:{}", app.fingerprint));
    assert_eq!(offer.sender.as_ref().unwrap().name, "Phone");
    let item = |name: &str, size| ItemSummary {
        name: name.into(),
        size,
        text: None,
    };
    assert_eq!(offer.items, [item("a.txt", 5)]);
    let listed = b.core.nearby();
    let listed = listed.iter().find(|d| d.id == offer.from.0).unwrap();
    assert_eq!(
        (listed.name.as_str(), listed.app, listed.device_kind),
        ("Phone", NearbyApp::LocalSend, DeviceKind::Phone)
    );
    assert_eq!(
        b.core.request_nearby_pair(&listed.id).await,
        Err(CoreError::NotPairable)
    );
    b.core.respond_to_offer(&offer.id, false).unwrap();
    let report = sending.await.unwrap();
    assert_eq!(report.declined, Some(DeclineReason::UserDeclined));
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Declined);

    // Bigger than the disk: refused before a byte is sent.
    let (vast, _pipe) = piped("vast.bin", u64::MAX / 2);
    let (sending, _app) = app.send(&b, vec![vast]);
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(ends(&sending.await.unwrap()), [SendEnd::NotDelivered]);
    assert!(matches!(
        b.finished(&offer.id).await,
        TransferOutcome::Failed { error } if error.to_string().contains("free space")
    ));

    // A folder is one item, saved with its subfolders.
    let files = vec![file("pics/a.txt", b"one"), file("pics/sub/b.txt", b"two")];
    let (sending, _app) = app.send(&b, files);
    let offer = next_offer(&mut b).await;
    assert_eq!(offer.items, [item("pics", 6)]);
    b.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(ends(&sending.await.unwrap()), [SendEnd::Received; 2]);
    // The app heard OK: the files are in the folder already (#930).
    assert_eq!(b.downloaded("pics/a.txt"), b"one");
    assert_eq!(b.downloaded("pics/sub/b.txt"), b"two");
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.core.history()[0].peer_name.as_deref(), Some("Phone"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_file_name_keeps_its_extension_in_the_question() {
    let mut b = visible("Bravo").await;
    let app = App::new();
    let name = format!("{}.txt", "a".repeat(244));
    let (sending, _app) = app.send(&b, vec![file(&name, b"a")]);
    let offer = next_offer(&mut b).await;
    assert_eq!(
        offer.items[0].name,
        peerdrop::path::local_parts(&name).unwrap()[0]
    );
    b.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(
        sending.await.unwrap().declined,
        Some(DeclineReason::UserDeclined)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn waft_sends_to_a_localsend_device() {
    let mut a = visible("Alpha").await;
    let mut b = visible("Bravo").await;
    let to = list(&a, &b);

    // Accepted: saved into the Download folder.
    let item = a.file("hello.txt", b"hello over LocalSend");
    let send = || a.core.send_one(vec![item.clone()], to.clone());
    let sent = send().await.unwrap();
    let offer = next_offer(&mut b).await;
    let fingerprint = &a.core.inner.localsend.fingerprint;
    assert_eq!(offer.from.0, format!("localsend:{fingerprint}"));
    b.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);
    let next = send().await.unwrap();
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("hello.txt"), b"hello over LocalSend");
    // History names the device, whether or not Nearby still lists it.
    let row = a.core.history().into_iter().find(|row| row.id == sent);
    assert_eq!(row.unwrap().peer_name.as_deref(), Some("Bravo"));

    // Declined.
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&next).await, TransferOutcome::Declined);

    // Cancelled by the receiver as soon as it accepted. The file may be saved
    // by then, but both sides say the same of it.
    let sent = a.core.send_one(vec![item], to).await.unwrap();
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    b.core.cancel_transfer(&offer.id).unwrap();
    let saved = b.finished(&offer.id).await == TransferOutcome::Completed;
    let done = a.finished(&sent).await == TransferOutcome::Completed;
    assert_eq!(saved, done);
}

/// The file is still on its way when either side stops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_on_the_way_leaves_no_file_on_either_side() {
    let mut b = visible("Bravo").await;
    let app = App::new();
    for here in [true, false] {
        let (big, mut pipe) = piped("big.bin", 1 << 20);
        let (sending, canceller) = app.send(&b, vec![big]);
        let offer = next_offer(&mut b).await;
        b.core.respond_to_offer(&offer.id, true).unwrap();
        pipe.write_all(&[7; 100_000]).await.unwrap();
        if here {
            b.core.cancel_transfer(&offer.id).unwrap();
        } else {
            canceller.cancel();
        }
        assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);
        assert_ne!(ends(&sending.await.unwrap()), [SendEnd::Received]);
        let left = std::fs::read_dir(b.downloads_dir()).unwrap().count();
        assert_eq!(left, 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_ends_on_its_own_or_when_either_side_gives_up() {
    let mut a = visible("Alpha").await;
    let mut b = visible("Bravo").await;
    let to = list(&a, &b);
    let item = a.file("hello.txt", b"hello");

    // The sender cancels while the person here chooses.
    let sent = a.core.send_one(vec![item.clone()], to).await.unwrap();
    let offer = next_offer(&mut b).await;
    a.core.cancel_transfer(&sent).unwrap();
    assert_eq!(a.finished(&sent).await, TransferOutcome::Cancelled);
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);

    // This device is hidden meanwhile: the listener stops with the question.
    let app = App::new();
    let (sending, _app) = app.send(&b, vec![file("a.txt", b"a")]);
    let offer = next_offer(&mut b).await;
    b.core
        .set_discoverability(Discoverability::ContactsOnly)
        .unwrap();
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);
    assert_eq!(ends(&sending.await.unwrap()), [SendEnd::NotDelivered]);
    b.until(|c| c.inner.localsend.port().is_none()).await;
    everyone(&b).await;

    // Nobody answers in time.
    *crate::platform::lock(&b.core.inner.transfers.prompt_wait) = Duration::from_secs(1);
    let (sending, _app) = app.send(&b, vec![file("a.txt", b"a")]);
    let offer = next_offer(&mut b).await;
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);
    assert_eq!(ends(&sending.await.unwrap()), [SendEnd::NotDelivered]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_on_its_way_arrives_though_the_device_is_hidden() {
    let mut b = visible("Bravo").await;
    let app = App::new();
    for (hidden, name) in [
        (Discoverability::Off, "off.bin"),
        (Discoverability::ContactsOnly, "contacts.bin"),
    ] {
        everyone(&b).await;
        let (slow, mut pipe) = piped(name, 200_000);
        let (sending, _app) = app.send(&b, vec![slow]);
        let offer = next_offer(&mut b).await;
        b.core.respond_to_offer(&offer.id, true).unwrap();
        pipe.write_all(&[7; 100_000]).await.unwrap();
        b.core.set_discoverability(hidden).unwrap();
        pipe.write_all(&[7; 100_000]).await.unwrap();
        // The sender looks for the end of the file before its last part goes out.
        drop(pipe);
        assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);
        assert_eq!(ends(&sending.await.unwrap()), [SendEnd::Received]);
        assert_eq!(b.downloaded(name), [7; 200_000]);
        b.until(|c| c.inner.localsend.port().is_none()).await;
    }
}
