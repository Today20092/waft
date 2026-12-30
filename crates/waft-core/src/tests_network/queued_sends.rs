//! The Outbox, sends to a person with several devices, and waking a phone.

use super::*;

/// A busy receiver hasn't said no. Keep the send until a slot is free.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_send_survives_a_busy_receiver() {
    let (mut a, mut b) = paired().await;
    let slots = &a.core.inner.transfers;
    let first = slots.reserve_offer(&b.id().0).unwrap();
    let second = slots.reserve_offer(&b.id().0).unwrap();
    let file = b.file("waiting.txt", b"waiting");
    let entry = b.core.enqueue(a.id(), vec![file]).unwrap();
    let transfer = b
        .wait(|event| {
            let CoreEvent::Outbox(entries) = event else {
                return None;
            };
            match &entries.first()?.state {
                OutboxState::Delivering { transfer } => Some(transfer.clone()),
                _ => None,
            }
        })
        .await;
    assert_eq!(
        b.finished(&transfer).await,
        TransferOutcome::Failed {
            error: CoreError::Busy
        }
    );
    b.until(|core| {
        !matches!(
            core.outbox().first().map(|e| &e.state),
            Some(OutboxState::Delivering { .. })
        )
    })
    .await;
    let after = b.core.outbox();
    assert_eq!(after.first().map(|e| &e.id), Some(&entry.id));
    assert_eq!(after[0].state, OutboxState::Queued);
    drop((first, second));

    a.accept_from(&b.id());
    let b = b.restart().await;
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("waiting.txt"), b"waiting");
    b.until(|core| core.outbox().is_empty()).await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The Outbox doesn't ask someone again by itself (#773).
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_send_nobody_answers_leaves_the_outbox() {
    let (mut a, b) = paired().await;
    answers_within(&a, Duration::from_millis(300));
    let file = b.file("queued.txt", b"queued");
    b.core.enqueue(a.id(), vec![file]).unwrap();
    offered(&mut a).await;
    b.until(|core| core.outbox().is_empty()).await;
    // Its row stays, to send it again from.
    let row = &b.core.history()[0];
    assert_eq!(row.outcome, nobody_answered());
    assert_eq!(row.missed, vec![Recipient::Contact { id: a.id() }]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_outbox_delivers_when_the_contact_comes_back() {
    let (mut a, mut b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    let online = |id: &ContactId, want: bool| {
        let id = id.clone();
        move |core: &Core| {
            core.contacts()
                .iter()
                .any(|c| c.id == id && c.online == want)
        }
    };
    b.until(online(&a_id, true)).await;

    // `a` goes away (blocks `b` for a moment), so `b` sees it offline.
    a.core.set_contact_blocked(&b_id, true).unwrap();
    b.until(online(&a_id, false)).await;
    // A send to an offline Contact waits in the Outbox; no Transfer starts.
    let sent = b
        .core
        .send(
            vec![b.file("later.txt", b"queued")],
            vec![Recipient::Contact { id: a_id.clone() }],
        )
        .await
        .unwrap();
    assert_eq!(sent.transfer, None);
    let [entry] = &sent.queued[..] else {
        panic!("one entry queued: {sent:?}")
    };
    let entry = entry.clone();
    assert_eq!(b.core.outbox(), vec![entry.clone()]);
    assert_eq!(entry.state, OutboxState::Queued);
    // The Activity has it in one place: waiting, in that entry.
    let placed = b.core.activity();
    let [waits] = &placed[..] else {
        panic!("one row: {placed:?}")
    };
    assert_eq!(
        (waits.place, &waits.outbox, &waits.transfer),
        (crate::Place::Waiting, &Some(entry.id.clone()), &None)
    );

    // `a` comes back: presence reconnects and the outbox delivers.
    a.core.set_contact_blocked(&b_id, false).unwrap();
    a.accept_from(&b_id);
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("later.txt"), b"queued");
    b.wait(|e| match e {
        CoreEvent::Outbox(list) => list.iter().all(|e| e.id != entry.id).then_some(()),
        _ => None,
    })
    .await;
    // It left the Outbox: the Activity names the try that delivered it, and
    // its History row is completed.
    b.until(|core| {
        let placed = core.activity();
        let left = (placed.iter())
            .find(|p| p.place == crate::Place::Left && p.outbox.as_ref() == Some(&entry.id));
        let completed = |id: &TransferId| {
            (placed.iter())
                .any(|p| p.place == crate::Place::Completed && p.history.as_ref() == Some(id))
        };
        left.is_some_and(|p| {
            p.transfer.as_ref().is_some_and(|t| t.0 != entry.id.0)
                && p.history.as_ref().is_some_and(completed)
        })
    })
    .await;
    // The receiver's is completed too, and nothing else is listed.
    a.until(|core| matches!(&core.activity()[..], [p] if p.place == crate::Place::Completed))
        .await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// #129: a send to a person goes out once one of their devices is online,
/// not only the one it names.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_person_goes_to_another_of_their_devices() {
    let (mut a, b, p) = person_with_two_devices().await;
    let (b_id, p_id) = (b.id(), p.id());
    // `b` is off (a block would sync to `a` too, ADR 0017).
    b.core.shutdown().await;
    p.until(|core| contact_of(core, &b_id).is_some_and(|c| !c.online))
        .await;
    a.accept_from(&p_id);

    p.core
        .send(
            vec![p.file("for-bravo.txt", b"either")],
            vec![Recipient::Contact { id: b_id.clone() }],
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("for-bravo.txt"), b"either");
    p.until(|core| core.outbox().is_empty()).await;
    for d in [a, p] {
        d.core.shutdown().await;
    }
}

/// Bravo's two devices, `a` and `b`, both paired with Papa (`p`), who knows
/// they are one person's.
async fn person_with_two_devices() -> (Device, Device, Device) {
    let (a, b) = paired().await;
    make_mine(&a, &b).await;
    let mut p = Device::start("Papa").await;
    pair(&mut p, &a).await;
    pair(&mut p, &b).await;
    let (a_id, b_id) = (a.id(), b.id());
    // Both links and both device lists must be in before Papa can ask both (#347).
    p.until(|core| {
        contact_of(core, &b_id)
            .is_some_and(|b| b.online && core.inner.person_reach(&b).contains(&a_id))
            && contact_of(core, &a_id).is_some_and(|a| a.online)
    })
    .await;
    (a, b, p)
}

/// #309: a send to a person asks on each of their devices online. The first
/// to answer takes it there; the other's question goes away, leaving no row.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_to_a_person_asks_each_device_and_the_first_answer_takes_it() {
    let (mut a, mut b, mut p) = person_with_two_devices().await;
    let (a_id, b_id) = (a.id(), b.id());
    let sent = (p.core)
        .send(
            vec![p.file("for-bravo.txt", b"one")],
            vec![Recipient::Contact { id: b_id.clone() }],
        )
        .await
        .unwrap();
    // Read from state: the two waits leave one event stream unread a while.
    let (on_a, on_b) = (a.asked().await, b.asked().await);
    a.core.respond_to_offer(&on_a.id, true).unwrap();
    assert_eq!(a.finished(&on_a.id).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("for-bravo.txt"), b"one");
    assert_eq!(b.finished(&on_b.id).await, TransferOutcome::Cancelled);
    assert!(b.core.questions().offers.is_empty());
    assert!(b.core.respond_to_offer(&on_b.id, true).is_err());
    // A link dropped mid-offer may leave a cancelled row; the offer Alpha took leaves none.
    let rows = b.core.history();
    assert!(
        rows.iter().all(|r| r.id != on_b.id),
        "a row for a send Alpha took: {rows:?}"
    );
    let transfer = sent.transfer.unwrap();
    assert_eq!(p.finished(&transfer).await, TransferOutcome::Completed);
    // One send on Papa's side, recorded as taken by Alpha.
    assert_eq!(p.core.transfers().len(), 1);
    let rows = p.core.history();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipients, vec![Recipient::Contact { id: a_id }]);
    assert_eq!(rows[0].peer_name.as_deref(), Some("Alpha"));
    for d in [a, b, p] {
        d.core.shutdown().await;
    }
}

/// #309: a no on one of the person's devices ends the send on all of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_on_one_of_a_persons_devices_ends_the_send_everywhere() {
    let (mut a, mut b, mut p) = person_with_two_devices().await;
    let b_id = b.id();
    eprintln!(
        "DBG a={} b={} p={}",
        a.core.inner.node.endpoint.id().fmt_short(),
        b.core.inner.node.endpoint.id().fmt_short(),
        p.core.inner.node.endpoint.id().fmt_short()
    );
    let sent = (p.core)
        .send(
            vec![p.file("declined.txt", b"no")],
            vec![Recipient::Contact { id: b_id.clone() }],
        )
        .await
        .unwrap();
    // Read from state: the two waits leave one event stream unread a while.
    let (on_a, on_b) = (a.asked().await, b.asked().await);
    b.core.respond_to_offer(&on_b.id, false).unwrap();
    assert_eq!(b.finished(&on_b.id).await, TransferOutcome::Declined);
    assert_eq!(a.finished(&on_a.id).await, TransferOutcome::Cancelled);
    assert!(a.core.history().is_empty());
    let transfer = sent.transfer.unwrap();
    assert_eq!(p.finished(&transfer).await, TransferOutcome::Declined);
    assert_eq!(p.core.history().len(), 1, "declined once");
    for d in [a, b, p] {
        d.core.shutdown().await;
    }
}

/// #309: a device of the person's that comes online while the send waits is
/// asked too, and can take it.
#[tokio::test(flavor = "multi_thread")]
async fn a_persons_device_that_comes_online_is_asked_too() {
    let (a, mut b, mut p) = person_with_two_devices().await;
    let (a_id, b_id) = (a.id(), b.id());
    // `a` is off (a block would sync to `b` too, ADR 0017).
    a.core.shutdown().await;
    p.until(|core| contact_of(core, &a_id).is_some_and(|c| !c.online))
        .await;
    let sent = (p.core)
        .send(
            vec![p.file("late.txt", b"late")],
            vec![Recipient::Contact { id: b_id.clone() }],
        )
        .await
        .unwrap();
    let on_b = b.offered().await;
    let mut a = a.restart().await;
    let on_a = a.offered().await;
    a.core.respond_to_offer(&on_a.id, true).unwrap();
    assert_eq!(a.finished(&on_a.id).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("late.txt"), b"late");
    assert_eq!(b.finished(&on_b.id).await, TransferOutcome::Cancelled);
    let transfer = sent.transfer.unwrap();
    assert_eq!(p.finished(&transfer).await, TransferOutcome::Completed);
    for d in [a, b, p] {
        d.core.shutdown().await;
    }
}

/// ADR 0016: a send queued for an offline Contact that gave a push ID wakes it
/// once at once, then not again within the Outbox's first backoff minute.
#[tokio::test(flavor = "multi_thread")]
async fn an_offline_contact_with_a_push_id_is_woken_once_per_window() {
    const PUSH: &str = "push-id-of-alpha-0123";
    // Many sweeps in a few seconds: none of them may wake again.
    crate::outbox::TEST_RETRY_TICK.set(Duration::from_millis(200));
    let mut a = Device::start("Alpha").await;
    *a.platform.push.lock().unwrap() = Some(PUSH.into());
    let b = Device::start("Bravo").await;
    pair(&mut a, &b).await;
    let (a_id, b_id) = (a.id(), b.id());
    let push_of_a = |core: &Core| {
        let contact = core.contacts().into_iter().find(|c| c.id == a_id);
        contact.and_then(|c| c.push_id)
    };
    assert_eq!(
        push_of_a(&b.core).as_deref(),
        Some(PUSH),
        "pairing gives it"
    );
    assert_eq!(push_of_a(&a.core), None);
    assert!(
        !a.core.wants_presence(),
        "push wakes it, so no always-on service"
    );

    a.core.set_contact_blocked(&b_id, true).unwrap();
    b.until(|core| core.contacts().iter().any(|c| c.id == a_id && !c.online))
        .await;
    assert!(
        b.platform.wakes.lock().unwrap().is_empty(),
        "nothing queued"
    );
    b.core
        .send(
            vec![b.file("wake.txt", b"wake up")],
            vec![Recipient::Contact { id: a_id.clone() }],
        )
        .await
        .unwrap();
    let woken = || b.platform.wakes.lock().unwrap().clone();
    tokio::time::timeout(WAIT, async {
        while woken().is_empty() {
            poll_gap(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("a wake in time");
    quiet_for(Duration::from_secs(3)).await;
    assert_eq!(woken(), vec![PUSH.to_string()], "one wake per window");

    // Turning Wake by push off tells Contacts: the ID is gone once it reconnects.
    a.core.set_contact_blocked(&b_id, false).unwrap();
    a.core
        .patch_settings(SettingsPatch {
            wake_by_push: Some(false),
            ..Default::default()
        })
        .unwrap();
    assert!(
        a.core.wants_presence(),
        "no push: the always-on service is back"
    );
    b.until(|core| push_of_a(core).is_none()).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A link or a Wormhole code goes on its own, even beside a Contact that is
/// offline (which would otherwise only be queued).
#[tokio::test(flavor = "multi_thread")]
async fn a_link_or_code_beside_an_offline_contact_is_refused() {
    let (a, b) = paired().await;
    let a_id = a.id();
    a.core.set_contact_blocked(&b.id(), true).unwrap();
    seen_offline(&b, &a_id).await;

    for (alone, error) in [
        (Recipient::Link, "a link share goes on its own"),
        (Recipient::Wormhole, "a Wormhole code goes on its own"),
    ] {
        let to = vec![alone, Recipient::Contact { id: a_id.clone() }];
        let sent = b.core.send(vec![b.file("x.txt", b"x")], to).await;
        let err = sent.expect_err("refused");
        assert!(err.to_string().contains(error), "{err}");
    }
    assert!(b.core.outbox().is_empty(), "nothing queued");
    assert!(b.core.history().is_empty(), "nothing started");

    // The same Link twice is one Link, not a Link beside somebody.
    let twice = vec![Recipient::Link, Recipient::Link];
    let sent = b.core.send(vec![b.file("y.txt", b"y")], twice).await;
    let sent = sent.expect("a repeated Link is deduplicated");
    assert!(
        sent.transfer.is_some() && sent.queued.is_empty(),
        "{sent:?}"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A Contact that comes online while a send is still importing gets its
/// Outbox entry at once, not at the next retry tick.
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_back_during_the_import_gets_its_entry_at_once() {
    // No tick during the test: only the wake after queuing can deliver in time.
    crate::outbox::TEST_RETRY_TICK.set(Duration::from_secs(600));
    let (mut a, mut b) = paired().await;
    let mut c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    for device in [&b, &c] {
        device.accept_from(&a.id());
    }
    let (b_id, c_id) = (b.id(), c.id());
    let online = |id: &ContactId, want: bool| {
        let id = id.clone();
        move |core: &Core| contact_of(core, &id).is_some_and(|c| c.online == want)
    };
    a.until(online(&b_id, true)).await;
    c.core.set_contact_blocked(&a.id(), true).unwrap();
    a.until(online(&c_id, false)).await;

    // `c` comes back while the import waits; only then does the import end.
    let (open, gate) = tokio::sync::oneshot::channel();
    *a.platform.gate.lock().unwrap() = Some(gate);
    let to = vec![
        Recipient::Contact { id: b_id.clone() },
        Recipient::Contact { id: c_id.clone() },
    ];
    let file = a.file("late.txt", b"late");
    let back = async {
        c.core.set_contact_blocked(&a.id(), false).unwrap();
        c.accept_from(&a.id());
        a.until(online(&c_id, true)).await;
        open.send(()).unwrap();
    };
    let (sent, ()) = tokio::join!(a.core.send(vec![file], to), back);
    let sent = sent.unwrap();
    let [entry] = &sent.queued[..] else {
        panic!("c was offline when the send began: {sent:?}")
    };

    // The tick is 10 minutes away: only the wake after queuing starts it.
    let delivering = |core: &Core| {
        !core
            .outbox()
            .iter()
            .any(|e| e.id == entry.id && e.state == OutboxState::Queued)
    };
    tokio::time::timeout(Duration::from_secs(1), a.until(delivering))
        .await
        .expect("delivery started without waiting for the tick");
    let got = c.incoming().await;
    assert_eq!(c.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(c.downloaded("late.txt"), b"late");
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

/// A receiver that cancels a queued send partway ends it: the Outbox lets go,
/// so History has to say what arrived (#595).
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_send_their_cancel_stopped_partway_is_in_history() {
    let (mut a, b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    // `a` goes away: it blocks `b` for a moment.
    a.core.set_contact_blocked(&b_id, true).unwrap();
    b.until(|core| contact_of(core, &a_id).is_some_and(|c| !c.online))
        .await;
    let (one, two) = (b.big_file("one.bin", 1), b.big_file("two.bin", 8));
    let to = Recipient::Contact { id: a_id };
    b.core.send(vec![one, two.clone()], vec![to]).await.unwrap();
    assert_eq!(b.core.outbox().len(), 1);
    save_to_tree(&a, "content://tree/Waft");
    a.core.set_contact_blocked(&b_id, false).unwrap();
    let got = a.offered().await.id;
    let let_go = stall_source(&b, &two, 2 * MIB as u64);
    a.core.respond_to_offer(&got, true).unwrap();
    a.until(|_| a.platform.downloads.path().join("one.bin").exists())
        .await;
    let_go.send(()).unwrap();
    a.until(|_| part_len(&a, "two.bin") >= Some(MIB as u64))
        .await;
    a.core.cancel_transfer(&got).unwrap();
    b.until(|core| core.outbox().is_empty() && !core.history().is_empty())
        .await;
    let result = b.core.history()[0].results.values().next().cloned();
    let result = result.unwrap();
    assert_eq!(result.delivery, Delivery::Partial);
    assert_eq!(result.items.unwrap().delivered, 1);
    a.core.shutdown().await;
    b.core.shutdown().await;
}
