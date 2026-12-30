//! Held sends: sealing, the wake wait, the hand-off to a Holder, and how a
//! held send is delivered, cancelled or ended.

use super::*;

/// A sealed send (ADR 0012) opens in every receive target (the Download
/// folder, an Android folder, the browser's page) and only for its recipient:
/// a holder that keeps and delivers the ciphertext reads neither names nor
/// bytes, and a device it wasn't sealed for refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sealed_send_opens_only_for_its_recipient() {
    let (mut a, mut b) = paired().await;
    let c = Device::start("Charlie").await;
    pair(&mut b, &c).await;
    let a_key = net::parse_id(&a.id().0).unwrap();
    let c_key = net::parse_id(&c.id().0).unwrap();
    let big: Vec<u8> = (0..3 * crate::seal::CHUNK + 5)
        .map(|i| (i % 251) as u8)
        .collect();
    let sinks = [
        ReceiveSink::Browser,
        ReceiveSink::Directory {
            path: "content://tree/Waft".into(),
        },
        ReceiveSink::DownloadDir,
    ];
    for (round, sink) in sinks.into_iter().enumerate() {
        let (big_name, note_name) = (format!("big-{round}.bin"), format!("note-{round}.txt"));
        let items = vec![b.file(&big_name, &big), b.file(&note_name, b"")];
        let inner = &b.core.inner;
        let content = inner.import(&items).await.unwrap();
        let content = inner.seal_content(&content, &[a_key]).await.unwrap();
        let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());
        keep_for_offer(&b, &c, &a, &content).await;

        if round == 0 {
            let ci = &c.core.inner;
            let (dir, sizes) = ci.held.files(&root.to_string(), &a.id().0).unwrap();
            let files: Vec<_> = sizes
                .iter()
                .enumerate()
                .map(|(i, s)| (i.to_string(), *s))
                .collect();
            assert!(ci.open_sealed(&sealed, root, &files).is_err());
            let ct = std::fs::read(dir.join("0")).unwrap();
            assert!(!ct.windows(big.len()).any(|p| p == big.as_slice()));
            assert!(!dir.join(&big_name).exists());
        }

        let ci = &c.core.inner;
        let target = a.id();
        let deliver = ci.on_hold_link(a_key, |_, session| {
            let (header, target) = (sealed.clone(), &target.0);
            async move {
                ci.offer_held(&session, root, size, header, target, std::future::pending())
                    .await
            }
        });
        let receive = async {
            let offer = a.offered().await;
            // The prompt shows the real names and sizes, from the signed header.
            assert_eq!(offer.items[0].name, big_name);
            assert_eq!(offer.items[0].size, big.len() as u64);
            a.core
                .inner
                .transfers
                .respond_into(&offer.id, sink)
                .unwrap();
            assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
        };
        let (outcome, ()) = tokio::join!(deliver, receive);
        assert!(
            matches!(outcome, Ok((crate::held::HeldOutcome::Delivered, Some(_)))),
            "{outcome:?}"
        );
        if round == 0 {
            let sunk = a.platform.sunk.lock().unwrap();
            assert_eq!(sunk.files[&big_name], big);
            assert_eq!(sunk.files[&note_name], b"");
        } else {
            assert_eq!(a.downloaded(&big_name), big);
            assert_eq!(a.downloaded(&note_name), b"");
        }
    }

    // Sealed for Charlie only: offering it to Alpha is refused.
    let inner = &b.core.inner;
    let content = inner.import(&[b.file("x.txt", b"x")]).await.unwrap();
    let content = inner.seal_content(&content, &[c_key]).await.unwrap();
    let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());
    keep_for_offer(&b, &c, &a, &content).await;
    let ci = &c.core.inner;
    let target = a.id();
    let outcome = ci
        .on_hold_link(a_key, |_, session| {
            let (header, target) = (sealed.clone(), &target.0);
            async move {
                ci.offer_held(&session, root, size, header, target, std::future::pending())
                    .await
            }
        })
        .await;
    assert!(
        matches!(outcome, Ok((crate::held::HeldOutcome::Declined, None))),
        "{outcome:?}"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
    c.core.shutdown().await;
}

/// A holder hears that nobody answered, and doesn't take it for a break to
/// offer the send again after (#773).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_offer_nobody_answers_ends_unanswered() {
    let (mut a, h) = paired().await;
    let mut r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    answers_within(&r, Duration::from_millis(300));
    let r_key = net::parse_id(&r.id().0).unwrap();
    let ai = &a.core.inner;
    let content = ai.import(&[a.file("x.txt", b"x")]).await.unwrap();
    let content = ai.seal_content(&content, &[r_key]).await.unwrap();
    let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());
    keep_for_offer(&a, &h, &r, &content).await;
    let (hi, target) = (&h.core.inner, r.id());
    let offering = hi.on_hold_link(r_key, |_, session| {
        let (header, target) = (sealed.clone(), &target.0);
        async move {
            hi.offer_held(&session, root, size, header, target, std::future::pending())
                .await
        }
    });
    let (outcome, _) = tokio::join!(offering, r.offered());
    assert!(
        matches!(outcome, Ok((crate::held::HeldOutcome::NoAnswer, None))),
        "{outcome:?}"
    );

    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The sender of a held send that nobody answered hears just that (#773).
#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_held_send_says_so_on_the_sender() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "held.txt", b"held").await;
    let OutboxState::Held { root, .. } = entry.state.clone() else {
        unreachable!()
    };
    let which = crate::held::Which::For(&root, &r_id.0);
    (h.core.inner.held)
        .end(which, Some(crate::held::HeldOutcome::NoAnswer))
        .await
        .unwrap();
    h.core.inner.held.wake.notify_one();
    assert_eq!(held_ended(&a, &r_id).await, nobody_answered());
    assert!(a.core.outbox().is_empty());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A recipient can't pass a sealed send on as the sender's (#352): Bravo,
/// sealed a send by Alpha, wraps its header key again for Charlie, who trusts
/// Alpha, and offers it as held. The signed header doesn't name Charlie, so
/// Charlie refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sealed_send_passed_on_by_its_recipient_is_refused() {
    let (mut a, b) = paired().await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    c.accept_from(&a.id());
    let b_key = net::parse_id(&b.id().0).unwrap();
    let c_key = net::parse_id(&c.id().0).unwrap();

    let ai = &a.core.inner;
    let content = ai
        .import(&[a.file("secret.txt", b"for Bravo")])
        .await
        .unwrap();
    let content = ai.seal_content(&content, &[b_key]).await.unwrap();
    let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());

    // Bravo holds the ciphertext and, as its intended recipient, can open it.
    keep_for_offer(&a, &b, &c, &content).await;
    let bi = &b.core.inner;
    assert!(bi.open_sealed(&sealed, root, &[("0".into(), size)]).is_ok());

    let passed = crate::seal::pass_on(bi.node.endpoint.secret_key(), &sealed, c_key);
    let target = c.id();
    let outcome = bi
        .on_hold_link(c_key, |_, session| {
            let (header, target) = (passed.clone(), &target.0);
            async move {
                bi.offer_held(&session, root, size, header, target, std::future::pending())
                    .await
            }
        })
        .await;
    assert!(
        matches!(outcome, Ok((crate::held::HeldOutcome::Declined, None))),
        "Charlie took it"
    );
    assert!(!c.downloads_dir().join("secret.txt").exists());

    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// A held send whose header was sealed before headers named their
/// recipients (#377) is still refused, but as a version mismatch: the holder
/// hears "outdated", not "declined".
#[tokio::test(flavor = "multi_thread")]
async fn a_held_send_sealed_by_an_older_waft_is_refused_as_outdated() {
    let (mut a, b) = paired().await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    c.accept_from(&a.id());
    let c_key = net::parse_id(&c.id().0).unwrap();

    let ai = &a.core.inner;
    let content = ai.import(&[a.file("old.txt", b"pre-377")]).await.unwrap();
    let content = ai.seal_content(&content, &[c_key]).await.unwrap();
    let (root, size, sealed) = (content.root, content.total, content.sealed.clone().unwrap());
    let c_secret = c.core.inner.node.endpoint.secret_key();
    let old = crate::seal::as_before_377(ai.node.endpoint.secret_key(), c_secret, &sealed);
    let refused = crate::seal::open(c_secret, &old).unwrap_err();
    assert!(crate::seal::outdated(&refused), "{refused}");

    keep_for_offer(&a, &b, &c, &content).await;
    let bi = &b.core.inner;
    let target = c.id();
    let outcome = bi
        .on_hold_link(c_key, |_, session| {
            let (header, target) = (old.clone(), &target.0);
            async move {
                bi.offer_held(&session, root, size, header, target, std::future::pending())
                    .await
            }
        })
        .await;
    assert!(
        matches!(outcome, Ok((crate::held::HeldOutcome::Outdated, None))),
        "{outcome:?}"
    );
    assert!(!c.downloads_dir().join("old.txt").exists());
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// The sender hears an outdated header's refusal as a failure saying to
/// update and send again, never as the recipient's "no" (#443).
#[tokio::test(flavor = "multi_thread")]
async fn an_outdated_held_send_fails_on_the_sender_not_declined() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    share_counts(&a);
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "old.txt", b"pre-377").await;
    let OutboxState::Held { root, .. } = entry.state.clone() else {
        unreachable!()
    };
    let which = crate::held::Which::For(&root, &r_id.0);
    (h.core.inner.held)
        .end(which, Some(crate::held::HeldOutcome::Outdated))
        .await
        .unwrap();
    h.core.inner.held.wake.notify_one();
    let TransferOutcome::Failed { error } = held_ended(&a, &r_id).await else {
        panic!("not a failure: {:?}", a.core.history());
    };
    assert!(error.to_string().contains("older version"), "{error}");
    // The daily count has it as not delivered (#325).
    counted(&a, [0, 0, 1, 1]).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Sender side: my desktop holds what I send until the recipient is online;
/// it never reads it, and drops it once delivered.
#[tokio::test(flavor = "multi_thread")]
async fn my_desktop_holds_what_i_send_until_the_recipient_is_online() {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let body = b"held while you were away";
    let entry = send_held(&mut a, &r_id, "away.txt", body).await;
    let OutboxState::Held {
        holder,
        holder_name,
        ..
    } = &entry.state
    else {
        unreachable!()
    };
    assert_eq!((holder, holder_name.as_str()), (&h_id, "Bravo"));
    // The holder knows who and how much, never names or contents.
    let held = h.core.holding().await.items;
    assert_eq!(held.len(), 1);
    assert_eq!(
        (&held[0].from_device, &held[0].for_device),
        (&a_id.0, &r_id.0)
    );
    let hi = &h.core.inner;
    let (dir, sizes) = hi.held.files(&held[0].id, &r_id.0).unwrap();
    let ciphertext = std::fs::read(dir.join("0")).unwrap();
    assert_eq!(sizes, [crate::seal::sealed_len(body.len() as u64)]);
    assert_eq!(ciphertext.len() as u64, sizes[0]);
    assert!(!ciphertext.windows(body.len()).any(|part| part == body));
    assert!(!dir.join("away.txt").exists());
    let plain = hi
        .node
        .blobs
        .serving()
        .blobs()
        .has(iroh_blobs::Hash::new(body))
        .await;
    assert!(!plain.unwrap(), "the holder has the plaintext");
    let header = hi.held.header(&held[0].id, &r_id.0).unwrap();
    assert!(crate::seal::open(hi.node.endpoint.secret_key(), &header).is_err());

    // Romeo comes back: the holder delivers, with Alpha's trust.
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("away.txt"), body);
    h.until(|core| core.inner.held.list().is_empty() && !dir.exists())
        .await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    // Its end carries the entry's id, so the Sending screen can follow it there.
    assert_eq!(a.core.history()[0].id.0, entry.id.0);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Alpha with its own holder Bravo, and Romeo, a Contact who gave a push ID
/// and is now off (ADR 0013, "wake first, then hold").
async fn holder_and_wakeable_contact() -> (Device, Device, Device) {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    (a, h, r)
}

fn note_of(core: &Core) -> Option<String> {
    core.outbox().first().and_then(|e| e.note.clone())
}

fn wake_of(core: &Core) -> Option<WakeStage> {
    core.outbox().first().map(|e| e.wake)
}

/// A send to an offline phone that can be woken says so while the wake has
/// time to work, then that the phone didn't answer (#399).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_phone_says_it_is_waking_it_then_that_it_did_not_answer() {
    let mut a = Device::start("Alpha").await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let to = vec![Recipient::Contact { id: r_id }];
    let sent = a
        .core
        .send(vec![a.file("wake.txt", b"wake")], to)
        .await
        .unwrap();
    assert_eq!(sent.queued.len(), 1);
    let started = std::time::Instant::now();
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    a.until(|core| wake_of(core) == Some(WakeStage::NoAnswer))
        .await;
    assert!(started.elapsed() >= crate::outbox::WAKE_WAIT / 2, "waited");
    assert_eq!(a.core.outbox()[0].state, OutboxState::Queued);
    for d in [a, r] {
        d.core.shutdown().await;
    }
}

/// A send to an offline phone that can be woken waits for the wake before a
/// holder takes it; the holder then wakes it too, and the next send to the
/// phone that didn't wake skips the wait.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_can_be_woken_gets_a_while_before_my_holder_takes_it() {
    let (mut a, h, r) = holder_and_wakeable_contact().await;
    let r_id = r.id();
    let sent = a
        .core
        .send(
            vec![a.file("first.txt", b"first")],
            vec![Recipient::Contact { id: r_id.clone() }],
        )
        .await
        .unwrap();
    assert_eq!(sent.queued.len(), 1);
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    assert_eq!(a.platform.wakes.lock().unwrap()[0], ROMEO_PUSH);
    quiet_for(Duration::from_secs(1)).await;
    assert_eq!(
        a.core.outbox()[0].state,
        OutboxState::Queued,
        "still waiting"
    );
    assert!(h.core.holding().await.items.is_empty());

    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    assert_eq!(
        note_of(&a.core).as_deref(),
        Some("Bravo keeps waking Romeo")
    );
    // The holder wakes Romeo too, and the sender stays awake only meanwhile.
    h.until(|_| {
        h.platform
            .wakes
            .lock()
            .unwrap()
            .contains(&ROMEO_PUSH.to_string())
    })
    .await;
    let awake = a.platform.awake.lock().unwrap().clone();
    assert_eq!(awake.first(), Some(&true), "{awake:?}");
    assert_eq!(awake.last(), Some(&false), "{awake:?}");

    // The planner checks the second hand-off starts without another wake
    // wait. Here check it arrives, however long the network takes.
    send_held(&mut a, &r_id, "second.txt", b"second").await;

    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// With my holder set to take sends right away, a send to a phone that can be
/// woken skips the wait: the holder takes it at once and both keep waking it.
#[tokio::test(flavor = "multi_thread")]
async fn my_holder_that_takes_sends_right_away_skips_the_wake_wait() {
    let (mut a, h, r) = holder_and_wakeable_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    h.core
        .patch_settings(SettingsPatch {
            hold_right_away: Some(true),
            ..SettingsPatch::default()
        })
        .unwrap();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_now))
        .await;

    let started = std::time::Instant::now();
    let entry = send_held(&mut a, &r_id, "now.txt", b"held at once").await;
    assert!(started.elapsed() < crate::outbox::WAKE_WAIT, "no wait");
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    assert_eq!(entry.note.as_deref(), Some("Bravo keeps waking Romeo"));
    assert_eq!(a.platform.wakes.lock().unwrap()[0], ROMEO_PUSH);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Closing Waft before Romeo answers: my desktop, which kept the copy, offers
/// it once I'm gone, and Romeo gets it.
#[tokio::test(flavor = "multi_thread")]
async fn closing_waft_before_the_answer_leaves_the_send_with_my_desktop() {
    let (a, h, mut r) = right_away_holder_and_online_contact().await;
    let r_id = r.id();
    let body = b"delivered after you left";
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("left.txt", body)], to)
        .await
        .unwrap();
    let direct = r.offered().await;
    held_alongside(&a, &sent.transfer.unwrap()).await;
    a.core.shutdown().await;

    // The holder can lose its link and offer again. A queued event may
    // name a withdrawn offer. Once the direct question is gone, answer
    // the one Romeo can see now.
    r.until(|core| !core.questions().offers.iter().any(|o| o.id == direct.id))
        .await;
    let offer = r.asked().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("left.txt"), body);
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [h, r] {
        d.core.shutdown().await;
    }
}

/// "Hand to Bravo" on a send waking its recipient: my holder takes it now,
/// without the wake wait, though Bravo takes sends right away only when asked.
#[tokio::test(flavor = "multi_thread")]
async fn handing_a_queued_send_to_my_holder_skips_the_wake_wait() {
    let (a, h, r) = holder_and_wakeable_contact().await;
    let r_id = r.id();
    let started = std::time::Instant::now();
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("hand.txt", b"take it")], to)
        .await
        .unwrap();
    let id = sent.queued[0].id.clone();
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    a.core.hand_to_holder(HandOver::Queued { id }).unwrap();
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    assert!(started.elapsed() < crate::outbox::WAKE_WAIT, "no wait");
    assert_eq!(h.core.holding().await.items.len(), 1);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A woken phone that comes online during the wait gets the send direct, and
/// no holder is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_woken_phone_that_comes_online_in_the_wait_gets_the_send_direct() {
    let (a, h, r) = holder_and_wakeable_contact().await;
    let r_id = r.id();
    let sent = a
        .core
        .send(
            vec![a.file("direct.txt", b"straight to you")],
            vec![Recipient::Contact { id: r_id.clone() }],
        )
        .await
        .unwrap();
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("direct.txt"), b"straight to you");
    a.until(|core| core.outbox().is_empty()).await;
    assert!(h.core.holding().await.items.is_empty(), "no holder asked");
    // A held send's end would carry the entry's id; a direct one has its own.
    assert_ne!(a.core.history()[0].id.0, sent.queued[0].id.0, "sent direct");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A send made just after the recipient stopped, while it still looked online,
/// goes to the Outbox and is held instead of failing (#173).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_device_that_just_stopped_is_held() {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let mut r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && c.seals))
        .await;

    // Romeo is asked, then stops before answering.
    let body = b"sent as you left";
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("late.txt", body)], to)
        .await
        .unwrap();
    assert!(sent.queued.is_empty() && sent.transfer.is_some());
    r.incoming().await;
    r.core.shutdown().await;

    let held = |core: &Core| {
        core.outbox()
            .iter()
            .any(|e| e.contact == r_id && matches!(e.state, OutboxState::Held { .. }))
    };
    a.until(held).await;
    let failed = |core: &Core| {
        core.history()
            .iter()
            .any(|h| matches!(h.outcome, TransferOutcome::Failed { .. }))
    };
    assert!(!failed(&a.core), "{:?}", a.core.history());

    // Romeo comes back: the holder delivers.
    let mut r = r.restart().await;
    // An offer withdrawn before the answer is offered again: take the live one.
    let got = loop {
        let got = r.offered().await.id;
        if r.core.respond_to_offer(&got, true).is_ok() {
            break got;
        }
    };
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("late.txt"), body);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(!failed(&a.core), "{:?}", a.core.history());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Alpha with its own holder Bravo, paired with Romeo, who shows online but
/// whom Alpha can't connect to for a send (#162).
async fn online_but_cut_off(holder_holds: bool) -> (Device, Device, Device) {
    let (mut a, h) = paired().await;
    holds(&h, holder_holds, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds == holder_holds))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online))
        .await;
    let peer = crate::net::parse_id(&r_id.0).unwrap();
    crate::platform::lock(&a.core.inner.cut_off).insert(peer);
    (a, h, r)
}

/// A contact who shows online but can't be reached from here gets the send
/// through my own holder, which can reach them (#162).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_an_online_contact_i_cant_reach_goes_through_my_holder() {
    let (mut a, h, mut r) = online_but_cut_off(true).await;
    let r_id = r.id();

    let body = b"through my desktop";
    let entry = send_unreachable(&mut a, &r_id, "via.txt", body).await;
    let held = |core: &Core| {
        core.outbox()
            .into_iter()
            .find(|e| e.id == entry.id && matches!(e.state, OutboxState::Held { .. }))
    };
    a.until(|core| held(core).is_some()).await;
    let entry = held(&a.core).unwrap();
    assert!(
        contact_of(&a.core, &r_id).unwrap().online,
        "Romeo still shows online"
    );
    let note = entry.note.expect("the row says why it is held");
    assert!(
        note.contains("Couldn't reach Romeo") && note.contains("Bravo"),
        "{note}"
    );
    // The tries that missed left no "Failed" row: the Outbox row says it (#466).
    assert!(a.core.history().is_empty(), "{:?}", a.core.history());

    // Romeo answers only now: taken unasked, it could leave the Outbox before
    // the wait above saw it held (#580).
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("via.txt"), body);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// An unreachable contact's entry goes between queued and delivering while it
/// waits; after a lost "Done" the retry still offers the same sealed send, so
/// the recipient gets it once (#162, #209).
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_done_then_a_delivery_retry_still_delivers_once() {
    let (mut a, h, mut r) = online_but_cut_off(true).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    let lose = &h.core.inner.lose_hold_done;
    lose.store(true, std::sync::atomic::Ordering::SeqCst);

    let body = b"done lost, tried again";
    let entry = send_unreachable(&mut a, &r_id, "again.txt", body).await;
    a.until(|_| !lose.load(std::sync::atomic::Ordering::SeqCst))
        .await;
    // A delivery try runs while the holding loop looks, then the entry is queued again.
    let ai = &a.core.inner;
    let transfer = TransferId("a try that ended".into());
    ai.outbox
        .set_state(&entry.id, OutboxState::Delivering { transfer });
    ai.outbox.wake.notify_one();
    pause(Duration::from_secs(1)).await;
    ai.outbox.set_state(&entry.id, OutboxState::Queued);

    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("again.txt"), body);
    // Sealed again, a second offer would wait on a name conflict and never end.
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(received(&r), 1, "delivered twice");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A "no" is final: a send the recipient declined is never handed to a holder,
/// even after failed connections (#162).
#[tokio::test(flavor = "multi_thread")]
async fn a_declined_send_is_never_handed_to_a_holder() {
    let (a, h, mut r) = online_but_cut_off(true).await;
    let r_id = r.id();
    // An entry with one failed connection behind it, and Romeo reachable for
    // the one retry. Set up by hand: a real miss raced the retry loop, which
    // could count a second miss before the cut-off lifted and hold the send.
    crate::platform::lock(&a.core.inner.cut_off).clear();
    let entry = a
        .core
        .enqueue(r_id.clone(), vec![a.file("no.txt", b"no thanks")])
        .unwrap();
    a.core.inner.outbox.missed(&entry.id);
    assert!(
        !a.core.inner.outbox.unreachable(&entry.id),
        "one miss so far"
    );
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, false).unwrap();
    // Dropped: with the entry gone, no holder can take it later.
    a.until(|core| core.outbox().is_empty()).await;
    assert!(h.core.holding().await.items.is_empty(), "nothing was held");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// With no holder willing, a send to an unreachable contact stays queued and
/// keeps retrying, as before (#162).
#[tokio::test(flavor = "multi_thread")]
async fn with_no_willing_holder_an_unreachable_send_stays_queued() {
    let (mut a, h, r) = online_but_cut_off(false).await;
    let r_id = r.id();
    let entry = send_unreachable(&mut a, &r_id, "wait.txt", b"still here").await;
    a.until(|core| core.inner.outbox.unreachable(&entry.id))
        .await;
    // Long enough for the holding loop to look (HOLD_TICK, HOLD_RETRY: 5 s).
    quiet_for(Duration::from_secs(11)).await;
    let [entry] = &a.core.outbox()[..] else {
        panic!("one entry: {:?}", a.core.outbox())
    };
    assert_eq!(entry.state, OutboxState::Queued);
    assert!(h.core.holding().await.items.is_empty());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A send queued while no holder was online goes to my holder as soon as it
/// comes online, not after the wait between offers to holders (#416).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_queued_with_no_holder_online_goes_to_one_that_comes_online() {
    // Ten minutes between offers: only the holder's return hands it on in time.
    crate::outbox::TEST_HOLD_RETRY.set(Duration::from_secs(600));
    let (a, h, r) = holder_and_offline_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    h.core.shutdown().await;
    seen_offline(&a, &h_id).await;
    let to = vec![Recipient::Contact { id: r_id }];
    let file = a.file("later.txt", b"held later");
    let sent = a.core.send(vec![file], to).await.unwrap();
    assert_eq!(sent.queued.len(), 1);
    // The Outbox looks while no holder is online.
    quiet_for(Duration::from_secs(3)).await;
    assert_eq!(a.core.outbox()[0].state, OutboxState::Queued);

    let h = h.restart().await;
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder that wakes the device a held send is for, a stranger to it, tries
/// it again within the couple of minutes it stays awake, not on its next
/// tick (#416).
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_tries_again_soon_after_waking_the_recipient() {
    // No holder tick during the test: only the tries after the wake deliver.
    crate::holding::TEST_HOLD_TICK.set(Duration::from_secs(600));
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    send_held(&mut a, &r_id, "woken.txt", b"woken").await;
    // Its first try, while Romeo is off, has ended (a held dial: 10 s).
    quiet_for(Duration::from_secs(11)).await;
    // A contact's desktop learns no push ID; given here, as an own holder would.
    let held = h.core.inner.held.list().remove(0);
    (h.core.inner.held).set_push(&held.id, &r_id.0, ROMEO_PUSH.into());
    h.core.inner.held.wake.notify_one();
    let push = ROMEO_PUSH.to_string();
    h.until(|_| h.platform.wakes.lock().unwrap().contains(&push))
        .await;

    // Woken, Romeo comes online; the holder doesn't hear of it, but tries.
    let mut r = r.restart().await;
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("woken.txt"), b"woken");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder that wakes a device it has as an offline contact dials it in the
/// minutes it stays awake, though presence still says offline (#435).
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_dials_a_woken_recipient_it_lists_as_offline() {
    // No holder tick during the test: only the tries after the wake deliver.
    crate::holding::TEST_HOLD_TICK.set(Duration::from_secs(600));
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    // The holder has Romeo as a contact, offline, as a synced one would be.
    let romeo = Contact::new(r_id.clone(), "Romeo", DeviceKind::Computer);
    h.core.inner.contacts.upsert(romeo).unwrap();

    send_held(&mut a, &r_id, "woken.txt", b"woken").await;
    let held = h.core.inner.held.list().remove(0);
    (h.core.inner.held).set_push(&held.id, &r_id.0, ROMEO_PUSH.into());
    h.core.inner.held.wake.notify_one();
    let push = ROMEO_PUSH.to_string();
    h.until(|_| h.platform.wakes.lock().unwrap().contains(&push))
        .await;

    // Woken, Romeo comes online; the holder doesn't hear of it, but dials.
    let mut r = r.restart().await;
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("woken.txt"), b"woken");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder neither wakes nor offers a held send to a device it blocked,
/// awake or not (#435, #438).
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_neither_wakes_nor_dials_a_blocked_recipient() {
    crate::holding::TEST_HOLD_TICK.set(Duration::from_secs(600));
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let mut romeo = Contact::new(r_id.clone(), "Romeo", DeviceKind::Computer);
    romeo.blocked = true;
    h.core.inner.contacts.upsert(romeo).unwrap();

    send_held(&mut a, &r_id, "blocked.txt", b"blocked").await;
    let held = h.core.inner.held.list().remove(0);
    (h.core.inner.held).set_push(&held.id, &r_id.0, ROMEO_PUSH.into());
    h.core.inner.held.wake.notify_one();

    let mut r = r.restart().await;
    let offered = tokio::time::timeout(Duration::from_secs(4), r.offered()).await;
    assert!(offered.is_err(), "a blocked device was offered the send");
    assert!(h.platform.wakes.lock().unwrap().is_empty(), "woken");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A send to a person's offline laptop, which gave no push ID, wakes their
/// offline phone, which did (#435).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_persons_laptop_wakes_their_phone() {
    let (phone, laptop) = paired().await;
    *phone.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    make_mine(&phone, &laptop).await;
    let mut p = Device::start("Papa").await;
    pair(&mut p, &phone).await;
    pair(&mut p, &laptop).await;
    let (phone_id, laptop_id) = (phone.id(), laptop.id());
    p.until(|core| {
        contact_of(core, &phone_id).is_some_and(|c| c.push_id.is_some())
            && contact_of(core, &laptop_id)
                .is_some_and(|c| core.inner.person_reach(&c).contains(&phone_id))
    })
    .await;
    phone.core.shutdown().await;
    laptop.core.shutdown().await;
    seen_offline(&p, &phone_id).await;
    seen_offline(&p, &laptop_id).await;

    let to = vec![Recipient::Contact { id: laptop_id }];
    let sent = p.core.send(vec![p.file("x.txt", b"x")], to).await.unwrap();
    assert_eq!(sent.queued.len(), 1);
    p.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    assert_eq!(
        *p.platform.wakes.lock().unwrap(),
        vec![ROMEO_PUSH.to_string()]
    );
    p.core.shutdown().await;
}

/// Where this device sends no wakes (the browser), a send to a phone that
/// could be woken neither says it is waking it nor waits before my holder
/// takes it (#435).
#[tokio::test(flavor = "multi_thread")]
async fn without_wakes_a_send_skips_the_wake_wait() {
    let (mut a, h, r) = holder_and_wakeable_contact().await;
    a.platform
        .no_wake
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    let entry = send_held(&mut a, &r.id(), "now.txt", b"no wake").await;
    assert!(started.elapsed() < crate::outbox::WAKE_WAIT, "no wait");
    assert_eq!(entry.wake, WakeStage::None);
    assert!(a.platform.wakes.lock().unwrap().is_empty());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A held send offered while the recipient starts up leaves one History row,
/// not a "Cancelled" one per offer the start-up cut short (#128).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_offer_at_startup_leaves_no_cancelled_rows() {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let b_id = b.id();
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;
    send_held(&mut a, &b_id, "asked.txt", b"ask first").await;

    let b = b.restart().await;
    let first = b.asked().await;
    // The holder goes away while its question waits, then asks again.
    h.core.shutdown().await;
    b.until(|core| core.questions().offers.iter().all(|o| o.id != first.id))
        .await;
    let h = h.restart().await;
    let cancelled = |core: &Core| {
        core.history()
            .iter()
            .filter(|r| r.outcome == TransferOutcome::Cancelled)
            .count()
    };
    let again = b.asked().await;
    assert_ne!(again.id, first.id);
    assert_eq!(cancelled(&b.core), 0, "{:?}", b.core.history());
    b.core.respond_to_offer(&again.id, true).unwrap();
    assert_eq!(held_ended(&a, &b_id).await, TransferOutcome::Completed);
    assert_eq!(cancelled(&b.core), 0, "{:?}", b.core.history());
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// For contacts: a contact's desktop holds my send to anyone; the recipient
/// is asked, as for a direct send from me.
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_desktop_holds_my_send_for_anyone() {
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    send_held(&mut a, &r_id, "hi.txt", b"hello").await;
    let mut r = r.restart().await;
    // Asked: Romeo is asked, naming Alpha (the signer), not the holder.
    let offer = r.offered().await;
    assert_eq!(offer.sender.as_ref().unwrap().name, "Alpha");
    assert_eq!(offer.items[0].name, "hi.txt");
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("hi.txt"), b"hello");
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A held send that is cancelled, dropped, expired, or whose recipient the
/// holder removes is deleted, and its sender is told. Only a cancel ends it
/// there: the others put it back in the sender's queue (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_send_ends_when_cancelled_dropped_expired_or_removed() {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let b_id = b.id();
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;
    let held_here = |n: usize| move |core: &Core| core.inner.held.list().len() == n;

    // Cancelled by the sender: the holder deletes it, and History says so.
    let entry = send_held(&mut a, &b_id, "one.txt", b"1").await;
    h.until(held_here(1)).await;
    a.core.cancel_outbox(&entry.id).unwrap();
    h.until(held_here(0)).await;
    let row = a.core.history().into_iter().next().unwrap();
    assert_eq!(row.id.0, entry.id.0);
    assert_eq!(row.outcome, TransferOutcome::Cancelled);

    // Dropped by the holder.
    let entry = send_held(&mut a, &b_id, "two.txt", b"2").await;
    let held = &h.core.holding().await.items[0];
    (h.core
        .drop_held(held.id.clone(), held.for_device.clone())
        .await)
        .unwrap();
    back_in_queue(&a, &entry).await;
    a.core.cancel_outbox(&entry.id).unwrap();
    h.until(held_here(0)).await;

    // Kept past its time.
    let entry = send_held(&mut a, &b_id, "three.txt", b"3").await;
    h.core.inner.held.expire(u64::MAX).await;
    h.until(held_here(0)).await;
    back_in_queue(&a, &entry).await;
    a.core.cancel_outbox(&entry.id).unwrap();
    h.until(held_here(0)).await;

    // The phone leaves My devices: what the desktop held for it goes.
    let entry = send_held(&mut a, &b_id, "four.txt", b"4").await;
    h.core.set_contact_kind(&b_id, ContactKind::Person).unwrap();
    h.until(held_here(0)).await;
    back_in_queue(&a, &entry).await;
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// Romeo never met Alpha's holder and Alpha's holder has given up looking for
/// Romeo for now. Back online, Romeo calls it, so the send comes at once
/// instead of after the holder's next look, up to 10 minutes later (#682).
#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_back_calls_a_holder_it_never_met() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    assert!(contact_of(&r.core, &h_id).is_none(), "met already");
    send_held(&mut a, &r_id, "waiting.txt", b"hello").await;
    h.core.inner.contacts.stop_looking_for(&r_id);

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert!(contact_of(&r.core, &h_id).unwrap().introduced);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The only holder's copy expires before the recipient is back, while the
/// sender is online: the send goes back to the queue and arrives (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_send_whose_only_held_copy_expires_is_queued_again_and_arrives() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let body = b"expired on the desktop, sent anyway";
    let entry = send_held(&mut a, &r_id, "again.txt", body).await;
    expire_only_copy(&a, &h, &entry).await;

    // The offer may already be waiting when the restarted device subscribes.
    // Read its open questions before answering, as the app does at startup.
    let (platform, storage) = off(r).await;
    let mut r = Device::open(platform, storage).await;
    let offer = r.asked().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("again.txt"), body);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A held send queued again whose file was moved or deleted meanwhile says
/// so, and isn't tried again until the user keeps it (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_send_whose_file_is_gone_says_so_and_stops_trying() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "gone.txt", b"soon gone").await;
    std::fs::remove_file(a.data_dir().join("gone.txt")).unwrap();
    expire_only_copy(&a, &h, &entry).await;

    // Romeo is back: the send would go direct, but its file is gone.
    let r = r.restart().await;
    a.until(|core| {
        core.outbox()
            .first()
            .is_some_and(|e| e.state == OutboxState::Stale)
    })
    .await;
    assert!(a.core.outbox()[0].files_gone);
    quiet_for(Duration::from_secs(3)).await;
    assert_eq!(a.core.outbox()[0].state, OutboxState::Stale, "tried again");
    assert_eq!(received(&r), 0);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A cancel its holder missed is saved and told again, also after a restart,
/// so the holder doesn't deliver it later. A send that had already arrived
/// turns its cancelled row into a delivered one.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_the_holder_missed_is_told_again_later() {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let b_id = b.id();
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;
    let entry = send_held(&mut a, &b_id, "one.txt", b"1").await;
    h.until(|core| core.inner.held.list().len() == 1).await;
    let OutboxState::Held { holder, root, .. } = a.core.outbox()[0].state.clone() else {
        panic!("held");
    };

    // Cancelled while the holder couldn't hear it: only saved.
    a.core.inner.outbox.cancel(&entry.id).unwrap();
    a.core.inner.outbox.change_cancels(|c| {
        c.push(crate::outbox::PendingCancel {
            holder: holder.0.clone(),
            root: root.clone(),
            for_device: b_id.0.clone(),
            entry: Some(entry.id.clone()),
            told: false,
            at_ms: crate::history::now_ms(),
        });
    });
    // The holder can't save the end at first: it says so, and is told again.
    *h.storage.fail_saves.lock().unwrap() = Some(("held", 1));
    let a = a.restart().await;
    h.until(|core| core.inner.held.list().is_empty()).await;
    a.until(|core| core.inner.outbox.untold_cancels().is_empty())
        .await;
    assert_eq!(h.storage.fail_saves.lock().unwrap().unwrap().1, 0);

    // The holder had delivered it before the cancel arrived.
    let to = Recipient::Contact { id: b_id.clone() };
    let id = TransferId(entry.id.0.clone());
    a.core.inner.record_held_end(
        entry.id.clone(),
        entry.id.0.clone(),
        entry.items.clone(),
        to,
        true,
        TransferOutcome::Cancelled,
    );
    // With the recipient's receipt, which the holder passes on (#321).
    let receipt =
        crate::held::Receipt::sign(b.core.inner.node.endpoint.secret_key(), &root, &b_id.0);
    assert!(a.core.inner.settle_held(
        &holder.0,
        &root,
        &b_id.0,
        crate::held::HeldOutcome::Delivered,
        Some(receipt),
    ));
    let rows: Vec<_> = a
        .core
        .history()
        .into_iter()
        .filter(|r| r.id == id)
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, TransferOutcome::Completed);
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// A (the sender), B (away) and B's holder H, which holds `mib` MiB of
/// `big.bin` from A for B, as the Outbox entry returned.
async fn held_for_later(mib: usize) -> (Device, Device, Device, crate::OutboxEntry) {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let (a_id, b_id) = (a.id(), b.id());
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.accept_from(&a_id);
    save_to_tree(&b, "content://tree/Waft");
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;
    let item = a.big_file("big.bin", mib);
    let to = vec![Recipient::Contact { id: b_id.clone() }];
    let sent = a.core.send(vec![item], to).await.unwrap();
    let entry = sent.queued[0].clone();
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    h.until(|core| core.inner.held.list().len() == 1).await;
    (a, b, h, entry)
}

/// Its sender cancels a held send while the recipient downloads it: the
/// recipient stops and saves nothing, as for a direct send.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_a_held_download_stops_it() {
    let (a, b, h, entry) = held_for_later(8).await;
    // Back online, the phone takes it from the desktop and stalls 1 MiB in.
    let resume = stop_writes_after(&b, MIB as u64, true);
    let mut b = b.restart().await;
    let got = b.incoming().await;
    b.progress(&got).await;

    a.core.cancel_outbox(&entry.id).unwrap();
    // Not before the desktop has told the phone: the rest of the file can be in
    // the phone's memory already, and a finished save beats a cancel (#887).
    h.until(|core| core.inner.held.list().is_empty() && !core.busy())
        .await;
    resume.notify_one();
    assert_eq!(b.finished(&got).await, TransferOutcome::Cancelled);
    assert!(!b.platform.downloads.path().join("big.bin").exists());
    // Cancelled on purpose: the folder's part goes at once, not in a week.
    assert!(part_len(&b, "big.bin").is_none(), "part kept");
    let row = a.core.history().into_iter().next().unwrap();
    assert_eq!(row.outcome, TransferOutcome::Cancelled);
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// The same with nothing stalled and a recipient too busy to look up, so the
/// cancel crosses progress reports and the end of the data on its way: the
/// data stays until the recipient can read why it stops, so it never says the
/// send failed (#526).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_download_cut_by_a_cancel_never_says_failed() {
    let (a, b, h, entry) = held_for_later(16).await;
    (b.platform.slow_ms).store(40, std::sync::atomic::Ordering::Relaxed);
    let mut b = b.restart().await;
    let got = b.incoming().await;
    b.until(|_| part_len(&b, "big.bin").is_some_and(|n| n > 0))
        .await;
    a.core.cancel_outbox(&entry.id).unwrap();
    let outcome = b.finished(&got).await;
    let there = b.platform.downloads.path().join("big.bin").exists();
    match outcome {
        TransferOutcome::Cancelled => assert!(!there),
        // It was quicker than the cancel.
        TransferOutcome::Completed => assert!(there),
        other => panic!("{other:?}"),
    }
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// A held send's History row is recorded before its entry leaves the Outbox,
/// so the Send screen never sees it gone with its end unknown.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_end_reaches_history_before_the_entry_leaves() {
    let mut a = Device::start("Alpha").await;
    let h = own_holder(&mut a, "Holder").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let entry = send_held(&mut a, &r_id, "late.txt", b"late").await;
    let mut events = a.core.subscribe();
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);

    let row = TransferId(entry.id.0.clone());
    let mut recorded = false;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap() {
                CoreEvent::History(rows) if rows.iter().any(|h| h.id == row) => recorded = true,
                CoreEvent::Outbox(entries) if entries.iter().all(|e| e.id != entry.id) => {
                    assert!(recorded, "the entry left before its History row");
                    return;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("the held send ends");
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The holder's "Done" is lost after it pulled the send: the retry hands it the
/// same sealed send, which it already has, so it is held and delivered once.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_done_reply_still_holds_and_delivers_once() {
    let mut a = Device::start("Alpha").await;
    let h = own_holder(&mut a, "Holder").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    use std::sync::atomic::Ordering::SeqCst;
    let hi = &h.core.inner;
    hi.lose_hold_done.store(true, SeqCst);
    // The retry's pull fails too: the whole copy from the first try stays (#438).
    hi.fail_hold_retry.store(true, SeqCst);
    let body = b"done got lost";
    let sent = a.core.send(
        vec![a.file("lost.txt", body)],
        vec![Recipient::Contact { id: r_id.clone() }],
    );
    sent.await.unwrap();
    h.until(|core| core.inner.held.list().len() == 1 && !hi.lose_hold_done.load(SeqCst))
        .await;
    let first = hi.held.list();
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;
    assert!(!hi.fail_hold_retry.load(SeqCst), "the failed retry ran");
    assert_eq!(hi.held.list(), first, "dropped and held again");
    // A lagged UI catches up on held sends too.
    assert!(h.core.snapshot().contains(&CoreEvent::Held(first)));

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("lost.txt"), body);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(received(&r), 1, "delivered twice");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The holder kept the send, its "Done" got lost, and then the send was
/// cancelled: the holder hears it and never delivers it (#726).
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_reaches_a_copy_whose_done_was_lost() {
    let (a, h, r) = holder_and_offline_contact().await;
    let hi = &h.core.inner;
    use std::sync::atomic::Ordering::SeqCst;
    hi.lose_hold_done.store(true, SeqCst);
    let sent = a.core.send(
        vec![a.file("lost.txt", b"changed my mind")],
        vec![Recipient::Contact { id: r.id() }],
    );
    sent.await.unwrap();
    h.until(|_| !hi.lose_hold_done.load(SeqCst)).await;
    assert_eq!(hi.held.list().len(), 1);
    // No second try tells the sender that it is held.
    holds(&h, false, false);
    let queued = |core: &Core| core.outbox()[0].state == OutboxState::Queued;
    a.until(queued).await;

    let a = a.restart().await;
    a.core.cancel_outbox(&a.core.outbox()[0].id).unwrap();
    assert_eq!(held_ended(&a, &r.id()).await, TransferOutcome::Cancelled);
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder that is off for good never says what became of a send. Removing it
/// takes the send back, and it hears so if it does return (#726).
async fn removing_takes_back(mine: bool, remove: impl FnOnce(&Core, &ContactId)) {
    let (mut a, h) = paired().await;
    // Mine, it holds for My devices only, or as a person it would be handed it again.
    holds(&h, true, !mine);
    if mine {
        make_mine(&a, &h).await;
    }
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds || c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let entry = send_held(&mut a, &r_id, "one.txt", b"1").await;
    h.core.shutdown().await;
    seen_offline(&a, &h_id).await;

    remove(&a.core, &h_id);
    back_in_queue(&a, &entry).await;
    let waiting = a.core.outbox().remove(0);
    assert_eq!(waiting.state, OutboxState::Queued);
    assert!(waiting.note.is_some());

    let h = h.restart().await;
    a.core.inner.tell_cancels();
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_my_holder_takes_back_what_it_held() {
    removing_takes_back(true, |core, h| {
        core.set_contact_kind(h, ContactKind::Person).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forgetting_a_contact_takes_back_what_they_held() {
    removing_takes_back(false, |core, h| core.forget_contact(h).unwrap()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_a_contact_takes_back_what_they_held() {
    removing_takes_back(false, |core, h| core.set_contact_blocked(h, true).unwrap()).await;
}

/// A send held for my phone is offered to my laptop when the laptop comes on
/// first; taken there, the phone doesn't get it again.
#[tokio::test(flavor = "multi_thread")]
async fn another_of_my_devices_can_take_a_held_send() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let phone_id = phone.id();
    send_held(&mut a, &phone_id, "either.txt", b"wherever you are").await;
    // Renamed since it joined the group: the offer names it as it is now.
    let rename = |c: &mut Contact| c.name = "Pocket".into();
    laptop
        .core
        .inner
        .contacts
        .update(&phone_id, rename)
        .unwrap();
    let mut laptop = laptop.restart().await;
    let offer = laptop.offered().await;
    assert_eq!(offer.instead_of.as_deref(), Some("Pocket"));
    assert_eq!(offer.sender.as_ref().unwrap().name, "Alpha");
    laptop.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(laptop.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(laptop.downloaded("either.txt"), b"wherever you are");
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&a, &phone_id).await, TransferOutcome::Completed);

    let phone = phone.restart().await;
    // The holder sees the phone back with nothing left to offer it.
    h.until(|core| contact_of(core, &phone_id).is_some_and(|c| c.online))
        .await;
    for d in [&a, &h, &phone] {
        d.until(|core| !core.busy()).await;
    }
    assert_eq!(received(&phone), 0, "delivered twice");
    for d in [a, h, laptop, phone] {
        d.core.shutdown().await;
    }
}

/// The laptop's prompt for a send held for my phone; nobody answers it.
async fn take_it_here_waiting(laptop: Device) -> (Device, IncomingOffer) {
    let mut laptop = laptop.restart().await;
    let offer = laptop.offered().await;
    assert_eq!(offer.instead_of.as_deref(), Some("Phone"));
    (laptop, offer)
}

/// The phone, back while the laptop's "Take it here instead?" waits, is
/// offered the send within seconds, and the laptop's prompt goes (#164).
#[tokio::test(flavor = "multi_thread")]
async fn the_device_a_held_send_is_for_is_offered_it_as_soon_as_it_is_back() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let phone_id = phone.id();
    send_held(&mut a, &phone_id, "back.txt", b"for the phone").await;
    let (laptop, offer) = take_it_here_waiting(laptop).await;
    let mut phone = phone.restart().await;
    h.until(|core| contact_of(core, &phone_id).is_some_and(|c| c.online))
        .await;
    let to_phone = tokio::time::timeout(Duration::from_secs(3), phone.offered())
        .await
        .expect("the phone is offered it at once");
    assert_eq!(to_phone.instead_of, None);
    laptop
        .until(|core| core.questions().offers.iter().all(|o| o.id != offer.id))
        .await;
    for d in [a, h, laptop, phone] {
        d.core.shutdown().await;
    }
}

/// The phone, back but busy taking the send from another holder, isn't routed
/// around: the laptop isn't asked again, a late "Take it here" hears the offer
/// was withdrawn, and the phone gets the send once it's free (#164).
#[tokio::test(flavor = "multi_thread")]
async fn a_busy_target_is_waited_for_not_routed_around() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let phone_id = phone.id();
    send_held(&mut a, &phone_id, "busy.txt", b"wait for the phone").await;
    let root = h.core.inner.held.list()[0].id.clone();
    let (mut laptop, offer) = take_it_here_waiting(laptop).await;
    let mut phone = phone.restart().await;
    // As if another holder's offer of the same send were under way there.
    let receives = &phone.core.inner.held_receives;
    let busy = receives.begin(&root, &phone_id.0, true).ok().unwrap();
    laptop
        .until(|core| core.questions().offers.iter().all(|o| o.id != offer.id))
        .await;
    let late = laptop.core.respond_to_offer(&offer.id, true).unwrap_err();
    assert!(late.to_string().contains("taken or withdrawn"), "{late}");
    let again = tokio::time::timeout(Duration::from_secs(4), laptop.offered()).await;
    assert!(again.is_err(), "the laptop was asked again: {again:?}");
    drop(busy);
    let to_phone = phone.offered().await;
    phone.core.respond_to_offer(&to_phone.id, true).unwrap();
    assert_eq!(
        phone.finished(&to_phone.id).await,
        TransferOutcome::Completed
    );
    assert_eq!(phone.downloaded("busy.txt"), b"wait for the phone");
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(received(&laptop), 0, "delivered twice");
    for d in [a, h, laptop, phone] {
        d.core.shutdown().await;
    }
}

/// Delivered by another holder, the laptop's prompt goes, and a late "Take it
/// here" hears it was already delivered (#164).
#[tokio::test(flavor = "multi_thread")]
async fn a_take_it_here_prompt_goes_once_delivered_elsewhere() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let phone_id = phone.id();
    send_held(&mut a, &phone_id, "gone.txt", b"taken elsewhere").await;
    let (laptop, offer) = take_it_here_waiting(laptop).await;
    // What hearing "delivered" from the other holder does (decision 9).
    let [held] = &h.core.inner.held.list()[..] else {
        panic!("one held send")
    };
    h.core
        .inner
        .held
        .end(held::Which::For(&held.id, &held.for_device), None)
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(3),
        laptop.until(|core| core.questions().offers.iter().all(|o| o.id != offer.id)),
    )
    .await
    .expect("the prompt is withdrawn");
    let late = laptop.core.respond_to_offer(&offer.id, true).unwrap_err();
    assert!(late.to_string().contains("Already delivered"), "{late}");
    // Accepting into a folder hears the same, not "offer not found" (#356).
    let into = laptop
        .core
        .accept_offer_into(&offer.id, "C:/anywhere".into())
        .unwrap_err();
    assert_eq!(into.to_string(), late.to_string());
    for d in [a, h, laptop, phone] {
        d.core.shutdown().await;
    }
}

/// A holder that takes the connection but never answers the hold request
/// doesn't hold the send up: the sender moves on within seconds (#164).
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_that_never_answers_is_given_up_on_quickly() {
    let a = Device::start("Alpha").await;
    let r = raw_endpoint(vec![]).await;
    let fake = raw_endpoint(vec![peerdrop::v2::ALPN.to_vec()]).await;
    let listener = fake.clone();
    tokio::spawn(async move {
        while let Some(incoming) = listener.accept().await {
            tokio::spawn(async move {
                let conn = incoming.await.unwrap();
                while let Ok((_send, _recv)) = conn.accept_bi().await {
                    std::future::pending::<()>().await;
                }
            });
        }
    });
    let inner = a.core.inner.clone();
    // Teaches `a` the fake's address, as mDNS would.
    let known = inner
        .node
        .endpoint
        .connect(fake.addr(), peerdrop::v2::ALPN)
        .await
        .unwrap();
    let content = inner.import(&[a.file("h.txt", b"x")]).await.unwrap();
    let content = inner.seal_content(&content, &[r.id()]).await.unwrap();
    let asked = tokio::time::timeout(
        Duration::from_secs(20),
        inner.hand_off(
            fake.id(),
            &content,
            r.id(),
            crate::transfer::HoldAsk::default(),
            |_| {},
        ),
    )
    .await
    .expect("given up on within seconds");
    assert!(asked.is_err(), "{asked:?}");
    drop(known);
    fake.close().await;
    r.close().await;
    a.core.shutdown().await;
}

/// The holder's offer and ciphertext travel together over PeerDrop (#647).
#[tokio::test(flavor = "multi_thread")]
async fn a_held_send_needs_no_blob_connection() {
    let (a, h, r) = holder_and_offline_contact().await;
    let body = vec![42; 2 * 65536 + 1];
    a.core
        .send(
            vec![a.file("empty.txt", b""), a.file("chunks.bin", &body)],
            vec![Recipient::Contact { id: r.id() }],
        )
        .await
        .unwrap();
    a.until(|core| {
        core.outbox()
            .iter()
            .any(|e| matches!(e.state, OutboxState::Held { .. }))
    })
    .await;

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("empty.txt"), b"");
    assert_eq!(r.downloaded("chunks.bin"), body);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A contact met on my other device, never reached from here, is held for
/// and woken at once; and one paired here directly can still introduce,
/// whatever my other device says of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_synced_from_my_other_device_is_held_for_and_woken_at_once() {
    let (mut a, mut h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut h, &r).await;
    let x = Device::start("Xray").await;
    pair(&mut a, &x).await;
    let (h_id, r_id, x_id) = (h.id(), r.id(), x.id());
    r.core.shutdown().await;
    seen_offline(&h, &r_id).await;
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.seals && c.push_id.is_some()))
        .await;
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;

    // My other device says Xray was introduced, in a newer change.
    h.until(|core| contact_of(core, &x_id).is_some()).await;
    let at = crate::history::now_ms() + 1000;
    let introduced = |c: &mut Contact| {
        c.introduced = true;
        c.changed_ms = at;
    };
    h.core.inner.contacts.update(&x_id, introduced).unwrap();
    h.core.inner.sync_contact(&x_id);
    a.until(|core| contact_of(core, &x_id).is_some_and(|c| c.changed_ms == at))
        .await;
    assert!(!contact_of(&a.core, &x_id).unwrap().introduced);

    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a.core.send(vec![a.file("met.txt", b"met elsewhere")], to);
    assert_eq!(sent.await.unwrap().queued.len(), 1);
    let woken = || {
        a.platform
            .wakes
            .lock()
            .unwrap()
            .contains(&ROMEO_PUSH.into())
    };
    a.until(|_| woken()).await;
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == h_id))
        .await;
    for d in [a, h, r, x] {
        d.core.shutdown().await;
    }
}

/// A send a full holder turned away goes to my other desktop as soon as it
/// turns holding on, not on the next try.
#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_turning_holding_on_takes_a_waiting_send_at_once() {
    crate::outbox::TEST_HOLD_RETRY.set(Duration::from_secs(600));
    let (mut a, h1, r) = holder_and_offline_contact().await;
    let h2 = Device::start("Charlie").await;
    pair(&mut a, &h2).await;
    make_mine(&a, &h2).await;
    let limit = h1.core.settings().hold_limit_bytes;
    (h1.core.inner.held)
        .admit(
            "filler".into(),
            "x".into(),
            "y".into(),
            limit - crate::held::OVERHEAD,
            HeldFor::Contacts,
            7,
            limit,
            None,
            Vec::new(),
        )
        .unwrap();
    let to = vec![Recipient::Contact { id: r.id() }];
    let sent = a.core.send(vec![a.file("turned.txt", b"turned away")], to);
    sent.await.unwrap();
    a.until(|core| note_of(core).is_some_and(|n| n.contains("is full")))
        .await;

    holds(&h2, true, false);
    let h2_id = h2.id();
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == h2_id))
        .await;
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// My desktop switched to take sends right away while a send waits for a
/// phone's wake: it takes the send then, not when the wait ends.
#[tokio::test(flavor = "multi_thread")]
async fn turning_right_away_on_ends_a_wake_wait_at_once() {
    let (a, h, r) = holder_and_wakeable_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    let started = std::time::Instant::now();
    let to = vec![Recipient::Contact { id: r_id }];
    a.core
        .send(vec![a.file("soon.txt", b"soon")], to)
        .await
        .unwrap();
    a.until(|core| wake_of(core) == Some(WakeStage::Waking))
        .await;
    let right_away = SettingsPatch {
        hold_right_away: Some(true),
        ..SettingsPatch::default()
    };
    h.core.patch_settings(right_away).unwrap();
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == h_id))
        .await;
    assert!(
        started.elapsed() < crate::outbox::WAKE_WAIT,
        "waited the wake out"
    );
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A send that waited because the recipient's own holder was off goes to it
/// as soon as it is back, not on the next try.
#[tokio::test(flavor = "multi_thread")]
async fn a_recipients_own_holder_coming_online_takes_a_waiting_send_at_once() {
    crate::outbox::TEST_HOLD_RETRY.set(Duration::from_secs(600));
    let (mut a, mut r) = paired().await;
    let rh = Device::start("Desk").await;
    pair(&mut r, &rh).await;
    holds(&rh, true, false);
    make_mine(&r, &rh).await;
    pair(&mut a, &rh).await;
    let (r_id, rh_id) = (r.id(), rh.id());
    // Both are Contacts, so the sender needs each to list the other.
    // Desk's list may arrive after the recipient's.
    a.until(|core| {
        contact_of(core, &r_id).is_some_and(|c| {
            core.inner
                .person_devices(&c)
                .iter()
                .any(|d| d.id == rh_id && d.holds)
        })
    })
    .await;
    rh.core.shutdown().await;
    seen_offline(&a, &rh_id).await;
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a.core.send(vec![a.file("desk.txt", b"for the desk")], to);
    sent.await.unwrap();
    // An offline holder can fail between two polls. Observe the attempt even
    // if the send is already back in the queue when we start waiting.
    a.wait(|event| match event {
        CoreEvent::Outbox(entries) => entries.iter().find_map(|entry| match &entry.state {
            OutboxState::Copying { holder, .. } if *holder == rh_id => Some(()),
            _ => None,
        }),
        _ => None,
    })
    .await;
    a.until(|core| core.outbox()[0].state == OutboxState::Queued)
        .await;

    let rh = rh.restart().await;
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == rh_id))
        .await;
    for d in [a, r, rh] {
        d.core.shutdown().await;
    }
}

/// "Hand to my desktop" never asks the desktop a send is for to hold it for
/// itself, and says why a recipient on an older Waft can't be held for.
#[tokio::test(flavor = "multi_thread")]
async fn handing_to_a_holder_skips_the_target_and_refuses_an_older_recipient() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h1_id = h1.id();
    let waiting = |contact: &ContactId| HandOver::Waiting {
        transfer: TransferId("no such send".into()),
        contact: contact.clone(),
    };
    let only = a.core.hand_to_holder(waiting(&h1_id));
    assert!(
        matches!(only, Err(CoreError::InvalidInput { .. })),
        "{only:?}"
    );
    // Another holder is picked: then what's missing is the made-up send.
    let h2 = own_holder(&mut a, "Holder2").await;
    let other = a.core.hand_to_holder(waiting(&h1_id));
    assert!(
        matches!(other, Err(CoreError::NotFound { .. })),
        "{other:?}"
    );

    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let older = |c: &mut Contact| c.seals = false;
    a.core.inner.contacts.update(&r_id, older).unwrap();
    let entry = a
        .core
        .enqueue(r_id, vec![a.file("old.txt", b"old")])
        .unwrap();
    let refused = a.core.hand_to_holder(HandOver::Queued { id: entry.id });
    assert!(
        matches!(refused, Err(CoreError::InvalidInput { .. })),
        "{refused:?}"
    );
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// My phone tells my idle desktop to hold sends (#571): the desktop starts, and
/// says which device asked; it takes the waiting send and delivers it with the
/// phone closed.
#[tokio::test(flavor = "multi_thread")]
async fn my_phone_turns_holding_on_at_my_desktop_and_hands_it_a_send() {
    let mut a = Device::start_as("Phone", DeviceKind::Phone).await;
    let h = Device::start("Desk").await;
    pair(&mut a, &h).await;
    make_mine(&a, &h).await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, h_id, r_id) = (a.id(), h.id(), r.id());
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.can_hold && !c.holds))
        .await;
    h.until(|core| contact_of(core, &a_id).is_some_and(|c| !c.can_hold))
        .await;
    r.accept_from(&a_id);
    // Romeo learns the desk is the phone's, so it takes the held send from it.
    r.until(|core| contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id)))
        .await;
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let to = vec![Recipient::Contact { id: r_id }];
    let sent = a.core.send(vec![a.file("tap.txt", b"one tap")], to);
    sent.await.unwrap();
    let id = a.core.outbox()[0].id.clone();
    a.core.turn_on_holding(&h_id).await.unwrap();
    let settings = h.core.settings();
    assert!(settings.hold_for_my_devices && !settings.hold_for_contacts);
    assert!(!settings.hold_right_away);
    assert_eq!(settings.hold_turned_on_by.as_deref(), Some("Phone"));
    a.core.hand_to_holder(HandOver::Queued { id }).unwrap();
    a.until(|core| matches!(&core.outbox()[0].state, OutboxState::Held { holder, .. } if *holder == h_id))
        .await;
    a.core.shutdown().await;

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("tap.txt"), b"one tap");

    // Switching it off on the desktop is the desktop's own change.
    holds(&h, false, false);
    assert_eq!(h.core.settings().hold_turned_on_by, None);
    for d in [h, r] {
        d.core.shutdown().await;
    }
}

/// A closed phone woken by push reconnects over PeerDrop, receives the queued
/// direct send over PeerDrop, and saves it (#648).
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_phone_woken_over_peerdrop_takes_a_direct_send() {
    let mut a = Device::start("Alpha").await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| {
        contact_of(core, &r_id)
            .is_some_and(|c| c.online && c.push_id.as_deref() == Some(ROMEO_PUSH))
    })
    .await;
    assert!(
        !r.core.wants_presence(),
        "push wakes the phone, so no always-on foreground service"
    );

    // Phone is closed; Alpha queues a send and wakes it.
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let sent = a
        .core
        .send(
            vec![a.file("wake-direct.txt", b"woken direct over peerdrop")],
            vec![Recipient::Contact { id: r_id.clone() }],
        )
        .await
        .unwrap();
    assert_eq!(sent.queued.len(), 1);
    a.until(|_| {
        a.platform
            .wakes
            .lock()
            .unwrap()
            .contains(&ROMEO_PUSH.to_string())
    })
    .await;

    // Woken by push, the phone starts up, connects over PeerDrop and takes the send.
    let mut r = r.restart().await;
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(
        r.downloaded("wake-direct.txt"),
        b"woken direct over peerdrop"
    );
    a.until(|core| core.outbox().is_empty()).await;
    for d in [a, r] {
        d.core.shutdown().await;
    }
}

/// A recipient's own holder receives the phone's push ID in `x-hold`, triggers
/// its wake callback, and delivers the held send over PeerDrop once the closed
/// phone wakes up (#648).
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_phone_woken_by_its_own_holder_takes_a_held_send_over_x_hold() {
    let (r, h) = paired().await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    holds(&h, true, false);
    make_mine(&r, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut a, &r).await;
    let (r_id, h_id) = (r.id(), h.id());
    a.until(|core| {
        contact_of(core, &r_id).is_some_and(|c| {
            c.online
                && c.push_id.as_deref() == Some(ROMEO_PUSH)
                && c.devices.iter().any(|d| d.id == h_id && d.holds)
        })
    })
    .await;

    // Phone closes; Alpha sends and hands off to Romeo's own holder over x-hold.
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let entry = send_held(&mut a, &r_id, "wake-held.txt", b"woken held over x-hold").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    let held = h.core.inner.held.list();
    assert_eq!(held.len(), 1);
    assert_eq!(
        h.core.inner.held.push(&held[0].id, &r_id.0).as_deref(),
        Some(ROMEO_PUSH),
        "authorized own holder keeps the push ID from x-hold"
    );
    h.until(|_| {
        h.platform
            .wakes
            .lock()
            .unwrap()
            .contains(&ROMEO_PUSH.to_string())
    })
    .await;

    // Woken by its holder, the phone wakes up, takes the held send and signs the receipt.
    let mut r = r.restart().await;
    let offer = r.offered().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("wake-held.txt"), b"woken held over x-hold");
    a.until(|core| core.outbox().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A contact's desktop (not the sender's or recipient's own device) never
/// receives a push ID from a sender, and refuses to keep or wake on one even if
/// a peer includes `push` in `x-hold` (#648).
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_desktop_never_learns_or_wakes_with_a_push_id_over_x_hold() {
    let (mut a, h) = paired().await;
    holds(&h, false, true);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| {
        contact_of(core, &r_id).is_some_and(|c| c.push_id.as_deref() == Some(ROMEO_PUSH))
    })
    .await;
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    // Normal hand-off to a contact's desktop omits the push ID.
    let entry = send_held(&mut a, &r_id, "no-push.txt", b"no push").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    assert!(
        entry.note.is_none(),
        "not waking through a contact's desktop"
    );
    let held = h.core.inner.held.list();
    assert_eq!(held.len(), 1);
    assert_eq!(h.core.inner.held.push(&held[0].id, &r_id.0), None);
    assert!(h.platform.wakes.lock().unwrap().is_empty());

    // Even if a sender explicitly includes `push` in `x-hold`, a HeldFor::Contacts
    // holder ignores it and never triggers a wake.
    let target = net::parse_id(&r_id.0).unwrap();
    let plain = a
        .core
        .inner
        .import(&[a.file("forced-push.txt", b"forced")])
        .await
        .unwrap();
    let sealed = a.core.inner.seal_content(&plain, &[target]).await.unwrap();
    let ask = crate::transfer::HoldAsk {
        push: Some(ROMEO_PUSH.into()),
        ..crate::transfer::HoldAsk::default()
    };
    let hand = a
        .core
        .inner
        .hand_off(
            net::parse_id(&h_id.0).unwrap(),
            &sealed,
            target,
            ask,
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(hand, crate::transfer::HandOff::Held);
    assert_eq!(
        h.core.inner.held.push(&sealed.root.to_string(), &r_id.0),
        None,
        "a contact's desktop must ignore push in x-hold"
    );
    quiet_for(Duration::from_secs(2)).await;
    assert!(
        h.platform.wakes.lock().unwrap().is_empty(),
        "contact's desktop never wakes the recipient"
    );

    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}
