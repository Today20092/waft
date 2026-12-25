//! Standby copies: a held send kept beside its sender's direct offer.

use super::*;

/// Nor does a holder with a copy kept beside the offer (#773).
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_beside_an_offer_nobody_answers_is_dropped() {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    // Long enough for the copy to reach its holder first.
    answers_within(&r, Duration::from_secs(5));
    let items = vec![a.file("beside.txt", b"beside")];
    let to_r = Recipient::Contact { id: r.id() };
    let sent = a.core.send_one(items, to_r).await.unwrap();
    r.offered().await;
    held_alongside(&a, &sent).await;
    assert_eq!(a.finished(&sent).await, nobody_answered());
    a.until(|core| core.outbox().is_empty()).await;
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(got_of(&a.core, &sent, &r.id()), Delivery::NoAnswer);
    assert!(r.core.questions().offers.is_empty(), "asked again");

    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// While Romeo hasn't answered, my desktop gets a copy that it keeps without
/// offering; Romeo's yes to the direct offer drops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_direct_offer_waiting_for_its_answer_gets_a_copy_that_a_yes_drops() {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let r_id = r.id();
    let body = b"copied while you decide";
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("wait.txt", body)], to)
        .await
        .unwrap();
    let transfer = sent.transfer.unwrap();
    let offer = r.offered().await;
    held_alongside(&a, &transfer).await;
    let held = h.core.holding().await.items;
    assert_eq!(held.len(), 1);
    assert!(
        h.core.inner.held.standby(&held[0].id, &r_id.0),
        "kept unoffered"
    );

    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("wait.txt"), body);
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Completed);
    a.until(|core| core.outbox().is_empty()).await;
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_direct_save_and_restart_is_not_offered_again() {
    saved_before_restart(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_failed_record_survives_a_crash() {
    saved_before_restart(true).await;
}

/// The sender's app goes to the background partway, and its holder delivers the
/// copy meanwhile: back again, the send ends without a second one (#758).
#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_saved_during_a_pause_is_not_sent_again() {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let big = a.big_file("big.bin", 64);
    let to = vec![Recipient::Contact { id: r.id() }];
    let sent = a.core.send(vec![big.clone()], to).await.unwrap();
    let transfer = sent.transfer.unwrap();
    let offer = r.asked().await;
    held_alongside(&a, &transfer).await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    r.progress(&offer.id).await;
    a.core.set_backgrounded(true);
    assert_ne!(r.finished(&offer.id).await, TransferOutcome::Completed);

    let store = &h.core.inner.held;
    let copy = &store.list()[0].id;
    assert!(store.set_standby(copy, &r.id().0, &a.id().0, false));
    store.wake.notify_one();
    let held = r.asked().await;
    r.core.respond_to_offer(&held.id, true).unwrap();
    assert_eq!(r.finished(&held.id).await, TransferOutcome::Completed);

    a.core.set_backgrounded(false);
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Completed);
    assert!(r.core.questions().offers.is_empty(), "asked again");
    // The part that the pause cut off stays hidden beside it for a while.
    let mut saved = saved_names(&r);
    saved.retain(|name| !name.starts_with('.'));
    assert_eq!(saved, ["big.bin"]);
    assert!(r.downloaded_matches("big.bin", &big));
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

async fn saved_before_restart(fail: bool) {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let transfer = a
        .core
        .send(
            vec![a.file("one.txt", b"once")],
            vec![Recipient::Contact { id: r.id() }],
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let offer = r.asked().await;
    held_alongside(&a, &transfer).await;
    a.core
        .inner
        .outbox
        .stop_delivery
        .store(true, std::sync::atomic::Ordering::SeqCst);
    if fail {
        *r.storage.fail_saves.lock().unwrap() = Some(("held_direct", 2));
    }
    r.core.respond_to_offer(&offer.id, true).unwrap();
    let outcome = r.finished(&offer.id).await;
    if fail {
        assert!(matches!(
            outcome,
            TransferOutcome::Failed {
                error: CoreError::Storage { .. }
            }
        ));
    } else {
        assert_eq!(outcome, TransferOutcome::Completed);
    }
    let snapshot = r.storage.snapshot();
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("one.txt"), b"once");
    assert_eq!(h.core.inner.held.list().len(), 1);
    r.core.shutdown().await;
    let r = Device::open(r.platform.clone(), Arc::new(snapshot)).await;
    a.core.shutdown().await;
    h.until(|c| c.inner.held.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert!(
        r.core.questions().offers.is_empty(),
        "asked again after saving"
    );
    assert_eq!(r.downloaded("one.txt"), b"once");
    if !fail {
        assert_eq!(received(&r), 1);
    }
    h.core.shutdown().await;
    r.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_upgrade_keeps_a_local_decline_for_a_shared_standby() {
    check_old_decline(true).await;
    check_old_decline(false).await;
}

async fn check_old_decline(shared: bool) {
    let (mut a, r) = paired().await;
    make_mine(&a, &r).await;
    r.core
        .patch_settings(SettingsPatch {
            auto_accept_from_my_devices: Some(false),
            ..Default::default()
        })
        .unwrap();
    let h = Device::start("Holder").await;
    pair(&mut a, &h).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let attempt = TransferId::random();
    let inner = &a.core.inner;
    let plain = inner
        .import(&[a.file("upgrade.txt", b"upgrade")])
        .await
        .unwrap();
    let mut recipients = vec![target];
    if shared {
        recipients.push(net::parse_id(&h.id().0).unwrap());
    }
    let content = inner
        .seal_copy(&plain, &recipients, Some(&attempt))
        .await
        .unwrap();
    keep_for_offer(&a, &h, &r, &content).await;
    r.core.shutdown().await;
    let legacy = iroh_blobs::Hash::new(format!("{} {}", a.id().0, attempt.0));
    crate::platform::save_json(r.storage.as_ref(), "held_declined", &[legacy]).unwrap();
    let r = r.restart().await;
    let store = &h.core.inner.held;
    assert!(store.set_standby(&content.root.to_string(), &r.id().0, &a.id().0, false));
    store.wake.notify_one();
    h.until(|_| store.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert_eq!(
        r.core.questions().offers.is_empty(),
        shared,
        "only a shared standby inherits the old decline"
    );
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_expired_offer_never_reports_delivery() {
    let (mut a, r) = paired().await;
    let h = Device::start("Holder").await;
    pair(&mut a, &h).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let inner = &a.core.inner;
    let plain = inner
        .import(&[a.file("expired.txt", b"expired")])
        .await
        .unwrap();
    let content = inner.seal_content(&plain, &[target]).await.unwrap();
    keep_for_offer(&a, &h, &r, &content).await;
    let store = &h.core.inner.held;
    assert!(store.set_standby(&content.root.to_string(), &r.id().0, &a.id().0, false));
    store.wake.notify_one();
    let offer = r.asked().await;
    h.core.inner.held.expire(u64::MAX).await;
    r.until(|c| c.questions().offers.iter().all(|o| o.id != offer.id))
        .await;
    let late = r.core.respond_to_offer(&offer.id, true).unwrap_err();
    assert!(late.to_string().contains("taken or withdrawn"), "{late}");
    assert_eq!(received(&r), 0);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_decline_on_tablet_and_phone_restart_is_not_offered_again() {
    answer_on_tablet(false, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_accept_on_tablet_is_not_saved_on_phone() {
    answer_on_tablet(true, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_late_decline_withdraws_the_open_prompt() {
    answer_on_tablet(false, true).await;
}

async fn answer_on_tablet(accept: bool, late: bool) {
    let (mut a, h, mut phone) = right_away_holder_and_online_contact().await;
    let mut tablet = Device::start("Tablet").await;
    pair(&mut phone, &tablet).await;
    pair(&mut a, &tablet).await;
    make_mine(&phone, &tablet).await;
    a.until(|c| {
        contact_of(c, &phone.id()).is_some_and(|p| c.inner.person_reach(&p).contains(&tablet.id()))
    })
    .await;
    let transfer = a
        .core
        .send(
            vec![a.file("no.txt", b"no")],
            vec![Recipient::Contact { id: phone.id() }],
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let (first, other) = (phone.asked().await, tablet.asked().await);
    held_alongside(&a, &transfer).await;
    a.core
        .inner
        .outbox
        .stop_delivery
        .store(true, std::sync::atomic::Ordering::SeqCst);
    if late {
        phone.core.shutdown().await;
    }
    tablet.core.respond_to_offer(&other.id, accept).unwrap();
    let expected = if accept {
        TransferOutcome::Completed
    } else {
        TransferOutcome::Declined
    };
    assert_eq!(tablet.finished(&other.id).await, expected);
    if !late {
        assert_eq!(phone.finished(&first.id).await, TransferOutcome::Cancelled);
    }
    assert_eq!(a.finished(&transfer).await, expected);
    assert_eq!(h.core.inner.held.list().len(), 1);
    tablet.core.shutdown().await;
    let phone = phone.restart().await;
    if accept {
        // The sender missed the tablet's answer. A new direct attempt
        // must finish via the phone without another offer or a false receipt.
        a.until(|c| contact_of(c, &phone.id()).is_some_and(|p| p.online))
            .await;
        let again = a
            .core
            .inner
            .send_or_queue(
                vec![a.file("no.txt", b"no")],
                vec![Recipient::Contact { id: phone.id() }],
                None,
                Some(transfer.0.clone()),
            )
            .await
            .unwrap()
            .transfer
            .unwrap();
        assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
        assert!(phone.core.questions().offers.is_empty());
    }
    a.core.shutdown().await;
    if late {
        let prompt = phone.asked().await;
        let tablet = tablet.restart().await;
        phone
            .until(|c| {
                c.inner.held_receives.declined(&a.id().0, &transfer.0)
                    && c.questions().offers.is_empty()
            })
            .await;
        assert!(
            phone.core.respond_to_offer(&prompt.id, true).is_err(),
            "a synced decline still let us accept"
        );
        tablet.core.shutdown().await;
    }
    h.until(|c| c.inner.held.list().is_empty() || !phone.core.questions().offers.is_empty())
        .await;
    assert!(
        phone.core.questions().offers.is_empty(),
        "asked again after answering elsewhere"
    );
    // An interrupted direct question can have its own row after restart.
    assert!(
        phone
            .core
            .history()
            .iter()
            .all(|row| late && row.id == first.id),
        "{:?}",
        phone.core.history()
    );
    assert!(!phone.platform.downloads.path().join("no.txt").exists());
    h.core.shutdown().await;
    phone.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_on_day_29_expires_before_a_decline_can_be_forgotten() {
    let (a, mut h, r, _) = missed_decline(false).await;
    r.core.shutdown().await;
    let second = own_holder(&mut h, "Second").await;
    second
        .core
        .patch_settings(SettingsPatch {
            hold_keep_days: Some(30),
            ..Default::default()
        })
        .unwrap();
    // Put the first holder's snapshot on day 29 of a 30-day hold.
    let day = 86_400_000;
    let store = &h.core.inner.held;
    let day_29 = history::now_ms();
    store.set_deadline(&store.list()[0], day_29 + day);
    let held = &store.list()[0];
    let to = net::parse_id(&second.id().0).unwrap();
    let answer = h.core.inner.copy_to_holder(held, to).await.unwrap();
    assert_eq!(answer, crate::transfer::HandOff::Held);
    let copy = second.core.inner.held.list().remove(0);
    assert_eq!(
        second.core.inner.held.deadlines(&copy.id, &copy.for_device),
        Some((day_29 + day, day_29 + day))
    );
    second.core.inner.held.expire(day_29).await;
    assert_eq!(second.core.inner.held.list().len(), 1);
    second.core.inner.held.expire(held.expires_at_ms).await;
    assert!(
        second.core.inner.held.list().is_empty(),
        "a day-29 copy outlived the decline"
    );
    assert_eq!(copy.expires_at_ms, held.expires_at_ms);
    for d in [a, h, second] {
        d.core.shutdown().await;
    }
}

/// Neither holder knows of the other, so no end notice can hide a repeat.
#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_after_declining_the_first_holder_is_not_offered_again() {
    let (mut a, mut r) = paired().await;
    let h = Device::start("First").await;
    let second = Device::start("Second").await;
    pair(&mut a, &h).await;
    pair(&mut a, &second).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let inner = &a.core.inner;
    let plain = inner.import(&[a.file("held.txt", b"no")]).await.unwrap();
    let content = inner.seal_content(&plain, &[target]).await.unwrap();
    for holder in [&h, &second] {
        keep_for_offer(&a, holder, &r, &content).await;
    }
    let release = |holder: &Device| {
        let store = &holder.core.inner.held;
        assert!(store.set_standby(
            &content.root.to_string(),
            &target.to_string(),
            &a.id().0,
            false
        ));
        store.wake.notify_one();
    };
    // An upgraded holder knows only its own short expiry. Its independent
    // sibling may relay on day 29, even if this is the only refusal.
    let now = history::now_ms();
    let day = 86_400_000;
    h.core
        .inner
        .held
        .set_deadline(&h.core.inner.held.list()[0], now + day);
    release(&h);
    let offer = r.asked().await;
    r.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Declined);
    h.until(|c| c.inner.held.list().is_empty()).await;
    let r = r.restart().await;
    r.core.inner.held_receives.prune(now + 39 * day);
    release(&second);
    second
        .until(|c| c.inner.held.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert!(
        r.core.questions().offers.is_empty(),
        "asked again by another holder"
    );
    for d in [a, r, h, second] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_resealed_after_restart_is_saved_once() {
    let (mut a, mut r) = paired().await;
    let h = Device::start("First").await;
    let second = Device::start("Second").await;
    pair(&mut a, &h).await;
    pair(&mut a, &second).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let inner = &a.core.inner;
    let mut plain = inner.import(&[a.file("held.txt", b"once")]).await.unwrap();
    plain.delivery = Some(TransferId::random().0);
    let first = inner.seal_content(&plain, &[target]).await.unwrap();
    let next = inner.seal_content(&plain, &[target]).await.unwrap();
    assert_ne!(first.root, next.root);
    keep_for_offer(&a, &h, &r, &first).await;
    keep_for_offer(&a, &second, &r, &next).await;
    let release = |holder: &Device| {
        let store = &holder.core.inner.held;
        let copy = &store.list()[0];
        assert!(store.set_standby(&copy.id, &target.to_string(), &a.id().0, false));
        store.wake.notify_one();
    };
    release(&h);
    let offer = r.asked().await;
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    h.until(|c| c.inner.held.list().is_empty()).await;
    let r = r.restart().await;
    assert_eq!(r.downloaded("held.txt"), b"once");
    release(&second);
    second
        .until(|c| c.inner.held.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert!(
        r.core.questions().offers.is_empty(),
        "asked again by another holder"
    );
    for d in [a, r, h, second] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_confirmation_matches_each_retry_and_its_contents() {
    let (mut a, mut r) = paired().await;
    let item = a.file("edit.txt", b"old");
    let to = vec![Recipient::Contact { id: r.id() }];
    // With a delivery named, the send carries its hash, as one a holder may get does.
    let delivery = TransferId::random();
    let first = a
        .core
        .inner
        .send_or_queue(
            vec![item.clone()],
            to.clone(),
            None,
            Some(delivery.0.clone()),
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let q = r.asked().await;
    r.core.respond_to_offer(&q.id, true).unwrap();
    assert_eq!(r.finished(&q.id).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&first).await, TransferOutcome::Completed);

    let peer = net::parse_id(&r.id().0).unwrap();
    let presence = a.core.inner.contacts.presence(peer).unwrap();
    let root = a.core.inner.import(&[item]).await.unwrap().root;
    let checks = (0..20).map(|i| {
        let body = serde_json::json!({
            "delivery_id": delivery.0, "attempt": format!("try-{i}"), "plain": root.to_string()
        });
        presence
            .session()
            .extension("x-waft-attempt", body.as_object().unwrap().clone())
    });
    for reply in n0_future::join_all(checks).await {
        assert_eq!(
            reply.unwrap().unwrap().get("saved"),
            Some(&serde_json::Value::Bool(true))
        );
    }
    // Same name, delivery and length. A different payload still needs consent.
    let again = a
        .core
        .inner
        .send_or_queue(vec![a.file("edit.txt", b"new")], to, None, Some(delivery.0))
        .await
        .unwrap()
        .transfer
        .unwrap();
    let q = r.asked().await;
    r.core.respond_to_offer(&q.id, true).unwrap();
    assert_eq!(r.finished(&q.id).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("edit (2).txt"), b"new");
    a.core.shutdown().await;
    r.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_for_a_separately_selected_device_keeps_its_own_answer() {
    let (mut a, h, phone) = right_away_holder_and_online_contact().await;
    make_mine(&a, &phone).await;
    let mut tablet = Device::start("Tablet").await;
    pair(&mut a, &tablet).await;
    make_mine(&a, &tablet).await;
    phone
        .until(|c| kind_of(c, &tablet.id()) == Some(ContactKind::MyDevice))
        .await;
    tablet
        .until(|c| {
            contact_of(c, &phone.id()).is_some_and(|v| v.kind == ContactKind::MyDevice && v.online)
        })
        .await;
    for d in [&phone, &tablet] {
        d.core
            .patch_settings(SettingsPatch {
                auto_accept_from_my_devices: Some(false),
                ..Default::default()
            })
            .unwrap();
    }
    let id = a
        .core
        .send(
            vec![a.file("both.txt", b"both")],
            vec![
                Recipient::Contact { id: phone.id() },
                Recipient::Contact { id: tablet.id() },
            ],
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let (q, t) = (phone.asked().await, tablet.asked().await);
    let holder = contact_of(&a.core, &h.id()).unwrap();
    a.core
        .inner
        .copy_alongside(&id, &phone.id(), &holder)
        .unwrap();
    h.until(|c| {
        c.inner
            .held
            .list()
            .iter()
            .any(|x| x.for_device == phone.id().0)
    })
    .await;
    a.core
        .inner
        .outbox
        .stop_delivery
        .store(true, std::sync::atomic::Ordering::SeqCst);
    tablet.core.respond_to_offer(&t.id, false).unwrap();
    assert_eq!(tablet.finished(&t.id).await, TransferOutcome::Declined);
    assert!(
        phone
            .core
            .questions()
            .offers
            .iter()
            .any(|offer| offer.id == q.id)
    );
    phone.core.shutdown().await;
    tablet.core.shutdown().await;
    a.core.shutdown().await;
    let phone = phone.restart().await;
    h.until(|c| {
        !c.inner
            .held
            .list()
            .iter()
            .any(|x| x.for_device == phone.id().0)
            || !phone.core.questions().offers.is_empty()
    })
    .await;
    assert!(
        !phone.core.questions().offers.is_empty(),
        "the tablet answered for a separate target"
    );
    for d in [h, phone] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_refusal_extends_an_earlier_decline() {
    let (mut a, r) = paired().await;
    let h = Device::start("Holder").await;
    pair(&mut a, &h).await;
    let target = net::parse_id(&r.id().0).unwrap();
    let inner = &a.core.inner;
    let plain = inner.import(&[a.file("late.txt", b"no")]).await.unwrap();
    let content = inner.seal_content(&plain, &[target]).await.unwrap();
    // This older sender supplies no deadline. The first holder kept its
    // copy for only one day, but this one keeps it for thirty.
    h.core
        .patch_settings(SettingsPatch {
            hold_keep_days: Some(30),
            ..Default::default()
        })
        .unwrap();
    keep_for_offer(&a, &h, &r, &content).await;
    let store = &h.core.inner.held;
    let copy = &store.list()[0];
    let attempt = format!("held {}", copy.id);
    let answers = &r.core.inner.held_receives;
    let key = iroh_blobs::Hash::new(format!("{} {attempt}", a.id().0));
    answers
        .merge_answers(&[(key, history::now_ms() + 86_400_000)], &[])
        .unwrap();
    let before = answers.declines()[0].1;
    assert!(store.set_standby(&copy.id, &copy.for_device, &a.id().0, false));
    store.wake.notify_one();
    h.until(|c| c.inner.held.list().is_empty()).await;
    let until = answers.declines()[0].1;
    assert!(
        until > before && until > copy.expires_at_ms,
        "forgot before the later copy expired"
    );
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn holder_copy_storage_failure_cannot_report_a_completed_receive() {
    let (a, mut r) = paired().await;
    *r.storage.fail_saves.lock().unwrap() = Some(("held_direct", 2));
    a.core
        .send(
            vec![a.file("one.txt", b"once")],
            vec![Recipient::Contact { id: r.id() }],
        )
        .await
        .unwrap();
    let q = r.asked().await;
    r.core.respond_to_offer(&q.id, true).unwrap();
    let outcome = r.finished(&q.id).await;
    assert!(
        matches!(
            outcome,
            TransferOutcome::Failed {
                error: CoreError::Storage { .. }
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(r.storage.fail_saves.lock().unwrap().unwrap().1, 0);
    assert_eq!(r.downloaded("one.txt"), b"once");
    for d in [a, r] {
        d.core.shutdown().await;
    }
}

/// Stop just the delivery loop, so the real decline reaches History but
/// neither its recipient event nor its final event can settle the Outbox.
async fn missed_decline(queued: bool) -> (Device, Device, Device, TransferId) {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let items = vec![a.file("declined.txt", b"no thanks")];
    let transfer = if queued {
        let entry = a.core.enqueue(r.id(), items).unwrap();
        a.wait(|event| {
            let CoreEvent::Outbox(entries) = event else {
                return None;
            };
            let e = entries.iter().find(|e| e.id == entry.id)?;
            match &e.state {
                OutboxState::Delivering { transfer } => Some(transfer.clone()),
                _ => None,
            }
        })
        .await
    } else {
        a.core
            .send(items, vec![Recipient::Contact { id: r.id() }])
            .await
            .unwrap()
            .transfer
            .unwrap()
    };
    let offer = r.offered().await;
    a.until(|core| {
        core.outbox().iter().any(|e| {
            e.alongside.as_ref() == Some(&transfer) && matches!(e.state, OutboxState::Held { .. })
        })
    })
    .await;
    assert_eq!(h.core.inner.held.list().len(), 1);
    a.core
        .inner
        .outbox
        .stop_delivery
        .store(true, std::sync::atomic::Ordering::SeqCst);
    if queued {
        a.core.clear_history().unwrap();
    }
    r.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Declined);
    assert_eq!(a.core.outbox().len(), if queued { 2 } else { 1 });
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Declined);
    (a, h, r, transfer)
}

async fn restart_after_decline(queued: bool) {
    let (mut a, h, r, transfer) = missed_decline(queued).await;
    a.storage = Arc::new(a.storage.snapshot());
    let a = a.restart().await;
    if queued {
        assert!(a.core.history().is_empty());
        assert!(
            !a.core
                .outbox()
                .iter()
                .any(|e| !matches!(e.state, OutboxState::Held { .. })),
            "queued offer survived its decline"
        );
    } else {
        assert_eq!(got_of(&a.core, &transfer, &r.id()), Delivery::Declined);
    }
    assert!(a.core.outbox().is_empty(), "standby survived its decline");
    h.until(|core| core.inner.held.list().is_empty()).await;
    a.until(|core| core.inner.outbox.untold_cancels().is_empty())
        .await;
    assert!(r.core.questions().offers.is_empty());
    assert_eq!(r.core.history().len(), 1);
    assert_eq!(r.core.history()[0].outcome, TransferOutcome::Declined);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_after_decline_cancels_the_standby() {
    restart_after_decline(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_after_decline_drops_the_queued_offer_even_with_history_cleared() {
    restart_after_decline(true).await;
}

/// The holder can notice the sender went away before the sender restarts
/// and tells it to cancel. The recipient must still remember their answer.
async fn standby_after_decline(a: Device, h: Device, r: Device) {
    let r = r.restart().await;
    a.core.shutdown().await;
    h.until(|core| core.inner.held.list().is_empty() || !r.core.questions().offers.is_empty())
        .await;
    assert!(
        r.core.questions().offers.is_empty(),
        "a second prompt from the holder"
    );
    assert_eq!(r.core.history().len(), 1);
    h.core.shutdown().await;
    r.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_standby_cannot_offer_a_declined_send_while_the_sender_is_down() {
    let (a, h, r, _) = missed_decline(false).await;
    standby_after_decline(a, h, r).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_decline_stops_the_standby_while_the_sender_is_down() {
    // The direct attempt has a different id from the queued delivery.
    let (a, h, r, _) = missed_decline(true).await;
    standby_after_decline(a, h, r).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn send_again_after_decline_keeps_its_own_standby() {
    let (mut a, h, mut r) = right_away_holder_and_online_contact().await;
    let first = a
        .core
        .send(
            vec![a.file("again.txt", b"another try")],
            vec![Recipient::Contact { id: r.id() }],
        )
        .await
        .unwrap()
        .transfer
        .unwrap();
    let offer = r.offered().await;
    a.until(|core| {
        core.outbox()
            .iter()
            .any(|e| matches!(e.state, OutboxState::Held { .. }))
    })
    .await;
    r.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&first).await, TransferOutcome::Declined);
    h.until(|core| core.inner.held.list().is_empty()).await;
    let second = a.core.resend(&first, None).await.unwrap().transfer.unwrap();
    let prompt = r.offered().await;
    a.until(|core| {
        core.outbox().iter().any(|e| {
            e.alongside.as_ref() == Some(&second) && matches!(e.state, OutboxState::Held { .. })
        })
    })
    .await;
    assert_eq!(
        a.core.inner.history.delivery(&second),
        Some(first.0.clone())
    );
    a.core.shutdown().await;
    h.until(|core| {
        core.inner.held.list().is_empty()
            || r.core.questions().offers.iter().any(|o| o.id != prompt.id)
    })
    .await;
    let copy = r
        .core
        .questions()
        .offers
        .into_iter()
        .find(|o| o.id != prompt.id)
        .expect("the previous decline discarded the new standby");
    r.core.respond_to_offer(&copy.id, true).unwrap();
    assert_eq!(r.finished(&copy.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("again.txt"), b"another try");
    h.until(|core| core.inner.held.list().is_empty()).await;
    h.core.shutdown().await;
    r.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn later_declines_never_displace_an_outstanding_standby() {
    let (a, h, r, _) = missed_decline(false).await;
    for i in 0..500 {
        r.core
            .inner
            .held_receives
            .remember_decline(&a.id().0, &format!("other-{i}"))
            .unwrap();
    }
    standby_after_decline(a, h, r).await;
}

/// A v0.9 holder would offer a copy kept beside an open prompt at once,
/// asking Romeo twice: it gets none, and the direct offer goes on (#442).
#[tokio::test(flavor = "multi_thread")]
async fn an_older_holder_gets_no_copy_beside_a_waiting_offer() {
    let (mut a, h) = paired().await;
    // Level 0 and not taking sends right away: v0.9, as far as Alpha can tell.
    (h.core.inner.older).store(true, std::sync::atomic::Ordering::SeqCst);
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds && c.protocol == 0))
        .await;
    let mut r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && c.seals))
        .await;
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let file = a.file("wait.txt", b"one prompt");
    let transfer = a.core.send(vec![file], to).await.unwrap().transfer.unwrap();
    let offer = r.offered().await;
    let waiting = HandOver::Waiting {
        transfer: transfer.clone(),
        contact: r_id.clone(),
    };
    let err = a.core.hand_to_holder(waiting).unwrap_err();
    assert!(err.to_string().contains("older Waft"), "{err}");
    assert!(a.core.outbox().is_empty(), "no copy queued");

    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&transfer).await, TransferOutcome::Completed);
    assert!(h.core.inner.held.list().is_empty(), "never held");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A held copy that its holder offers while the same direct prompt is still
/// open doesn't ask again: one prompt, one file.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_copy_of_an_open_prompt_is_not_asked_again() {
    let (a, h, mut r) = right_away_holder_and_online_contact().await;
    let (a_id, r_id) = (a.id(), r.id());
    let to = vec![Recipient::Contact { id: r_id.clone() }];
    let sent = a
        .core
        .send(vec![a.file("once.txt", b"one prompt")], to)
        .await
        .unwrap();
    let transfer = sent.transfer.unwrap();
    let offer = r.offered().await;
    held_alongside(&a, &transfer).await;
    // As an older holder would: it offers the copy at once.
    let id = h.core.holding().await.items[0].id.clone();
    assert!(h.core.inner.held.set_standby(&id, &r_id.0, &a_id.0, false));
    h.core.inner.held.wake.notify_one();
    let again = tokio::time::timeout(Duration::from_secs(4), r.offered()).await;
    assert!(again.is_err(), "asked twice: {again:?}");

    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    a.until(|core| core.outbox().is_empty()).await;
    h.until(|core| core.inner.held.list().is_empty()).await;
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}
