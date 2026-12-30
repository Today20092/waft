//! My devices (ADR 0011), and the contacts, rules and Faces they keep in
//! step (ADR 0017).

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_device_is_mine_only_once_both_sides_confirm() {
    let (a, b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    a.core
        .set_contact_kind(&b_id, ContactKind::MyDevice)
        .unwrap();
    b.until(|core| {
        contact_of(core, &a_id).and_then(|c| c.my_device_request) == Some(MyDeviceRequest::Received)
    })
    .await;
    let asked = contact_of(&a.core, &b_id).unwrap();
    assert_eq!(asked.kind, ContactKind::Person, "not mine until confirmed");
    assert_eq!(asked.my_device_request, Some(MyDeviceRequest::Sent));
    assert_eq!(kind_of(&b.core, &a_id), Some(ContactKind::Person));

    // Declining clears both sides.
    b.core.set_contact_kind(&a_id, ContactKind::Person).unwrap();
    a.until(|core| contact_of(core, &b_id).unwrap().my_device_request.is_none())
        .await;

    make_mine(&a, &b).await;
    assert!(
        contact_of(&a.core, &b_id)
            .unwrap()
            .my_device_request
            .is_none()
    );
    assert!(
        contact_of(&b.core, &a_id)
            .unwrap()
            .my_device_request
            .is_none()
    );
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn my_devices_sync_across_the_group_and_a_removal_reaches_everyone() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let (a_id, b_id, c_id) = (a.id(), b.id(), c.id());

    // b and c never paired: the group introduced them.
    b.until(|core| kind_of(core, &c_id) == Some(ContactKind::MyDevice))
        .await;
    c.until(|core| kind_of(core, &b_id) == Some(ContactKind::MyDevice))
        .await;
    b.until(|core| contact_of(core, &c_id).is_some_and(|c| c.online))
        .await;

    // Removed on b, c leaves the group everywhere.
    b.core.set_contact_kind(&c_id, ContactKind::Person).unwrap();
    a.until(|core| kind_of(core, &c_id) == Some(ContactKind::Person))
        .await;
    c.until(|core| {
        kind_of(core, &a_id) == Some(ContactKind::Person)
            && kind_of(core, &b_id) == Some(ContactKind::Person)
    })
    .await;
    assert_eq!(kind_of(&a.core, &b_id), Some(ContactKind::MyDevice));
    assert_eq!(kind_of(&b.core, &a_id), Some(ContactKind::MyDevice));
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// A stolen member stamps itself far ahead so its removal would always lose;
/// the stamp is capped on arrival and removing it still works (#346).
#[tokio::test(flavor = "multi_thread")]
async fn a_member_stamping_itself_far_ahead_can_still_be_removed() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let (a_id, b_id, c_id) = (a.id(), b.id(), c.id());
    b.until(|core| kind_of(core, &c_id) == Some(ContactKind::MyDevice))
        .await;

    let ahead = my_devices::Entry {
        id: c_id.0.clone(),
        name: "Charlie".into(),
        kind: DeviceKind::Computer,
        member: true,
        at_ms: u64::MAX,
    };
    c.core.inner.send_to(
        &a_id,
        crate::my_devices::x_waft::Request::MyDevices(vec![ahead]),
    );
    let now = crate::history::now_ms();
    a.until(|core| {
        core.inner
            .group
            .entries()
            .iter()
            .any(|e| e.id == c_id.0 && e.at_ms > now + 60_000)
    })
    .await;
    let stored = a.core.inner.group.entries();
    let stored = stored.iter().find(|e| e.id == c_id.0).unwrap();
    assert!(stored.at_ms <= now + 2 * 60 * 60 * 1000, "{stored:?}");

    a.core.set_contact_kind(&c_id, ContactKind::Person).unwrap();
    b.until(|core| kind_of(core, &c_id) == Some(ContactKind::Person))
        .await;
    assert_eq!(kind_of(&a.core, &c_id), Some(ContactKind::Person));
    assert_eq!(kind_of(&a.core, &b_id), Some(ContactKind::MyDevice));
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// Another contact lists my holder as last heard far in the future; my own
/// newer list, which says it holds, still wins (#346).
#[tokio::test(flavor = "multi_thread")]
async fn a_far_future_shared_device_does_not_beat_my_real_holder() {
    let (mut a, h) = paired().await;
    make_mine(&a, &h).await;
    let mut p = Device::start("Papa").await;
    pair(&mut a, &p).await;
    let m = Device::start("Mallory").await;
    pair(&mut p, &m).await;
    let (a_id, h_id, p_id, m_id) = (a.id(), h.id(), p.id(), m.id());
    p.until(|core| contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id)))
        .await;

    // Mallory claims to be in a's group, with h last heard at the end of time.
    let fake = |id: &ContactId| SharedDevice {
        id: id.clone(),
        name: "Fake".into(),
        device_kind: DeviceKind::Computer,
        holds: false,
        at_ms: u64::MAX,
    };
    m.core.inner.send_to(
        &p_id,
        crate::my_devices::x_waft::Request::SharedDevices(vec![fake(&h_id), fake(&a_id)]),
    );
    p.until(|core| contact_of(core, &m_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id)))
        .await;

    holds(&h, true, false);
    p.until(|core| {
        contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.holds))
    })
    .await;
    let to = contact_of(&p.core, &a_id).unwrap();
    let picked = p.core.inner.person_devices(&to);
    let holder = picked.iter().find(|d| d.id == h_id).unwrap();
    assert!(holder.holds, "{picked:?}");
    for d in [a, h, p, m] {
        d.core.shutdown().await;
    }
}

/// Mallory lists Alpha's device and a made-up holder as hers. Alpha doesn't
/// list her back, so my sends to Alpha never reach Mallory, the made-up
/// device never holds for Alpha, and my sends to Mallory never reach Alpha (#347).
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_claiming_another_contacts_device_gets_none_of_its_sends() {
    let (a, mut p) = paired().await;
    let m = Device::start("Mallory").await;
    pair(&mut p, &m).await;
    let (a_id, p_id, m_id) = (a.id(), p.id(), m.id());
    let made_up = ContactId(iroh::SecretKey::generate().public().to_string());
    let claim = |id: &ContactId, holds: bool| SharedDevice {
        id: id.clone(),
        name: "Mine".into(),
        device_kind: DeviceKind::Computer,
        holds,
        at_ms: crate::history::now_ms(),
    };
    m.core.inner.send_to(
        &p_id,
        crate::my_devices::x_waft::Request::SharedDevices(vec![
            claim(&a_id, false),
            claim(&made_up, true),
        ]),
    );
    p.until(|core| contact_of(core, &m_id).is_some_and(|c| c.devices.iter().any(|d| d.id == a_id)))
        .await;

    let alpha = contact_of(&p.core, &a_id).unwrap();
    assert_eq!(p.core.inner.person_reach(&alpha), vec![a_id.clone()]);
    let devices = p.core.inner.person_devices(&alpha);
    assert!(devices.is_empty(), "{devices:?}");
    let mallory = contact_of(&p.core, &m_id).unwrap();
    assert_eq!(p.core.inner.person_reach(&mallory), vec![m_id.clone()]);
    for d in [a, p, m] {
        d.core.shutdown().await;
    }
}

/// Mallory lists a made-up device X1 as hers; X1 says hello over PeerDrop and
/// becomes my contact, here and on my other device. X1 then lists X2, but a
/// contact that was only introduced can't introduce: X2 stays a stranger on
/// both (#348).
#[tokio::test(flavor = "multi_thread")]
async fn an_introduced_contact_cannot_introduce_another() {
    use crate::my_devices::x_waft::{self, Reply, Request};
    let (mut p, b) = paired().await;
    make_mine(&p, &b).await;
    let m = Device::start("Mallory").await;
    pair(&mut p, &m).await;
    let p_id = p.id();
    let (x1, x2) = (Device::start("X1").await, Device::start("X2").await);
    let (x1_id, x2_id) = (x1.id(), x2.id());
    let claim = |id: &ContactId| SharedDevice {
        id: id.clone(),
        name: "Mine".into(),
        device_kind: DeviceKind::Computer,
        holds: false,
        at_ms: crate::history::now_ms(),
    };
    let say_hello = async |from: &Device, to: &Device| {
        let addr = to.core.inner.node.endpoint.addr();
        let (conn, session) = from
            .core
            .inner
            .waft_session(addr, false)
            .await
            .unwrap()
            .unwrap();
        let body = crate::waft_profile::body(Some(&from.core.inner.profile()));
        let reply = session
            .extension(crate::waft_profile::X_WAFT_PROFILE, body)
            .await
            .unwrap();
        (conn, session, reply)
    };

    m.core
        .inner
        .send_to(&p_id, Request::SharedDevices(vec![claim(&x1_id)]));
    p.until(|core| contact_of(core, &m.id()).is_some_and(|c| !c.devices.is_empty()))
        .await;
    let (c1, _s1, reply) = say_hello(&x1, &p).await;
    assert!(reply.is_some(), "introduced device is welcomed");
    c1.close(0u32.into(), b"done");
    assert!(contact_of(&p.core, &x1_id).unwrap().introduced);
    b.until(|core| contact_of(core, &x1_id).is_some_and(|c| c.introduced))
        .await;

    for device in [&p, &b] {
        let (c1, s1, reply) = say_hello(&x1, device).await;
        assert!(reply.is_some());
        let (kind, body) = x_waft::message(&Request::SharedDevices(vec![claim(&x2_id)])).unwrap();
        let reply = x_waft::call(&s1, kind, body).await;
        assert!(matches!(reply, Ok(Reply::Done)), "{reply:?}");
        c1.close(0u32.into(), b"done");
        let (c2, _s2, reply) = say_hello(&x2, device).await;
        assert!(reply.is_none(), "X2 must stay a stranger: {reply:?}");
        c2.close(0u32.into(), b"done");
        assert!(contact_of(&device.core, &x2_id).is_none());
    }
    for d in [x1, x2, p, b, m] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_sees_the_other_devices_in_my_group() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let p = Device::start("Papa").await;
    pair(&mut a, &p).await;
    let (a_id, b_id) = (a.id(), b.id());
    p.until(|core| contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == b_id)))
        .await;
    let shared = contact_of(&p.core, &a_id).unwrap().devices;
    assert_eq!(
        shared.len(),
        1,
        "the contact itself isn't repeated: {shared:?}"
    );
    assert_eq!(shared[0].name, "Bravo");
    assert!(!shared[0].holds);

    // A device that leaves the group leaves what contacts see.
    a.core.set_contact_kind(&b_id, ContactKind::Person).unwrap();
    p.until(|core| contact_of(core, &a_id).unwrap().devices.is_empty())
        .await;
    for d in [a, b, p] {
        d.core.shutdown().await;
    }
}

// Contacts, rules and faces (ADR 0017)

const PHOTO: &str = "data:image/png;base64,iVBORw0KGgo=";

fn sara_on(core: &Core, id: &ContactId, check: impl Fn(&Contact) -> bool) -> bool {
    contact_of(core, id).is_some_and(|c| check(&c))
}

#[tokio::test(flavor = "multi_thread")]
async fn my_devices_keep_contacts_and_rules_in_step() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    let (b_id, s_id) = (b.id(), s.id());

    // Paired on a: b has Sara too and reaches her without pairing again.
    b.until(|core| sara_on(core, &s_id, |c| c.online && c.kind == ContactKind::Person))
        .await;
    s.until(|core| contact_of(core, &b_id).is_some_and(|c| c.online))
        .await;

    a.core.rename_contact(&s_id, "Sis").unwrap();
    b.until(|core| sara_on(core, &s_id, |c| c.name == "Sis" && c.renamed))
        .await;

    // What belongs to one device stays there.
    b.core.set_contact_favorite(&s_id, true).unwrap();
    b.core
        .patch_settings(SettingsPatch {
            theme: Some(Theme::Dark),
            device_name: Some("Laptop".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert!(!contact_of(&a.core, &s_id).unwrap().favorite);
    assert_eq!(a.core.settings().theme, Theme::System);
    assert_eq!(a.core.settings().device_name, "");

    // Blocking and unblocking on b reach a.
    b.core.set_contact_blocked(&s_id, true).unwrap();
    a.until(|core| sara_on(core, &s_id, |c| c.blocked && !c.online))
        .await;
    b.core.set_contact_blocked(&s_id, false).unwrap();
    a.until(|core| sara_on(core, &s_id, |c| !c.blocked && c.online))
        .await;

    // Forgotten on a, gone from b.
    a.core.forget_contact(&s_id).unwrap();
    b.until(|core| contact_of(core, &s_id).is_none()).await;
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_was_off_catches_up_and_a_removed_one_stops_hearing() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    let t = Device::start("Tango").await;
    pair(&mut a, &t).await;
    let (a_id, c_id, s_id, t_id) = (a.id(), c.id(), s.id(), t.id());
    b.until(|core| contact_of(core, &s_id).is_some() && contact_of(core, &t_id).is_some())
        .await;
    c.until(|core| contact_of(core, &s_id).is_some()).await;

    // b is off while a renames Sara and c leaves the group.
    let Device {
        core,
        platform,
        storage,
        ..
    } = b;
    core.shutdown().await;
    drop(core);
    a.core.rename_contact(&s_id, "Sis").unwrap();
    a.core.forget_contact(&t_id).unwrap();
    c.until(|core| sara_on(core, &s_id, |c| c.name == "Sis"))
        .await;
    a.core.set_contact_kind(&c_id, ContactKind::Person).unwrap();
    c.until(|core| kind_of(core, &a_id) == Some(ContactKind::Person))
        .await;
    a.core.rename_contact(&s_id, "Sister").unwrap();

    // Back on, b takes the newer entries, and its older ones change nothing.
    let b = Device::open(platform, storage).await;
    b.until(|core| sara_on(core, &s_id, |c| c.name == "Sister"))
        .await;
    quiet_for(Duration::from_millis(500)).await;
    assert!(sara_on(&a.core, &s_id, |c| c.name == "Sister"));
    // Its old copy of a forgotten contact doesn't bring it back.
    b.until(|core| contact_of(core, &t_id).is_none()).await;
    assert!(contact_of(&a.core, &t_id).is_none());

    // c heard the rename while it was mine, and nothing after it left.
    assert!(sara_on(&c.core, &s_id, |c| c.name == "Sis"));
    for d in [a, b, c, s, t] {
        d.core.shutdown().await;
    }
}

/// Which entries go on reconnect is `synced::View::newer`'s, unit tested
/// there; this checks a change made while one side was off arrives both ways.
#[tokio::test(flavor = "multi_thread")]
async fn my_devices_reconnect_with_a_digest_and_send_only_what_changed() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let s = Device::start("Sara").await;
    wear(&s, PHOTO, "");
    pair(&mut a, &s).await;
    let s_id = s.id();
    b.until(|core| sara_on(core, &s_id, |c| c.photo.is_some()))
        .await;

    // Changed on one side while the other was off: it arrives.
    let (platform, storage) = off(b).await;
    a.core.rename_contact(&s_id, "Sis").unwrap();
    let b = Device::open(platform, storage).await;
    b.until(|core| sara_on(core, &s_id, |c| c.name == "Sis"))
        .await;

    // And the other way round.
    let (platform, storage) = off(a).await;
    b.core.rename_contact(&s_id, "Sister").unwrap();
    let a = Device::open(platform, storage).await;
    a.until(|core| sara_on(core, &s_id, |c| c.name == "Sister"))
        .await;
    assert!(sara_on(&b.core, &s_id, |c| c.name == "Sister"));
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_device_keeps_its_animal_and_a_removed_one_stays_removed() {
    let d = Device::start("Alice").await;
    let animal = d.core.settings().photo.expect("an animal");
    let (platform, storage) = off(d).await;
    let d = Device::open(platform, storage).await;
    assert_eq!(d.core.settings().photo, Some(animal));

    wear(&d, "", "");
    let (platform, storage) = off(d).await;
    let d = Device::open(platform, storage).await;
    let settings = d.core.settings();
    assert_eq!(
        (settings.photo, settings.face.as_deref()),
        (None, Some("device"))
    );
    d.core.shutdown().await;
}

const FOX: &str = "data:image/png;base64,Zm94";
const OWL: &str = "data:image/png;base64,b3ds";

#[tokio::test(flavor = "multi_thread")]
async fn upgrades_keep_saved_pictures_through_another_restart() {
    let mut d = Device::start("Alice").await;
    for (photo, recipe) in [(OWL, r#"{"eyes":"round"}"#), (PHOTO, ""), (FOX, "")] {
        wear(&d, photo, recipe);
        for _ in 0..2 {
            let (platform, storage) = off(d).await;
            d = Device::open(platform, storage).await;
            assert_eq!(d.core.settings().photo.as_deref(), Some(photo));
        }
    }
    d.core.shutdown().await;
}

/// Picks a face for this device, on this device.
fn wear(d: &Device, photo: &str, face: &str) {
    d.core
        .patch_settings(SettingsPatch {
            photo: Some(photo.into()),
            face: Some(face.into()),
            ..SettingsPatch::default()
        })
        .unwrap();
}

fn same_face(d: &Device, on: bool) -> Result<Settings> {
    d.core.patch_settings(SettingsPatch {
        same_face: Some(on),
        ..SettingsPatch::default()
    })
}

/// Waits until `d` wears this face and no other change waits for it on `from`.
async fn wears(d: &Device, from: &Device, photo: &str, face: Option<&str>) {
    d.until(|core| {
        let s = core.settings();
        s.photo.as_deref() == Some(photo) && s.face.as_deref() == face
    })
    .await;
    shows(from, d, photo, face).await;
}

/// Waits until `on` shows `d` with this face, worn there already.
async fn shows(on: &Device, d: &Device, photo: &str, face: Option<&str>) {
    let id = d.id();
    on.until(|core| {
        sara_on(core, &id, |c| {
            c.photo.as_deref() == Some(photo)
                && c.face.as_deref() == face
                && c.face_synced
                && !c.face_waiting
        })
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_of_my_devices_wears_its_own_face_set_from_any_of_them() {
    let (mut a, b) = paired().await;
    wear(&b, OWL, "");
    make_mine(&a, &b).await;
    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    let (_a_id, b_id, s_id) = (a.id(), b.id(), s.id());
    s.until(|core| contact_of(core, &b_id).is_some_and(|c| c.online))
        .await;
    shows(&a, &b, OWL, None).await;

    // Picked on a for a: b keeps its own.
    wear(&a, PHOTO, "{\"v\":1}");
    shows(&b, &a, PHOTO, Some("{\"v\":1}")).await;
    assert_eq!(b.core.settings().photo.as_deref(), Some(OWL));

    // Picked on a for b: b wears it, and so b's contacts see it.
    a.core
        .set_device_face(&b_id, FOX.into(), "{\"v\":2}".into())
        .unwrap();
    wears(&b, &a, FOX, Some("{\"v\":2}")).await;
    s.until(|core| sara_on(core, &b_id, |c| c.photo.as_deref() == Some(FOX)))
        .await;
    assert_eq!(a.core.settings().photo.as_deref(), Some(PHOTO));

    // Back on b, and then no picture at all.
    wear(&b, OWL, "");
    shows(&a, &b, OWL, None).await;
    a.core
        .set_device_face(&b_id, String::new(), String::new())
        .unwrap();
    b.until(|core| core.settings().photo.is_none()).await;
    assert_eq!(b.core.settings().face.as_deref(), Some("device"));

    // A sync that lands while a pick is being saved doesn't undo it.
    let inner = &a.core.inner;
    let pick = SettingsPatch {
        photo: Some(FOX.into()),
        ..SettingsPatch::default()
    };
    let picked = inner.settings.patch(pick, None).unwrap();
    inner.follow_faces();
    inner.wore(&picked).unwrap();
    assert_eq!(a.core.settings().photo, picked.photo);
    wear(&a, PHOTO, "");

    // Only my devices, and only a picture that could be sent.
    let refused = |id, photo: &str| a.core.set_device_face(id, photo.into(), String::new());
    assert!(refused(&s_id, FOX).is_err());
    assert!(refused(&b_id, "https://example.com/a.png").is_err());
    assert_eq!(a.core.settings().photo.as_deref(), Some(PHOTO));
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}

/// My devices talk over their PeerDrop session (#646): a face too big for one
/// PeerDrop message goes in pieces. A person contact's word on the group or a
/// face is refused there.
#[tokio::test(flavor = "multi_thread")]
async fn my_devices_keep_in_step_over_peerdrop_and_refuse_a_person() {
    use crate::my_devices::x_waft::{self, Reply, Request, X_WAFT_SYNCED};
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let (a_id, b_id) = (a.id(), b.id());
    let big = format!("data:image/png;base64,{}", "A".repeat(100 * 1024));
    a.core
        .set_device_face(&b_id, big.clone(), String::new())
        .unwrap();
    // shortcut: `wears` would also wait for b's profile, and `x-waft-profile`
    // takes no photo over PeerDrop's 64 KiB control limit yet.
    b.until(|core| core.settings().photo.as_deref() == Some(big.as_str()))
        .await;
    let peer = |d: &Device| net::parse_id(&d.id().0).unwrap();

    let s = Device::start("Sara").await;
    pair(&mut a, &s).await;
    s.until(|core| contact_of(core, &a_id).is_some_and(|c| c.online))
        .await;
    let Some(presence) = s.core.inner.contacts.presence(peer(&a)) else {
        panic!("Sara has no PeerDrop session to a");
    };
    let session = presence.session().clone();
    let joining = Request::MyDevices(vec![my_devices::Entry {
        id: s.id().0,
        name: "Sara".into(),
        kind: DeviceKind::Phone,
        member: true,
        at_ms: u64::MAX,
    }]);
    let (kind, body) = x_waft::message(&joining).unwrap();
    let reply = x_waft::call(&session, kind, body).await;
    assert!(matches!(reply, Ok(Reply::Refused)), "{reply:?}");
    let look = serde_json::json!({ "at_ms": u64::MAX, "photo": FOX });
    let said = serde_json::json!({ "faces": [[a_id.0.clone(), look]] });
    let said = said.as_object().cloned().unwrap();
    let reply = x_waft::call(&session, X_WAFT_SYNCED, said).await;
    assert!(matches!(reply, Ok(Reply::Refused)), "{reply:?}");
    assert_ne!(a.core.settings().photo.as_deref(), Some(FOX));
    assert_eq!(kind_of(&a.core, &s.id()), Some(ContactKind::Person));
    for d in [a, b, s] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_face_waits_for_a_device_that_is_off_and_reaches_it_through_another() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let (a_id, b_id, c_id) = (a.id(), b.id(), c.id());
    wear(&b, OWL, "");
    shows(&a, &b, OWL, None).await;
    shows(&c, &b, OWL, None).await;

    let (platform, storage) = off(b).await;
    a.until(|core| sara_on(core, &b_id, |c| !c.online)).await;
    a.core
        .set_device_face(&b_id, FOX.into(), "{}".into())
        .unwrap();
    let waiting = |c: &Contact| c.photo.as_deref() == Some(FOX) && c.face_waiting;
    assert!(sara_on(&a.core, &b_id, waiting), "shown here at once");
    c.until(|core| sara_on(core, &b_id, waiting)).await;

    // a restarts and still says it waits, then goes off before b is back.
    let (a_platform, a_storage) = off(a).await;
    let a = Device::open(a_platform, a_storage).await;
    assert!(sara_on(&a.core, &b_id, waiting));
    let _ = off(a).await;
    let b = Device::open(platform, storage).await;
    wears(&b, &c, FOX, Some("{}")).await;

    // Taken out of the group, b keeps its face and can't be given another.
    c.core.set_contact_kind(&b_id, ContactKind::Person).unwrap();
    b.until(|core| kind_of(core, &c_id) == Some(ContactKind::Person))
        .await;
    assert!(
        c.core
            .set_device_face(&b_id, OWL.into(), String::new())
            .is_err()
    );
    assert_eq!(b.core.settings().photo.as_deref(), Some(FOX));
    // Cleared after both are Persons again (#939).
    b.until(|core| contact_of(core, &a_id).is_some_and(|c| !c.face_synced))
        .await;
    for d in [b, c] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn my_devices_can_all_wear_the_same_face() {
    let (mut a, b) = paired().await;
    assert!(
        same_face(&a, true).is_err(),
        "no other device to share with"
    );
    assert!(!a.core.settings().same_face);
    make_mine(&a, &b).await;
    let b_id = b.id();
    wear(&a, PHOTO, "{}");
    wear(&b, OWL, "");
    shows(&a, &b, OWL, None).await;

    // b is off when it's turned on, and catches up.
    let (platform, storage) = off(b).await;
    same_face(&a, true).unwrap();
    let b = Device::open(platform, storage).await;
    wears(&b, &a, PHOTO, Some("{}")).await;
    b.until(|core| core.settings().same_face).await;

    // Any change is everyone's, and a device that joins takes it too.
    wear(&b, FOX, "");
    wears(&a, &b, FOX, None).await;
    a.core
        .set_device_face(&b_id, OWL.into(), String::new())
        .unwrap();
    wears(&a, &b, OWL, None).await;
    wears(&b, &a, OWL, None).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    wears(&c, &a, OWL, None).await;

    // Off on b: nobody's face changes, and the next pick is one device's.
    same_face(&b, false).unwrap();
    for d in [&a, &c] {
        d.until(|core| !core.settings().same_face).await;
        assert_eq!(d.core.settings().photo.as_deref(), Some(OWL));
    }
    wear(&a, FOX, "");
    shows(&b, &a, FOX, None).await;
    shows(&c, &a, FOX, None).await;
    for d in [&b, &c] {
        assert_eq!(d.core.settings().photo.as_deref(), Some(OWL));
    }
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// A member from before faces per device can't take a face, so it isn't
/// offered one, and its picture still comes from its own profile.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_member_keeps_its_own_photo() {
    let (a, b) = paired().await;
    make_mine(&a, &b).await;
    let b_id = b.id();
    wear(&b, FOX, "{}");
    shows(&a, &b, FOX, Some("{}")).await;
    b.core
        .inner
        .older
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (platform, storage) = off(a).await;
    let a = Device::open(platform, storage).await;
    wear(&b, OWL, "");
    a.until(|core| {
        sara_on(core, &b_id, |c| {
            c.online
                && c.protocol == 0
                && c.photo.as_deref() == Some(OWL)
                && c.face.is_none()
                && !c.face_synced
                && !c.face_waiting
        })
    })
    .await;
    let err = a.core.set_device_face(&b_id, FOX.into(), String::new());
    assert!(err.unwrap_err().to_string().contains("update Waft"));
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Forgetting one of my own devices forgets it here only: it isn't synced to
/// my other devices as a forgotten contact.
#[tokio::test(flavor = "multi_thread")]
async fn forgetting_my_device_is_not_synced_as_a_forgotten_contact() {
    let (a, b) = paired().await;
    make_mine(&a, &b).await;
    let b_id = b.id();
    a.core.forget_contact(&b_id).unwrap();
    assert_eq!(kind_of(&a.core, &b_id), None);
    assert!(!(a.core.inner.synced.removed().iter()).any(|(id, _)| *id == b_id.0));
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

/// My device forgotten here stays forgotten, though my other device keeps it
/// as a person and syncs a change to it (#438).
#[tokio::test(flavor = "multi_thread")]
async fn a_forgotten_device_of_mine_does_not_come_back_as_a_contact() {
    let (mut a, b) = paired().await;
    make_mine(&a, &b).await;
    let c = Device::start("Charlie").await;
    pair(&mut a, &c).await;
    make_mine(&a, &c).await;
    let b_id = b.id();
    c.until(|core| kind_of(core, &b_id) == Some(ContactKind::MyDevice))
        .await;

    a.core.forget_contact(&b_id).unwrap();
    c.until(|core| kind_of(core, &b_id) == Some(ContactKind::Person))
        .await;
    // The rule itself is `synced`'s, unit tested there.
    c.core.rename_contact(&b_id, "Old laptop").unwrap();
    quiet_for(Duration::from_millis(500)).await;
    assert_eq!(kind_of(&a.core, &b_id), None, "forgotten, then back");
    for d in [a, b, c] {
        d.core.shutdown().await;
    }
}

/// A contact met here whose link was cut off (no clean disconnect, so no
/// last seen) keeps what it told me over what my other device syncs (#438).
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_met_here_keeps_its_push_id_over_a_synced_one() {
    let (mut a, h) = paired().await;
    make_mine(&a, &h).await;
    let r = Device::start("Romeo").await;
    *r.platform.push.lock().unwrap() = Some(ROMEO_PUSH.into());
    pair(&mut a, &r).await;
    let r_id = r.id();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.push_id.is_some()))
        .await;
    h.until(|core| contact_of(core, &r_id).is_some()).await;
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    h.until(|core| contact_of(core, &r_id).is_some_and(|c| !c.online))
        .await;
    // My other device has no push ID for it; here the link was cut off.
    (h.core.inner.contacts)
        .update(&r_id, |c| c.push_id = None)
        .unwrap();
    (a.core.inner.contacts)
        .update(&r_id, |c| c.last_seen_ms = None)
        .unwrap();

    h.core.rename_contact(&r_id, "Rome").unwrap();
    a.until(|core| contact_of(core, &r_id).is_some_and(|c| c.name == "Rome"))
        .await;
    let push = contact_of(&a.core, &r_id).unwrap().push_id;
    assert_eq!(push.as_deref(), Some(ROMEO_PUSH));
    for d in [a, h] {
        d.core.shutdown().await;
    }
}

/// My device renamed: a contact sees the new name among my devices (#438).
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_sees_my_device_renamed() {
    let (mut a, h) = paired().await;
    make_mine(&a, &h).await;
    let p = Device::start("Papa").await;
    pair(&mut a, &p).await;
    let (a_id, h_id) = (a.id(), h.id());
    let named = |core: &Core, name: &str| {
        contact_of(core, &a_id)
            .is_some_and(|c| c.devices.iter().any(|d| d.id == h_id && d.name == name))
    };
    p.until(|core| contact_of(core, &a_id).is_some_and(|c| c.devices.iter().any(|d| d.id == h_id)))
        .await;

    h.core
        .patch_settings(SettingsPatch {
            device_name: Some("Hub".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    p.until(|core| named(core, "Hub")).await;
    for d in [a, h, p] {
        d.core.shutdown().await;
    }
}
