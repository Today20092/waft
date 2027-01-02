//! Nearby, presence and how devices find each other: mDNS, the DHT, an
//! Offline network and a custom transport.

use super::*;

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

/// Off takes this device away from everybody who watches the network, on Waft's
/// own service and on PeerDrop's.
#[tokio::test(flavor = "multi_thread")]
async fn off_stops_showing_this_device() {
    use n0_future::StreamExt;
    use peerdrop::nearby::{Nearby, NearbyOptions, Sighting};

    let a = Device::start("Alpha").await;
    let everyone = Discoverability::Everyone;
    a.core.set_discoverability(everyone).unwrap();
    let id = a.id().0;
    let watcher = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await
        .unwrap();
    let watch = |service: Option<&str>| {
        let options = NearbyOptions {
            service: service.map(str::to_owned),
            ..NearbyOptions::default()
        };
        Nearby::attach_with(&watcher, options).unwrap()
    };
    let services = [watch(Some(crate::net::mdns::SERVICE)), watch(None)];
    let mut heard = Vec::new();
    for service in &services {
        // A watch drops what comes while 20 events wait, so read it all along.
        let mut events = service.watch().await;
        let (tell, mut found) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(
            async move { while events.next().await.is_some_and(|e| tell.send(e).is_ok()) {} },
        );
        let seen = async {
            while !matches!(found.recv().await.unwrap(), Sighting::Seen { link, .. } if link.peer == id)
            {
            }
        };
        tokio::time::timeout(Duration::from_secs(30), seen)
            .await
            .expect("everyone finds it");
        heard.push(found);
    }

    a.core.set_discoverability(Discoverability::Off).unwrap();
    for mut found in heard {
        let gone = async {
            while !matches!(found.recv().await.unwrap(), Sighting::Gone(peer) if peer == id) {}
        };
        // No goodbye is sent. The more devices there are, such as those of other
        // tests, the longer it takes: about 1.2 s for each, of 256 at most.
        tokio::time::timeout(Duration::from_secs(330), gone)
            .await
            .expect("off takes it away");
    }

    watcher.close().await;
    a.core.shutdown().await;
}

/// `contactsOnly` and `everyone` both advertise: switching between them keeps
/// mDNS running instead of rebuilding its sockets.
#[tokio::test(flavor = "multi_thread")]
async fn switching_between_contacts_only_and_everyone_keeps_mdns() {
    let a = Device::start("Alpha").await;
    let node = &a.core.inner.node;
    let mdns = || node.mdns.current().unwrap();
    let before = mdns();
    assert!(node.peerdrop_mdns.current().is_none(), "for contacts only");
    a.core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    // Even a search that shows nothing asks the network, so hidden stops it.
    let strangers = Arc::downgrade(&node.peerdrop_mdns.current().unwrap());
    a.core
        .set_discoverability(Discoverability::ContactsOnly)
        .unwrap();
    assert!(Arc::ptr_eq(&before, &mdns()), "mDNS was rebuilt");
    assert!(node.peerdrop_mdns.current().is_none());
    // A watcher may still be finishing its subscription.
    a.until(|_| strangers.upgrade().is_none()).await;

    a.core.shutdown().await;
    assert!(node.mdns.current().is_none());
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
        // A second interface (for example a VPN) can win the dial with a
        // non-local address. Give the simulated hotspot just one local path.
        builder
            .clear_ip_transports()
            .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0))
            .unwrap()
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
