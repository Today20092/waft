//! Receipts: the recipient's signed word that closes a held send.

use super::*;

/// A holder that says a send was delivered, without the recipient's signed
/// receipt or with one it signed itself, doesn't close it: its word only
/// says its copy is gone, so the send is held again (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_holders_word_without_the_recipients_receipt_leaves_the_send_open() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let (a_id, r_id) = (a.id(), r.id());
    // Holder and recipient both sign receipts: an older holder's word would stand (#443).
    let h_id = h.id();
    a.until(|core| {
        [&h_id, &r_id]
            .iter()
            .all(|id| contact_of(core, id).is_some_and(|c| c.receipts))
    })
    .await;
    let alpha = crate::net::parse_id(&a_id.0).unwrap();
    let mut entry = send_held(&mut a, &r_id, "open.txt", b"not yet").await;
    let forged = |root: &str| {
        crate::held::Receipt::sign(h.core.inner.node.endpoint.secret_key(), root, &r_id.0)
    };
    for forge in [false, true] {
        let OutboxState::Held { root, .. } = entry.state.clone() else {
            unreachable!()
        };
        let said = crate::holding::x_hold::HoldRequest::Ended {
            root: root.clone(),
            for_device: r_id.0.clone(),
            outcome: crate::held::HeldOutcome::Delivered,
            receipt: forge.then(|| forged(&root)),
            outdated: false,
        };
        let reply = h.core.inner.call_hold(alpha, &said).await.unwrap();
        assert!(
            matches!(reply, crate::holding::x_hold::HoldReply::Done),
            "{reply:?}"
        );
        back_in_queue(&a, &entry).await;
        // The lying holder keeps its copy; drop it so Romeo gets one.
        let which = crate::held::Which::For(&root, &r_id.0);
        h.core.inner.held.end(which, None).await.unwrap();
        // Held again, under a new root.
        a.until(|core| {
            (core.outbox().iter())
                .any(|e| matches!(&e.state, OutboxState::Held { root: r, .. } if *r != root))
        })
        .await;
        entry = a.core.outbox().remove(0);
    }

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert_eq!(received(&r), 1);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// The recipient tells the sender its receipt itself: that closes the send
/// when the holder's word never arrives, and the holder's late word, with
/// the same receipt, changes nothing (#321).
#[tokio::test(flavor = "multi_thread")]
async fn the_recipients_own_receipt_closes_a_held_send_the_holder_never_reports() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "told.txt", b"told by Romeo").await;
    let mute = &h.core.inner.mute_notices;
    mute.store(true, std::sync::atomic::Ordering::SeqCst);

    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(!a.core.history()[0].unverified);
    r.until(|core| core.inner.held.notices().is_empty()).await;
    assert_eq!(
        h.core.inner.held.notices().len(),
        1,
        "the holder's word waits"
    );

    mute.store(false, std::sync::atomic::Ordering::SeqCst);
    h.core.inner.held.wake.notify_one();
    h.until(|core| core.inner.held.notices().is_empty()).await;
    let rows = a.core.history();
    assert_eq!(rows.iter().filter(|row| row.id.0 == entry.id.0).count(), 1);
    assert_eq!(rows[0].outcome, TransferOutcome::Completed);
    assert!(a.core.outbox().is_empty());
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Holding's messages ride the PeerDrop session two devices keep (#647): the
/// holder's `x-hold-ended`, with the recipient's receipt, closes the send, and
/// one that doesn't read is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_holders_end_with_its_receipt_rides_x_hold() {
    use crate::holding::x_hold;
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "x.txt", b"over x-hold").await;
    let OutboxState::Held { root, .. } = entry.state.clone() else {
        panic!("held: {entry:?}")
    };
    let alpha = crate::net::parse_id(&a.id().0).unwrap();
    let Some(presence) = h.core.inner.contacts.presence(alpha) else {
        panic!("the holder has no PeerDrop session to Alpha");
    };
    let session = presence.session().clone();
    let ended = |root: &str, receipt| crate::holding::x_hold::HoldRequest::Ended {
        root: root.to_owned(),
        for_device: r_id.0.clone(),
        outcome: crate::held::HeldOutcome::Delivered,
        receipt,
        outdated: false,
    };
    let (kind, mut body) = x_hold::message(&ended(&root, None)).unwrap();
    body.insert("outcome".into(), "lost".into());
    assert_eq!(session.extension(kind, body).await.unwrap(), None);
    let receipt =
        crate::held::Receipt::sign(r.core.inner.node.endpoint.secret_key(), &root, &r_id.0);
    let (kind, body) = x_hold::message(&ended(&root, Some(receipt))).unwrap();
    assert!(session.extension(kind, body).await.unwrap().is_some());
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(!a.core.history()[0].unverified);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// Romeo's signed receipt for `held`, told by `from`, as it arrives at `a`.
fn receipt_arrives(a: &Device, from: &ContactId, r: &Device, held: &OutboxEntry) {
    let OutboxState::Held { root, .. } = &held.state else {
        panic!("held: {held:?}")
    };
    let r_id = r.id().0;
    let receipt = crate::held::Receipt::sign(r.core.inner.node.endpoint.secret_key(), root, &r_id);
    let delivered = crate::held::HeldOutcome::Delivered;
    let inner = &a.core.inner;
    assert!(
        inner.settle_held(&from.0, root, &r_id, delivered, Some(receipt)),
        "told again and again"
    );
}

/// A receipt later than its copy's end closes the send that went back to the
/// queue, also after a restart: it isn't sent a second time (#591).
#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_after_the_copy_expired_closes_the_queued_send() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let entry = send_held(&mut a, &r_id, "late.txt", b"it had arrived").await;
    expire_only_copy(&a, &h, &entry).await;

    let a = a.restart().await;
    receipt_arrives(&a, &r_id, &r, &entry);
    assert!(a.core.outbox().is_empty(), "{:?}", a.core.outbox());
    let id = TransferId(entry.id.0.clone());
    assert_eq!(got_of(&a.core, &id, &r_id), Delivery::Delivered);
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// The same receipt when the send is held again by then: the new copy goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_for_an_ended_copy_drops_the_copy_held_since() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let first = send_held(&mut a, &r_id, "again.txt", b"held twice over").await;
    h.core.inner.held.expire(u64::MAX).await;
    back_in_queue(&a, &first).await;
    a.until(|core| matches!(core.outbox()[0].state, OutboxState::Held { .. }))
        .await;

    receipt_arrives(&a, &r_id, &r, &first);
    assert!(a.core.outbox().is_empty(), "{:?}", a.core.outbox());
    h.until(|core| core.inner.held.list().is_empty()).await;
    let id = TransferId(first.id.0.clone());
    assert_eq!(got_of(&a.core, &id, &r_id), Delivery::Delivered);
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// A cancel that lost the race: the recipient's own receipt turns the
/// cancelled row into a delivered one, whether the send was held or back in
/// the queue, and the holder's later word doesn't announce it again (#591).
#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_after_a_cancel_says_delivered_once() {
    let (mut a, h, r) = holder_and_offline_contact().await;
    let (h_id, r_id) = (h.id(), r.id());
    let held = send_held(&mut a, &r_id, "held.txt", b"cancelled too late").await;
    a.core.cancel_outbox(&held.id).unwrap();
    let queued = send_held(&mut a, &r_id, "queued.txt", b"cancelled in the queue").await;
    expire_only_copy(&a, &h, &queued).await;
    a.core.cancel_outbox(&queued.id).unwrap();

    let a = a.restart().await;
    for entry in [&held, &queued] {
        let id = TransferId(entry.id.0.clone());
        assert_eq!(got_of(&a.core, &id, &r_id), Delivery::Cancelled);
        receipt_arrives(&a, &r_id, &r, entry);
        assert_eq!(got_of(&a.core, &id, &r_id), Delivery::Delivered);
    }
    receipt_arrives(&a, &h_id, &r, &held);
    let sent = |a: &Device| {
        let notes = a.platform.notes.lock().unwrap();
        (notes.iter())
            .filter(|n| matches!(n, Notification::Sent { .. }))
            .count()
    };
    a.until(|_| sent(&a) >= 2).await;
    quiet_for(Duration::from_secs(1)).await;
    assert_eq!(sent(&a), 2, "each delivery is announced once");
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// A try of a queued send their device can't save stays quiet: the Outbox
/// still has it, so History and the notifications don't call it failed (#591).
/// It isn't tried over and over: it waits until the user keeps trying (#590).
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_sends_failed_try_is_no_final_failure() {
    let (a, mut b) = paired().await;
    let b_id = b.id();
    b.accept_from(&a.id());
    save_to_tree(&b, "content://tree/Waft");
    stop_writes_after(&b, MIB as u64, false);
    a.until(|core| contact_of(core, &b_id).is_some_and(|c| c.online))
        .await;
    let file = a.big_file("big.bin", 4);
    a.core.enqueue(b_id, vec![file]).unwrap();
    let got = b.incoming().await;
    assert_ne!(b.finished(&got).await, TransferOutcome::Completed);
    a.until(|core| core.outbox()[0].state == OutboxState::Stale)
        .await;
    assert!(a.core.outbox()[0].not_saved);
    assert!(a.core.history().is_empty(), "{:?}", a.core.history());
    quiet_for(Duration::from_secs(1)).await;
    assert_eq!(received(&b), 1, "it was tried once");
    let notes = a.platform.notes.lock().unwrap().clone();
    let failed = |n: &Notification| matches!(n, Notification::TransferFailed { .. });
    assert!(!notes.iter().any(failed), "{notes:?}");
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

/// A recipient from before #321 signs no receipt: its holder's word still
/// closes the send, marked as the holder's word.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_recipients_held_send_closes_on_the_holders_word_marked_unverified() {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    let mut r = Device::start("Romeo").await;
    (r.core.inner.older).store(true, std::sync::atomic::Ordering::SeqCst);
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && !c.receipts))
        .await;
    r.accept_from(&a_id);
    // Out of Alpha's reach, so Bravo delivers it.
    let peer = crate::net::parse_id(&r_id.0).unwrap();
    crate::platform::lock(&a.core.inner.cut_off).insert(peer);

    send_unreachable(&mut a, &r_id, "old.txt", b"no receipt").await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(a.core.history()[0].unverified);
    assert!(
        r.core.inner.held.notices().is_empty(),
        "it sends no receipt"
    );
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder from v0.10.0 asks the recipient for no receipt, so its word
/// closes the send even to a recipient that signs one, marked as the
/// holder's word, not held again or sent twice. The recipient's own receipt,
/// arriving later, makes the row say delivered (#443).
#[tokio::test(flavor = "multi_thread")]
async fn an_older_holders_word_closes_a_held_send_until_the_recipients_receipt_verifies_it() {
    older_holders_word_then_receipt(DeviceKind::Computer, Delivery::Delivered).await;
}

/// A browser signs the same receipt after only asking for a download (#586).
#[tokio::test(flavor = "multi_thread")]
async fn a_browsers_receipt_never_says_saved() {
    older_holders_word_then_receipt(DeviceKind::Browser, Delivery::Received).await;

    // The same when its receipt is the first word of the held send's end.
    let (a, b) = paired_as(DeviceKind::Browser).await;
    let to = Recipient::Contact { id: b.id() };
    let end = TransferOutcome::Completed;
    let file = vec![a.file("held.txt", b"held")];
    let entry = OutboxId("e".into());
    (a.core.inner).record_held_end(entry, "e".into(), file, to, true, end);
    let got = got_of(&a.core, &TransferId("e".into()), &b.id());
    assert_eq!(got, Delivery::Received);
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

async fn older_holders_word_then_receipt(kind: DeviceKind, proven: Delivery) {
    let (mut a, h) = paired().await;
    (h.core.inner.older).store(true, std::sync::atomic::Ordering::SeqCst);
    holds(&h, true, false);
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds && !c.receipts))
        .await;
    let mut r = Device::start_as("Romeo", kind).await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && c.receipts))
        .await;
    r.accept_from(&a_id);
    // Out of Alpha's reach, so Bravo delivers it; Romeo's own word waits.
    let peer = crate::net::parse_id(&r_id.0).unwrap();
    crate::platform::lock(&a.core.inner.cut_off).insert(peer);
    let mute = r.core.inner.clone();
    let mute = &mute.mute_notices;
    mute.store(true, std::sync::atomic::Ordering::SeqCst);

    send_unreachable(&mut a, &r_id, "old-holder.txt", b"no receipt asked").await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    assert!(a.core.history()[0].unverified);
    assert_eq!(r.core.inner.held.notices().len(), 1, "its receipt waits");

    mute.store(false, std::sync::atomic::Ordering::SeqCst);
    r.core.inner.held.wake.notify_one();
    a.until(|core| !core.history()[0].unverified).await;
    let got = got_of(&a.core, &a.core.history()[0].id, &r_id);
    assert_eq!(got, proven);
    // The Send screen, still open on it, says the same.
    let id = a.core.history()[0].id.clone();
    let shown = |core: &Core| {
        let status = core.transfers().into_iter().find(|t| t.id == id);
        status.map(|t| t.results == row_of(core, &id).results)
    };
    a.until(|core| shown(core) == Some(true)).await;
    // Beside the direct try that couldn't connect, one row: the held send's.
    let rows = a.core.history();
    let held: Vec<_> = (rows.iter())
        .filter(|row| row.route == Some(Route::Held))
        .collect();
    assert_eq!(held.len(), 1, "{rows:?}");
    assert_eq!(held[0].outcome, TransferOutcome::Completed);
    assert!(a.core.outbox().is_empty());
    assert_eq!(received(&r), 1);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// A holder that is one of the recipient's own devices can't sign the
/// receipt itself: only the device that got the send can (#321).
#[tokio::test(flavor = "multi_thread")]
async fn a_recipients_own_holder_cannot_sign_its_receipt() {
    let (mut a, phone, h, laptop) = phone_laptop_and_holder().await;
    let (a_id, phone_id) = (a.id(), phone.id());
    let entry = send_held(&mut a, &phone_id, "own.txt", b"not by the desk").await;
    let OutboxState::Held { root, .. } = entry.state.clone() else {
        unreachable!()
    };
    let me = h.core.inner.node.endpoint.secret_key();
    let said = crate::holding::x_hold::HoldRequest::Ended {
        root: root.clone(),
        for_device: phone_id.0.clone(),
        outcome: crate::held::HeldOutcome::Delivered,
        receipt: Some(crate::held::Receipt::sign(me, &root, &phone_id.0)),
        outdated: false,
    };
    let alpha = crate::net::parse_id(&a_id.0).unwrap();
    let reply = h.core.inner.call_hold(alpha, &said).await.unwrap();
    assert!(
        matches!(reply, crate::holding::x_hold::HoldReply::Done),
        "{reply:?}"
    );
    back_in_queue(&a, &entry).await;
    for d in [a, phone, h, laptop] {
        d.core.shutdown().await;
    }
}
