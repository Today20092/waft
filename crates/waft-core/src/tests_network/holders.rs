//! Holders (ADR 0013): a Holder keeps a sealed send for a device that is off.
//! What several of these files use is here.

use super::*;

mod held_sends;
mod receipts;
mod standby_copies;
mod volunteers;
mod who_holds;

/// Put real ciphertext at the holder but leave the test to offer its own header.
async fn keep_for_offer(a: &Device, h: &Device, r: &Device, content: &crate::transfer::Content) {
    use crate::transfer::{HandOff, HoldAsk};
    holds(h, false, true);
    let ask = HoldAsk {
        standby: true,
        ..HoldAsk::default()
    };
    let held = a
        .core
        .inner
        .hand_off(
            net::parse_id(&h.id().0).unwrap(),
            content,
            net::parse_id(&r.id().0).unwrap(),
            ask,
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(held, HandOff::Held);
}

/// Alpha, its own holder Bravo set to take sends right away (on this network),
/// and Romeo, online, who is asked before a send.
async fn right_away_holder_and_online_contact() -> (Device, Device, Device) {
    let (mut a, h) = paired().await;
    holds(&h, true, false);
    h.core
        .patch_settings(SettingsPatch {
            hold_right_away: Some(true),
            ..SettingsPatch::default()
        })
        .unwrap();
    make_mine(&a, &h).await;
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_now))
        .await;
    // On this network: route detection has its own tests (`net`), and under a
    // loaded test run its first report can come late. Pinned after that
    // report, so the report doesn't undo the pin.
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.route.is_some()))
        .await;
    let local = |c: &mut Contact| c.route = Some(Route::Local);
    a.core.inner.contacts.update(&h_id, local).unwrap();
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.online && c.seals))
        .await;
    (a, h, r)
}

/// The Outbox entry copied beside a direct offer, once its holder has it.
async fn held_alongside(a: &Device, transfer: &TransferId) -> OutboxEntry {
    let held = |core: &Core| {
        core.outbox().into_iter().find(|e| {
            e.alongside.as_ref() == Some(transfer) && matches!(e.state, OutboxState::Held { .. })
        })
    };
    let got = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(entry) = held(&a.core) {
                return entry;
            }
            poll_gap(Duration::from_millis(50)).await;
        }
    })
    .await;
    // Says why, when a loaded run misses it: the copy's state, the holder's route.
    got.unwrap_or_else(|_| {
        let holders: Vec<_> = (a.core.contacts().into_iter())
            .map(|c| (c.name, c.online, c.route, c.holds_now))
            .collect();
        panic!("no held copy: {:?}, {holders:?}", a.core.outbox())
    })
}

/// A send to Romeo, who shows online; it lands in the Outbox (#173).
async fn send_unreachable(a: &mut Device, to: &ContactId, name: &str, body: &[u8]) -> OutboxEntry {
    let file = a.file(name, body);
    let sent = a
        .core
        .send(vec![file], vec![Recipient::Contact { id: to.clone() }])
        .await
        .unwrap();
    assert!(sent.queued.is_empty(), "online, so sent at once: {sent:?}");
    a.wait(|event| match event {
        CoreEvent::Outbox(entries) => entries.first().cloned(),
        _ => None,
    })
    .await
}

/// Waits until `held`'s copy ended and the entry left that copy behind,
/// still waiting in the Outbox with no History row (#321).
async fn back_in_queue(a: &Device, held: &OutboxEntry) {
    let OutboxState::Held { root, .. } = &held.state else {
        panic!("held: {held:?}")
    };
    a.until(|core| {
        (core.outbox().iter()).any(|e| {
            e.id == held.id && !matches!(&e.state, OutboxState::Held { root: r, .. } if r == root)
        })
    })
    .await;
    let rows = a.core.history();
    assert!(rows.iter().all(|r| r.id.0 != held.id.0), "{rows:?}");
}

/// The holder of `held` stops holding and its copy expires: the entry is
/// back in Alpha's queue, saying why (#321).
async fn expire_only_copy(a: &Device, h: &Device, held: &OutboxEntry) {
    let h_id = h.id();
    holds(h, false, false);
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| !c.holds))
        .await;
    h.core.inner.held.expire(u64::MAX).await;
    back_in_queue(a, held).await;
    let entry = a.core.outbox().remove(0);
    assert_eq!(entry.state, OutboxState::Queued);
    let note = entry.note.unwrap_or_default();
    assert!(note.contains("expired"), "{note}");
}

// Copies and collecting elsewhere (ADR 0013, decisions 7 and 8)

/// A desktop of `a`'s own that holds for My devices, which `a` knows holds.
async fn own_holder(a: &mut Device, name: &str) -> Device {
    let h = Device::start(name).await;
    pair(a, &h).await;
    holds(&h, true, false);
    make_mine(a, &h).await;
    let h_id = h.id();
    a.until(|core| {
        contact_of(core, &h_id).is_some_and(|c| c.holds && c.kind == ContactKind::MyDevice)
    })
    .await;
    h
}

/// Bravo's phone (off) and laptop (off, trusts Alpha), and Bravo's desktop
/// that holds; Alpha knows the phone and the laptop.
async fn phone_laptop_and_holder() -> (Device, Device, Device, Device) {
    // Bravo's phone and laptop, and Bravo's desktop that holds.
    let mut phone = Device::start("Phone").await;
    let h = Device::start("Desk").await;
    pair(&mut phone, &h).await;
    holds(&h, true, false);
    make_mine(&phone, &h).await;
    let laptop = Device::start("Laptop").await;
    pair(&mut phone, &laptop).await;
    make_mine(&phone, &laptop).await;
    let laptop_id = laptop.id();
    h.until(|core| kind_of(core, &laptop_id) == Some(ContactKind::MyDevice))
        .await;
    // Alpha knows the phone and the laptop. Both must have shared their devices
    // before they go off, or the laptop isn't the phone's to Alpha (#347).
    let mut a = Device::start("Alpha").await;
    pair(&mut phone, &a).await;
    pair(&mut a, &laptop).await;
    let (a_id, phone_id, h_id) = (a.id(), phone.id(), h.id());
    a.until(|core| {
        contact_of(core, &phone_id).is_some_and(|c| {
            let devices = core.inner.person_devices(&c);
            devices.iter().any(|d| d.id == h_id && d.holds)
                && devices.iter().any(|d| d.id == laptop_id)
        })
    })
    .await;
    // Accepted on the laptop, still asked: the send was for another device.
    laptop.accept_from(&a_id);
    laptop.core.shutdown().await;
    phone.core.shutdown().await;
    seen_offline(&a, &phone_id).await;
    seen_offline(&h, &laptop_id).await;

    (a, phone, h, laptop)
}
