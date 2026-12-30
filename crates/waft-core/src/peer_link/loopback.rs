//! Whole Cores that share no network find each other and send over radios in
//! memory. Their mDNS is off, so only those radios can have brought them
//! together.

use std::sync::Arc;

use super::handover::{Intent, Opening, REFUSAL};
use super::memory::{Air, Radio};
use super::*;
use crate::tests_network::Device;
use crate::{Contact, DeviceKind, Recipient, TransferId, TransferOutcome};

struct Phone {
    device: Device,
    radio: Arc<Radio>,
}

impl Phone {
    async fn start(air: &Arc<Air>, name: &str) -> Self {
        Self::start_shown(air, name, Discoverability::Everyone).await
    }

    async fn start_shown(air: &Arc<Air>, name: &str, to: Discoverability) -> Self {
        let radio = air.radio(name);
        let device = Device::start_with_radio(name, radio.clone()).await;
        let phone = Self { device, radio };
        phone.show(to);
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

    fn radio_name(&self) -> String {
        self.device.core.inner.device_name()
    }

    /// Whether Bluetooth reaches its Contact `other`.
    fn hears(&self, other: &Phone) -> bool {
        let contact = self.device.core.inner.contacts.get(&other.device.id());
        contact.unwrap().over_bluetooth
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

/// Makes `a` and `b` Contacts that have no other way to reach each other.
fn befriend(a: &Phone, b: &Phone) {
    for (me, other) in [(a, b), (b, a)] {
        let inner = &me.device.core.inner;
        let contact = Contact::new(other.device.id(), &other.radio_name(), DeviceKind::Phone);
        inner.contacts.upsert(contact).unwrap();
        inner.nearby.forget(&other.device.id().0);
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
async fn a_second_send_waits_even_when_mdns_finds_the_temporary_network() {
    let (mut a, mut b) = two_phones().await;
    let first = a.send(&b, "first.txt", b"one").await;
    let offer = b.offer_from(&mut a, &first).await;
    let addr = b.device.core.inner.node.endpoint.addr();
    // The transport can reuse a stable_id once its connection is gone.
    // Compare the two authenticated handovers instead.
    let handover = |phone: &Phone| {
        lock(&phone.device.core.inner.peer_links.guest)
            .as_ref()
            .unwrap()
            .handover
            .clone()
    };
    let old = handover(&a);
    assert!(a.device.core.inner.clone().look_up(addr).await);
    assert!(
        a.device
            .core
            .inner
            .nearby
            .bluetooth_only(&b.device.id().0)
            .is_none()
    );

    let second = a.send(&b, "second.txt", b"two").await;
    a.device
        .until(|core| {
            core.transfers()
                .iter()
                .any(|t| t.id == second && !t.states.is_empty())
        })
        .await;
    b.device.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.device.finished(&first).await, TransferOutcome::Declined);

    let next = b.offer_from(&mut a, &second).await;
    assert_ne!(
        handover(&a),
        old,
        "the first link belongs to the first send"
    );
    b.device.core.respond_to_offer(&next.id, true).unwrap();
    assert_eq!(a.device.finished(&second).await, TransferOutcome::Completed);
    assert_eq!(b.device.downloaded("second.txt"), b"two");
    a.back_to_normal().await;
    b.back_to_normal().await;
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
    // Android may have brought the network up before it reports the join.
    // A presence redial cannot let the Outbox use it in the meantime.
    let links = &b.device.core.inner.peer_links;
    assert!(links.connection(host.node.endpoint.id(), None).is_err());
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
        lock(&host.peer_links.guest)
            .as_ref()
            .unwrap()
            .conn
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
async fn a_hidden_device_refuses_strangers() {
    let (mut a, b) = two_phones().await;
    for hidden in [Discoverability::ContactsOnly, Discoverability::Off] {
        b.show(hidden);
        // Its Contacts may still find it, unless it is off.
        assert_eq!(b.radio.visible(), hidden != Discoverability::Off);
        assert!(b.device.core.nearby().is_empty());
        for intent in [Intent::Probe, Intent::Handover] {
            let request = Opening::new(intent).message();
            let answer = a.radio.call("Bravo".into(), request).await.unwrap();
            assert_eq!(answer, REFUSAL);
        }
    }
    // Still listed for a moment, but it takes no Wi-Fi from a stranger.
    let started = Instant::now();
    let sent = a.send(&b, "hi.txt", b"hi").await;
    let ended = a.device.finished(&sent).await;
    assert!(matches!(ended, TransferOutcome::Failed { .. }), "{ended:?}");
    assert!(
        started.elapsed() < HINT_WAIT,
        "only a Contact is waited for"
    );
    assert_eq!(b.radio.joined(), None);
    a.back_to_normal().await;

    b.show(Discoverability::Everyone);
    assert!(b.radio.visible());
    b.lists(&a).await;
    shutdown([a, b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn contacts_who_hide_from_strangers_find_each_other_and_send() {
    let air = Arc::<Air>::default();
    let (mut a, mut b) = hidden_contacts(&air).await;
    let stranger = Phone::start(&air, "Mallory").await;

    // The stranger asked both, and learned nothing; nor do they list it.
    stranger
        .device
        .until(|_| {
            let said = stranger.radio.said();
            said.iter().filter(|m| **m == REFUSAL).count() >= 2
        })
        .await;
    for phone in [&a, &b, &stranger] {
        assert_eq!(phone.device.core.nearby(), []);
    }
    for intent in [Intent::Probe, Intent::Handover] {
        let guess = stranger.device.core.inner.opening(intent, b.radio.hint());
        let answer = (stranger.radio).call("Bravo".into(), guess.message()).await;
        assert_eq!(answer.unwrap(), REFUSAL);
    }

    // Repeating what a Contact said doesn't find Bravo either.
    let opening = a.device.core.inner.opening(Intent::Probe, b.radio.hint());
    let say = |from: &Phone| from.radio.call("Bravo".into(), opening.message());
    assert_ne!(say(&a).await.unwrap(), REFUSAL);
    assert_eq!(say(&stranger).await.unwrap(), REFUSAL);

    let to = Recipient::Contact { id: b.device.id() };
    let item = a.device.file("photo.jpg", b"a photo");
    let sent = a.device.core.send_one(vec![item], to).await.unwrap();
    let offer = b.offer_from(&mut a, &sent).await;
    assert_eq!(offer.from, a.device.id());
    assert!(a.radio.hosts());
    // Presence can reach the contact over the temporary network too.
    let peer = b.device.core.inner.node.endpoint.id();
    a.device.core.inner.contacts.look_for(&[b.device.id()]);
    a.device
        .until(|core| core.inner.contacts.link(peer).is_some())
        .await;
    let presence = a.device.core.inner.contacts.link(peer).unwrap();
    b.device.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.device.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.device.downloaded("photo.jpg"), b"a photo");
    a.back_to_normal().await;
    b.back_to_normal().await;

    assert!(
        presence.close_reason().is_some(),
        "a quick second send would use the dead Wi-Fi"
    );
    a.device.core.network_changed().await;
    assert!(
        a.hears(&b),
        "a Wi-Fi change must not hide a Bluetooth Contact"
    );

    // A new hint, as after a quarter of an hour, and they still know each other.
    let before = b.radio.hint();
    b.device.core.inner.show_over_bluetooth();
    assert_ne!(b.radio.hint(), before);
    a.device
        .until(|core| {
            let seen = core.inner.nearby.bluetooth_only(&b.device.id().0);
            seen.is_some_and(|s| s.hint == b.radio.hint())
        })
        .await;

    // Blocked, Alpha is a stranger to Bravo, whose old hint is gone too.
    let before = b.radio.hint();
    b.device
        .core
        .set_contact_blocked(&a.device.id(), true)
        .unwrap();
    assert!(!b.hears(&a));
    assert_ne!(b.radio.hint(), before);
    let opening = a.device.core.inner.opening(Intent::Probe, b.radio.hint());
    let answer = a.radio.call("Bravo".into(), opening.message()).await;
    assert_eq!(answer.unwrap(), REFUSAL);
    shutdown([a, b, stranger]).await;
}

/// Bravo's hint changed, as when Waft comes on its screen, and Alpha hasn't
/// heard the new one: its send waits for it instead of failing (#860).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_contact_whose_hint_just_changed_still_goes() {
    let (mut a, mut b) = bluetooth_contacts().await;
    a.radio.set_deaf(true);
    let old = b.radio.hint();
    b.device.core.inner.show_over_bluetooth();
    assert_ne!(b.radio.hint(), old);

    let to = Recipient::Contact { id: b.device.id() };
    let item = a.device.file("photo.jpg", b"a photo");
    let before = a.radio.said().len();
    let sent = a.device.core.send_one(vec![item], to).await.unwrap();
    // Refused under the old hint; only then does Alpha hear the new one.
    a.device
        .until(|_| a.radio.said()[before..].iter().any(|m| *m == REFUSAL))
        .await;
    a.radio.set_deaf(false);

    let offer = b.offer_from(&mut a, &sent).await;
    b.device.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.device.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.device.downloaded("photo.jpg"), b"a photo");
    a.back_to_normal().await;
    b.back_to_normal().await;
    shutdown([a, b]).await;
}

/// A phone may take a new Bluetooth address with its new hint, so nothing
/// answers where Alpha last heard Bravo.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_contact_whose_hint_and_address_just_changed_still_goes() {
    let (mut a, mut b) = bluetooth_contacts().await;
    a.radio.set_deaf(true);
    b.device.core.inner.show_over_bluetooth();
    b.radio.move_to("Bravo's new address");

    let to = Recipient::Contact { id: b.device.id() };
    let item = a.device.file("photo.jpg", b"a photo");
    let before = a.radio.said().len();
    let sent = a.device.core.send_one(vec![item], to).await.unwrap();
    // Alpha calls the old address; only then does it hear the new one.
    a.device.until(|_| a.radio.said().len() > before).await;
    a.radio.set_deaf(false);

    let offer = b.offer_from(&mut a, &sent).await;
    b.device.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.device.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.device.downloaded("photo.jpg"), b"a photo");
    for phone in [&a, &b] {
        assert_eq!(phone.device.core.history().len(), 1);
        phone.back_to_normal().await;
    }
    shutdown([a, b]).await;
}

/// New hints that are all refused don't hold a send past the limit.
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_that_keeps_changing_and_refusing_ends_the_send() {
    let (mut a, b) = bluetooth_contacts().await;
    a.radio.set_deaf(true);
    let inner = a.device.core.inner.clone();
    let id = b.device.id().0;
    // Another hint is heard during every call, and none is Bravo's.
    let hear = move |n: usize| {
        let seen = Sighting {
            peer: "Bravo".into(),
            hint: Some((n as u64).to_be_bytes()),
        };
        inner.nearby.saw_contact(id.clone(), seen, Instant::now());
    };
    hear(0);
    a.radio.during_calls(hear);

    let to = Recipient::Contact { id: b.device.id() };
    let item = a.device.file("photo.jpg", b"a photo");
    let started = Instant::now();
    let sent = a.device.core.send_one(vec![item], to).await.unwrap();
    let ended = a.device.finished(&sent).await;
    assert!(
        matches!(&ended, TransferOutcome::Failed { error } if error.to_string().contains("doesn't take files")),
        "{ended:?}"
    );
    assert!(started.elapsed() < HINT_WAIT * 2, "{:?}", started.elapsed());
    a.back_to_normal().await;
    shutdown([a, b]).await;
}

async fn bluetooth_contacts() -> (Phone, Phone) {
    hidden_contacts(&Arc::default()).await
}

/// Two Contacts who never showed themselves to anyone else. Had they, what was
/// heard then could still count: a hint that is refused by now, or a listing.
async fn hidden_contacts(air: &Arc<Air>) -> (Phone, Phone) {
    let a = Phone::start_shown(air, "Alpha", Discoverability::Off).await;
    let b = Phone::start_shown(air, "Bravo", Discoverability::Off).await;
    befriend(&a, &b);
    for phone in [&a, &b] {
        phone.show(Discoverability::ContactsOnly);
    }
    a.device.until(|_| a.hears(&b)).await;
    b.device.until(|_| b.hears(&a)).await;
    (a, b)
}

async fn retry(a: &Phone, b: &Phone) -> TransferId {
    let inner = &a.device.core.inner;
    let items = vec![a.device.file("photo.jpg", b"a photo")];
    let content = inner.import(&items).await.unwrap();
    inner
        .send_imported(
            Arc::new(content),
            items,
            vec![Recipient::Contact { id: b.device.id() }],
            crate::transfer::IfUnreachable::Retry(&crate::OutboxId("queued".into())),
        )
        .unwrap()
}

async fn retry_must_wait(sender: &Phone, receiver: &mut Phone) {
    let queued = retry(sender, receiver).await;
    let ended = sender.device.until(|core| {
        !core
            .transfers()
            .iter()
            .any(|t| t.id == queued && t.outcome.is_none())
    });
    tokio::select! {
        _ = receiver.device.offered() => panic!("a queued file borrowed the manual send's Wi-Fi"),
        () = ended => {}
    }
}

/// With both phones online for the transfer, neither Outbox can use the
/// network for another file. An immediate manual reply gets its own network.
#[tokio::test(flavor = "multi_thread")]
async fn a_temporary_network_belongs_to_one_send() {
    let (mut a, mut b) = bluetooth_contacts().await;
    let to = Recipient::Contact { id: b.device.id() };
    let first = a.device.file("first.txt", b"one");
    let sent = a.device.core.send_one(vec![first], to).await.unwrap();
    let offer = b.offer_from(&mut a, &sent).await;
    let peer = a.device.core.inner.node.endpoint.id();
    b.device.core.inner.contacts.look_for(&[a.device.id()]);
    b.device
        .until(|core| core.inner.contacts.link(peer).is_some())
        .await;

    retry_must_wait(&a, &mut b).await;
    retry_must_wait(&b, &mut a).await;
    b.device.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.device.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.device.downloaded("first.txt"), b"one");
    b.device.until(|_| b.radio.joined().is_none()).await;
    let links = &b.device.core.inner.peer_links;
    assert!(
        links.temporary_with(peer) || links.wifi.try_lock().is_ok(),
        "a reply could take the dying route"
    );
    let reply = b.device.file("reply.jpg", b"reply");
    let to = Recipient::Contact { id: a.device.id() };
    let sent = b.device.core.send_one(vec![reply], to).await.unwrap();
    let offer = a.offer_from(&mut b, &sent).await;
    assert!(b.radio.hosts(), "the reply should use its own network");
    a.device.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(b.device.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.device.downloaded("reply.jpg"), b"reply");
    a.back_to_normal().await;
    b.back_to_normal().await;
    shutdown([a, b]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_send_never_asks_a_contact_to_join_wifi() {
    let (a, b) = bluetooth_contacts().await;
    b.radio.hang_joins();

    // Presence fell away after the Outbox started reading the file.
    let inner = &a.device.core.inner;
    lock(&inner.cut_off).insert(b.device.core.inner.node.endpoint.id());
    let sent = retry(&a, &b).await;
    a.device
        .until(|core| {
            a.radio.hosts()
                || !core
                    .transfers()
                    .iter()
                    .any(|t| t.id == sent && t.outcome.is_none())
        })
        .await;
    assert!(!a.radio.hosts(), "only a manual send may start Wi-Fi");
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
    let hosting = a
        .device
        .core
        .inner
        .host_for(&b.device.id().0, &TransferId::random())
        .await;
    let hosting = hosting.unwrap();
    assert!(b.radio.joined().is_some());
    b.back_to_normal().await;
    assert!(a.radio.hosts(), "the host still has its side up");
    drop(hosting);
    a.back_to_normal().await;
    shutdown([a, b]).await;
}
