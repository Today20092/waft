//! Volunteer mode (#298): a holder that keeps sends for strangers.

use super::*;
use crate::transfer::{Content, HandOff, HoldAsk};

/// Alpha and Romeo, who know each other, and Victor, a holder with no screen
/// that neither of them has met. Romeo is off.
async fn strangers() -> (Device, Device, Device) {
    let v = headless(Arc::default()).await;
    let mut a = Device::start("Alpha").await;
    let r = Device::start("Romeo").await;
    pair(&mut a, &r).await;
    let (a_id, r_id) = (a.id(), r.id());
    r.accept_from(&a_id);
    r.core.shutdown().await;
    seen_offline(&a, &r_id).await;
    (a, r, v)
}

async fn headless(storage: Arc<MemoryStorage>) -> Device {
    let platform = TestPlatform::new("Victor", DeviceKind::Computer);
    let on = std::sync::atomic::Ordering::Relaxed;
    platform.headless.store(true, on);
    let v = Device::open(platform, storage).await;
    holds(&v, true, false);
    // A volunteer keeps this much of the disk free for its owner: little, for
    // a CI runner that is nearly full.
    v.core
        .patch_settings(SettingsPatch {
            hold_limit_bytes: Some(crate::settings::GB),
            ..SettingsPatch::default()
        })
        .unwrap();
    v
}

fn volunteers(v: &Device, change: impl FnOnce(&mut Volunteer)) {
    let mut limits = Volunteer {
        on: true,
        ..Volunteer::default()
    };
    change(&mut limits);
    v.core.set_volunteer(limits).unwrap();
}

async fn sealed(a: &Device, r: &Device, name: &str, body: &[u8]) -> Content {
    let inner = &a.core.inner;
    let plain = inner.import(&[a.file(name, body)]).await.unwrap();
    let to = net::parse_id(&r.id().0).unwrap();
    inner.seal_content(&plain, &[to]).await.unwrap()
}

async fn hand(a: &Device, v: &Device, r: &Device, content: &Content) -> HandOff {
    hand_also(a, v, r, content, Vec::new()).await
}

async fn hand_also(
    a: &Device,
    v: &Device,
    r: &Device,
    content: &Content,
    also: Vec<String>,
) -> HandOff {
    let id = |d: &Device| net::parse_id(&d.id().0).unwrap();
    let ask = HoldAsk {
        also,
        ..HoldAsk::default()
    };
    let answer = a
        .core
        .inner
        .hand_off(id(v), content, id(r), ask, |_| {})
        .await;
    answer.unwrap()
}

fn held(v: &Device) -> Vec<HeldSend> {
    v.core.inner.held.list()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_volunteer_holds_and_delivers_a_strangers_send() {
    let (a, r, v) = strangers().await;
    let body = b"through a stranger".repeat(10_000);
    let content = sealed(&a, &r, "kind.txt", &body).await;
    assert_eq!(
        hand(&a, &v, &r, &content).await,
        HandOff::Refused,
        "off until its owner turns it on"
    );
    assert_eq!(v.core.volunteering().state, VolunteerState::Off);

    volunteers(&v, |l| l.keep_hours = 5);
    let before = crate::history::now_ms();
    assert_eq!(hand(&a, &v, &r, &content).await, HandOff::Held);
    let send = held(&v).pop().unwrap();
    assert_eq!(send.group, HeldFor::Strangers);
    let hours = (send.expires_at_ms - before) / (60 * 60 * 1000);
    assert!((4..=5).contains(&hours), "{hours}");
    // What it keeps is sealed, and it doesn't count as its owner's.
    let (dir, _) = v.core.inner.held.files(&send.id, &send.for_device).unwrap();
    let kept = std::fs::read(dir.join("0")).unwrap();
    assert!(!kept.windows(18).any(|w| w == b"through a stranger"));
    assert_eq!(v.core.holding().await.used_bytes, 0);
    let now = v.core.volunteering();
    assert_eq!((now.held_sends, now.senders_today), (1, 1));
    assert_eq!(now.day_bytes, send.size);

    // The sender is gone by the time Romeo is back.
    a.core.shutdown().await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("kind.txt"), body);
    v.until(|core| core.inner.held.list().is_empty()).await;
    v.until(|core| core.volunteering().transfers == 0).await;
    assert_eq!(v.core.volunteering().day_bytes, 2 * send.size, "in and out");
    assert!(v.core.contacts().is_empty(), "nobody became a contact");
    for d in [r, v] {
        d.core.shutdown().await;
    }
}

/// A full volunteer says so, refuses before a byte is stored, and still has
/// all the room it had for its owner.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_volunteer_says_so_and_keeps_its_owners_room() {
    let (a, r, v) = strangers().await;
    let one = sealed(&a, &r, "one.txt", b"one").await;
    let two = sealed(&a, &r, "two.txt", b"two").await;
    volunteers(&v, |l| l.max_send_bytes = one.total - 1);
    assert_eq!(hand(&a, &v, &r, &one).await, HandOff::Full);
    assert!(held(&v).is_empty());
    assert_eq!(v.core.volunteering().day_bytes, 0);

    volunteers(&v, |l| l.max_sends = 1);
    assert_eq!(hand(&a, &v, &r, &one).await, HandOff::Held);
    assert_eq!(hand(&a, &v, &r, &two).await, HandOff::Full);
    // Asked again after a lost answer, it still has the first.
    assert_eq!(hand(&a, &v, &r, &one).await, HandOff::Held);
    assert_eq!(v.core.volunteering().state, VolunteerState::Full);

    // Paused or listed, it refuses, and keeps what it has.
    volunteers(&v, |l| l.paused = true);
    assert_eq!(hand(&a, &v, &r, &two).await, HandOff::Refused);
    volunteers(&v, |l| l.refused = vec![a.id().0]);
    assert_eq!(hand(&a, &v, &r, &two).await, HandOff::Refused);
    assert_eq!(held(&v).len(), 1);

    // The same sender, once its owner's contact, has the owner's room.
    let mut v = v;
    v.platform
        .headless
        .store(false, std::sync::atomic::Ordering::Relaxed);
    pair(&mut v, &a).await;
    holds(&v, true, true);
    volunteers(&v, |l| l.max_sends = 1);
    assert_eq!(hand(&a, &v, &r, &two).await, HandOff::Held);
    let groups: Vec<_> = held(&v).iter().map(|h| h.group).collect();
    assert_eq!(groups, [HeldFor::Strangers, HeldFor::Contacts]);
    for d in [a, v] {
        d.core.shutdown().await;
    }
}

/// Deliveries wait at the data cap when the volunteer says so, and go again
/// once there is room.
#[tokio::test(flavor = "multi_thread")]
async fn deliveries_can_wait_at_the_data_cap() {
    let (a, r, v) = strangers().await;
    let content = sealed(&a, &r, "later.txt", b"later").await;
    let cap = content.total + 1;
    volunteers(&v, |l| {
        l.day_bytes = cap;
        l.cap_pauses_deliveries = true;
    });
    assert_eq!(hand(&a, &v, &r, &content).await, HandOff::Held);
    a.core.shutdown().await;
    let mut r = r.restart().await;
    quiet_for(Duration::from_secs(8)).await;
    assert_eq!(received(&r), 0);
    assert_eq!(held(&v).len(), 1);
    volunteers(&v, |l| {
        l.day_bytes = 2 * cap;
        l.cap_pauses_deliveries = true;
    });
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    for d in [r, v] {
        d.core.shutdown().await;
    }
}

/// A refused device is never dialled, also not as another of the recipient's
/// devices or by the other spelling of its id.
#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_cant_name_a_refused_device() {
    let (a, r, v) = strangers().await;
    let content = sealed(&a, &r, "also.txt", b"also").await;
    let id = || iroh::SecretKey::generate().public();
    let (refused, fine) = (id(), id());
    let other_spelling = data_encoding::BASE32_NOPAD.encode(refused.as_bytes());
    assert_eq!(net::parse_id(&other_spelling).unwrap(), refused);
    volunteers(&v, |l| l.refused = vec![refused.to_string()]);
    let also = vec![refused.to_string(), other_spelling, fine.to_string()];
    assert_eq!(hand_also(&a, &v, &r, &content, also).await, HandOff::Held);
    let send = held(&v).pop().unwrap();
    assert_eq!(
        v.core.inner.held.devices(&send.id, &send.for_device),
        [r.id().0, fine.to_string()]
    );
    for d in [a, v] {
        d.core.shutdown().await;
    }
}

/// While the strangers' drive is away its sends aren't offered: each offer
/// would fail once the recipient took it.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_on_an_unplugged_drive_waits_for_it() {
    let (a, r, v) = strangers().await;
    let content = sealed(&a, &r, "drive.txt", b"drive").await;
    let dir = tempfile::tempdir().unwrap();
    let (drive, away) = (dir.path().join("drive"), dir.path().join("away"));
    volunteers(&v, |l| l.dir = Some(drive.clone()));
    assert_eq!(hand(&a, &v, &r, &content).await, HandOff::Held);
    a.core.shutdown().await;
    std::fs::rename(&drive, &away).unwrap();
    let mut r = r.restart().await;
    quiet_for(Duration::from_secs(8)).await;
    assert_eq!(received(&r), 0);
    std::fs::rename(&away, &drive).unwrap();
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    for d in [r, v] {
        d.core.shutdown().await;
    }
}

/// My other holder still gets its copy of a send from someone unknown to one
/// of my devices: my own device hands it over.
#[tokio::test(flavor = "multi_thread")]
async fn a_volunteer_takes_a_copy_from_my_other_holder() {
    let mut phone = Device::start("Phone").await;
    let h = own_holder(&mut phone, "Desk").await;
    let v = own_holder(&mut phone, "Victor").await;
    let (h_id, phone_id) = (h.id(), phone.id());
    v.until(|core| kind_of(core, &h_id) == Some(ContactKind::MyDevice))
        .await;
    volunteers(&v, |_| {});
    let s = Device::start("Sam").await;
    let content = sealed(&s, &phone, "copy.txt", b"copy").await;
    phone.core.shutdown().await;
    seen_offline(&v, &phone_id).await;
    assert_eq!(hand(&s, &h, &phone, &content).await, HandOff::Held);
    let send = held(&h).pop().unwrap();
    let to = net::parse_id(&v.id().0).unwrap();
    let answer = h.core.inner.copy_to_holder(&send, to).await;
    assert_eq!(answer.unwrap(), HandOff::Held);
    assert_eq!(held(&v)[0].group, HeldFor::MyDevices);
    for d in [s, h, v] {
        d.core.shutdown().await;
    }
}

/// Neither the held send nor what was used is lost over a restart, and a
/// volunteer that restarts takes nothing until its host says so again.
#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_volunteer_still_delivers() {
    let (a, r, v) = strangers().await;
    let one = sealed(&a, &r, "kept.txt", b"kept").await;
    let two = sealed(&a, &r, "next.txt", b"next").await;
    volunteers(&v, |_| {});
    assert_eq!(hand(&a, &v, &r, &one).await, HandOff::Held);
    let used = v.core.volunteering().day_bytes;
    let v = v.restart().await;
    assert_eq!(v.core.volunteering().day_bytes, used);
    assert_eq!(hand(&a, &v, &r, &two).await, HandOff::Refused);
    a.core.shutdown().await;
    let mut r = r.restart().await;
    let got = r.incoming().await;
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(r.downloaded("kept.txt"), b"kept");
    for d in [r, v] {
        d.core.shutdown().await;
    }
}

/// New identities can't fill the room for trusted sends by naming one of the
/// owner's devices. Off, that rule is as it was.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_sender_to_my_device_is_a_stranger_to_a_volunteer() {
    let (phone, v) = paired().await;
    make_mine(&phone, &v).await;
    holds(&v, true, false);
    let (phone_id, stranger, other) = (phone.id().0, "s".repeat(64), "o".repeat(64));
    let group = |from: &str, to: &str| v.core.inner.may_hold(from, to, false);
    assert_eq!(group(&stranger, &phone_id), Some(HeldFor::MyDevices));
    assert_eq!(group(&stranger, &other), None);

    volunteers(&v, |_| {});
    assert_eq!(group(&stranger, &phone_id), Some(HeldFor::Strangers));
    assert_eq!(group(&stranger, &other), Some(HeldFor::Strangers));
    assert_eq!(group(&phone_id, &other), Some(HeldFor::MyDevices));
    let block = |c: &mut Contact| c.blocked = true;
    v.core.inner.contacts.update(&phone.id(), block).unwrap();
    assert_eq!(
        group(&stranger, &phone_id),
        None,
        "nothing for a blocked one"
    );
    for d in [phone, v] {
        d.core.shutdown().await;
    }
}
