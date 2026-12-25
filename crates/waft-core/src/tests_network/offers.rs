//! Incoming offers: who is asked, who is refused, and what an answer does.

use super::*;

/// Nobody answering is not a no (#773): the sender hears which, and Send again
/// asks once more.
#[tokio::test(flavor = "multi_thread")]
async fn an_offer_nobody_answers_was_not_declined() {
    let (mut a, mut b) = paired().await;
    answers_within(&a, Duration::from_millis(300));
    let to_a = Recipient::Contact { id: a.id() };
    let file = b.file("later.txt", b"later");
    let sent = b.core.send_one(vec![file], to_a.clone()).await.unwrap();
    let offer = a.offered().await;
    assert_eq!(b.finished(&sent).await, nobody_answered());
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::NoAnswer);
    let row = row_of(&b.core, &sent);
    assert!(row.needs_attention);
    assert_eq!(row.missed, vec![to_a]);
    // Nobody here said no either, and the question is gone.
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Cancelled);
    assert!(a.core.questions().offers.is_empty());

    answers_within(&a, WAIT);
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let offer = a.offered().await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("later.txt"), b"later");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_offer_keeps_its_list_of_files_from_the_gc() {
    let (mut a, mut b) = paired().await;
    let sent = b
        .core
        .send_one(
            vec![b.file("late.txt", b"still here")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    // Several inbox sweeps pass while the offer waits (it used to fail with
    // "encode error" once one deleted the listing).
    pause(Duration::from_secs(2)).await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("late.txt"), b"still here");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_untrusted_offer_waits_and_replace_overwrites() {
    let (mut a, mut b) = paired().await;
    std::fs::write(a.platform.downloads.path().join("note.txt"), b"old").unwrap();

    let sent = b
        .core
        .send_one(
            vec![b.file("note.txt", b"new")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(offer.from, b.id());
    assert_eq!(offer.items[0].name, "note.txt");
    // A page that missed the event still finds it.
    assert_eq!(a.core.questions().offers, vec![offer.clone()]);
    // An offer waiting for its answer holds back an automatic update (#163).
    assert!(a.core.busy() && b.core.busy());
    a.core.respond_to_offer(&offer.id, true).unwrap();
    // Answered (here, or from its notification): its sheet closes.
    a.wait(|e| matches!(e, CoreEvent::Questions(q) if q.offers.is_empty()).then_some(()))
        .await;
    let got = offer.id;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    // PeerDrop keeps both on collision without interrupting with a second prompt.
    assert_eq!(a.downloaded("note.txt"), b"old");
    assert_eq!(a.downloaded("note (2).txt"), b"new");

    // Link receives still ask before replacing an existing file.
    let link_sent = b
        .core
        .send_one(vec![b.file("note.txt", b"replaced")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == link_sent => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    a.conflict().await;
    a.core.resolve_conflict(&got, true).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("note.txt"), b"replaced");
    b.core.cancel_transfer(&link_sent).unwrap();
    b.finished(&link_sent).await;

    // Declining: the sender sees `declined`, the recipient "Declined", not a
    // failure (#172).
    let sent = b
        .core
        .send_one(
            vec![b.file("no.txt", b"x")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    a.wait(|e| matches!(e, CoreEvent::IncomingOffer(_)).then_some(()))
        .await;
    a.core.respond_to_offer(&got, false).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Declined);
    a.until(|core| core.history().iter().any(|h| h.id == got))
        .await;
    let row = a.core.history().into_iter().find(|h| h.id == got).unwrap();
    assert_eq!(row.outcome, TransferOutcome::Declined);
    assert!(!a.core.busy(), "nothing runs once both sends ended");
    assert!(a.core.diagnostics().recent_errors.is_empty());
    assert_eq!(b.finished(&sent).await, TransferOutcome::Declined);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The sender's next word on `sent`: declined (`Some(Declined)`), or how it
/// finished without ever being told it was declined.
async fn told(b: &mut Device, sent: &TransferId) -> std::result::Result<(), TransferOutcome> {
    b.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent { id, change }) if id == sent => match change {
            TransferChange::Recipient {
                state: RecipientState::Declined,
                ..
            } => Some(Ok(())),
            TransferChange::Finished { outcome } => Some(Err(outcome.clone())),
            _ => None,
        },
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decline_undone_in_its_window_can_still_be_accepted() {
    let (mut a, mut b) = paired().await;
    *crate::platform::lock(&a.core.inner.transfers.undo_window) = Duration::from_secs(30);
    let to = Recipient::Contact { id: a.id() };
    let sent = b
        .core
        .send_one(vec![b.file("oops.txt", b"x")], to)
        .await
        .unwrap();
    let offer = a.offered().await;
    a.core.respond_to_offer(&offer.id, false).unwrap();
    // Held: the offer stays, shown as declined, and the sender still waits.
    a.wait(|e| matches!(e, CoreEvent::IncomingOffer(o) if o.declined).then_some(()))
        .await;
    assert!(a.core.questions().offers[0].declined);
    a.core.undo_decline(&offer.id).unwrap();
    // Back exactly as it was.
    assert_eq!(a.offered().await, offer);
    assert_eq!(a.core.questions().offers, vec![offer.clone()]);
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(told(&mut b, &sent).await, Err(TransferOutcome::Completed));
    assert_eq!(a.downloaded("oops.txt"), b"x");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// What a notification's button does: it answers the question it was shown
/// for, on the transfer it was shown for, and nothing else (#588).
#[tokio::test(flavor = "multi_thread")]
async fn a_notification_answers_only_the_question_it_showed() {
    use crate::{QuestionAnswer, QuestionId};
    let (mut a, mut b) = paired().await;
    // Long enough that Undo, not the window's end, is what brings the offer back.
    *crate::platform::lock(&a.core.inner.transfers.undo_window) = Duration::from_secs(30);
    std::fs::write(a.downloads_dir().join("two.txt"), b"old").unwrap();
    for (name, bytes) in [("one.txt", b"1"), ("two.txt", b"2")] {
        let to = Recipient::Contact { id: a.id() };
        (b.core.send_one(vec![b.file(name, bytes)], to).await).unwrap();
    }
    let (first, second) = (a.offered().await, a.offered().await);
    let (one, two) = match first.items[0].name.as_str() {
        "one.txt" => (first, second),
        _ => (second, first),
    };
    let answer = |id, question: &QuestionId, with| a.core.answer_question(id, question, with);
    // The other transfer's question, one from before a restart, and an answer
    // that isn't to this kind of question.
    let gone = QuestionId("from an older run".into());
    assert!(answer(&one.id, &two.question, QuestionAnswer::Accept).is_err());
    assert!(answer(&one.id, &gone, QuestionAnswer::Accept).is_err());
    assert!(answer(&one.id, &one.question, QuestionAnswer::Replace).is_err());
    assert_eq!(a.core.questions().offers.len(), 2);

    answer(&one.id, &one.question, QuestionAnswer::Decline).unwrap();
    a.until(|core| core.questions().offers.iter().any(|o| o.declined))
        .await;
    // The same button again must not end the undo window early.
    assert!(
        a.core
            .answer_question(&one.id, &one.question, QuestionAnswer::Decline)
            .is_err()
    );
    let undo = QuestionAnswer::Undo;
    a.core
        .answer_question(&one.id, &one.question, undo)
        .unwrap();
    a.until(|core| core.questions().offers.iter().all(|o| !o.declined))
        .await;

    let accept = QuestionAnswer::Accept;
    a.core
        .answer_question(&two.id, &two.question, accept)
        .unwrap();
    assert_eq!(a.finished(&two.id).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("two.txt"), b"old");
    assert_eq!(a.downloaded("two (2).txt"), b"2");

    // Conflict questions on link receives also only accept their own QuestionId.
    let link_sent = b
        .core
        .send_one(vec![b.file("two.txt", b"3")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == link_sent => Some(url.clone()),
            _ => None,
        })
        .await;
    let link_got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let conflict = a.conflict().await;
    assert_eq!(conflict.transfer, link_got);
    assert_ne!(conflict.question, two.question);
    for (question, with) in [
        (&two.question, accept),
        (&two.question, QuestionAnswer::Replace),
        (&gone, QuestionAnswer::Replace),
    ] {
        assert!(a.core.answer_question(&link_got, question, with).is_err());
    }
    assert_eq!(a.core.questions().conflicts, vec![conflict.clone()]);
    assert_eq!(a.downloaded("two.txt"), b"old");
    let keep = QuestionAnswer::KeepBoth;
    a.core
        .answer_question(&link_got, &conflict.question, keep)
        .unwrap();
    assert_eq!(a.finished(&link_got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("two.txt"), b"old");
    assert_eq!(a.downloaded("two (1).txt"), b"3");
    b.core.cancel_transfer(&link_sent).unwrap();
    b.finished(&link_sent).await;
    // The first one still waits, untouched by all of it.
    assert_eq!(a.core.questions().offers, vec![one]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decline_reaches_the_sender_only_when_its_window_ends() {
    let (mut a, mut b) = paired().await;
    let window = Duration::from_secs(2);
    *crate::platform::lock(&a.core.inner.transfers.undo_window) = window;
    let to = Recipient::Contact { id: a.id() };
    let sent = b
        .core
        .send_one(vec![b.file("no.txt", b"x")], to)
        .await
        .unwrap();
    let offer = a.offered().await;
    // Pairing can leave notifications behind. Only this offer's notification
    // can turn into "Declined · Undo".
    a.until(|_| {
        a.platform.notes.lock().unwrap().iter().any(|note| {
            matches!(note, Notification::IncomingOffer { id, question, .. }
                if id == &offer.id && question == &offer.question)
        })
    })
    .await;
    let declined_at = std::time::Instant::now();
    a.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(told(&mut b, &sent).await, Ok(()));
    assert!(declined_at.elapsed() >= window, "told inside the window");
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Declined);
    // Too late now.
    assert!(a.core.undo_decline(&offer.id).is_err());
    // Its notification turned into "Declined · Undo", then went away.
    let id = offer.id.clone();
    a.until(|_| {
        let notes = a.platform.notes.lock().unwrap();
        let question = offer.question.clone();
        notes.contains(&Notification::OfferDeclined {
            id: id.clone(),
            question,
        }) && notes.contains(&Notification::OfferClosed { id: id.clone() })
    })
    .await;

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
        .send_one(
            vec![stranger.file("spam.txt", b"spam")],
            Recipient::Nearby {
                device_id: a.id().0,
            },
        )
        .await
        .unwrap();
    assert_eq!(stranger.finished(&sent).await, TransferOutcome::Declined);
    // Visible to everyone, but the stranger isn't in this device's Nearby list.
    a.core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    let sent = stranger
        .core
        .send_one(
            vec![stranger.file("spam2.txt", b"spam")],
            Recipient::Nearby {
                device_id: a.id().0,
            },
        )
        .await
        .unwrap();
    assert_eq!(stranger.finished(&sent).await, TransferOutcome::Declined);
    assert!(a.core.contacts().is_empty());
    assert!(a.core.history().is_empty());

    a.core.shutdown().await;
    stranger.core.shutdown().await;
}

/// What the receiver is told about the sender: a contact's own saved name, never
/// the one the offer claims; a stranger's claimed name, marked as unverified.
#[tokio::test(flavor = "multi_thread")]
async fn an_offer_says_who_sent_it() {
    let (mut a, b) = paired().await;
    a.core.rename_contact(&b.id(), "Bobby").unwrap();
    let picture = b.core.settings().photo.expect("default animal");
    a.until(|core| {
        core.contacts()
            .iter()
            .any(|c| c.id == b.id() && c.photo.as_ref() == Some(&picture))
    })
    .await;
    b.core
        .patch_settings(SettingsPatch {
            device_name: Some("Your bank".into()),
            ..Default::default()
        })
        .unwrap();
    let items = vec![b.file("real.txt", b"twelve bytes")];
    b.core
        .send_one(items, Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(
        offer.sender,
        Some(OfferSender {
            name: "Bobby".into(),
            photo: Some(picture),
            known: true,
            app: None,
        })
    );
    a.core.respond_to_offer(&offer.id, false).unwrap();

    a.core.shutdown().await;
    b.core.shutdown().await;

    // A stranger in Nearby: its (cleaned) profile, but not vouched for.
    let (mut a, b) = nearby().await;
    let to = Recipient::Nearby {
        device_id: a.id().0,
    };
    b.core
        .send_one(vec![b.file("hi.txt", b"hi")], to)
        .await
        .unwrap();
    let offer = a.offered().await;
    assert_eq!(
        offer.sender,
        Some(OfferSender {
            name: "Bravo".into(),
            photo: None,
            known: false,
            app: None,
        })
    );
    a.core.respond_to_offer(&offer.id, false).unwrap();

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_mid_transfer_cuts_it_off() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    let big = vec![7u8; 96 * 1024 * 1024];
    let sent = b
        .core
        .send_one(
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
            .send_one(vec![b.file("x", b"x")], Recipient::Contact { id: a.id() })
            .await
            .is_err(),
        "a blocked contact can't be sent to"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// #308: only my own devices send without asking; a contact always asks.
#[tokio::test(flavor = "multi_thread")]
async fn only_my_own_devices_send_without_asking() {
    let (mut a, b) = paired().await;
    let a_id = a.id();
    let send = |name: &'static str| {
        let item = b.file(name, b"x");
        let to = vec![Recipient::Contact { id: a_id.clone() }];
        let core = &b.core;
        async move { core.send(vec![item], to).await.unwrap() }
    };

    // A contact: asked.
    send("from-contact.txt").await;
    let offer = a.offered().await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);

    // My own device: saved without asking.
    make_mine(&a, &b).await;
    send("from-mine.txt").await;
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("from-mine.txt"), b"x");

    // My own device with auto-accept off: asked.
    a.core
        .patch_settings(SettingsPatch {
            auto_accept_from_my_devices: Some(false),
            ..Default::default()
        })
        .unwrap();
    send("asked-again.txt").await;
    let offer = a.offered().await;
    assert_eq!(offer.items[0].name, "asked-again.txt");
    a.core.respond_to_offer(&offer.id, false).unwrap();
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

/// Blocking the sender while its offer waits takes the question away; a late
/// tap on Accept (an old notification) is refused and nothing is saved (#594).
#[tokio::test(flavor = "multi_thread")]
async fn blocking_takes_back_a_waiting_offer_and_a_late_accept_saves_nothing() {
    let (mut a, mut b) = paired().await;
    let sent = b
        .core
        .send_one(
            vec![b.file("photo.jpg", b"x")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let offer = a.offered().await;
    a.core.set_contact_blocked(&b.id(), true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Cancelled);
    assert!(a.core.questions().offers.is_empty());
    assert!(a.core.respond_to_offer(&offer.id, true).is_err());
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read_dir(a.downloads_dir()).unwrap().count(), 0);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Reads `items`'s listing from a link share on `from` into `to`'s inbox.
async fn read_listing(
    to: &Device,
    from: &mut Device,
    items: Vec<SendItem>,
) -> (Vec<(String, u64)>, iroh_blobs::api::TempTag) {
    let sent = from.core.send_one(items, Recipient::Link).await.unwrap();
    let url = from
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == sent => Some(url.clone()),
            _ => None,
        })
        .await;
    let ticket = crate::transfer::parse_link(&url).unwrap();
    let endpoint = net::ephemeral_endpoint().await.unwrap();
    let conn = endpoint
        .connect(ticket.addr().clone(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let ti = &to.core.inner;
    let res = ti
        .fetch_files(ti.node.blobs.inbox(), &conn, ticket.hash())
        .await
        .unwrap();
    endpoint.close().await;
    from.core.cancel_transfer(&sent).unwrap();
    from.finished(&sent).await;
    res
}

/// A link's listing comes in one request (#411): it proves every size and
/// keeps small files whole, so the download after a yes skips them.
#[tokio::test(flavor = "multi_thread")]
async fn a_listing_keeps_small_files_and_proves_big_ones() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let small = vec![1u8; 1000];
    let block = vec![2u8; 1024];
    let over = vec![4u8; 1025];
    let big = vec![3u8; 100 * 1024];
    let items = vec![
        b.file("small.txt", &small),
        b.file("block.bin", &block),
        b.file("over.bin", &over),
        b.file("empty.txt", b""),
        b.file("big.bin", &big),
    ];
    let (files, _listing) = read_listing(&a, &mut b, items).await;
    let sizes: Vec<_> = files.iter().map(|(n, s)| (n.as_str(), *s)).collect();
    assert_eq!(
        sizes,
        [
            ("small.txt", 1000),
            ("block.bin", 1024),
            ("over.bin", 1025),
            ("empty.txt", 0),
            ("big.bin", 100 * 1024)
        ]
    );
    let inbox = a.core.inner.node.blobs.inbox().blobs();
    for kept in [&small, &block] {
        assert!(inbox.has(iroh_blobs::Hash::new(kept)).await.unwrap());
    }
    for proven in [&over, &big] {
        assert!(!inbox.has(iroh_blobs::Hash::new(proven)).await.unwrap());
    }
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A link listing keeps at most 16 MiB of its small files (64 KiB in tests),
/// so a stranger can't fill the disk; every size is still proven.
#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_offer_keeps_no_more_than_its_cap() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let count = 70usize;
    let bodies: Vec<Vec<u8>> = (0..count)
        .map(|i| {
            let mut body = vec![0u8; 1024];
            body[..8].copy_from_slice(&(i as u64).to_le_bytes());
            body
        })
        .collect();
    let items: Vec<_> = bodies
        .iter()
        .enumerate()
        .map(|(i, body)| b.file(&format!("f{i}.bin"), body))
        .collect();
    let (files, _listing) = read_listing(&a, &mut b, items).await;
    assert_eq!(files.len(), count);
    assert!(files.iter().all(|(_, s)| *s == 1024));
    let inbox = a.core.inner.node.blobs.inbox().blobs();
    let mut kept = 0u64;
    for body in &bodies {
        if inbox.has(iroh_blobs::Hash::new(body)).await.unwrap() {
            kept += body.len() as u64;
        }
    }
    assert_eq!(kept, 64 << 10, "kept more or less than the cap");
    a.core.shutdown().await;
    b.core.shutdown().await;
}
