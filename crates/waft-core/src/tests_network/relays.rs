//! The person's own relays (#323): a send over one while n0's can't be reached,
//! the list My devices share, and the relay a holder runs for them.

use super::*;

fn use_relays(d: &Device, urls: &[&str]) -> Result<Settings> {
    d.core.patch_settings(SettingsPatch {
        relays: Some(urls.iter().map(|u| (*u).into()).collect()),
        ..SettingsPatch::default()
    })
}

fn home(d: &Device) -> Option<String> {
    let addr = d.core.inner.node.endpoint.addr();
    addr.relay_urls().next().map(ToString::to_string)
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_stops_the_relay_listener_even_with_an_empty_list() {
    let d = Device::start("Alpha").await;
    let listeners = |core: &Core| Arc::strong_count(&core.inner.settings.relays_changed);
    d.until(|core| listeners(core) == 2).await;
    d.core.shutdown().await;
    d.until(|core| listeners(core) == 1).await;
}

/// The relay `d` runs, on a free port with a certificate of its own, and its address.
async fn relay_at(d: &Device, open_to: RelayFor) -> Result<(RunningRelay, String)> {
    let made = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let files = ["cert.pem", "key.pem"].map(|name| d.data_dir().join(name));
    std::fs::write(&files[0], made.cert.pem()).unwrap();
    std::fs::write(&files[1], made.signing_key.serialize_pem()).unwrap();
    let [cert, key] = files;
    let config = RelayConfig {
        domain: "localhost".into(),
        open_to,
        cert: Some((cert, key)),
        month_bytes: 1 << 30,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "https://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    let dialled = url.parse().unwrap();
    let relay = relay_server::serve(&d.core.inner, &config, dialled, listener, None)?;
    Ok((relay, url))
}

/// An endpoint with the key of `of` that knows only the relay at `url`.
async fn at_relay(of: &Device, url: &str) -> iroh::Endpoint {
    iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(of.core.inner.node.endpoint.secret_key().clone())
        .relay_mode(iroh::RelayMode::custom([url.parse().unwrap()]))
        .ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify())
        .bind()
        .await
        .unwrap()
}

/// Waits until the relay has let this endpoint in, or has refused it.
async fn let_in(endpoint: &iroh::Endpoint, expected: bool) {
    let answered = async {
        let mut status = iroh::Watcher::stream(endpoint.home_relay_status());
        while let Some(relays) = n0_future::StreamExt::next(&mut status).await {
            let right = |r: &iroh::endpoint::RelayStatus| match expected {
                true => r.is_connected(),
                false => r.auth_denied_reason().is_some(),
            };
            if relays.iter().any(right) {
                return;
            }
        }
        panic!("relay status ended before the expected answer: {expected}");
    };
    (tokio::time::timeout(WAIT, answered).await)
        .unwrap_or_else(|_| panic!("let in: expected {expected}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_holders_relay_serves_my_devices_and_cuts_off_one_that_leaves() {
    let (mut holder, phone) = paired().await;
    make_mine(&holder, &phone).await;
    let friend = Device::start("Sara").await;
    pair(&mut holder, &friend).await;
    let stranger = Device::start("Stranger").await;

    let (mut relay, url) = relay_at(&holder, RelayFor::MyDevices).await.unwrap();
    let running = tokio::spawn(async move { relay.run().await });
    let [own, mine, other, unknown] = [&holder, &phone, &friend, &stranger].map(|d| {
        let url = url.clone();
        async move { at_relay(d, &url).await }
    });
    let (own, mine, other, unknown) = tokio::join!(own, mine, other, unknown);
    tokio::join!(
        let_in(&own, true),
        let_in(&mine, true),
        let_in(&other, false),
        let_in(&unknown, false),
    );
    // No longer mine: its open connection ends, and it doesn't get back in.
    holder
        .core
        .set_contact_kind(&phone.id(), ContactKind::Person)
        .unwrap();
    let_in(&mine, false).await;
    let_in(&own, true).await;
    for endpoint in [own, mine, other, unknown] {
        endpoint.close().await;
    }
    running.abort();
    let _ = running.await;

    // Opened to contacts, it takes them, but never a blocked one.
    holder.core.set_contact_blocked(&phone.id(), true).unwrap();
    let (relay, url) = relay_at(&holder, RelayFor::Contacts).await.unwrap();
    let (mine, other) = tokio::join!(at_relay(&phone, &url), at_relay(&friend, &url));
    tokio::join!(let_in(&other, true), let_in(&mine, false));
    relay.stop().await;
    let bytes = |holder: &Device| {
        let kept = std::fs::read(holder.data_dir().join("relay-usage.json")).unwrap();
        serde_json::from_slice::<serde_json::Value>(&kept).unwrap()["bytes"]
            .as_u64()
            .unwrap()
    };
    let before = bytes(&holder);
    assert!(before > 0);
    // A restart goes on counting.
    let (relay, _) = relay_at(&holder, RelayFor::Contacts).await.unwrap();
    relay.stop().await;
    assert_eq!(bytes(&holder), before);

    for endpoint in [mine, other] {
        endpoint.close().await;
    }
    for d in [holder, phone, friend, stranger] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_relay_cuts_off_a_device_forgotten_on_another_member() {
    let (mut phone, holder) = paired().await;
    make_mine(&phone, &holder).await;
    let laptop = Device::start("Laptop").await;
    pair(&mut phone, &laptop).await;
    make_mine(&phone, &laptop).await;
    let id = laptop.id();
    holder
        .until(|core| kind_of(core, &id) == Some(ContactKind::MyDevice))
        .await;
    let (mut relay, url) = relay_at(&holder, RelayFor::Contacts).await.unwrap();
    let running = tokio::spawn(async move { relay.run().await });
    let live = at_relay(&laptop, &url).await;
    let_in(&live, true).await;
    phone.core.forget_contact(&id).unwrap();
    holder
        .until(|core| kind_of(core, &id) == Some(ContactKind::Person))
        .await;
    let_in(&live, false).await;
    live.close().await;
    running.abort();
    let _ = running.await;

    let (platform, storage) = off(holder).await;
    let holder = Device::open(platform, storage).await;
    let (relay, url) = relay_at(&holder, RelayFor::Contacts).await.unwrap();
    let fresh = at_relay(&laptop, &url).await;
    let_in(&fresh, false).await;
    fresh.close().await;
    relay.stop().await;
    for d in [holder, phone, laptop] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_preserves_an_unreadable_monthly_count() {
    let holder = Device::start("Holder").await;
    let path = holder.data_dir().join("relay-usage.json");
    std::fs::write(&path, "incomplete").unwrap();
    let result = relay_at(&holder, RelayFor::MyDevices).await;
    assert!(
        matches!(result, Err(CoreError::Storage { reason }) if reason.contains("relay-usage.json"))
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), "incomplete");
    holder.core.shutdown().await;
}

/// Neither device has an IP path, and n0's relay never answers in tests. The
/// relay is the one a holder runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_goes_over_our_own_relay_while_n0s_cannot_be_reached() {
    let holder = Device::start("Holder").await;
    let (relay, own) = relay_at(&holder, RelayFor::Contacts).await.unwrap();
    let addresses = iroh::address_lookup::MemoryLookup::new();
    let lookup = addresses.clone();
    let hook: net::EndpointHook = Arc::new(move |builder, _| {
        builder
            .clear_ip_transports()
            .address_lookup(lookup.clone())
            .ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify())
    });
    let mut a = net::ENDPOINT_HOOK
        .scope(hook.clone(), Device::start("Alpha"))
        .await;
    let b = net::ENDPOINT_HOOK.scope(hook, Device::start("Bravo")).await;
    for d in [&a, &b] {
        let contact = Contact::new(d.id(), "Friend", DeviceKind::Computer);
        holder.core.inner.contacts.upsert(contact).unwrap();
    }
    let running = tokio::spawn(async move { { relay }.run().await });
    for d in [&a, &b] {
        assert_eq!(home(d), None, "no way to be reached yet");
        use_relays(d, &[&own]).unwrap();
        d.until(|_| home(d).as_ref() == Some(&own)).await;
    }

    // No link leads strangers to it, and here nothing else is left to name.
    let refused = "check your internet connection";
    let invite = a.core.create_invite_link().await.unwrap_err();
    assert!(invite.to_string().contains(refused), "{invite}");

    meet(&a, &b);
    for d in [&a, &b] {
        addresses.add_endpoint_info(d.core.inner.node.endpoint.addr());
        d.core.inner.contacts.wake();
    }
    let count = SettingsPatch {
        usage_counts: Some(true),
        ..SettingsPatch::default()
    };
    a.core.patch_settings(count).unwrap();
    b.accept_from(&a.id());
    let item = a.file("photo.jpg", b"over our own relay");
    let to = Recipient::Contact { id: b.id() };
    let sent = a.core.send_one(vec![item], to).await.unwrap();
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("photo.jpg"), b"over our own relay");

    // Counted as any other relay.
    a.until(|core| core.diagnostics().recent_methods == [Method::Relay])
        .await;
    let usage = a.core.usage_preview();
    assert_eq!((usage.relay, usage.direct), (1, 0));

    // Taken out one by one, or all at once when n0's answer again.
    use_relays(&b, &[]).unwrap();
    b.until(|_| home(&b).is_none()).await;
    let back = &a.core.inner.n0_back;
    back.store(true, std::sync::atomic::Ordering::SeqCst);
    a.until(|_| home(&a).is_none()).await;
    assert_eq!(a.core.settings().relays, [own], "kept for the next time");
    running.abort();
    holder.core.shutdown().await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn my_devices_share_one_relay_list_and_contacts_never_see_it() {
    let (mut a, b) = paired().await;
    let has = |urls: &'static [&str]| move |core: &Core| core.settings().relays == urls;
    use_relays(&a, &["https://one.example"]).unwrap();
    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    // Joining the group brings the list along.
    make_mine(&a, &b).await;
    b.until(has(&["https://one.example/"])).await;

    // A change on either side, also while the other is off.
    use_relays(&b, &["https://one.example", "https://two.example"]).unwrap();
    a.until(has(&["https://one.example/", "https://two.example/"]))
        .await;
    let (platform, storage) = off(b).await;
    use_relays(&a, &[]).unwrap();
    let b = Device::open(platform, storage).await;
    b.until(has(&[])).await;

    assert_eq!(s.core.settings().relays_at_ms, 0, "a contact hears nothing");
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}
