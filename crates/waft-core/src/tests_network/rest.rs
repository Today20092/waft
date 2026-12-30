//! What fits no other file: upgrades from older versions, and the core's
//! own plumbing.

use super::*;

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
    crate::transfer::TEST_STALL.set(Duration::from_secs(5));
    let ended = tokio::time::timeout(Duration::from_secs(20), fetch).await;
    let error = ended.expect("it hung on").unwrap_err();
    assert!(error.to_string().contains("stopped sending"), "{error}");
    a.core.shutdown().await;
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
