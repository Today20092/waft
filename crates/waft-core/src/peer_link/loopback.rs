//! Whole Cores that share no network find each other and send over radios in
//! memory. Their mDNS is off, so only those radios can have brought them
//! together.

use std::sync::Arc;

use super::handover::{Intent, Opening, REFUSAL};
use super::memory::{Air, Radio};
use super::*;
use crate::tests_network::Device;
use crate::{Recipient, TransferId, TransferOutcome};

struct Phone {
    device: Device,
    radio: Arc<Radio>,
}

impl Phone {
    async fn start(air: &Arc<Air>, name: &str) -> Self {
        let radio = air.radio(name);
        let device = Device::start_with_radio(name, radio.clone()).await;
        let phone = Self { device, radio };
        phone.show(Discoverability::Everyone);
        phone.opt_in(true);
        phone.device.core.set_in_view(true);
        phone
    }

    fn show(&self, to: Discoverability) {
        self.device.core.set_discoverability(to).unwrap();
    }

    fn opt_in(&self, on: bool) {
        let patch = crate::SettingsPatch {
            bluetooth_nearby: Some(on),
            ..Default::default()
        };
        self.device.core.patch_settings(patch).unwrap();
    }

    async fn lists(&self, other: &Phone) {
        let id = other.device.id().0;
        self.device
            .until(|core| core.nearby().iter().any(|d| d.id == id))
            .await;
    }

    async fn send(&self, to: &Phone, name: &str, contents: &[u8]) -> TransferId {
        let to = Recipient::Nearby {
            device_id: to.device.id().0,
        };
        let item = self.device.file(name, contents);
        self.device.core.send_one(vec![item], to).await.unwrap()
    }

    /// A refusal on the sender shouldn't look like a timeout on the receiver.
    async fn offer_from(&mut self, sender: &mut Phone, sent: &TransferId) -> crate::IncomingOffer {
        tokio::select! {
            offer = self.device.offered() => offer,
            end = sender.device.finished(sent) => panic!("send ended before the offer arrived: {end:?}"),
        }
    }

    /// Both radios are off Wi-Fi again, and free for the next link.
    async fn back_to_normal(&self) {
        let links = &self.device.core.inner.peer_links;
        self.device
            .until(|_| {
                !self.radio.hosts()
                    && self.radio.joined().is_none()
                    && links.wifi.try_lock().is_ok()
            })
            .await;
        assert!(lock(&links.guest).is_none());
        assert!(lock(&links.joined).is_none());
    }
}

async fn two_phones() -> (Phone, Phone) {
    let air = Arc::<Air>::default();
    let a = Phone::start(&air, "Alpha").await;
    let b = Phone::start(&air, "Bravo").await;
    a.lists(&b).await;
    (a, b)
}

async fn shutdown(phones: impl IntoIterator<Item = Phone>) {
    for phone in phones {
        phone.device.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_goes_from_bluetooth_to_wifi_and_back() {
    let (mut a, mut b) = two_phones().await;
    // Wi-Fi reports a new network before and during a handover. A refresh
    // must not forget a device that Bluetooth still hears.
    let hint = a.radio.hint();
    a.device.core.network_changed().await;
    assert_eq!(
        a.radio.hint(),
        hint,
        "a Wi-Fi change must not restart Bluetooth"
    );
    let listed = a.device.core.nearby();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Bravo");

    // Twice: the first link leaves nothing behind that stops the second.
    for (name, size) in [("photo.jpg", 300_000), ("again.jpg", 10)] {
        let contents: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let sent = a.send(&b, name, &contents).await;
        let offer = b.offer_from(&mut a, &sent).await;
        assert_eq!(offer.from, a.device.id());
        assert!(a.radio.hosts());
        let receiver = &b.device.core.inner;
        let (conn, _session) = receiver
            .waft_session(a.device.core.inner.node.endpoint.addr(), false)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !receiver.peer_links.joined_on(&conn),
            "another session from the same sender"
        );
        conn.close(0u32.into(), b"probe");
        assert_eq!(b.radio.joined().as_deref(), Some("AndroidShare Alpha"));
        // mDNS works on the hosted network, so each finds the other there too.
        for (me, other) in [(&a, &b), (&b, &a)] {
            let addr = other.device.core.inner.node.endpoint.addr();
            assert!(me.device.core.inner.clone().look_up(addr).await);
        }
        b.device.core.respond_to_offer(&offer.id, true).unwrap();
        assert_eq!(
            b.device.finished(&offer.id).await,
            TransferOutcome::Completed
        );
        assert_eq!(a.device.finished(&sent).await, TransferOutcome::Completed);
        assert_eq!(b.device.downloaded(name), contents);
        a.back_to_normal().await;
        b.back_to_normal().await;
    }

    // What anyone nearby could have heard meanwhile.
    for message in a.radio.said().iter().chain(&b.radio.said()) {
        for secret in [b"correct horse".as_slice(), b"AndroidShare", b"Bravo"] {
            assert!(!message.windows(secret.len()).any(|w| w == secret));
        }
    }
    shutdown([a, b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_declined_or_cancelled_ends_the_link() {
    let (mut a, mut b) = two_phones().await;

    let sent = a.send(&b, "no.txt", b"no").await;
    let offer = b.offer_from(&mut a, &sent).await;
    b.device.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.device.finished(&sent).await, TransferOutcome::Declined);
    a.back_to_normal().await;
    b.back_to_normal().await;

    let sent = a.send(&b, "stop.txt", b"stop").await;
    b.offer_from(&mut a, &sent).await;
    a.device.core.cancel_transfer(&sent).unwrap();
    assert_eq!(a.device.finished(&sent).await, TransferOutcome::Cancelled);
    a.back_to_normal().await;
    b.back_to_normal().await;
    shutdown([a, b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_join_refused_or_never_answered_ends_the_link() {
    let (mut a, b) = two_phones().await;

    // Their person doesn't answer the system's question, and the sender stops.
    b.radio.hang_joins();
    let sent = a.send(&b, "wait.txt", b"wait").await;
    b.device.until(|_| b.radio.joined().is_some()).await;
    assert!(a.radio.hosts());
    // While the join is pending, an unrelated PeerDrop session from the
    // exact same device can't stand in for it, even with a stale handover.
    let host = &a.device.core.inner;
    let (_, other) = b
        .device
        .core
        .inner
        .waft_session(host.node.endpoint.addr(), false)
        .await
        .unwrap()
        .unwrap();
    let mut wrong = serde_json::Map::new();
    wrong.insert("peerLink".into(), "previous".into());
    let reply = other
        .extension(crate::waft_profile::X_WAFT_PROFILE, wrong)
        .await
        .unwrap();
    assert!(reply.is_none());
    assert!(
        host.peer_links
            .connection(b.device.core.inner.node.endpoint.id())
            .is_none()
    );
    a.device.core.cancel_transfer(&sent).unwrap();
    assert_eq!(a.device.finished(&sent).await, TransferOutcome::Cancelled);
    a.back_to_normal().await;
    b.back_to_normal().await;
    shutdown([a, b]).await;

    let (mut a, b) = two_phones().await;
    b.radio.decline_joins();
    let sent = a.send(&b, "no.txt", b"no").await;
    let ended = a.device.finished(&sent).await;
    assert!(
        matches!(&ended, TransferOutcome::Failed { error } if error.to_string().contains("didn't join")),
        "{ended:?}"
    );
    a.back_to_normal().await;
    b.back_to_normal().await;
    shutdown([a, b]).await;
}

/// Mallory takes over Bravo's Bluetooth address: it gets no credentials.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_in_anothers_place_gets_nothing() {
    let air = Arc::<Air>::default();
    let mut a = Phone::start(&air, "Alpha").await;
    let b = Phone::start(&air, "Bravo").await;
    a.lists(&b).await;
    let mallory = Phone::start(&air, "Mallory").await;
    air.take_over("Bravo", &mallory.radio);

    let sent = a.send(&b, "secret.txt", b"secret").await;
    let ended = a.device.finished(&sent).await;
    assert!(
        matches!(&ended, TransferOutcome::Failed { error } if error.to_string().contains("another device")),
        "{ended:?}"
    );
    assert_eq!(mallory.radio.joined(), None);
    a.back_to_normal().await;
    shutdown([a, b, mallory]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_device_is_silent_and_refuses_everyone() {
    let (mut a, b) = two_phones().await;
    for hidden in [Discoverability::ContactsOnly, Discoverability::Off] {
        b.show(hidden);
        assert!(!b.radio.visible());
        assert!(b.device.core.nearby().is_empty());
        for intent in [Intent::Probe, Intent::Handover] {
            let request = Opening::new(intent).message();
            let answer = a.radio.call("Bravo".into(), request).await.unwrap();
            assert_eq!(answer, REFUSAL);
        }
    }
    // Still listed for a moment, but it takes no Wi-Fi from a stranger.
    let sent = a.send(&b, "hi.txt", b"hi").await;
    let ended = a.device.finished(&sent).await;
    assert!(matches!(ended, TransferOutcome::Failed { .. }), "{ended:?}");
    assert_eq!(b.radio.joined(), None);
    a.back_to_normal().await;

    b.show(Discoverability::Everyone);
    assert!(b.radio.visible());
    b.lists(&a).await;
    shutdown([a, b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bluetooth_is_on_only_when_asked_for_and_on_screen() {
    let air = Arc::<Air>::default();
    let radio = air.radio("Alpha");
    let device = Device::start_with_radio("Alpha", radio.clone()).await;
    let a = Phone { device, radio };
    a.show(Discoverability::Everyone);
    a.device.core.set_in_view(true);
    assert!(!a.radio.visible(), "nobody asked for it");
    a.opt_in(true);
    assert!(a.radio.visible());
    a.device.core.set_in_view(false);
    assert!(!a.radio.visible(), "off screen");
    a.device.core.set_in_view(true);
    assert!(a.radio.visible());
    let b = Phone::start(&air, "Bravo").await;
    a.lists(&b).await;
    a.opt_in(false);
    assert!(!a.radio.visible());
    assert!(a.device.core.nearby().is_empty());
    assert!(
        a.device
            .core
            .inner
            .nearby
            .bluetooth_only(&b.device.id().0)
            .is_none()
    );
    shutdown([a, b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_phone_says_so_and_joins_nothing() {
    let (mut a, b) = two_phones().await;
    let busy = b
        .device
        .core
        .inner
        .peer_links
        .wifi
        .clone()
        .lock_owned()
        .await;
    let sent = a.send(&b, "hi.txt", b"hi").await;
    let ended = a.device.finished(&sent).await;
    assert!(
        matches!(&ended, TransferOutcome::Failed { error } if error.to_string().contains("busy")),
        "{ended:?}"
    );
    assert_eq!(b.radio.joined(), None);
    drop(busy);
    a.back_to_normal().await;
    shutdown([a, b]).await;
}

/// A host that never offers anything can't keep a phone on its network.
#[tokio::test(flavor = "multi_thread")]
async fn a_joined_phone_leaves_when_nothing_is_sent() {
    let (a, b) = two_phones().await;
    let hosting = a.device.core.inner.host_for(&b.device.id().0).await;
    let hosting = hosting.unwrap();
    assert!(b.radio.joined().is_some());
    b.back_to_normal().await;
    assert!(a.radio.hosts(), "the host still has its side up");
    drop(hosting);
    a.back_to_normal().await;
    shutdown([a, b]).await;
}
