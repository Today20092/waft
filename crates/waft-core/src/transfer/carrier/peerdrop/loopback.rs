//! Waft and an app that isn't Waft, over loopback: the other side is the
//! `peerdrop` library's own test peer (`loopback/app.rs`), which knows
//! nothing of Waft.

use std::path::Path;
use std::time::Duration;

use ::iroh::EndpointAddr;
use peerdrop::link::{Link, Mode};
use peerdrop::nearby::on_this_network;
use peerdrop::token::Grant;
use peerdrop::wire::{DeclineReason, FailReason, Status};
use peerdrop::{
    FetchOptions, Node, Outgoing, SendEnd, SendOptions, SendReport, from_reader, from_text, v2,
};

use crate::tests_network::{Device, pair, quiet_for, stop_writes_after};
use crate::*;

mod app;
mod cli;

use app::{Receiver, dial, fetch, fetch_v2, files_in, node, noise, send};

fn to_link(link: &Link) -> Vec<Recipient> {
    vec![Recipient::Request {
        link: link.expose(),
    }]
}

/// The same, as a v2 link.
fn to_v2_link(link: &Link) -> Vec<Recipient> {
    vec![Recipient::Request {
        link: v2::link::expose(link),
    }]
}

/// Sends `paths` from `app` over v2, as the `peerdrop` command does.
async fn push_v2(app: &Node, link: &Link, paths: &[&Path], delivery: &str) -> SendReport {
    let paths: Vec<_> = paths.iter().map(|p| p.to_path_buf()).collect();
    let items = v2::from_paths(&paths).unwrap().items;
    let options = SendOptions {
        delivery_id: Some(delivery.to_owned()),
        ..SendOptions::default()
    };
    let us = app::profile();
    let session = app.connect_v2(link, app::SOON, Some(&us)).await.unwrap();
    let sending = session.send(items, link.token.as_ref(), options);
    sending.await.unwrap()
}

fn text(name: &str, text: &str) -> SendItem {
    SendItem {
        name: name.into(),
        size: text.len() as u64,
        files: None,
        source: ItemSource::Text { text: text.into() },
    }
}

async fn push(app: &Node, link: &Link, file: &Path, delivery: &str) -> SendReport {
    send(app, link, &[file], delivery).await
}

/// The app's own address, as mDNS reports it.
fn addr(node: &Node) -> EndpointAddr {
    node.endpoint().addr()
}

/// Waft's link for an app, as its App Tokens screen makes it.
async fn token_link(device: &Device, access: AppAccess, ask: bool) -> (AppToken, Link) {
    let new = NewAppToken {
        label: "Scanner".into(),
        access,
        ask,
        expires_at_ms: None,
        max_uses: Some(5),
    };
    let made = device.core.create_app_token(new).await.unwrap();
    assert!(!format!("{made:?}").contains("pdt_"), "no secret in a log");
    // Apps get a v2 link; the token is good in both versions.
    (made.token, v2::link::parse(&made.link).unwrap())
}

/// A link to `device` without a token, as Nearby would lead an app to it.
fn nearby_link(device: &Device) -> Link {
    let addr = on_this_network(device.core.inner.node.endpoint.addr());
    let mut link = Link::new(addr.id.to_string(), Mode::Push);
    link.addrs = addr.ip_addrs().copied().collect();
    link
}

fn everyone(device: &Device) {
    let everyone = Discoverability::Everyone;
    device.core.set_discoverability(everyone).unwrap();
}

/// The History row of `id`, once it ended.
async fn row(device: &Device, id: &TransferId) -> HistoryEntry {
    let of = |core: &Core| core.history().into_iter().find(|e| e.id == *id);
    device.until(|core| of(core).is_some()).await;
    of(&device.core).unwrap()
}

fn result(row: &HistoryEntry) -> RecipientResult {
    assert_eq!(row.results.len(), 1);
    row.results.values().next().unwrap().clone()
}

fn sent(report: &SendReport) -> Vec<SendEnd> {
    report.items.iter().map(|i| i.end).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn waft_sends_to_an_app_behind_a_link() {
    sends_to_an_app_behind_a_link(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn waft_sends_to_an_app_behind_a_v2_link() {
    sends_to_an_app_behind_a_link(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn backgrounded_send_resumes_the_same_delivery() {
    let mut waft = Device::start("Alpha").await;
    let mut app = Receiver::start(true).await;
    let link = app.link(Mode::Push, None).await;
    let big = noise(32_000_000);
    let files = vec![waft.file("big.bin", &big)];
    let id = waft
        .core
        .send(files, to_v2_link(&link))
        .await
        .unwrap()
        .transfer
        .unwrap();
    waft.until(|_| !app::partials(&app.host.inbox).is_empty())
        .await;
    waft.core.set_backgrounded(true);
    let paused = app.report().await;
    assert_eq!(paused.items[0].result.status, Status::Paused);
    assert!(!app::partials(&app.host.inbox).is_empty());
    waft.core.set_backgrounded(false);
    assert_eq!(waft.finished(&id).await, TransferOutcome::Completed);
    assert_eq!(app.files(), [("big.bin".to_owned(), big)]);
    let offers = app.host.offers.lock().unwrap();
    assert_eq!(offers.len(), 2);
    assert_eq!(offers[0].delivery_id, offers[1].delivery_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn backgrounded_fetch_resumes_the_same_delivery() {
    let mut waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Pull("share".into()), Some(1));
    let link = app.link(Mode::Pull, Some(&token)).await;
    let file = app.home().join("big.bin");
    let big = noise(32_000_000);
    std::fs::write(&file, &big).unwrap();
    app.host.share.lock().unwrap().push(file);
    let offer = Offer {
        ticket: v2::link::expose(&link),
    };
    // Hold the next write partway through. Just seeing a part on disk
    // leaves time for the fetch to finish before the app backgrounds.
    let resume = stop_writes_after(&waft, 8_000_000, true);
    let id = waft
        .core
        .receive(
            offer,
            ReceiveSink::Directory {
                path: "content://tree/Waft".into(),
            },
        )
        .await
        .unwrap();
    let part = waft.downloads_dir().join("big.bin.part");
    waft.until(|_| waft.platform.sink_stop.lock().unwrap().is_none())
        .await;
    waft.core.set_backgrounded(true);
    // PeerDrop drains the pending write before reporting the pause.
    resume.notify_one();
    waft.until(|_| !app.host.shared.lock().unwrap().is_empty())
        .await;
    assert_eq!(
        app.host.shared.lock().unwrap()[0].items[0].end,
        SendEnd::Paused
    );
    assert!(part.metadata().unwrap().len() > 0);
    waft.core.set_backgrounded(false);
    assert_eq!(waft.finished(&id).await, TransferOutcome::Completed);
    assert_eq!(
        files_in(waft.downloads_dir()),
        [("big.bin".to_owned(), big)]
    );
}

/// Android killed Waft mid-fetch (#640): fetching the link again carries on
/// in the kept part, and leaves one whole file and no part.
#[tokio::test(flavor = "multi_thread")]
async fn a_fetch_cut_off_by_a_restart_carries_on_in_its_part() {
    refetch_after_cut_off(true).await;
}

/// The folder filled up or lost its permission mid-fetch (#640): PeerDrop
/// drops the part to free the room, and the next fetch starts over.
#[tokio::test(flavor = "multi_thread")]
async fn a_fetch_cut_off_by_a_full_folder_starts_over_without_a_half_file() {
    refetch_after_cut_off(false).await;
}

async fn refetch_after_cut_off(restart: bool) {
    let mut waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Pull("share".into()), Some(1));
    let link = app.link(Mode::Pull, Some(&token)).await;
    let file = app.home().join("big.bin");
    let big = noise(32_000_000);
    std::fs::write(&file, &big).unwrap();
    app.host.share.lock().unwrap().push(file);
    let fetch = async |waft: &Device| {
        let offer = Offer {
            ticket: v2::link::expose(&link),
        };
        let path = "content://tree/Waft".into();
        waft.core
            .receive(offer, ReceiveSink::Directory { path })
            .await
    };
    let part = waft.downloads_dir().join("big.bin.part");
    stop_writes_after(&waft, 8_000_000, restart);
    let id = fetch(&waft).await.unwrap();
    if restart {
        waft.until(|_| waft.platform.sink_stop.lock().unwrap().is_none())
            .await;
        waft = waft.restart().await;
        assert!(
            part.metadata().unwrap().len() > 0,
            "the cut-off part is kept"
        );
    } else {
        assert_ne!(waft.finished(&id).await, TransferOutcome::Completed);
        assert!(!part.exists(), "no half file is left");
    }

    let id = fetch(&waft).await.unwrap();
    assert_eq!(waft.finished(&id).await, TransferOutcome::Completed);
    assert_eq!(
        files_in(waft.downloads_dir()),
        [("big.bin".to_owned(), big)]
    );
}

/// A folder, a file and a text, over v2 or v1 as the link says.
async fn sends_to_an_app_behind_a_link(v2: bool) {
    let waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Push("from-waft".into()), None);
    let link = app.link(Mode::Push, Some(&token)).await;
    let big = noise(3_000_000);
    let trip = waft.data_dir().join("Trip");
    std::fs::create_dir_all(trip.join("day 1")).unwrap();
    std::fs::write(trip.join("day 1/a.jpg"), b"aaa").unwrap();
    std::fs::write(trip.join("b.jpg"), b"").unwrap();
    let paths = vec![trip.to_string_lossy().into_owned()];
    let mut items = waft.core.describe_paths(paths).await.unwrap();
    items.push(waft.file("big.bin", &big));
    items.push(text("note.txt", "hello"));

    let to = if v2 {
        to_v2_link(&link)
    } else {
        to_link(&link)
    };
    let id = (waft.core.send(items, to).await.unwrap()).transfer.unwrap();
    let row = row(&waft, &id).await;
    assert_eq!(row.outcome, TransferOutcome::Completed);
    assert_eq!(result(&row), Delivery::Delivered.into());
    assert!(row.route.is_some());
    let mut expected = vec![
        ("Trip/b.jpg".to_owned(), Vec::new()),
        ("Trip/day 1/a.jpg".to_owned(), b"aaa".to_vec()),
        ("big.bin".to_owned(), big),
        ("note.txt".to_owned(), b"hello".to_vec()),
    ];
    expected.sort();
    assert_eq!(files_in(&app.host.inbox.join("from-waft")), expected);
    let offers = app.host.offers.lock().unwrap();
    assert_eq!(
        (&*offers[0].sender.app, &*offers[0].sender.device_name),
        ("Waft", "Alpha")
    );
    let alpn = if v2 { v2::ALPN } else { peerdrop::ALPN };
    assert_eq!(offers[0].conn.alpn(), alpn);
}

/// A refusal says what the person can do, and Retry is the same delivery.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_send_to_an_app_is_tried_again_without_a_second_copy() {
    let waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Push(String::new()), None);
    let to = to_link(&app.link(Mode::Push, Some(&token)).await);
    app.host
        .answer
        .send_replace(Some(Err(DeclineReason::StorageFull)));
    let items = vec![waft.file("a.txt", b"one"), waft.file("b.txt", b"two")];
    let sent = waft.core.send(items, to.clone()).await.unwrap();
    let id = sent.transfer.unwrap();
    let failed = row(&waft, &id).await;
    assert_eq!(result(&failed), Delivery::Failed.into());
    assert_eq!(failed.retries.to, to);

    app.host.answer.send_replace(Some(Ok(())));
    waft.core.retry_failed(&id, None).await.unwrap();
    let delivered = RecipientResult::from(Delivery::Delivered);
    waft.until(|core| {
        let row = core.history().into_iter().find(|e| e.id == id);
        row.is_some_and(|r| result(&r) == delivered)
    })
    .await;
    assert_eq!(app.names(), ["a.txt", "b.txt"]);
    let offers = app.host.offers.lock().unwrap();
    assert_eq!(offers[0].delivery_id, offers[1].delivery_id);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_or_wrong_link_says_so() {
    let waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Push(String::new()), None);
    let link = app.link(Mode::Push, Some(&token)).await;
    assert!(app.host.state.revoke(&token.id()).unwrap());
    let file = || vec![waft.file("a.txt", b"one")];
    let sent = waft.core.send(file(), to_link(&link)).await.unwrap();
    let row = row(&waft, &sent.transfer.unwrap()).await;
    let expired = TransferOutcome::Failed {
        error: CoreError::LinkExpired,
    };
    assert_eq!(row.outcome, expired);
    assert!(row.retries.to.is_empty(), "the same link can't work later");

    let pull = app.link(Mode::Pull, Some(&token)).await;
    let wrong = waft.core.send(file(), to_link(&pull)).await;
    assert!(
        matches!(wrong, Err(CoreError::InvalidInput { .. })),
        "{wrong:?}"
    );
    let offer = Offer {
        ticket: link.expose(),
    };
    let wrong = waft.core.receive(offer, ReceiveSink::DownloadDir).await;
    assert!(
        matches!(wrong, Err(CoreError::InvalidInput { .. })),
        "{wrong:?}"
    );
}

/// A cancel at either end reaches the other, and nothing is left behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_send_to_an_app_ends_on_both_sides() {
    let waft = Device::start("Alpha").await;
    let app = Receiver::start(true).await;
    app.host.answer.send_replace(None);
    let link = app.link(Mode::Push, None).await;
    let items = vec![waft.file("a.txt", b"one")];
    let sent = waft.core.send(items, to_link(&link)).await.unwrap();
    let id = sent.transfer.unwrap();
    waft.until(|_| !app.host.offers.lock().unwrap().is_empty())
        .await;
    waft.core.cancel_transfer(&id).unwrap();
    let row = row(&waft, &id).await;
    assert_eq!(row.outcome, TransferOutcome::Cancelled);
    assert!(app.names().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn apps_on_the_network_are_listed_once_and_sent_to() {
    let waft = Device::start("Alpha").await;
    let app = Receiver::start(true).await;
    let inner = &waft.core.inner;
    inner.discovered_app(addr(&app.node), None);
    quiet_for(Duration::from_millis(300)).await;
    let listed = |core: &Core, id: &str| core.nearby().iter().any(|d| d.id.contains(id));
    assert!(
        !listed(&waft.core, &app.node.id()),
        "a hidden device asks nobody"
    );

    everyone(&waft);
    inner.discovered_app(addr(&app.node), Some("v=1 rev=1".into()));
    waft.until(|core| listed(core, &app.node.id())).await;
    let nearby = waft.core.nearby();
    let found = nearby.iter().find(|d| d.id.contains(&app.node.id()));
    let found = found.unwrap().clone();
    assert_eq!(
        (found.app, &*found.name, found.app_name.as_deref()),
        (NearbyApp::PeerDrop, "receiver", Some("test"))
    );

    // Another Waft device is found the same way, and listed as itself only.
    let other = Device::start("Bravo").await;
    everyone(&other);
    let there = other.core.inner.node.endpoint.addr();
    inner.discovered_app(there.clone(), Some("v=2 rev=2".into()));
    let key = other.id().0;
    waft.until(|core| {
        let listed = core.nearby().into_iter().find(|d| d.id == key);
        listed.is_some_and(|d| d.app == NearbyApp::Waft && d.name == "Bravo")
    })
    .await;
    inner.discovered_app(there, Some("v=2 rev=3".into()));
    quiet_for(Duration::from_millis(300)).await;
    let with_key = |core: &Core| core.nearby().iter().filter(|d| d.id.contains(&key)).count();
    assert_eq!(with_key(&waft.core), 1);
    let pairing = waft.core.request_nearby_pair(&found.id).await;
    assert!(pairing.is_err(), "only Waft devices can be paired");

    let to = vec![Recipient::Nearby {
        device_id: found.id,
    }];
    let items = vec![waft.file("a.txt", b"one")];
    let sent = waft.core.send(items, to).await.unwrap();
    let row = row(&waft, &sent.transfer.unwrap()).await;
    assert_eq!(result(&row), Delivery::Delivered.into());
    assert_eq!(row.peer_name.as_deref(), Some("receiver"));
    assert_eq!(app.names(), ["a.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_nearby_is_asked_about_and_only_while_visible_to_everyone() {
    let mut waft = Device::start("Alpha").await;
    let app = node(None).await;
    let link = nearby_link(&waft);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, b"one").unwrap();

    // Hidden from strangers: it says nothing of itself, and takes nothing.
    let session = app.connect(&link, app::SOON).await.unwrap();
    assert_eq!(session.probe().await.unwrap(), None);
    let refused = push(&app, &link, &file, "d1").await;
    assert_eq!(refused.declined, Some(DeclineReason::Unauthorized));
    assert!(waft.core.questions().offers.is_empty());

    everyone(&waft);
    let session = app.connect(&link, app::SOON).await.unwrap();
    let shown = session.probe().await.unwrap().unwrap().profile;
    assert_eq!((&*shown.app, &*shown.device_name), ("Waft", "Alpha"));

    let answer = async {
        let offer = waft.offered().await;
        assert_eq!(offer.sender.as_ref().unwrap().name, "sender");
        assert!(!offer.sender.unwrap().known);
        waft.core.respond_to_offer(&offer.id, true).unwrap();
        offer.id
    };
    let (report, id) = tokio::join!(push(&app, &link, &file, "d1"), answer);
    assert_eq!(sent(&report), [SendEnd::Saved]);
    assert_eq!(waft.downloaded("a.txt"), b"one");
    let row = row(&waft, &id).await;
    assert_eq!(row.outcome, TransferOutcome::Completed);
    assert_eq!(row.direction, Direction::Receive);
    assert!(row.saved_to.unwrap().ends_with("a.txt"));
    assert_eq!(row.peer_name.as_deref(), Some("sender"));

    // The same delivery again: no question, no second copy.
    let again = push(&app, &link, &file, "d1").await;
    assert_eq!(sent(&again), [SendEnd::Saved]);
    assert_eq!(files_in(waft.downloads_dir()).len(), 1);

    let decline = async {
        let offer = waft.offered().await;
        waft.core.respond_to_offer(&offer.id, false).unwrap();
    };
    let (report, ()) = tokio::join!(push(&app, &link, &file, "d2"), decline);
    assert_eq!(report.declined, Some(DeclineReason::UserDeclined));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_token_opens_its_folder_until_it_is_revoked() {
    let mut waft = Device::start("Alpha").await;
    let app = node(None).await;
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("scans");
    let file = dir.path().join("scan.pdf");
    std::fs::write(&file, b"one").unwrap();
    let access = AppAccess::Send {
        folder: Some(inbox.to_string_lossy().into_owned()),
    };
    let (token, link) = token_link(&waft, access.clone(), false).await;

    let report = push(&app, &link, &file, "d1").await;
    assert_eq!(sent(&report), [SendEnd::Saved]);
    assert_eq!(files_in(&inbox), [("scan.pdf".into(), b"one".to_vec())]);
    assert!(files_in(waft.downloads_dir()).is_empty());
    let listed = waft.core.app_tokens().unwrap();
    assert_eq!(
        (listed.len(), &*listed[0].label, listed[0].uses),
        (1, "Scanner", 1)
    );
    assert_eq!(listed[0].access, access);

    // Asking too: whatever is tapped, it lands in the token's folder.
    let (_, asks) = token_link(&waft, access, true).await;
    let answer = async {
        let offer = waft.offered().await;
        waft.core.respond_to_offer(&offer.id, true).unwrap();
    };
    let (report, ()) = tokio::join!(push(&app, &asks, &file, "d2"), answer);
    assert_eq!(sent(&report), [SendEnd::Saved]);
    assert_eq!(files_in(&inbox).len(), 2);

    waft.core.revoke_app_token(&token.id).unwrap();
    let report = push(&app, &link, &file, "d3").await;
    assert_eq!(report.declined, Some(DeclineReason::TokenInvalid));
    assert_eq!(files_in(&inbox).len(), 2);
    assert_eq!(waft.core.app_tokens().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn app_tokens_refuse_what_they_cannot_promise() {
    let waft = Device::start("Alpha").await;
    let new = |access: AppAccess, ask| NewAppToken {
        label: "Scanner".into(),
        access,
        ask,
        expires_at_ms: None,
        max_uses: None,
    };
    let send = || AppAccess::Send { folder: None };
    let missing = AppAccess::Fetch {
        path: waft.data_dir().join("none").to_string_lossy().into_owned(),
    };
    for bad in [
        NewAppToken {
            label: " ".into(),
            ..new(send(), false)
        },
        NewAppToken {
            max_uses: Some(0),
            ..new(send(), false)
        },
        NewAppToken {
            expires_at_ms: Some(1),
            ..new(send(), false)
        },
        new(missing.clone(), true),
        new(missing, false),
    ] {
        assert!(
            waft.core.create_app_token(bad.clone()).await.is_err(),
            "{bad:?}"
        );
    }
    assert!(waft.core.app_tokens().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_fetches_the_one_thing_its_token_names() {
    let waft = Device::start("Alpha").await;
    let shared = waft.data_dir().join("Report");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(shared.join("a.txt"), b"one").unwrap();
    let access = AppAccess::Fetch {
        path: shared.to_string_lossy().into_owned(),
    };
    let (token, link) = token_link(&waft, access, false).await;
    assert_eq!(link.mode, Mode::Pull);
    let app = Receiver::start(false).await;
    let to = app.home().join("got");
    let fetched = fetch(
        &app.node,
        &link,
        &app.host.state,
        &to,
        FetchOptions::default(),
    );
    assert!(fetched.await.unwrap().arrived());
    assert_eq!(files_in(&to), [("Report/a.txt".into(), b"one".to_vec())]);
    waft.until(|core| !core.history().is_empty()).await;
    let row = waft.core.history().remove(0);
    assert_eq!(row.direction, Direction::Send);
    assert_eq!(row.items[0].name, "Report");
    assert_eq!(result(&row), Delivery::Delivered.into());

    // It can't send with it.
    let pushed = push(&app.node, &link, &shared, "d1").await;
    assert_eq!(pushed.declined, Some(DeclineReason::TokenInvalid));
    waft.core.revoke_app_token(&token.id).unwrap();
    let options = FetchOptions::default();
    let refused = fetch(&app.node, &link, &app.host.state, &to, options).await;
    assert!(matches!(
        refused,
        Err(peerdrop::Error::Declined(DeclineReason::TokenInvalid))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn waft_fetches_from_an_app() {
    let mut waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Pull("share".into()), None);
    let link = app.link(Mode::Pull, Some(&token)).await;
    let folder = app.home().join("Photos");
    std::fs::create_dir(&folder).unwrap();
    let big = noise(3_000_000);
    std::fs::write(folder.join("big.jpg"), &big).unwrap();
    std::fs::write(folder.join("small.jpg"), b"s").unwrap();
    app.host.share.lock().unwrap().push(folder);
    let offer = || Offer {
        ticket: link.expose(),
    };
    let id = waft.core.receive(offer(), ReceiveSink::DownloadDir).await;
    let id = id.unwrap();
    assert_eq!(waft.finished(&id).await, TransferOutcome::Completed);
    let expected = [
        ("Photos/big.jpg".to_owned(), big),
        ("Photos/small.jpg".to_owned(), b"s".to_vec()),
    ];
    assert_eq!(files_in(waft.downloads_dir()), expected);

    app.host.state.revoke(&token.id()).unwrap();
    let refused = waft.core.receive(offer(), ReceiveSink::DownloadDir).await;
    assert_eq!(refused, Err(CoreError::LinkExpired));
}

/// A page takes one file at a time while four are on their way: the ones
/// that wait must not stop the one being written.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_takes_more_files_than_fit_in_the_connection() {
    let waft = Device::start("Alpha").await;
    everyone(&waft);
    // An app that sends as much as it is allowed to.
    let eager = ::iroh::endpoint::QuicTransportConfig::builder()
        .send_window(1 << 30)
        .build();
    let endpoint = ::iroh::Endpoint::builder(::iroh::endpoint::presets::Minimal)
        .relay_mode(::iroh::RelayMode::Disabled)
        .transport_config(eager)
        .bind()
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let content = noise(20_000_000);
    let paths: Vec<_> = (0..4)
        .map(|n| dir.path().join(format!("{n}.bin")))
        .collect();
    for path in &paths {
        std::fs::write(path, &content).unwrap();
    }
    let to = on_this_network(waft.core.inner.node.endpoint.addr());
    let conn = endpoint.connect(to, peerdrop::ALPN).await.unwrap();
    let me = endpoint.id().to_string();
    let mut session = peerdrop::Session::open(conn, me).await.unwrap();
    session.greet(&app::profile()).await.unwrap();
    let items = peerdrop::from_paths(&paths).unwrap().items;
    let answer = async {
        let offer = waft.asked().await;
        (waft.core.inner.transfers)
            .respond_into(&offer.id, ReceiveSink::Browser)
            .unwrap();
        offer.id
    };
    let sending = session.send(items, None, Default::default());
    let (report, id) = tokio::join!(sending, answer);
    // The page asked its browser to keep them; nothing says it did.
    assert_eq!(sent(&report.unwrap()), [SendEnd::Received; 4]);
    assert_eq!(row(&waft, &id).await.outcome, TransferOutcome::Completed);
    let files = waft.page_files();
    assert_eq!(files.len(), 4);
    assert!(files.values().all(|f| *f == content));
}

/// A page hands its files over together, so half of them is none.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_cannot_save_tells_the_app_nothing_arrived() {
    let waft = Device::start("Alpha").await;
    everyone(&waft);
    waft.page_refuses();
    let app = node(None).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, b"one").unwrap();
    let answer = async {
        let offer = waft.asked().await;
        (waft.core.inner.transfers)
            .respond_into(&offer.id, ReceiveSink::Browser)
            .unwrap();
        offer.id
    };
    let link = nearby_link(&waft);
    let (report, id) = tokio::join!(push(&app, &link, &file, "d1"), answer);
    assert!(matches!(sent(&report)[..], [SendEnd::Failed(_)]));
    let row = row(&waft, &id).await;
    assert!(matches!(row.outcome, TransferOutcome::Failed { .. }));
}

/// An Android folder: each file is there for good once it closes.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_sends_into_a_picked_android_folder() {
    let waft = Device::start("Alpha").await;
    let access = AppAccess::Send {
        folder: Some("content://tree".into()),
    };
    let (_, link) = token_link(&waft, access, false).await;
    let app = node(None).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, b"one").unwrap();
    let report = push(&app, &link, &file, "d1").await;
    assert_eq!(sent(&report), [SendEnd::Saved]);
    // Another delivery of the same name keeps both.
    let report = push(&app, &link, &file, "d2").await;
    assert_eq!(sent(&report), [SendEnd::Saved]);
    assert_eq!(waft.downloaded("a.txt"), b"one");
    assert_eq!(waft.downloaded("a (2).txt"), b"one");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unconfirmed_send_to_an_app_is_settled_by_asking() {
    let waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Push(String::new()), None);
    let to = to_link(&app.link(Mode::Push, Some(&token)).await);
    let items = vec![waft.file("a.txt", b"one")];
    let id = waft.core.send(items, to.clone()).await.unwrap().transfer;
    let id = id.unwrap();
    row(&waft, &id).await;
    // As if the results had been lost on the way.
    let unknown = RecipientResult::from(Delivery::Unconfirmed);
    waft.core.inner.history.edit(&id, |row| {
        row.results.values_mut().for_each(|r| *r = unknown.clone());
    });
    // An app leaves out the files it can't speak for: that settles nothing.
    let offers = |files| {
        (waft.core.inner.history).edit(&id, |row| row.delivery.as_mut().unwrap().files = files);
    };
    offers(2);
    let check = waft.core.check_delivery(&id, &to[0]).await;
    assert_eq!(check, Ok(DeliveryCheck::Unknown));
    offers(1);
    let check = waft.core.check_delivery(&id, &to[0]).await;
    assert_eq!(check, Ok(DeliveryCheck::Settled));
    assert_eq!(result(&row(&waft, &id).await), Delivery::Delivered.into());
}

/// Contacts keep Waft's own protocol, and a blocked one can't come in by PeerDrop.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_contact_is_refused_over_peerdrop_too() {
    let mut a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    pair(&mut a, &b).await;
    let access = AppAccess::Send { folder: None };
    let (_, link) = token_link(&a, access, false).await;
    let to = to_link(&link);
    let sent = b.core.send(vec![b.file("a.txt", b"one")], to.clone()).await;
    let done = row(&b, &sent.unwrap().transfer.unwrap()).await;
    assert_eq!(result(&done), Delivery::Delivered.into());
    assert_eq!(a.downloaded("a.txt"), b"one");

    a.core.set_contact_blocked(&b.id(), true).unwrap();
    let sent = b.core.send(vec![b.file("b.txt", b"two")], to).await;
    let refused = row(&b, &sent.unwrap().transfer.unwrap()).await;
    assert_eq!(result(&refused), Delivery::Failed.into());
    assert_eq!(files_in(a.downloads_dir()).len(), 1);
}

/// What the app said of each item is what its record keeps.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_stops_partway_leaves_what_arrived() {
    let waft = Device::start("Alpha").await;
    let mut app = Receiver::start(false).await;
    let token = app.token(Grant::Push(String::new()), None);
    let link = app.link(Mode::Push, Some(&token)).await;
    let gone = waft.file("gone.txt", b"gone");
    let items = vec![waft.file("a.txt", b"one"), gone];
    app.host.answer.send_replace(None);
    let sent = waft.core.send(items, to_link(&link)).await.unwrap();
    waft.until(|_| !app.host.offers.lock().unwrap().is_empty())
        .await;
    // Moved after it was offered.
    std::fs::remove_file(waft.data_dir().join("gone.txt")).unwrap();
    app.host.answer.send_replace(Some(Ok(())));
    let row = row(&waft, &sent.transfer.unwrap()).await;
    let got = result(&row);
    assert_eq!(got.delivery, Delivery::Partial, "{got:?}");
    let items = got.items.unwrap();
    assert_eq!((items.delivered, items.failed, items.total), (1, 1, 2));
    let saved = app.report().await.items;
    let saved = saved.iter().filter(|i| i.result.status == Status::Saved);
    assert_eq!(saved.count(), 1);
    assert!(!row.retries.to.is_empty(), "it can be tried again");
}

/// Sends `items` as they are, so a name Waft's own side would clean goes out.
async fn send_items(app: &Node, link: &Link, items: Vec<Outgoing>) -> SendReport {
    let session = dial(app, link).await;
    let sending = session.send(items, link.token.as_ref(), SendOptions::default());
    sending.await.unwrap()
}

fn bytes(name: &str, content: &'static [u8]) -> Outgoing {
    from_reader(name, Box::pin(content)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_question_shows_the_names_files_are_saved_under() {
    let mut waft = Device::start("Alpha").await;
    everyone(&waft);
    let app = node(None).await;
    let mut disguised = bytes("a.txt", b"one");
    disguised.item.path = Some("photo\u{202e}gpj.exe".into());
    let link = nearby_link(&waft);
    // A text that takes a file's name must not stand in for that file.
    let items = vec![
        disguised,
        bytes("message.txt", b"two"),
        from_text("just words").unwrap(),
    ];
    let answer = async {
        let offer = waft.offered().await;
        waft.core.respond_to_offer(&offer.id, true).unwrap();
        offer
    };
    let (report, offer) = tokio::join!(send_items(&app, &link, items), answer);
    assert!(report.arrived(), "{report:?}");
    let shown = |item: &ItemSummary| !item.name.contains('\u{202e}') && item.text.is_none();
    assert!(offer.items.iter().all(shown), "{:?}", offer.items);
    let saved = files_in(waft.downloads_dir());
    assert!(saved.iter().all(|(name, _)| !name.contains('\u{202e}')));
    let names = offer.items.iter().map(|i| &i.name);
    for name in names {
        assert!(saved.iter().any(|(n, _)| n == name), "{name}: {saved:?}");
    }
}

/// A phone's folder can't say how full it is; the disk Waft is on can.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_phone_refuses_before_and_during_a_send() {
    let waft = Device::start("Alpha").await;
    let access = AppAccess::Send {
        folder: Some("content://tree".into()),
    };
    let (_, link) = token_link(&waft, access, false).await;
    let app = node(None).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, b"four").unwrap();
    let disk_has = |bytes| *waft.core.inner.transfers.free.lock().unwrap() = Some(bytes);
    disk_has(3);
    let report = push(&app, &link, &file, "d1").await;
    assert_eq!(report.declined, Some(DeclineReason::StorageFull));
    // Its length is only known once it is here.
    let report = send_items(&app, &link, vec![bytes("b.txt", b"four")]).await;
    assert_eq!(sent(&report), [SendEnd::Failed(FailReason::StorageFull)]);
    disk_has(1 << 30);
    let report = push(&app, &link, &file, "d1").await;
    assert_eq!(sent(&report), [SendEnd::Saved]);
    assert_eq!(
        waft.core.inner.held_room(),
        0,
        "what was promised is free again"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_fetches_a_share_with_an_empty_folder() {
    let mut waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Pull("share".into()), None);
    let link = app.link(Mode::Pull, Some(&token)).await;
    let folder = app.home().join("Photos");
    std::fs::create_dir_all(folder.join("empty")).unwrap();
    std::fs::write(folder.join("a.jpg"), b"one").unwrap();
    app.host.share.lock().unwrap().push(folder);
    let offer = Offer {
        ticket: link.expose(),
    };
    let id = waft.core.receive(offer, ReceiveSink::Browser).await;
    assert_eq!(
        waft.finished(&id.unwrap()).await,
        TransferOutcome::Completed
    );
    let files = waft.page_files();
    assert_eq!(files.into_values().collect::<Vec<_>>(), [b"one".to_vec()]);
}

/// On a link good for one use: the second go is the same delivery.
#[tokio::test(flavor = "multi_thread")]
async fn a_fetch_that_stopped_carries_on() {
    let mut waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Pull("share".into()), Some(1));
    let link = app.link(Mode::Pull, Some(&token)).await;
    let file = app.home().join("big.bin");
    let big = noise(80_000_000);
    std::fs::write(&file, &big).unwrap();
    app.host.share.lock().unwrap().push(file);
    let offer = || Offer {
        ticket: link.expose(),
    };
    let id = waft.core.receive(offer(), ReceiveSink::DownloadDir).await;
    let id = id.unwrap();
    let parts = waft.downloads_dir().to_path_buf();
    waft.until(|_| !app::partials(&parts).is_empty()).await;
    waft.core.cancel_transfer(&id).unwrap();
    assert_ne!(waft.finished(&id).await, TransferOutcome::Completed);
    let id = waft.core.receive(offer(), ReceiveSink::DownloadDir).await;
    assert_eq!(
        waft.finished(&id.unwrap()).await,
        TransferOutcome::Completed
    );
    assert_eq!(
        files_in(waft.downloads_dir()),
        [("big.bin".to_owned(), big)]
    );
}

/// An app that names v2 on the network is listed by its app's name and sent
/// to over v2.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_speaks_v2_is_listed_and_sent_to_over_v2() {
    let waft = Device::start("Alpha").await;
    let app = Receiver::start(true).await;
    everyone(&waft);
    let inner = &waft.core.inner;
    inner.discovered_app(addr(&app.node), Some("v=2 rev=1".into()));
    let id = app.node.id();
    let find = |core: &Core| core.nearby().into_iter().find(|d| d.id.contains(&id));
    waft.until(|core| find(core).is_some()).await;
    let found = find(&waft.core).unwrap();
    assert_eq!(
        (found.app, found.app_name.as_deref()),
        (NearbyApp::PeerDrop, Some("test"))
    );
    let to = vec![Recipient::Nearby {
        device_id: found.id,
    }];
    let sent = waft.core.send(vec![waft.file("a.txt", b"one")], to).await;
    let row = row(&waft, &sent.unwrap().transfer.unwrap()).await;
    assert_eq!(result(&row), Delivery::Delivered.into());
    assert_eq!(app.names(), ["a.txt"]);
    assert_eq!(app.host.offers.lock().unwrap()[0].conn.alpn(), v2::ALPN);
}

/// The `peerdrop` command sends a folder and a file over v2 with the link
/// Waft's App access gave it, until the token is revoked.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_sends_a_folder_over_v2_with_its_token() {
    let waft = Device::start("Alpha").await;
    let app = node(None).await;
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("scans");
    let trip = dir.path().join("Trip");
    std::fs::create_dir_all(trip.join("day 1")).unwrap();
    std::fs::write(trip.join("day 1/a.jpg"), b"aaa").unwrap();
    let file = dir.path().join("scan.pdf");
    std::fs::write(&file, b"one").unwrap();
    let access = AppAccess::Send {
        folder: Some(inbox.to_string_lossy().into_owned()),
    };
    let (token, link) = token_link(&waft, access, false).await;

    let report = push_v2(&app, &link, &[&trip, &file], "d1").await;
    assert!(report.arrived(), "{report:?}");
    let expected = [
        ("Trip/day 1/a.jpg".to_owned(), b"aaa".to_vec()),
        ("scan.pdf".to_owned(), b"one".to_vec()),
    ];
    assert_eq!(files_in(&inbox), expected);
    // The app hears that its files arrived before the row is written.
    waft.until(|core| !core.history().is_empty()).await;
    let row = waft.core.history().remove(0);
    assert_eq!(row.outcome, TransferOutcome::Completed);
    assert_eq!(row.direction, Direction::Receive);
    assert_eq!(waft.core.app_tokens().unwrap()[0].uses, 1);

    waft.core.revoke_app_token(&token.id).unwrap();
    let us = app::profile();
    let session = app.connect_v2(&link, app::SOON, Some(&us));
    let items = v2::from_paths(&[file]).unwrap().items;
    let options = SendOptions::default();
    let refused = session
        .await
        .unwrap()
        .send(items, link.token.as_ref(), options);
    let declined = match refused.await {
        Ok(report) => report.declined,
        Err(peerdrop::Error::Declined(reason)) => Some(reason),
        Err(e) => panic!("{e}"),
    };
    assert_eq!(declined, Some(DeclineReason::TokenInvalid));
    assert_eq!(files_in(&inbox).len(), 2);
}

/// The `peerdrop` command fetches a folder over v2 with Waft's pull token.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_fetches_over_v2_with_its_token() {
    let waft = Device::start("Alpha").await;
    let shared = waft.data_dir().join("Report");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(shared.join("a.txt"), b"one").unwrap();
    let access = AppAccess::Fetch {
        path: shared.to_string_lossy().into_owned(),
    };
    let (_, link) = token_link(&waft, access, false).await;
    let app = Receiver::start(false).await;
    let to = app.home().join("got");
    let token = link.token.as_ref();
    let state = &app.host.state;
    let fetched = fetch_v2(&app.node, &link, token, state, &to, FetchOptions::default());
    assert!(fetched.await.unwrap().arrived());
    assert_eq!(files_in(&to), [("Report/a.txt".into(), b"one".to_vec())]);
    waft.until(|core| !core.history().is_empty()).await;
    assert_eq!(waft.core.history()[0].direction, Direction::Send);
}

/// Waft opens an app's v2 pull link and takes its folder.
#[tokio::test(flavor = "multi_thread")]
async fn waft_fetches_from_an_app_over_v2() {
    let mut waft = Device::start("Alpha").await;
    let app = Receiver::start(false).await;
    let token = app.token(Grant::Pull("share".into()), None);
    let link = app.link(Mode::Pull, Some(&token)).await;
    let folder = app.home().join("Photos");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.jpg"), b"one").unwrap();
    app.host.share.lock().unwrap().push(folder);
    let offer = Offer {
        ticket: v2::link::expose(&link),
    };
    let id = waft.core.receive(offer, ReceiveSink::DownloadDir).await;
    assert_eq!(
        waft.finished(&id.unwrap()).await,
        TransferOutcome::Completed
    );
    let expected = [("Photos/a.jpg".to_owned(), b"one".to_vec())];
    assert_eq!(files_in(waft.downloads_dir()), expected);
}

/// Asks `waft` for its Waft profile over PeerDrop, as `app`, saying `said`
/// (`Hello`) or nothing (`Probe`).
async fn ask_waft_profile(
    app: &Receiver,
    waft: &Device,
    said: Option<&crate::waft_profile::Profile>,
) -> Option<crate::waft_profile::Profile> {
    use crate::waft_profile::{X_WAFT_PROFILE, body, profile};
    let there = waft.core.inner.node.endpoint.addr();
    let conn = app.node.endpoint().connect(there, v2::ALPN).await.unwrap();
    let opened = v2::Session::open_with(conn, app.node.id(), None, &[X_WAFT_PROFILE]);
    let session = opened.await.unwrap();
    assert!(session.negotiated().has(X_WAFT_PROFILE), "Waft lists it");
    let session = session.keep(app.host.clone()).unwrap();
    let answer = session.extension(X_WAFT_PROFILE, body(said)).await;
    answer.unwrap().and_then(profile)
}

/// What a stranger learns by asking for the Waft profile over PeerDrop.
#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_gets_the_waft_profile_only_when_visible_to_everyone() {
    let waft = Device::start("Alpha").await;
    *waft.platform.push.lock().unwrap() = Some("push-id-only-for-contacts".into());
    let app = Receiver::start(true).await;
    let mallory = crate::waft_profile::Profile {
        name: "Mallory".into(),
        ..waft.core.inner.profile()
    };
    for setting in [
        Discoverability::Everyone,
        Discoverability::ContactsOnly,
        Discoverability::Off,
    ] {
        waft.core.set_discoverability(setting).unwrap();
        for said in [None, Some(&mallory)] {
            match ask_waft_profile(&app, &waft, said).await {
                Some(seen) => {
                    assert_eq!(setting, Discoverability::Everyone);
                    assert_eq!(seen.name, "Alpha");
                    assert_eq!(seen.push, None, "only Contacts get the push ID");
                    assert_eq!(seen.photo, None, "only Contacts get the picture");
                }
                None => assert_ne!(setting, Discoverability::Everyone),
            }
        }
    }
    assert!(
        waft.core.contacts().is_empty(),
        "a stranger's Hello adds nobody"
    );
}

/// Two Contacts meet over PeerDrop: each gets the other's full profile, push
/// ID included, and the link that keeps them online is a PeerDrop session.
#[tokio::test(flavor = "multi_thread")]
async fn contacts_meet_over_peerdrop_with_the_full_profile() {
    let mut a = Device::start("Alpha").await;
    let b = Device::start("Bravo").await;
    *b.platform.push.lock().unwrap() = Some("bravos-push-id-0123".into());
    b.core
        .patch_settings(SettingsPatch {
            wake_by_push: Some(true),
            ..SettingsPatch::default()
        })
        .unwrap();
    pair(&mut a, &b).await;
    let b_id = b.id();
    a.until(|core| {
        let b = core.contacts().into_iter().find(|c| c.id == b_id);
        b.is_some_and(|b| b.online && b.push_id.as_deref() == Some("bravos-push-id-0123"))
    })
    .await;
    let peer = crate::net::parse_id(&b_id.0).unwrap();
    let presence = a.core.inner.contacts.live_links();
    assert!(
        matches!(presence.as_slice(), [p] if p.conn().remote_id() == peer),
        "the presence link is a PeerDrop session"
    );

    // A new name reaches the contact over that session.
    b.core
        .patch_settings(SettingsPatch {
            device_name: Some("Bravo's tablet".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
    a.until(|core| {
        core.contacts()
            .iter()
            .any(|c| c.own_name == "Bravo's tablet")
    })
    .await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A device that hides asks nobody who they are; once visible to everyone it
/// asks a PeerDrop app over PeerDrop, without naming itself, and lists it.
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_device_asks_no_stranger() {
    let waft = Device::start("Alpha").await; // contactsOnly
    let app = Receiver::start(true).await;
    let inner = &waft.core.inner;
    for off in [Discoverability::ContactsOnly, Discoverability::Off] {
        waft.core.set_discoverability(off).unwrap();
        assert!(!inner.clone().look_up(addr(&app.node)).await);
    }
    assert!(app.host.sessions.lock().unwrap().is_empty(), "nobody asked");

    everyone(&waft);
    assert!(inner.clone().look_up(addr(&app.node)).await);
    let sessions = app.host.sessions.lock().unwrap().clone();
    let named = sessions
        .iter()
        .any(|s| s.negotiated().theirs().device_name.is_some());
    assert!(
        !sessions.is_empty() && !named,
        "asked without naming itself"
    );
    let listed = waft.core.nearby();
    assert!(
        listed
            .iter()
            .any(|d| d.app == NearbyApp::PeerDrop && d.name == "receiver")
    );
}

/// Push IDs travel in `x-waft-profile` to Contacts only: turning Wake by push
/// off and back on updates them over the live PeerDrop session; a blocked
/// Contact gets nothing, and a paired non-Waft PeerDrop app (which doesn't
/// list `x-waft-profile`) never receives `x-waft-profile` or the push ID.
#[tokio::test(flavor = "multi_thread")]
async fn push_id_reaches_contacts_over_x_waft_profile_and_never_blocked_or_other_apps() {
    const PUSH: &str = "push-id-alpha-only-01";
    let mut a = Device::start("Alpha").await;
    *a.platform.push.lock().unwrap() = Some(PUSH.into());
    let b = Device::start("Bravo").await;
    pair(&mut a, &b).await;
    let (a_id, b_id) = (a.id(), b.id());
    b.until(|core| {
        core.contacts()
            .iter()
            .any(|c| c.id == a_id && c.online && c.push_id.as_deref() == Some(PUSH))
    })
    .await;

    // Toggling Wake by push off and back on updates Contacts over PeerDrop.
    a.core
        .patch_settings(SettingsPatch {
            wake_by_push: Some(false),
            ..SettingsPatch::default()
        })
        .unwrap();
    b.until(|core| {
        core.contacts()
            .iter()
            .any(|c| c.id == a_id && c.push_id.is_none())
    })
    .await;
    a.core
        .patch_settings(SettingsPatch {
            wake_by_push: Some(true),
            ..SettingsPatch::default()
        })
        .unwrap();
    b.until(|core| {
        core.contacts()
            .iter()
            .any(|c| c.id == a_id && c.push_id.as_deref() == Some(PUSH))
    })
    .await;

    // A blocked Contact asking `x-waft-profile` is refused (or cut off) and learns no push ID.
    a.core.set_contact_blocked(&b_id, true).unwrap();
    let probe_as_b = async {
        use crate::waft_profile::{X_WAFT_PROFILE, body, profile};
        let there = a.core.inner.node.endpoint.addr();
        let conn = b
            .core
            .inner
            .node
            .endpoint
            .connect(there, v2::ALPN)
            .await
            .ok()?;
        let opened = v2::Session::open_with(conn.clone(), b_id.0.clone(), None, &[X_WAFT_PROFILE]);
        let session = opened.await.ok()?;
        let host = crate::transfer::peerdrop_host(b.core.inner.clone(), conn);
        let session = session.keep(host).ok()?;
        session
            .extension(X_WAFT_PROFILE, body(None))
            .await
            .ok()
            .flatten()
            .and_then(profile)
    };
    assert_eq!(probe_as_b.await, None, "blocked Contact gets no profile");

    // A non-Waft PeerDrop app (even listed as a Contact) does not advertise
    // `x-waft-profile`, so Waft never sends `x-waft-profile` or its push ID.
    let app = Receiver::start(true).await;
    app.host
        .keeps
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let app_id = app.node.id();
    let contact = Contact::new(ContactId(app_id), "OtherApp", DeviceKind::Computer);
    a.core.inner.contacts.upsert(contact).unwrap();
    assert!(
        a.core
            .inner
            .waft_session(addr(&app.node), true)
            .await
            .unwrap()
            .is_none(),
        "non-Waft app has no x-waft-profile session"
    );
    assert!(
        app.host.extensions.lock().unwrap().is_empty(),
        "no extension (and no push ID) was sent to the other app"
    );
    // And a standard PeerDrop probe while visible to everyone carries no push ID.
    everyone(&a);
    let there = a.core.inner.node.endpoint.addr();
    let probe_conn = app.node.endpoint().connect(there, v2::ALPN).await.unwrap();
    let probed = v2::probe(&probe_conn).await.unwrap().unwrap();
    assert_eq!(probed.profile.app, "Waft");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A non-Waft PeerDrop app that implements open `x-hold` (and does not list
/// `x-waft-profile`) never receives the recipient's push ID in `x-hold`.
#[tokio::test(flavor = "multi_thread")]
async fn push_id_never_reaches_a_non_waft_x_hold_app() {
    use crate::holding::x_hold::X_HOLD;
    use peerdrop::Host;
    use std::sync::{Arc, Mutex};

    struct HoldOnlyHost {
        state: Arc<peerdrop::state::State>,
        received: Mutex<Vec<(String, serde_json::Map<String, serde_json::Value>)>>,
    }

    impl Host for HoldOnlyHost {
        fn state(&self) -> &Arc<peerdrop::state::State> {
            &self.state
        }
        fn profile(&self, _: &str, _: bool) -> Option<peerdrop::wire::Profile> {
            None
        }
        fn experiments(&self) -> Vec<String> {
            vec![X_HOLD.into()]
        }
        fn extension(
            &self,
            _: &str,
            kind: &str,
            body: serde_json::Map<String, serde_json::Value>,
        ) -> n0_future::boxed::BoxFuture<Option<serde_json::Map<String, serde_json::Value>>>
        {
            self.received.lock().unwrap().push((kind.to_owned(), body));
            // Refuse the hold after recording what the sender sent.
            Box::pin(async { None })
        }
        fn incoming(
            &self,
            _: peerdrop::Incoming,
        ) -> n0_future::boxed::BoxFuture<Result<peerdrop::Accepted, DeclineReason>> {
            Box::pin(async { Err(DeclineReason::Unauthorized) })
        }
        fn received(&self, _: peerdrop::ReceiveReport) {}
    }

    let state = Arc::new(peerdrop::state::State::new(
        peerdrop::state::Memory::default(),
    ));
    let host = Arc::new(HoldOnlyHost {
        state,
        received: Mutex::default(),
    });
    let node = Node::start(peerdrop::NodeOptions::default()).await.unwrap();
    let serve_node = node.clone();
    let serve_host = host.clone();
    let task = tokio::spawn(async move {
        let _ = serve_node.serve(serve_host).await;
    });

    let sender = Device::start("Alpha").await;
    let lookup = ::iroh::address_lookup::MemoryLookup::new();
    lookup.add_endpoint_info(node.endpoint().addr());
    sender
        .core
        .inner
        .node
        .endpoint
        .address_lookup()
        .unwrap()
        .add(lookup);
    let recipient = ::iroh::SecretKey::generate().public();
    let plain = sender
        .core
        .inner
        .import(&[sender.file("secret.txt", b"sealed")])
        .await
        .unwrap();
    let sealed = sender
        .core
        .inner
        .seal_content(&plain, &[recipient])
        .await
        .unwrap();
    let holder_id: ::iroh::EndpointId = node.id().parse().unwrap();
    let ask = crate::transfer::HoldAsk {
        push: Some("push-id-secret-012345".into()),
        ..crate::transfer::HoldAsk::default()
    };
    let answer = sender
        .core
        .inner
        .hand_off(holder_id, &sealed, recipient, ask, |_| {})
        .await
        .unwrap();
    assert_eq!(answer, crate::transfer::HandOff::Refused);

    let seen = host.received.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, X_HOLD);
    assert!(
        seen[0].1.get("push").is_none(),
        "a non-Waft x-hold peer never receives push: {:?}",
        seen[0].1
    );

    sender.core.shutdown().await;
    task.abort();
    node.close().await;
}
