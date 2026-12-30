//! Who holds for whom, what a Holder refuses, and the copies
//! Holders keep for each other.

use super::*;

/// My desktop turning holding on after my devices were shared still reaches my
/// contacts: the device they know relays the change (found by hand, #128).
#[tokio::test(flavor = "multi_thread")]
async fn contacts_hear_when_my_other_device_starts_holding() {
    let (mut b, h) = paired().await;
    make_mine(&b, &h).await;
    let a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let (b_id, h_id) = (b.id(), h.id());
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && !d.holds))
    })
    .await;
    holds(&h, true, false);
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// A contact picks my holder from the newest list any of my devices shared:
/// my phone is off when my desktop starts holding, my laptop relays it (#128).
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_picks_a_holder_another_of_my_devices_relayed() {
    let (mut b, h) = paired().await;
    make_mine(&b, &h).await;
    let x = Device::start("Xray").await;
    pair(&mut b, &x).await;
    make_mine(&b, &x).await;
    let mut c = Device::start("Charlie").await;
    pair(&mut b, &c).await;
    let (b_id, c_id, h_id, x_id) = (b.id(), c.id(), h.id(), x.id());
    // x has c from b (ADR 0017), and c takes x as b's device.
    c.until(|core| contact_of(core, &x_id).is_some_and(|c| c.online))
        .await;
    x.until(|core| kind_of(core, &h_id) == Some(ContactKind::MyDevice))
        .await;
    c.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && !d.holds))
    })
    .await;
    b.accept_from(&c_id);
    b.core.shutdown().await;
    seen_offline(&c, &b_id).await;

    holds(&h, true, false);
    c.until(|core| {
        contact_of(core, &x_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    // Online, my laptop would take the send itself (#129).
    x.core.shutdown().await;
    seen_offline(&c, &x_id).await;
    let entry = send_held(&mut c, &b_id, "relayed.txt", b"via the laptop").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    for d in [b, c, h] {
        d.core.shutdown().await;
    }
}

/// Recipient side: my desktop holds a contact's send for my phone while it's
/// off; the contact found it in my shared My devices.
#[tokio::test(flavor = "multi_thread")]
async fn my_desktop_holds_sends_for_my_phone_while_it_is_off() {
    let (mut b, h) = paired().await;
    holds(&h, true, false);
    let h_id = h.id();
    b.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds))
        .await;
    make_mine(&b, &h).await;
    let mut a = Device::start("Alpha").await;
    pair(&mut b, &a).await;
    let (a_id, b_id) = (a.id(), b.id());
    a.until(|core| {
        contact_of(core, &b_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    b.accept_from(&a_id);
    b.core.shutdown().await;
    seen_offline(&a, &b_id).await;

    let entry = send_held(&mut a, &b_id, "for-phone.txt", b"from a friend").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    let mut b = b.restart().await;
    let got = b.incoming().await;
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("for-phone.txt"), b"from a friend");
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&a, &b_id).await, TransferOutcome::Completed);
    for d in [a, b, h] {
        d.core.shutdown().await;
    }
}

/// A holder paired again over a live link still asks to join My devices:
/// the new link replaces the old one without a greeting, yet the ask (#427)
/// must go out.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_paired_again_over_a_live_link_still_asks_to_join() {
    let platform = TestPlatform::new("Holder", DeviceKind::Computer);
    let headless = platform.clone();
    let mut h = Device::open(platform, Arc::default()).await;
    let h_id = h.id();
    let phone = Device::start_as("Phone", DeviceKind::Phone).await;
    pair(&mut h, &phone).await;
    phone
        .until(|core| contact_of(core, &h_id).is_some_and(|c| c.online))
        .await;
    assert_eq!(
        contact_of(&phone.core, &h_id).unwrap().my_device_request,
        None
    );

    headless
        .headless
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let invite = h.core.create_invite_link().await.unwrap();
    phone.core.pair_by_link(&invite.url).await.unwrap();
    phone
        .until(|core| {
            contact_of(core, &h_id).and_then(|c| c.my_device_request)
                == Some(MyDeviceRequest::Received)
        })
        .await;
}

/// The headless holder (issue #295): nobody answers on it, so a pairing by
/// its short code is refused, while one through its own invite link pairs and
/// asks to join My devices. Confirmed on the phone, it holds the phone's send
/// for the offline laptop and delivers it when the laptop is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_headless_holder_pairs_only_by_its_link_and_holds_for_my_devices() {
    let platform = TestPlatform::new("Holder", DeviceKind::Computer);
    platform
        .headless
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let h = Device::open(platform, Arc::default()).await;
    // Hidden from strangers, LocalSend closed, no direct sends auto-accepted (#487).
    let settings = h.core.settings();
    assert_eq!(settings.discoverability, Discoverability::ContactsOnly);
    assert!(!settings.auto_accept_from_my_devices);
    assert_eq!(h.core.inner.localsend.port(), None);
    holds(&h, true, false);
    let h_id = h.id();

    let mut stranger = Device::start("Mallory").await;
    let invite = h.core.create_invite_link().await.unwrap();
    assert!(invite.code.is_empty(), "a holder takes no codes");
    // Without its link's secret, as from Nearby.
    let addr = h.core.inner.node.endpoint.addr();
    let joiner = stranger.core.inner.clone();
    let joining = joiner.pair_peerdrop(addr, None, None, Flow::Nearby);
    // Mallory says yes if asked. The holder can refuse before a prompt appears.
    let (joined, _) = with_a_willing_host(&mut stranger, joining).await;
    assert!(
        matches!(joined, Err(CoreError::InvalidInput { .. })),
        "{joined:?}"
    );
    assert!(stranger.core.contacts().is_empty());
    assert!(h.core.contacts().is_empty());
    assert!(h.core.questions().pair_requests.is_empty());

    let mut phone = Device::start_as("Phone", DeviceKind::Phone).await;
    let invite = h.core.create_invite_link().await.unwrap();
    phone.core.pair_by_link(&invite.url).await.unwrap();
    let p_id = phone.id();
    phone
        .until(|core| {
            contact_of(core, &h_id).and_then(|c| c.my_device_request)
                == Some(MyDeviceRequest::Received)
        })
        .await;
    phone
        .core
        .set_contact_kind(&h_id, ContactKind::MyDevice)
        .unwrap();
    h.until(|core| kind_of(core, &p_id) == Some(ContactKind::MyDevice))
        .await;
    phone
        .until(|core| {
            contact_of(core, &h_id).is_some_and(|c| c.kind == ContactKind::MyDevice && c.holds)
        })
        .await;

    let laptop = Device::start("Laptop").await;
    pair(&mut phone, &laptop).await;
    make_mine(&phone, &laptop).await;
    let l_id = laptop.id();
    laptop.core.shutdown().await;
    seen_offline(&phone, &l_id).await;

    let body = b"held on the headless holder";
    let entry = send_held(&mut phone, &l_id, "away.txt", body).await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    let mut laptop = laptop.restart().await;
    let got = laptop.incoming().await;
    assert_eq!(laptop.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(laptop.downloaded("away.txt"), body);
    h.until(|core| core.inner.held.list().is_empty()).await;
    assert!(h.core.last_held_delivery().is_some());
    assert_eq!(held_ended(&phone, &l_id).await, TransferOutcome::Completed);
    for d in [phone, laptop, h, stranger] {
        d.core.shutdown().await;
    }
}

async fn headless_holder(invite: HeadlessInvite) -> Device {
    let platform = TestPlatform::new("Holder", DeviceKind::Computer);
    platform
        .headless
        .store(true, std::sync::atomic::Ordering::Relaxed);
    *platform.invite.lock().unwrap() = invite;
    let h = Device::open(platform, Arc::default()).await;
    holds(&h, true, matches!(invite, HeadlessInvite::Contacts { .. }));
    h
}

/// A friend link grants access to the holder alone. Exercise both the
/// initial pairing and the exchange of device lists on reconnect.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_friend_stays_local_across_restarts() {
    let h = headless_holder(HeadlessInvite::Owner).await;
    let mut phone = Device::start("Phone").await;
    let link = h.core.create_invite_link().await.unwrap();
    phone.core.pair_by_link(&link.url).await.unwrap();
    let id = h.id();
    phone
        .until(|core| {
            contact_of(core, &id).and_then(|c| c.my_device_request)
                == Some(MyDeviceRequest::Received)
        })
        .await;
    phone
        .core
        .set_contact_kind(&id, ContactKind::MyDevice)
        .unwrap();
    h.until(|core| kind_of(core, &phone.id()) == Some(ContactKind::MyDevice))
        .await;

    let (platform, storage) = off(h).await;
    *platform.invite.lock().unwrap() = HeadlessInvite::Contacts {
        minutes: 10,
        reusable: true,
    };
    let h = Device::open(platform, storage).await;
    let friend = Device::start("Friend").await;
    let link = h.core.create_invite_link().await.unwrap();
    friend.core.pair_by_link(&link.url).await.unwrap();
    let (platform, storage) = off(h).await;
    *platform.invite.lock().unwrap() = HeadlessInvite::Closed;
    let other = Device::start("Other").await;
    pair(&mut phone, &other).await;
    let h = Device::open(platform, storage).await;
    // The owner's ordinary contact crosses the same sync boundary.
    h.until(|core| kind_of(core, &other.id()) == Some(ContactKind::Person))
        .await;
    friend
        .until(|core| contact_of(core, &id).is_some_and(|c| c.online))
        .await;
    assert!(contact_of(&h.core, &friend.id()).unwrap().holder_only);
    assert!(contact_of(&phone.core, &friend.id()).is_none());
    assert!(contact_of(&friend.core, &id).unwrap().devices.is_empty());
    for d in [phone, h, friend, other] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unconfirmed_owner_invitation_does_not_survive_holder_setup() {
    let h = headless_holder(HeadlessInvite::Owner).await;
    let phone = Device::start("Phone").await;
    let link = h.core.create_invite_link().await.unwrap();
    phone.core.pair_by_link(&link.url).await.unwrap();
    let p = phone.id();
    h.until(|core| {
        contact_of(core, &p).and_then(|c| c.my_device_request) == Some(MyDeviceRequest::Sent)
    })
    .await;
    let (platform, storage) = off(h).await;
    *platform.invite.lock().unwrap() = HeadlessInvite::Contacts {
        minutes: 10,
        reusable: false,
    };
    let h = Device::open(platform, storage).await;
    let contact = contact_of(&h.core, &p).unwrap();
    assert_eq!(contact.kind, ContactKind::Person);
    assert_eq!(contact.my_device_request, None);
    assert!(contact.holder_only);
    let friend = h.core.create_invite_link().await.unwrap();
    phone.core.pair_by_link(&friend.url).await.unwrap();
    let contact = contact_of(&h.core, &p).unwrap();
    assert_eq!(contact.kind, ContactKind::Person);
    assert_eq!(contact.my_device_request, None);
    phone.core.shutdown().await;
    h.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_holder_only_issues_enabled_invites_and_expires_them() {
    let closed = headless_holder(HeadlessInvite::Closed).await;
    assert!(closed.core.create_invite_link().await.is_err());
    closed.core.shutdown().await;

    // A zero lifetime exercises expiry without sleeping or changing the clock.
    let h = headless_holder(HeadlessInvite::Contacts {
        minutes: 0,
        reusable: true,
    })
    .await;
    let a = Device::start("Alpha").await;
    let link = h.core.create_invite_link().await.unwrap();
    assert!(a.core.pair_by_link(&link.url).await.is_err());
    assert!(h.core.contacts().is_empty());
    h.core.shutdown().await;
    a.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_holder_reuses_a_friend_link_only_when_enabled() {
    for reusable in [false, true] {
        let h = headless_holder(HeadlessInvite::Contacts {
            minutes: 5,
            reusable,
        })
        .await;
        let a = Device::start("Alpha").await;
        let b = Device::start("Bravo").await;
        let before = crate::history::now_ms();
        let link = h.core.create_invite_link().await.unwrap();
        assert!((before..=crate::history::now_ms()).contains(&(link.expires_at_ms - 300_000)));
        assert!(link.code.is_empty());
        a.core.pair_by_link(&link.url).await.unwrap();
        assert_eq!(b.core.pair_by_link(&link.url).await.is_ok(), reusable);
        assert_eq!(h.core.contacts().len(), if reusable { 2 } else { 1 });
        for c in h.core.contacts() {
            assert_eq!(c.kind, ContactKind::Person);
            assert_eq!(c.my_device_request, None);
            assert!(c.holder_only);
        }
        for d in [a, b, h] {
            d.core.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_holder_delivers_for_a_friend_and_drops_their_sends_on_removal() {
    let h = headless_holder(HeadlessInvite::Contacts {
        minutes: 10,
        reusable: false,
    })
    .await;
    let mut a = Device::start("Alpha").await;
    let link = h.core.create_invite_link().await.unwrap();
    a.core.pair_by_link(&link.url).await.unwrap();
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    assert_eq!(contact_of(&a.core, &h_id).unwrap().my_device_request, None);
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    let entry = send_held(&mut a, &r_id, "hi.txt", b"hello").await;
    assert!(matches!(&entry.state, OutboxState::Held { holder, .. } if *holder == h_id));
    let mut r = r.restart().await;
    let offer = r.offered().await;
    assert_eq!(offer.sender.as_ref().unwrap().name, "Alpha");
    r.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(r.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("hi.txt"), b"hello");
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);

    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    send_held(&mut a, &r_id, "later.txt", b"later").await;
    assert_eq!(h.core.inner.held.list().len(), 1);
    h.core.forget_contact(&a.id()).unwrap();
    assert!(h.core.inner.held.list().is_empty());
    assert!(h.core.contacts().is_empty());
    a.core.shutdown().await;
    h.core.shutdown().await;
}

/// A holder refuses strangers, sends its switches don't cover, and a send
/// that doesn't fit, which the sender then keeps.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_refuses_strangers_switched_off_groups_and_sends_that_dont_fit() {
    let (mut a, h) = paired().await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let stranger = Device::start("Sierra").await;
    let (h_key, r_key) = (
        net::parse_id(&h.id().0).unwrap(),
        net::parse_id(&r.id().0).unwrap(),
    );
    let sealed = |d: &Device| {
        let inner = d.core.inner.clone();
        // A new file each time: rewriting one a send still reads in place races it.
        let item = d.file(&format!("{}.txt", TransferId::random().0), b"x");
        async move {
            let content = inner.import(&[item]).await.unwrap();
            inner.seal_content(&content, &[r_key]).await.unwrap()
        }
    };
    let ask = |d: &Device, content| {
        let inner = d.core.inner.clone();
        // A stranger finds the holder over mDNS, which may take a moment.
        async move {
            tokio::time::timeout(WAIT, async {
                loop {
                    if let Ok(answer) = inner
                        .hand_off(
                            h_key,
                            &content,
                            r_key,
                            crate::transfer::HoldAsk::default(),
                            |_| {},
                        )
                        .await
                    {
                        return answer;
                    }
                    poll_gap(Duration::from_millis(200)).await;
                }
            })
            .await
            .expect("the holder answers")
        }
    };
    use crate::transfer::HandOff;
    // Switches off: a contact is refused.
    assert_eq!(ask(&a, sealed(&a).await).await, HandOff::Refused);
    // On for contacts: a stranger still is.
    holds(&h, true, true);
    assert_eq!(
        ask(&stranger, sealed(&stranger).await).await,
        HandOff::Refused
    );
    assert!(h.core.inner.held.list().is_empty());

    // Full: refused, nothing older dropped, and the sender keeps the send.
    let limit = h.core.settings().hold_limit_bytes;
    h.core
        .inner
        .held
        .admit(
            "old".into(),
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
    assert_eq!(ask(&a, sealed(&a).await).await, HandOff::Full);
    assert_eq!(h.core.inner.held.list().len(), 1);
    let h_id = h.id();
    a.until(|core| contact_of(core, &h_id).is_some_and(|c| c.holds_for_contacts))
        .await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    a.core
        .send(
            vec![a.file("big.txt", b"big")],
            vec![Recipient::Contact { id: r_id }],
        )
        .await
        .unwrap();
    a.until(|core| {
        core.outbox().iter().any(|e| {
            e.state == OutboxState::Queued
                && e.note.as_deref() == Some("Bravo is full, kept on this device instead")
        })
    })
    .await;
    for d in [a, h, r, stranger] {
        d.core.shutdown().await;
    }
}

/// Two of my desktops each keep a copy; the recipient gets it from the second
/// while the first is off, once, and both copies go.
#[tokio::test(flavor = "multi_thread")]
async fn two_own_holders_keep_a_copy_each_and_deliver_once() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h2 = own_holder(&mut a, "Holder2").await;
    let (h1_id, h2_id) = (h1.id(), h2.id());
    // The holders meet through the group: each can tell the other it ended.
    h1.until(|core| contact_of(core, &h2_id).is_some()).await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let body = b"kept twice";
    let entry = send_held(&mut a, &r_id, "twice.txt", body).await;
    let OutboxState::Held { holder, copies, .. } = &entry.state else {
        unreachable!()
    };
    let mut holders = vec![holder.clone(), copies[0].holder.clone()];
    holders.sort_by(|x, y| x.0.cmp(&y.0));
    let mut want = vec![h1_id.clone(), h2_id.clone()];
    want.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(holders, want);
    for (h, other) in [(&h1, &h2_id), (&h2, &h1_id)] {
        h.until(|core| {
            core.inner
                .held
                .list()
                .first()
                .is_some_and(|s| s.copies == vec![other.0.clone()])
        })
        .await;
    }

    // The first holder is off: Romeo gets it from the second.
    h1.core.shutdown().await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("twice.txt"), body);
    h2.until(|core| core.inner.held.list().is_empty()).await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);

    // Back on, the first holder hears it ended and drops its copy, unoffered.
    let h1 = h1.restart().await;
    h1.until(|core| core.inner.held.list().is_empty()).await;
    // Any offer it began before hearing has ended, on both sides.
    for d in [&h1, &r] {
        d.until(|core| !core.busy()).await;
    }
    assert_eq!(received(&r), 1, "delivered twice");
    let sent = a
        .core
        .history()
        .iter()
        .filter(|row| row.direction == Direction::Send)
        .count();
    assert_eq!(sent, 1, "the sender sees one outcome");
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// Cancelling a send two of my desktops keep deletes both copies.
#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_send_kept_twice_deletes_both_copies() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h2 = own_holder(&mut a, "Holder2").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let entry = send_held(&mut a, &r_id, "twice.txt", b"kept twice").await;
    assert!(matches!(&entry.state, OutboxState::Held { copies, .. } if copies.len() == 1));
    for h in [&h1, &h2] {
        h.until(|core| core.inner.held.list().len() == 1).await;
    }
    a.core.cancel_outbox(&entry.id).unwrap();
    assert!(a.core.outbox().is_empty());
    for h in [&h1, &h2] {
        h.until(|core| core.inner.held.list().is_empty()).await;
    }
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
}

// A holder copies to a second own holder that comes online later (#322)

/// Longer than two holding ticks in tests (5 s each): enough for a holder to
/// have tried a copy if it was going to.
const COPY_QUIET: Duration = Duration::from_secs(12);

/// `a` with own holders `names`, each known to the first as one that holds,
/// then all but the first switched off, and Romeo (accepts `a`, off).
async fn first_holder_only(names: &[&str]) -> (Device, Vec<Device>, Device) {
    let mut a = Device::start("Alpha").await;
    let mut holders = Vec::new();
    for name in names {
        holders.push(own_holder(&mut a, name).await);
    }
    for h in &holders[1..] {
        let id = h.id();
        (holders[0])
            .until(|core| contact_of(core, &id).is_some_and(|c| c.holds))
            .await;
    }
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    r.accept_from(&a.id());
    for h in &holders[1..] {
        h.core.shutdown().await;
        seen_offline(&a, &h.id()).await;
    }
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    (a, holders, r)
}

/// Whether `d` holds one send, from `from`, with `copies` as its other holders.
fn holds_one(d: &Core, from: &ContactId, copies: &[&ContactId]) -> bool {
    let copies: Vec<String> = copies.iter().map(|c| c.0.clone()).collect();
    let list = d.inner.held.list();
    list.len() == 1 && list[0].from_device == from.0 && list[0].copies == copies
}

/// The second holder was off during the hand-off and the sender went: once
/// on, it gets a copy from the first holder, and delivers after the first
/// drops its own. The sender, back, sees one delivered send.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_copies_a_send_to_my_other_holder_that_comes_online_later() {
    let (mut a, holders, r) = first_holder_only(&["Holder1", "Holder2"]).await;
    let [h1, h2] = <[Device; 2]>::try_from(holders).ok().unwrap();
    let (a_id, r_id, h1_id, h2_id) = (a.id(), r.id(), h1.id(), h2.id());
    let body = b"copied later";
    let entry = send_held(&mut a, &r_id, "later.txt", body).await;
    assert!(matches!(&entry.state,
        OutboxState::Held { holder, copies, .. } if *holder == h1_id && copies.is_empty()));
    a.core.shutdown().await;

    let h2 = h2.restart().await;
    h2.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    h1.until(|core| holds_one(core, &a_id, &[&h2_id])).await;

    // The first copy goes; Romeo gets the send from the second.
    let id = h1.core.inner.held.list()[0].id.clone();
    h1.core.drop_held(id, r_id.0.clone()).await.unwrap();
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("later.txt"), body);
    h2.until(|core| core.inner.held.list().is_empty()).await;

    // Back on, the sender hears of the copy, then of both ends: one row.
    let a = a.restart().await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    let history = a.core.history();
    let sent = history
        .iter()
        .filter(|row| row.direction == Direction::Send);
    assert_eq!(sent.count(), 1, "the sender sees one outcome");
    assert_eq!(received(&r), 1, "delivered once");
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// The copy delivers before the sender heard of it: the first holder tells
/// the sender, with the recipient's receipt, so the send closes as delivered
/// instead of going back to the queue (#321, #322).
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_delivered_before_the_sender_heard_of_it_passes_on_the_receipt() {
    let (mut a, holders, r) = first_holder_only(&["Holder1", "Holder2"]).await;
    let [h1, h2] = <[Device; 2]>::try_from(holders).ok().unwrap();
    let (a_id, r_id, h1_id, h2_id) = (a.id(), r.id(), h1.id(), h2.id());
    let entry = send_held(&mut a, &r_id, "relayed.txt", b"receipt relayed").await;
    a.core.shutdown().await;
    let h2 = h2.restart().await;
    h2.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    h1.until(|core| holds_one(core, &a_id, &[&h2_id])).await;

    // Let Holder2 get the receipt, then take Romeo offline so Holder1
    // can only get it from Holder2 when it comes back.
    h1.core.shutdown().await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    h2.until(|core| core.inner.held.notices().iter().any(|n| n.to == h1_id.0))
        .await;
    r.core.shutdown().await;

    // A holder removes the send before it queues the notice (#683). Its first
    // save fails: the copy's end still reaches the sender.
    *h1.storage.fail_saves.lock().unwrap() = Some(("held", 1));
    let h1 = h1.restart().await;
    h1.until(|core| core.inner.held.notices().iter().any(|n| n.to == a_id.0))
        .await;
    for h in [&h1, &h2] {
        assert!(h.core.inner.held.list().is_empty());
    }
    let to_sender = h1.core.inner.held.notices();
    let to_sender = to_sender.iter().find(|n| n.to == a_id.0);
    assert!(
        to_sender.is_some_and(|n| n.receipt.is_some()),
        "Holder1 passes on the receipt"
    );

    let a = a.restart().await;
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    let row = a
        .core
        .history()
        .into_iter()
        .find(|row| row.id.0 == entry.id.0);
    assert!(row.is_some_and(|row| !row.unverified));
    assert!(a.core.outbox().is_empty(), "not queued again");
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
}

/// A full holder is skipped without a note, the next gets the copy, the
/// sender learns its name, and no copy is copied on.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_copies_once_and_skips_a_full_holder() {
    let (mut a, holders, r) = first_holder_only(&["Holder1", "Holder2", "Holder3"]).await;
    let [h1, h2, h3] = <[Device; 3]>::try_from(holders).ok().unwrap();
    let (a_id, r_id, h1_id, h3_id) = (a.id(), r.id(), h1.id(), h3.id());
    let entry = send_held(&mut a, &r_id, "once.txt", b"one more copy").await;
    a.core.shutdown().await;

    let h2 = h2.restart().await;
    let limit = h2.core.settings().hold_limit_bytes;
    (h2.core.inner.held)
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
    quiet_for(COPY_QUIET).await;
    assert!(
        holds_one(&h1.core, &a_id, &[]),
        "nothing copied to a full holder"
    );
    assert_eq!(h2.core.inner.held.list().len(), 1, "only the filler");

    let h3 = h3.restart().await;
    h3.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    h1.until(|core| holds_one(core, &a_id, &[&h3_id])).await;
    let a = a.restart().await;
    let want = vec![HeldCopy {
        holder: h3_id.clone(),
        holder_name: "Holder3".into(),
    }];
    a.until(|core| {
        core.outbox().iter().any(|e| {
            e.id == entry.id
                && matches!(&e.state, OutboxState::Held { copies, .. } if *copies == want)
        })
    })
    .await;

    // Room on Holder2 now: still two copies, none copied on.
    let filler = held::Which::For("filler", "y");
    h2.core.inner.held.end(filler, None).await.unwrap();
    quiet_for(COPY_QUIET).await;
    assert!(h2.core.inner.held.list().is_empty(), "a copy is made once");
    assert!(holds_one(&h1.core, &a_id, &[&h3_id]));
    assert!(holds_one(&h3.core, &a_id, &[&h1_id]));
    for d in [a, h1, h2, h3] {
        d.core.shutdown().await;
    }
    drop(r);
}

/// Holder2 runs v0.10.0, which can't take another holder's copy: Holder1
/// keeps the only one rather than ask it (#442). Newer, it gets the copy.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_copies_nothing_to_an_older_holder() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h2 = Device::start("Holder2").await;
    (h2.core.inner.older).store(true, std::sync::atomic::Ordering::SeqCst);
    pair(&mut a, &h2).await;
    make_mine(&a, &h2).await;
    let (a_id, h1_id, h2_id) = (a.id(), h1.id(), h2.id());
    h1.until(|core| contact_of(core, &h2_id).is_some_and(|c| c.online && c.protocol == 0))
        .await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    send_held(&mut a, &r_id, "older.txt", b"kept once").await;
    a.core.shutdown().await;

    // Holding now, still at level 0.
    holds(&h2, true, false);
    h1.until(|core| contact_of(core, &h2_id).is_some_and(|c| c.holds && c.protocol == 0))
        .await;
    quiet_for(COPY_QUIET).await;
    assert!(holds_one(&h1.core, &a_id, &[]), "the only copy");
    assert!(h2.core.inner.held.list().is_empty(), "never asked");

    (h2.core.inner.older).store(false, std::sync::atomic::Ordering::SeqCst);
    holds(&h2, true, true);
    h2.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    for d in [a, h1, h2, r] {
        d.core.shutdown().await;
    }
}

/// Cancelled once the copy is made, before the sender heard of it, both
/// copies go: the first holder passes the cancel on.
#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_send_a_holder_copied_deletes_both_copies() {
    let (mut a, holders, r) = first_holder_only(&["Holder1", "Holder2"]).await;
    let [h1, h2] = <[Device; 2]>::try_from(holders).ok().unwrap();
    let (a_id, r_id, h1_id, h2_id) = (a.id(), r.id(), h1.id(), h2.id());
    let entry = send_held(&mut a, &r_id, "gone.txt", b"cancelled").await;
    a.core.shutdown().await;
    let h2 = h2.restart().await;
    h2.until(|core| holds_one(core, &a_id, &[&h1_id])).await;
    h1.until(|core| holds_one(core, &a_id, &[&h2_id])).await;
    // The sender never hears of the copy, so only the first holder can tell it.
    let OutboxState::Held { root, .. } = &entry.state else {
        unreachable!()
    };
    assert!(h1.core.inner.held.take_copy_notice(root, &r_id.0));

    let a = a.restart().await;
    let only_h1 = |core: &Core| {
        core.outbox().iter().any(|e| {
            e.id == entry.id
                && matches!(&e.state, OutboxState::Held { copies, .. } if copies.is_empty())
        })
    };
    assert!(only_h1(&a.core), "the sender doesn't list the copy");
    a.core.cancel_outbox(&entry.id).unwrap();
    for h in [&h1, &h2] {
        h.until(|core| core.inner.held.list().is_empty()).await;
    }
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
    drop(r);
}

/// A contact's desktop keeps a contact's send to itself: it never copies it
/// to its owner's other holder, and never takes a copy from another holder.
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_desktop_neither_makes_nor_takes_a_copy() {
    let (mut a, mut c) = paired().await;
    holds(&c, false, true);
    let c_id = c.id();
    a.until(|core| contact_of(core, &c_id).is_some_and(|x| x.holds_for_contacts))
        .await;
    // Bravo's own holder, which Alpha doesn't know.
    let d = own_holder(&mut c, "Delta").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    send_held(&mut a, &r_id, "theirs.txt", b"a contact's").await;
    quiet_for(COPY_QUIET).await;
    assert!(holds_one(&c.core, &a.id(), &[]), "the only copy");
    assert!(d.core.inner.held.list().is_empty(), "never copied");

    // Alpha shares Bravo with its holder and introduces the holder to Bravo.
    // Wait for that connection instead of racing it with a second pairing.
    let h = own_holder(&mut a, "Holder").await;
    let h_id = h.id();
    h.until(|core| {
        contact_of(core, &c_id).is_some_and(|c| c.online && c.kind == ContactKind::Person)
    })
    .await;
    c.until(|core| {
        contact_of(core, &h_id).is_some_and(|c| c.online && c.kind == ContactKind::Person)
    })
    .await;
    let mine = send_held(&mut a, &r_id, "mine.txt", b"mine").await;
    let OutboxState::Held { root, .. } = &mine.state else {
        unreachable!()
    };
    let held = h.core.inner.held.list();
    let held = held.iter().find(|s| s.id == *root).unwrap();
    let to = net::parse_id(&c_id.0).unwrap();
    let answer = h.core.inner.copy_to_holder(held, to).await;
    assert!(
        matches!(answer, Ok(crate::transfer::HandOff::Refused)),
        "{answer:?}"
    );
    assert_eq!(c.core.inner.held.list().len(), 1, "no copy taken");
    for d in [a, c, d, h] {
        d.core.shutdown().await;
    }
}

/// A contact's desktop keeps the only copy, even when another would take one.
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_desktop_keeps_one_copy_only() {
    let (mut a, h1) = paired().await;
    let h2 = Device::start("Charlie").await;
    pair(&mut a, &h2).await;
    for h in [&h1, &h2] {
        holds(h, false, true);
        let id = h.id();
        a.until(|core| contact_of(core, &id).is_some_and(|c| c.holds_for_contacts))
            .await;
    }
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let entry = send_held(&mut a, &r_id, "once.txt", b"one copy").await;
    assert!(matches!(&entry.state, OutboxState::Held { copies, .. } if copies.is_empty()));
    let held = h1.core.inner.held.list().len() + h2.core.inner.held.list().len();
    assert_eq!(held, 1);
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
}

/// Held sends move to another folder: copied whole, used after the restart,
/// and the old store deleted (#178).
#[tokio::test(flavor = "multi_thread")]
async fn held_sends_move_to_another_folder() {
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
    send_held(&mut a, &r_id, "moved.txt", b"kept elsewhere").await;
    let before = h.core.holding().await.items;
    assert_eq!(before.len(), 1);

    let folder = h.data_dir().join("elsewhere");
    let moved = h
        .core
        .move_held_dir(Some(folder.to_string_lossy().into_owned()));
    assert!(moved.await.unwrap());
    let h = h.restart().await;
    // The folder in use already: nothing moves, so the shell doesn't restart.
    let again = h
        .core
        .move_held_dir(Some(folder.to_string_lossy().into_owned()));
    assert!(!again.await.unwrap());
    let inner = &h.core.inner;
    let dir = folder.join(crate::blobs::HELD_STORE);
    assert_eq!(inner.node.blobs.held_dir(), Some(dir.as_path()));
    let (files, sizes) = inner.held.files(&before[0].id, &r_id.0).unwrap();
    assert!(files.starts_with(&dir));
    assert_eq!(sizes, [before[0].size]);
    assert_eq!(files.join("0").metadata().unwrap().len(), before[0].size);
    assert_eq!(h.core.holding().await.items, before);
    assert!(
        !h.data_dir().join("blobs").exists(),
        "the old store is gone"
    );
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// A held-sends folder that isn't there pauses holding, not the app, and
/// keeps what is held (#178).
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_held_folder_pauses_holding() {
    let mut a = Device::start("Alpha").await;
    let h = own_holder(&mut a, "Holder").await;
    let gone = h.data_dir().join("unplugged");
    h.core
        .inner
        .settings
        .set_held_dir(Some(gone.to_string_lossy().into_owned()))
        .unwrap();
    let h = h.restart().await;
    assert!(h.core.holding().await.folder_missing);
    assert!(!gone.exists(), "a missing folder is never recreated");
    assert!(!h.core.inner.profile().holds_mine);
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// A full second holder is skipped: one copy, and no "full" note.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_second_holder_just_skips() {
    let mut a = Device::start("Alpha").await;
    let h1 = own_holder(&mut a, "Holder1").await;
    let h2 = own_holder(&mut a, "Holder2").await;
    for h in [&h1, &h2] {
        let limit = h.core.settings().hold_limit_bytes;
        // One holder fills up; which one is tried first doesn't matter here.
        if h.id() == h2.id() {
            h.core
                .inner
                .held
                .admit(
                    "filler".into(),
                    "x".into(),
                    "y".into(),
                    limit - crate::held::OVERHEAD,
                    HeldFor::MyDevices,
                    7,
                    limit,
                    None,
                    Vec::new(),
                )
                .unwrap();
        }
    }
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let r_id = r.id();
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;

    let entry = send_held(&mut a, &r_id, "skip.txt", b"one").await;
    let OutboxState::Held { holder, copies, .. } = &entry.state else {
        unreachable!()
    };
    assert_eq!(holder, &h1.id());
    assert!(copies.is_empty());
    assert_eq!(entry.note, None);
    assert_eq!(h2.core.inner.held.list().len(), 1, "nothing evicted");
    for d in [a, h1, h2] {
        d.core.shutdown().await;
    }
}

// Holding races, group removal and contact sync (#438)

/// Removed from My devices, a holder drops what it holds for the group and
/// its sender takes the send back; a contact that was off then hears that it
/// no longer shares the group's devices.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_removed_from_my_devices_drops_their_sends_and_tells_contacts_later() {
    let (mut a, mut h, r) = holder_and_offline_contact().await;
    let (a_id, h_id, r_id) = (a.id(), h.id(), r.id());
    let p = Device::start("Papa").await;
    pair(&mut h, &p).await;
    let shares_a = |c: &Contact| c.devices.iter().any(|d| d.id == a_id);
    p.until(|core| contact_of(core, &h_id).is_some_and(|c| shares_a(&c)))
        .await;
    let p_id = p.id();
    p.core.shutdown().await;
    seen_offline(&h, &p_id).await;

    let entry = send_held(&mut a, &r_id, "back.txt", b"taken back").await;
    a.core.set_contact_kind(&h_id, ContactKind::Person).unwrap();
    h.until(|core| core.inner.held.list().is_empty()).await;
    back_in_queue(&a, &entry).await;

    let p = p.restart().await;
    p.until(|core| contact_of(core, &h_id).is_some_and(|c| c.online && c.devices.is_empty()))
        .await;
    for d in [a, h, r, p] {
        d.core.shutdown().await;
    }
}

/// Only My devices may turn holding on (#571), and only where it can be.
#[tokio::test(flavor = "multi_thread")]
async fn only_my_devices_turn_holding_on_and_only_at_a_desktop() {
    let (a, h) = paired().await;
    let h_id = h.id();
    let refused = a.core.turn_on_holding(&h_id).await;
    assert!(
        matches!(refused, Err(CoreError::InvalidInput { .. })),
        "{refused:?}"
    );
    assert!(!h.core.settings().hold_for_my_devices);

    let mut mine = a;
    let phone = Device::start_as("Phone", DeviceKind::Phone).await;
    pair(&mut mine, &phone).await;
    make_mine(&mine, &phone).await;
    let failed = mine.core.turn_on_holding(&phone.id()).await;
    assert!(
        matches!(&failed, Err(CoreError::InvalidInput { reason }) if reason.contains("can't hold")),
        "{failed:?}"
    );
    assert!(!phone.core.settings().hold_for_my_devices);

    // A desktop from before this says nothing of it, so it's never offered.
    let older = serde_json::json!({ "name": "Old", "kind": "computer", "photo": null });
    assert!(
        !serde_json::from_value::<crate::waft_profile::Profile>(older)
            .unwrap()
            .can_hold
    );
    for d in [mine, h, phone] {
        d.core.shutdown().await;
    }
}
