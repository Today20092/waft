//! Pairing: by code, by Invite link and from Nearby.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_keeps_the_device_kind_its_profile_announced() {
    let (a, b) = paired_as(DeviceKind::Phone).await;
    let seen_by_a = a.core.contacts().into_iter().find(|c| c.id == b.id());
    assert_eq!(seen_by_a.unwrap().device_kind, DeviceKind::Phone);
    let seen_by_b = b.core.contacts().into_iter().find(|c| c.id == a.id());
    assert_eq!(seen_by_b.unwrap().device_kind, DeviceKind::Computer);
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
        over_bluetooth: false,
    });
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

/// A device paired again over a live link can ask to join My devices while
/// this one still saves the pairing. It asks once, so the ask must stay (#892).
#[tokio::test(flavor = "multi_thread")]
async fn an_ask_to_join_that_crosses_a_pairing_is_kept() {
    let a = Device::start("Alpha").await;
    let inner = &a.core.inner;
    let peer = iroh::SecretKey::generate().public();
    let save = || {
        inner
            .save_paired(peer, "Holder", DeviceKind::Computer)
            .unwrap()
    };
    let id = save();
    std::thread::scope(|s| {
        let asks = s.spawn(|| {
            // Fewer rounds often miss the overlap: 100 did in 14 of 40 runs.
            for round in 0..3000 {
                let (before, now) = match round % 2 {
                    0 => (None, Some(MyDeviceRequest::Received)),
                    _ => (Some(MyDeviceRequest::Received), None),
                };
                let ask = |c: &mut Contact| std::mem::replace(&mut c.my_device_request, now);
                let mut kept = None;
                (inner.contacts).update(&id, |c| kept = ask(c)).unwrap();
                assert_eq!(kept, before, "round {round}");
            }
        });
        while !asks.is_finished() {
            save();
        }
    });
    a.core.shutdown().await;
}
