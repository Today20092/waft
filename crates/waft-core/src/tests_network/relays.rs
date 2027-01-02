//! The person's own relays (#323): a send over one while n0's can't be reached,
//! and the list My devices share.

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

/// Neither device has an IP path, and n0's relay never answers in tests.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_goes_over_our_own_relay_while_n0s_cannot_be_reached() {
    let (_, relay, _server) = iroh::test_utils::run_relay_server().await.unwrap();
    // Its certificate is self-signed, and a relay's address needs a name.
    let own = format!("https://localhost:{}/", relay.port().unwrap());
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
