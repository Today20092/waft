//! Sending: Transfers, History, Delivery checks, retries and sends that are
//! cut off.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn pair_then_send_on_the_lan_and_resend_from_history() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());

    let item = b.file("hello.txt", b"hello over the lan");
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_ne!(got, sent, "the receiver mints its own transfer id");
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("hello.txt"), b"hello over the lan");
    let from_b = TransferPeer::from(a.core.contacts().remove(0));
    let hello = ContentSummary {
        kind: ContentKind::Document,
        count: 1,
        size: 18,
        names: vec!["hello.txt".into()],
    };
    a.until(|_| {
        a.platform
            .notes
            .lock()
            .unwrap()
            .contains(&Notification::Received {
                id: got.clone(),
                alert: got.clone(),
                saved: true,
                from: Some(from_b.clone()),
                content: hello.clone(),
                already_here: false,
            })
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
    assert!(received.saved_to.as_ref().unwrap().ends_with("hello.txt"));

    // Resend: same bytes, same name, so it is the same file: nothing is asked
    // or saved again, and History points at the file already there (#400).
    let a_id = a.id();
    b.until(|core| core.contacts().iter().any(|c| c.id == a_id && c.online))
        .await;
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert!(a.core.questions().conflicts.is_empty());
    assert!(!a.platform.downloads.path().join("hello (1).txt").exists());
    let row = a.core.history().into_iter().find(|h| h.id == got).unwrap();
    assert!(row.already_here);
    assert_eq!(
        row.saved_to
            .as_deref()
            .map(std::fs::canonicalize)
            .transpose()
            .unwrap(),
        received
            .saved_to
            .as_deref()
            .map(std::fs::canonicalize)
            .transpose()
            .unwrap(),
    );
    a.until(|_| {
        a.platform
            .notes
            .lock()
            .unwrap()
            .contains(&Notification::Received {
                id: got.clone(),
                alert: got.clone(),
                saved: true,
                from: Some(from_b.clone()),
                content: hello.clone(),
                already_here: true,
            })
    })
    .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Pasted text arrives as its file and, in History, ready to copy (#142).
#[tokio::test(flavor = "multi_thread")]
async fn sent_text_arrives_ready_to_copy() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let text = "pässword: hunter2\nhttps://usewaft.app";
    let item = SendItem {
        name: "Text.txt".into(),
        size: text.len() as u64,
        files: None,
        source: ItemSource::Text { text: text.into() },
    };
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("Text.txt"), text.as_bytes());
    let received = a.core.history().into_iter().find(|h| h.id == got).unwrap();
    assert_eq!(received.items[0].text.as_deref(), Some(text));
    // The sender's History shows it too.
    let row = b.core.history().into_iter().find(|h| h.id == sent).unwrap();
    assert_eq!(row.items[0].text.as_deref(), Some(text));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Send again goes only to whoever missed the send: B declined, C got it (#221).
#[tokio::test(flavor = "multi_thread")]
async fn send_again_reaches_only_the_recipient_who_declined() {
    let (mut a, mut b) = paired().await;
    let mut c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    c.accept_from(&a.id());
    let (to_b, to_c) = (
        Recipient::Contact { id: b.id() },
        Recipient::Contact { id: c.id() },
    );
    let file = a.file("both.txt", b"both");
    let sent = a
        .core
        .send(vec![file], vec![to_b.clone(), to_c.clone()])
        .await
        .unwrap()
        .transfer
        .unwrap();
    let offer = b.offered().await;
    b.core.respond_to_offer(&offer.id, false).unwrap();
    let got = c.incoming().await;
    assert_eq!(c.finished(&got).await, TransferOutcome::Completed);
    a.finished(&sent).await;
    let row = a.core.history().into_iter().find(|h| h.id == sent).unwrap();
    assert_eq!(row.missed, vec![to_b.clone()]);

    let again = a.core.resend(&sent, None).await.unwrap();
    assert!(again.missing.is_empty());
    let again = again.transfer.unwrap();
    let offer = b.offered().await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("both.txt"), b"both");
    let row = a
        .core
        .history()
        .into_iter()
        .find(|h| h.id == again)
        .unwrap();
    assert_eq!(row.recipients, vec![to_b], "C gets nothing new");
    assert!(row.missed.is_empty());

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

/// One send to three: B takes it, C says no, D is offline. Nothing calls that
/// "Sent", and the row follows D's copy out of the Outbox (#584).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_three_keeps_each_result_and_follows_the_queued_one() {
    let (mut a, mut b) = paired().await;
    let mut c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    let d = Device::start("Delta").await;
    pair(&mut a, &d).await;
    d.accept_from(&a.id());
    let d_id = d.id();
    d.core.shutdown().await;
    seen_offline(&a, &d_id).await;
    b.accept_from(&a.id());

    let to = [b.id(), c.id(), d_id.clone()].map(|id| Recipient::Contact { id });
    let sent = (a.core.send(vec![a.file("all.txt", b"all")], to.to_vec()))
        .await
        .unwrap()
        .transfer
        .unwrap();
    let offer = c.offered().await;
    c.core.respond_to_offer(&offer.id, false).unwrap();
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    a.finished(&sent).await;

    let row = row_of(&a.core, &sent);
    assert_eq!(row.recipients.len(), 3, "the queued one counts too");
    assert_eq!(row.missed, vec![to[1].clone()], "D may still get it");
    assert_eq!(got_of(&a.core, &sent, &b.id()), Delivery::Delivered);
    assert_eq!(got_of(&a.core, &sent, &c.id()), Delivery::Declined);
    assert_eq!(got_of(&a.core, &sent, &d_id), Delivery::Queued);
    let ended = |notes: &[Notification]| {
        notes.iter().any(|n| {
            matches!(n, Notification::SendEnded { id, results, action: None, .. }
                if *id == sent && results.len() == 3)
        })
    };
    a.until(|_| ended(&a.platform.notes.lock().unwrap())).await;
    let sent_note = |n: &Notification| matches!(n, Notification::Sent { .. });
    assert!(!a.platform.notes.lock().unwrap().iter().any(sent_note));

    // A restart keeps it all, and the Outbox entry's end still finds the row.
    let a = a.restart().await;
    assert_eq!(got_of(&a.core, &sent, &c.id()), Delivery::Declined);
    let d = d.restart().await;
    a.until(|core| got_of(core, &sent, &d_id) == Delivery::Delivered)
        .await;
    assert_eq!(got_of(&a.core, &sent, &c.id()), Delivery::Declined);

    for device in [a, b, c, d] {
        device.core.shutdown().await;
    }
}

/// Send again sends the files still there and names the rest; with none
/// left it says the files are gone, for the UI to offer picking again (#221).
#[tokio::test(flavor = "multi_thread")]
async fn send_again_skips_moved_files_and_says_when_all_are_gone() {
    let (mut a, mut b) = paired().await;
    let kept = a.file("kept.txt", b"kept");
    let gone = a.file("gone.txt", b"gone");
    let to = Recipient::Contact { id: b.id() };
    let sent = a.core.send_one(vec![kept, gone], to).await.unwrap();
    let offer = b.offered().await;
    b.core.respond_to_offer(&offer.id, false).unwrap();
    a.finished(&sent).await;

    std::fs::remove_file(a.data_dir().join("gone.txt")).unwrap();
    let again = a.core.resend(&sent, None).await.unwrap();
    assert_eq!(again.missing, vec!["gone.txt".to_owned()]);
    let offer = b.offered().await;
    let names: Vec<_> = offer.items.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["kept.txt"]);
    b.core.respond_to_offer(&offer.id, false).unwrap();
    a.finished(&again.transfer.unwrap()).await;

    std::fs::remove_file(a.data_dir().join("kept.txt")).unwrap();
    let error = a.core.resend(&sent, None).await.unwrap_err();
    assert_eq!(error, CoreError::FilesGone);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The first offer to a Contact doesn't wait until the files are read to their
/// end, even where a holder may get a copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_send_to_a_contact_is_not_read_ahead() {
    let (a, h) = paired().await;
    let holder = Contact {
        holds_for_contacts: true,
        ..Contact::new(ContactId("friend".into()), "Friend", DeviceKind::Computer)
    };
    h.core.inner.contacts.upsert(holder).unwrap();
    let items = [h.file("plan.txt", b"plan")];
    let read = async |to| {
        let content = h.core.inner.first_content(&items, &[to]).await.unwrap();
        content.read()
    };
    assert!(!read(Recipient::Contact { id: a.id() }).await);
    assert!(read(Recipient::Link).await, "a link serves from the store");
    a.core.shutdown().await;
    h.core.shutdown().await;
}

/// A failure's "Send again" works once, and not once everyone has it (#588).
#[tokio::test(flavor = "multi_thread")]
async fn an_old_send_again_button_sends_nothing_twice() {
    let (mut a, mut b) = paired().await;
    let to = Recipient::Contact { id: a.id() };
    let send = |name: &str| b.core.send_one(vec![b.file(name, b"x")], to.clone());
    let missed = send("no.txt").await.unwrap();
    let offer = a.offered().await;
    a.core.cancel_transfer(&offer.id).unwrap();
    b.finished(&missed).await;
    assert!(!row_of(&b.core, &missed).missed.is_empty());

    b.core.act_on_send(&missed).await.unwrap();
    assert!(b.core.act_on_send(&missed).await.is_err());
    let gone = Notification::OfferClosed { id: missed.clone() };
    assert!(b.platform.notes.lock().unwrap().contains(&gone));
    let offer = a.offered().await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    b.until(|core| got_of(core, &missed, &a.id()) == Delivery::Delivered)
        .await;
    // Delivered: nobody is left to send it to.
    assert!(b.core.act_on_send(&missed).await.is_err());

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_can_offer_the_same_files_twice() {
    let (a, mut b) = paired().await;
    a.accept_from(&b.id());
    let folder = tempfile::tempdir().unwrap();
    let trip = folder.path().join("Trip");
    std::fs::create_dir_all(&trip).unwrap();
    std::fs::write(trip.join("a.jpg"), "aaa").unwrap();
    let to = Recipient::Contact { id: a.id() };
    for round in 0..2 {
        let items = b
            .core
            .describe_paths(vec![trip.display().to_string()])
            .await
            .unwrap();
        let sent = b.core.send_one(items, to.clone()).await.unwrap();
        assert_eq!(
            b.finished(&sent).await,
            TransferOutcome::Completed,
            "round {round}"
        );
        assert_eq!(a.downloaded("Trip/a.jpg"), b"aaa");
        // Moved away, so the second round has nothing to ask about.
        std::fs::remove_dir_all(a.platform.downloads.path().join("Trip")).unwrap();
    }

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_with_the_same_content_all_arrive() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let folder = tempfile::tempdir().unwrap();
    let trip = folder.path().join("Trip");
    std::fs::create_dir_all(trip.join("sub")).unwrap();
    for (name, text) in [
        ("a.jpg", "same"),
        ("sub/b.jpg", "same"),
        ("one.txt", ""),
        ("sub/two.txt", ""),
    ] {
        std::fs::write(trip.join(name), text).unwrap();
    }
    let items = b
        .core
        .describe_paths(vec![trip.display().to_string()])
        .await
        .unwrap();
    let sent = b.core.send_one(items, Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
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
    assert_eq!(a.downloaded("Trip/a.jpg"), b"same");
    assert_eq!(a.downloaded("Trip/sub/b.jpg"), b"same");
    assert_eq!(a.downloaded("Trip/one.txt"), b"");
    assert_eq!(a.downloaded("Trip/sub/two.txt"), b"");

    b.core.cancel_transfer(&sent).unwrap();
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_folder_is_sent_as_one_item_with_its_paths() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let part = |name: &str, text: &str| SendItem {
        name: name.into(),
        size: text.len() as u64,
        files: None,
        source: ItemSource::Path {
            path: format!("mem:{text}"),
        },
    };
    // An Android document inside a picked folder arrives as an open file.
    let doc = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(doc.path(), b"cccc").unwrap();
    let opened = SendItem {
        source: ItemSource::Path {
            path: format!("fd:{}", doc.path().display()),
        },
        ..part("Trip/sub/c.txt", "cccc")
    };
    let (sent, url) = {
        let sent = b
            .core
            .send_one(
                vec![
                    part("Trip/a.jpg", "aaa"),
                    part("Trip/sub/b.jpg", "bb"),
                    opened,
                ],
                Recipient::Link,
            )
            .await
            .unwrap();
        let url = b
            .wait(|e| match e {
                CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::LinkReady { url, .. },
                    ..
                }) => Some(url.clone()),
                _ => None,
            })
            .await;
        (sent, url)
    };
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("Trip/a.jpg"), b"aaa");
    assert_eq!(a.downloaded("Trip/sub/b.jpg"), b"bb");
    assert_eq!(a.downloaded("Trip/sub/c.txt"), b"cccc");
    let items = &a.core.history()[0].items;
    assert_eq!(
        (items.len(), items[0].name.as_str(), items[0].size),
        (1, "Trip", 9)
    );
    // Both ends can say "folder" in a notification.
    for (device, id) in [(&a, &got), (&b, &sent)] {
        let folders = device.core.inner.transfers.folders(id);
        assert!(folders.contains("Trip"), "{folders:?}");
    }

    // A plain item can't name a path.
    let bad = SendItem {
        source: ItemSource::Path {
            path: "../x".into(),
        },
        ..part("Trip/x.jpg", "")
    };
    assert!(b.core.send_one(vec![bad], Recipient::Link).await.is_err());

    b.core.cancel_transfer(&sent).unwrap();
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_too_long_to_save_is_shortened_by_its_sender() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // A 4 MiB name would be refused by every receiver (a part over 255 bytes).
    let mut item = b.file("big", b"x");
    item.name = "n".repeat(4 << 20);
    let (_, url) = b.share(item).await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    let name = &a.core.history()[0].items[0].name;
    assert!(name.len() < 256 && name.chars().all(|c| c == 'n'), "{name}");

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
async fn a_folder_the_platform_lists_is_one_item() {
    let device = Device::start("Alpha").await;
    let tree = "tree:Trip".to_owned();
    let items = device
        .core
        .describe_paths(vec![tree.clone()])
        .await
        .unwrap();
    assert_eq!(
        items,
        [SendItem {
            name: "Trip".into(),
            size: 5,
            files: Some(2),
            source: ItemSource::Path { path: tree },
        }]
    );
    let content = device.core.inner.import(&items).await.unwrap();
    assert_eq!(
        content.items,
        [ItemSummary {
            name: "Trip".into(),
            size: 5,
            text: None,
        }]
    );
    let collection = iroh_blobs::format::collection::Collection::load(
        content.root,
        device.core.inner.node.blobs.serving(),
    )
    .await
    .unwrap();
    let names: Vec<_> = collection.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Trip/a.txt", "Trip/sub/b.txt"]);
    device.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_send_reaches_two_contacts() {
    let (mut a, mut b) = paired().await;
    let mut c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    for device in [&b, &c] {
        device.accept_from(&a.id());
    }

    let (b_id, c_id) = (b.id(), c.id());
    a.until(move |core: &Core| {
        let contacts = core.contacts();
        [&b_id, &c_id]
            .iter()
            .all(|id| contacts.iter().any(|c| &&c.id == id && c.online))
    })
    .await;

    let to = vec![
        Recipient::Contact { id: b.id() },
        Recipient::Contact { id: c.id() },
    ];
    let sent = a
        .core
        .send(vec![a.file("both.txt", b"for two")], to)
        .await
        .unwrap();
    assert!(sent.queued.is_empty(), "both are online: {sent:?}");
    let sent = sent.transfer.unwrap();
    for device in [&mut b, &mut c] {
        let got = device.incoming().await;
        assert_eq!(device.finished(&got).await, TransferOutcome::Completed);
        assert_eq!(device.downloaded("both.txt"), b"for two");
    }
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    let row = a.core.history().into_iter().find(|h| h.id == sent).unwrap();
    assert_eq!(row.recipients.len(), 2);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

/// One Recipient that can't be reached fails only its own leg (#218).
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_contact_fails_only_its_own_leg() {
    let (mut a, mut b) = paired().await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    b.accept_from(&a.id());
    a.core.set_contact_blocked(&c.id(), true).unwrap();
    let b_id = b.id();
    a.until(move |core: &Core| core.contacts().iter().any(|c| c.id == b_id && c.online))
        .await;

    let blocked = Recipient::Contact { id: c.id() };
    let to = vec![Recipient::Contact { id: b.id() }, blocked.clone()];
    let sent = a
        .core
        .send(vec![a.file("one.txt", b"for one")], to)
        .await
        .expect("the reachable Contact still gets it");
    let sent = sent.transfer.unwrap();
    let failed = a
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change:
                    TransferChange::Recipient {
                        recipient,
                        state: RecipientState::Failed { .. },
                    },
            }) if *id == sent => Some(recipient.clone()),
            _ => None,
        })
        .await;
    assert_eq!(failed, blocked);
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("one.txt"), b"for one");
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn either_side_can_cancel_mid_way() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());

    // The receiver cancels: nothing is saved and no partial data is kept.
    let item = b.big_file("one.bin", 128);
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(vec![item], to.clone()).await.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    a.core.cancel_transfer(&got).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    let ended = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::Recipient { state, .. },
            }) if *id == sent
                && matches!(
                    state,
                    RecipientState::Declined | RecipientState::Failed { .. }
                ) =>
            {
                Some(state.clone())
            }
            _ => None,
        })
        .await;
    assert_eq!(
        ended,
        RecipientState::Declined,
        "a cancel is a no, not a failure"
    );
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    assert!(!a.platform.downloads.path().join("one.bin").exists());
    assert_eq!(a.core.inner.node.blobs.partials().await, vec![]);

    // The sender cancels: the receiver's download ends without a file.
    let item = b.big_file("two.bin", 128);
    let sent = b.core.send_one(vec![item], to).await.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    b.core.cancel_transfer(&sent).unwrap();
    assert_eq!(b.finished(&sent).await, TransferOutcome::Cancelled);
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    assert!(!a.platform.downloads.path().join("two.bin").exists());
    assert_eq!(a.core.inner.node.blobs.partials().await, vec![]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// #643: Check delivery asks a Waft device over PeerDrop (ADR 0020).
#[tokio::test(flavor = "multi_thread")]
async fn check_delivery_asks_over_peerdrop() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let to = Recipient::Contact { id: a.id() };
    let item = b.file("asked.txt", b"here");
    let sent = b.core.send_one(vec![item], to.clone()).await.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    // As if its last word had been lost.
    b.core.inner.history.edit(&sent, |row| {
        row.results.values_mut().next().unwrap().delivery = Delivery::Unconfirmed;
    });
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Unconfirmed);
    let checked = b.core.check_delivery(&sent, &to).await.unwrap();
    assert_eq!(checked, DeliveryCheck::Settled);
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_edited_mid_send_fails_with_send_it_again() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let item = b.big_file("live.bin", 128);
    let ItemSource::Path { path } = item.source.clone() else {
        unreachable!()
    };
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(vec![item], to).await.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    // Overwrite the tail rather than truncate: Windows refuses to shrink a file
    // the store has mapped (os error 1224).
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::End(-(MIB as i64))).unwrap();
        file.write_all(&vec![0xA5; MIB]).unwrap();
    }
    let TransferOutcome::Failed { error } = b.finished(&sent).await else {
        panic!("the send should fail");
    };
    assert!(error.to_string().contains("changed"), "{error}");
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Android calls `network_changed` when Wi-Fi or mobile data switches; a
/// transfer under way must carry on over whatever path iroh finds.
#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_carries_on_through_a_network_change() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let item = b.big_file("moving.bin", 128);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    tokio::join!(a.core.network_changed(), b.core.network_changed());
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("moving.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A connection made to the only address that answered hears nothing of a new
/// network on Android. So a change ends it, and the send goes on over another
/// (#966). More reports of the same network end nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_network_change_ends_a_connection_to_one_address_and_the_send_goes_on() {
    use iroh::address_lookup::memory::MemoryLookup;
    let book = MemoryLookup::new();
    let found = book.clone();
    let hook: net::EndpointHook =
        Arc::new(move |builder, _| builder.clear_address_lookup().address_lookup(found.clone()));
    let start = net::ENDPOINT_HOOK.scope(hook, Device::start("Alpha"));
    let a = net::mdns::OFF.scope((), start).await;
    let hook: net::EndpointHook = Arc::new(|builder, _| builder.clear_address_lookup());
    let start = net::ENDPOINT_HOOK.scope(hook, Device::start("Bravo"));
    let mut b = net::mdns::OFF.scope((), start).await;
    b.accept_from(&a.id());

    // Bravo answers where a packet came in first, and that answer gets lost.
    let silent = way_to(&b, Duration::ZERO, false).await;
    let works = way_to(&b, Duration::from_millis(300), true).await;
    let peer = net::parse_id(&b.id().0).unwrap();
    let ways = [silent, works].map(iroh::TransportAddr::Ip);
    book.set_endpoint_info(iroh::EndpointAddr::from_parts(peer, ways));
    a.core.network_reported(1).await;
    meet(&a, &b);
    a.core.inner.contacts.wake();
    a.until(|core| core.inner.contacts.presence(peer).is_some())
        .await;
    let before = a.core.inner.contacts.presence(peer).unwrap().conn().clone();

    let item = a.big_file("moving.bin", 64);
    let to = Recipient::Contact { id: b.id() };
    a.core.send(vec![item.clone()], vec![to]).await.unwrap();
    let got = b.incoming().await;
    b.progress(&got).await;
    for again in [1, 1, 0, 1] {
        a.core.network_reported(again).await;
        pause(Duration::from_millis(100)).await;
        assert!(before.close_reason().is_none(), "the same network");
    }
    a.core.network_reported(2).await;
    (tokio::time::timeout(Duration::from_secs(5), before.closed()).await)
        .expect("the connection ends at once");
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert!(b.downloaded_matches("moving.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// One more address of `device`. What comes in goes on after `delay`, and its
/// answers come back only if `answers`.
/// Adapted from PeerDrop's `crates/peerdrop/src/dial.rs` (MIT OR Apache-2.0).
async fn way_to(device: &Device, delay: Duration, answers: bool) -> std::net::SocketAddr {
    use std::collections::hash_map::Entry;
    use tokio::net::UdpSocket;
    let sockets = device.core.inner.node.endpoint.bound_sockets();
    let port = sockets.iter().find(|s| s.is_ipv4()).unwrap().port();
    let any = "127.0.0.1:0";
    let here = Arc::new(UdpSocket::bind(any).await.unwrap());
    let at = here.local_addr().unwrap();
    tokio::spawn(async move {
        let mut dialers = std::collections::HashMap::new();
        let mut packet = [0; 2048];
        loop {
            // Windows reports a dialer that closed as an error here.
            let Ok((n, from)) = here.recv_from(&mut packet).await else {
                continue;
            };
            if let Entry::Vacant(new) = dialers.entry(from) {
                let there = Arc::new(UdpSocket::bind(any).await.unwrap());
                there.connect(("127.0.0.1", port)).await.unwrap();
                let (back, here) = (there.clone(), here.clone());
                tokio::spawn(async move {
                    let mut packet = [0; 2048];
                    loop {
                        if let Ok(n) = back.recv(&mut packet).await
                            && answers
                        {
                            let _ = here.send_to(&packet[..n], from).await;
                        }
                    }
                });
                new.insert(there);
            }
            let (there, packet) = (dialers[&from].clone(), packet[..n].to_vec());
            tokio::spawn(async move {
                pause(delay).await;
                let _ = there.send(&packet).await;
            });
        }
    });
    at
}

/// Simulate a retry whose offer metadata no longer matches the first offer.
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_sender_checks_the_replacement_delivery() {
    let (mut a, mut b) = paired().await;
    let file = b.big_file("first.bin", 2);
    save_to_tree(&a, "content://tree/Waft");
    stop_writes_after(&a, MIB as u64, false);
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(vec![file], to.clone()).await.unwrap();
    let first = a.asked().await;
    a.core.respond_to_offer(&first.id, true).unwrap();
    let got = a.incoming().await;
    a.finished(&got).await;
    b.finished(&sent).await;
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Failed);
    let other = b.big_file("different.bin", 2);
    b.core.inner.history.edit(&sent, |row| {
        row.sources = vec![other];
        row.delivery.as_mut().unwrap().root.clear();
    });
    let retry = b.core.retry_failed(&sent, None).await.unwrap();
    let attempt = retry[0].transfer.as_ref().unwrap();
    let replacement = a.asked().await;
    b.storage = Arc::new(b.storage.snapshot());
    a.core.respond_to_offer(&replacement.id, true).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(attempt).await, TransferOutcome::Completed);
    let b = b.restart().await;
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;
    assert_eq!(
        b.core.check_delivery(&sent, &to).await.unwrap(),
        DeliveryCheck::Settled
    );
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Disconnect during the transfer. Shutdown may write a final event that a
/// killed process never would, so restart with just the writes at the cut.
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_sender_retries_only_after_a_confirmed_failure() {
    let (mut a, mut b) = paired().await;
    let to = Recipient::Contact { id: a.id() };
    a.accept_from(&b.id());
    let file = b.big_file("cut.bin", 128);
    let sent = b
        .core
        .send(vec![file.clone()], vec![to.clone()])
        .await
        .unwrap()
        .transfer
        .unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    b.storage = Arc::new(b.storage.snapshot());
    let b = b.restart().await;
    assert_eq!(b.core.history().len(), 1);
    assert!(b.core.outbox().is_empty());
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;
    assert_eq!(
        b.core.check_delivery(&sent, &to).await.unwrap(),
        DeliveryCheck::Settled
    );
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Failed);
    assert_eq!(row_of(&b.core, &sent).retries.to, [to]);
    let retry = b.core.retry_failed(&sent, None).await.unwrap();
    let id = retry[0].transfer.as_ref().unwrap();
    b.until(|core| got_of(core, &sent, &a.id()) == Delivery::Delivered)
        .await;
    assert_eq!(row_of(&b.core, id).delivery.unwrap().id, sent.0);
    assert_eq!(
        row_of(&b.core, &sent).retries.rows,
        std::slice::from_ref(id)
    );
    assert_eq!(saved_names(&a), ["cut.bin"]);
    assert!(a.downloaded_matches("cut.bin", &file));
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Restart from the writes made before the sender heard the answer (#616).
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_sender_checks_the_original_delivery() {
    let (mut a, mut b) = paired().await;
    let to = Recipient::Contact { id: a.id() };
    let file = b.file("once.txt", b"only once");
    let sent = b.core.send_one(vec![file], to.clone()).await.unwrap();
    let offer = a.asked().await;
    b.storage = Arc::new(b.storage.snapshot());
    a.core.respond_to_offer(&offer.id, true).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    a.core.shutdown().await;
    let b = b.restart().await;
    assert_eq!(b.core.history().len(), 1);
    let row = row_of(&b.core, &sent);
    assert_eq!(row.items[0].name, "once.txt");
    assert_eq!(row.recipients, std::slice::from_ref(&to));
    assert!(row.needs_attention && row.retries.to.is_empty());
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Unconfirmed);
    let a = a.restart().await;
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;
    assert_eq!(
        b.core.check_delivery(&sent, &to).await.unwrap(),
        DeliveryCheck::Settled
    );
    assert_eq!(row_of(&b.core, &sent).outcome, TransferOutcome::Completed);
    assert_eq!(saved_names(&a), ["once.txt"]);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Completes a send from `b` to `a`, then marks `b`'s History row `Unconfirmed`
/// as if the final reply had been lost after `a` saved and recorded the delivery.
async fn unconfirmed_send(a: &mut Device, b: &mut Device) -> TransferId {
    a.accept_from(&b.id());
    let to = Recipient::Contact { id: a.id() };
    let file = b.file("once.txt", b"only once");
    let sent = b.core.send_one(vec![file], to.clone()).await.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    let key = crate::transfer::recipient_key(&to);
    b.core.inner.history.edit(&sent, |row| {
        row.results.insert(key, Delivery::Unconfirmed.into());
        row.outcome = TransferOutcome::Failed {
            error: CoreError::Unconfirmed,
        };
        row.missed = vec![to.clone()];
        row.needs_attention = true;
    });
    sent
}

/// The sender asks how a send with a lost last reply ended, after both
/// devices restarted, and both then say the same (#589).
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_confirmation_is_recovered_by_asking() {
    let (mut a, mut b) = paired().await;
    let sent = unconfirmed_send(&mut a, &mut b).await;
    let a = a.restart().await;
    let b = b.restart().await;
    let to = Recipient::Contact { id: a.id() };
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;

    for _ in 0..2 {
        let checked = b.core.check_delivery(&sent, &to).await.unwrap();
        assert_eq!(checked, DeliveryCheck::Settled);
        let row = row_of(&b.core, &sent);
        assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
        assert_eq!(row.outcome, TransferOutcome::Completed);
        assert!(row.missed.is_empty());
    }
    assert_eq!(a.core.history()[0].outcome, TransferOutcome::Completed);
    assert_eq!(saved_names(&a), ["once.txt"]);
    for device in [a, b] {
        device.core.shutdown().await;
    }
}

/// Nobody has to ask: the sender checks by itself once their device comes back
/// online, and sends nothing a second time (#590).
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_confirmation_settles_by_itself() {
    let (mut a, mut b) = paired().await;
    let sent = unconfirmed_send(&mut a, &mut b).await;
    let a = a.restart().await;
    b.until(|core| got_of(core, &sent, &a.id()) == Delivery::Delivered)
        .await;
    assert_eq!(a.core.history().len(), 1, "nothing was offered again");
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Send again to a device that got it after all: it says so, and saves
/// nothing twice. Once it is known to have it, the same files are a new send.
#[tokio::test(flavor = "multi_thread")]
async fn sending_again_what_arrived_unconfirmed_saves_one_copy() {
    let (mut a, mut b) = paired().await;
    let sent = unconfirmed_send(&mut a, &mut b).await;
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
    assert_eq!(saved_names(&a), ["once.txt"]);
    assert_eq!(a.core.history().len(), 1, "nothing was received twice");

    let to = Recipient::Contact { id: a.id() };
    let anew = b.core.resend(&again, Some(vec![to])).await.unwrap();
    let anew = anew.transfer.unwrap();
    assert_eq!(b.finished(&anew).await, TransferOutcome::Completed);
    a.until(|core| core.history().len() == 2).await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A send whose receiver goes away midway waits in the Outbox and goes on by
/// itself once it is back, as the same delivery and with one copy saved (#590).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_cut_off_midway_carries_on_by_itself() {
    let (mut a, b) = paired().await;
    let a_id = a.id();
    a.accept_from(&b.id());
    let item = b.big_file("cut.bin", 32);
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send(vec![item.clone()], vec![to]).await.unwrap();
    let sent = sent.transfer.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    let (platform, storage) = off(a).await;
    // Let the sender see the interruption before the receiver comes back.
    b.until(|core| {
        contact_of(core, &a_id).is_some_and(|c| !c.online)
            && core
                .outbox()
                .iter()
                .any(|e| e.delivery() == sent.0 && e.state == OutboxState::Queued)
    })
    .await;
    let a = Device::open(platform, storage).await;
    a.accept_from(&b.id());

    // History records the end before the Outbox handles it. A confirmation
    // can also arrive after the first History row.
    b.until(|core| {
        core.outbox().is_empty()
            && core
                .history()
                .first()
                .is_some_and(|row| got_of(core, &row.id, &a_id) == Delivery::Delivered)
    })
    .await;
    let history = b.core.history();
    assert_eq!(history.len(), 1, "the cut try is no failed send");
    assert_eq!(history[0].delivery.as_ref().unwrap().id, sent.0);
    assert!(a.downloaded_matches("cut.bin", &item));
    assert_eq!(saved_names(&a), ["cut.bin"]);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// `b`'s one-file send to `a`, which can't write it: failed, for certain.
async fn failed_send(a: &mut Device, b: &mut Device, item: SendItem) -> TransferId {
    a.accept_from(&b.id());
    save_to_tree(a, "content://tree/Waft");
    stop_writes_after(a, MIB as u64, false);
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(vec![item], to.clone()).await.unwrap();
    let got = a.incoming().await;
    a.finished(&got).await;
    b.finished(&sent).await;
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Failed);
    assert_eq!(row_of(&b.core, &sent).retries.to, vec![to]);
    sent
}

/// One send to three: it arrived, failed and is unconfirmed. Retry failed goes
/// to the second only, once however often it is asked for, and the send's own
/// row says how it ended (#593).
#[tokio::test(flavor = "multi_thread")]
async fn retry_failed_goes_once_to_the_one_it_failed_for() {
    let (mut a, mut ok) = paired().await;
    let mut bad = Device::start("Bad").await;
    let mut lost = Device::start("Lost").await;
    pair(&mut a, &bad).await;
    pair(&mut a, &lost).await;
    for device in [&ok, &bad, &lost] {
        device.accept_from(&a.id());
    }
    save_to_tree(&bad, "content://tree/Waft");
    stop_writes_after(&bad, MIB as u64, false);

    let item = a.big_file("all.bin", 2);
    let to = [ok.id(), bad.id(), lost.id()].map(|id| Recipient::Contact { id });
    let sent = (a.core.send(vec![item.clone()], to.to_vec()))
        .await
        .unwrap();
    let sent = sent.transfer.unwrap();
    for device in [&mut ok, &mut bad, &mut lost] {
        let got = device.incoming().await;
        device.finished(&got).await;
    }
    a.finished(&sent).await;
    // Mark `lost` as unconfirmed (as if its final reply was lost before recording).
    let lost_key = crate::transfer::recipient_key(&to[2]);
    a.core.inner.history.edit(&sent, |row| {
        row.results.insert(lost_key, Delivery::Unconfirmed.into());
        row.delivery.as_mut().unwrap().files = 0;
        row.needs_attention = true;
    });
    let results = |core: &Core| [&ok, &bad, &lost].map(|d| got_of(core, &sent, &d.id()));
    use Delivery::{Delivered, Failed, Unconfirmed};
    assert_eq!(results(&a.core), [Delivered, Failed, Unconfirmed]);
    let row = row_of(&a.core, &sent);
    assert_eq!(row.retries.to, vec![to[1].clone()]);

    // Two taps, the notification's button and Send again, all at once.
    let everyone = Some(to.to_vec());
    let (one, two, note, again) = tokio::join!(
        a.core.retry_failed(&sent, None),
        a.core.retry_failed(&sent, everyone),
        a.core.act_on_send(&sent),
        a.core.resend(&sent, Some(vec![to[1].clone()])),
    );
    let started = one.unwrap().len() + two.unwrap().len();
    assert_eq!(started + usize::from(again.is_ok()), 1);
    // The retry was taken: what was left to do was to check the third.
    assert!(note.is_err());
    a.until(|core| got_of(core, &sent, &bad.id()) == Delivered)
        .await;
    assert_eq!(results(&a.core), [Delivered, Delivered, Unconfirmed]);

    let row = row_of(&a.core, &sent);
    assert!(row.retries.to.is_empty() && row.retries.running.is_empty());
    assert_eq!(row.retries.rows.len(), 1, "one attempt: {:?}", row.retries);
    assert!(row.needs_attention, "the third still may not have it");
    assert!(a.core.retry_failed(&sent, None).await.unwrap().is_empty());
    for (device, receives) in [(&ok, 1), (&bad, 2), (&lost, 1)] {
        device.until(|core| core.history().len() == receives).await;
        assert_eq!(saved_names(device), ["all.bin"]);
        assert!(device.downloaded_matches("all.bin", &item));
    }

    for device in [a, ok, bad, lost] {
        device.core.shutdown().await;
    }
}

/// Ten items: nine arrived and one failed. After a restart retrying sends the
/// delivery again and PeerDrop skips what already landed (#593).
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_sends_only_the_item_that_failed() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let mut items: Vec<_> = (0..9)
        .map(|n| b.file(&format!("{n}.txt"), format!("file {n}").as_bytes()))
        .collect();
    let last = b.big_file("last.bin", 8);
    items.push(last.clone());
    let sent = cut_off_send(&mut a, &mut b, items).await;
    let tally = |core: &Core| {
        let row = row_of(core, &sent);
        let items = row.results.into_values().next().unwrap().items.unwrap();
        (items.total, items.delivered, items.failed)
    };
    assert_eq!(tally(&b.core), (10, 9, 1));
    // What arrived is theirs to change: a second copy would show.
    std::fs::write(a.downloads_dir().join("2.txt"), b"edited").unwrap();

    let mut b = b.restart().await;
    b.until(|core| contact_of(core, &a.id()).is_some_and(|c| c.online))
        .await;
    assert_eq!(tally(&b.core), (10, 9, 1));
    let to = Recipient::Contact { id: a.id() };
    let row = row_of(&b.core, &sent);
    assert_eq!(row.retries.to, vec![to.clone()]);
    assert_eq!(row.action(), Some(SendAction::RetryFailed));

    let retried = b.core.retry_failed(&sent, None).await.unwrap();
    let retry = retried[0].transfer.clone().unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&retry).await, TransferOutcome::Completed);

    let b = b.restart().await;
    b.until(|core| got_of(core, &sent, &a.id()) == Delivery::Delivered)
        .await;
    let row = row_of(&b.core, &sent);
    assert_eq!(row.outcome, TransferOutcome::Completed);
    assert!(!row.needs_attention);
    let mut names: Vec<_> = (0..9).map(|n| format!("{n}.txt")).collect();
    names.push("last.bin".into());
    names.sort();
    assert_eq!(saved_names(&a), names);
    assert_eq!(a.downloaded("2.txt"), b"edited");
    assert_eq!(a.downloaded("8.txt"), b"file 8");
    assert!(a.downloaded_matches("last.bin", &last));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A file moved or changed since can't be what they missed: nothing goes, and
/// the same people can still be tried (#593).
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_never_sends_other_files() {
    let (mut a, mut b) = paired().await;
    let item = b.big_file("plan.bin", 2);
    let sent = failed_send(&mut a, &mut b, item.clone()).await;
    let ItemSource::Path { path } = &item.source else {
        unreachable!()
    };
    let was = std::fs::read(path).unwrap();
    std::fs::remove_file(path).unwrap();
    let error = b.core.retry_failed(&sent, None).await.unwrap_err();
    assert_eq!(error, CoreError::FilesGone);
    std::fs::write(path, vec![7; was.len()]).unwrap();
    let error = b.core.retry_failed(&sent, None).await.unwrap_err();
    assert_eq!(error, CoreError::FilesChanged);
    let row = row_of(&b.core, &sent);
    assert!(row.needs_attention && row.retries.running.is_empty());
    assert_eq!(row.retries.to, vec![Recipient::Contact { id: a.id() }]);
    assert_eq!(a.core.history().len(), 1, "nothing was offered");

    std::fs::write(path, was).unwrap();
    assert_eq!(b.core.retry_failed(&sent, None).await.unwrap().len(), 1);
    b.until(|core| got_of(core, &sent, &a.id()) == Delivery::Delivered)
        .await;
    assert!(a.downloaded_matches("plan.bin", &item));
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Retried while they are offline, it waits in the Outbox, over a restart and
/// without a second one starting, and still ends in the send's own row (#593).
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_for_an_offline_contact_waits_and_is_not_started_twice() {
    let (mut a, mut b) = paired().await;
    let item = b.big_file("later.bin", 2);
    let sent = failed_send(&mut a, &mut b, item.clone()).await;
    let a_id = a.id();
    a.core.shutdown().await;
    seen_offline(&b, &a_id).await;

    let retried = b.core.retry_failed(&sent, None).await.unwrap();
    assert!(retried[0].entry.is_some(), "{retried:?}");
    let b = b.restart().await;
    let row = row_of(&b.core, &sent);
    assert_eq!(row.retries.running, row.recipients);
    assert!(!row.needs_attention, "it is being dealt with");
    assert!(b.core.retry_failed(&sent, None).await.unwrap().is_empty());
    assert!(b.core.resend(&sent, None).await.is_err());
    assert_eq!(b.core.outbox().len(), 1);

    let a = a.restart().await;
    b.until(|core| got_of(core, &sent, &a_id) == Delivery::Delivered)
        .await;
    assert!(row_of(&b.core, &sent).retries.running.is_empty());
    assert_eq!(saved_names(&a), ["later.bin"]);
    assert!(a.downloaded_matches("later.bin", &item));
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// 1 GiB over loopback. Slow and disk-heavy (about 3 GiB of temp files), so it
/// only runs on request: `cargo test -p waft-core a_gigabyte -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "writes about 3 GiB of temp files"]
async fn a_gigabyte_arrives_intact() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let item = b.big_file("gigabyte.bin", 1024);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("gigabyte.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The daily count's arrivals (#325): a held send counts once when its receipt
/// is here, a declined and a cancelled one never, and nothing without consent.
#[tokio::test(flavor = "multi_thread")]
async fn the_daily_count_has_each_waiting_send_once_when_it_ends() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    // Before the yes: not counted.
    send_held(&mut a, &r_id, "early.txt", b"early").await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert_eq!(arrivals(&a.core), [0; 4]);

    share_counts(&a);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let cancelled = send_held(&mut a, &r_id, "cancelled.txt", b"no").await;
    a.core.cancel_outbox(&cancelled.id).unwrap();
    h.until(|core| core.inner.held.list().is_empty()).await;
    send_held(&mut a, &r_id, "held.txt", b"yes").await;
    assert_eq!(arrivals(&a.core), [0; 4], "still waiting");
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    counted(&a, [1, 1, 0, 1]).await;

    // Kept over a restart.
    let a = a.restart().await;
    assert_eq!(arrivals(&a.core), [1, 1, 0, 1]);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Alpha stops after History has the send's end and before the delivery loop
/// saw it: the next start counts it, once, and never a declined one (#325).
#[tokio::test(flavor = "multi_thread")]
async fn the_daily_count_has_a_send_that_ended_just_before_a_restart() {
    for (accept, expected) in [(true, [1, 1, 0, 0]), (false, [0; 4])] {
        let (a, mut r) = paired().await;
        share_counts(&a);
        let r_id = r.id();
        a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online))
            .await;
        let entry = a.core.enqueue(r_id, vec![a.file("late.txt", b"late")]);
        let id = entry.unwrap().id;
        let offer = r.asked().await;
        let stop = &a.core.inner.outbox.stop_delivery;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        r.core.respond_to_offer(&offer.id, accept).unwrap();
        r.finished(&offer.id).await;
        let ended = |e: &HistoryEntry| {
            let ends = [TransferOutcome::Completed, TransferOutcome::Declined];
            e.direction == Direction::Send && ends.contains(&e.outcome)
        };
        a.until(|core| core.history().iter().any(ended)).await;
        assert_eq!(a.core.outbox().first().map(|e| &e.id), Some(&id));
        assert_eq!(arrivals(&a.core), [0; 4]);

        let a = a.restart().await;
        assert!(a.core.outbox().is_empty());
        a.until(|core| contact_of(core, &r.id()).is_some_and(|c| c.online))
            .await;
        counted(&a, expected).await;
        for d in [a, r] {
            d.core.shutdown().await;
        }
    }
}
