//! Link shares and Request links.

use super::*;

/// Clearing a pending offer must not turn a browser download into a confirmed save.
#[tokio::test(flavor = "multi_thread")]
async fn clearing_history_keeps_a_browser_download_received_on_the_live_send() {
    let (mut sender, mut browser) = paired_as(DeviceKind::Browser).await;
    let to = Recipient::Contact { id: browser.id() };
    let files = vec![
        sender.file("one.txt", b"one"),
        sender.file("two.txt", b"two"),
    ];
    let sent = sender.core.send_one(files, to.clone()).await.unwrap();
    let offer = browser.offered().await;
    sender.core.clear_history().unwrap();
    browser
        .core
        .inner
        .transfers
        .respond_into(&offer.id, ReceiveSink::Browser)
        .unwrap();
    assert_eq!(
        browser.finished(&offer.id).await,
        TransferOutcome::Completed
    );
    assert_eq!(sender.finished(&sent).await, TransferOutcome::Completed);
    assert!(row_of(&browser.core, &offer.id).saved_to.is_none());
    assert_eq!(
        got_of(&browser.core, &offer.id, &sender.id()),
        Delivery::Received
    );
    assert!(sender.core.history().is_empty());
    let live = sender
        .core
        .transfers()
        .into_iter()
        .find(|t| t.id == sent)
        .unwrap();
    assert_eq!(
        live.results[&crate::transfer::recipient_key(&to)].delivery,
        Delivery::Received
    );
    sender.core.shutdown().await;
    browser.core.shutdown().await;
}

/// A browser that only asked for a download never reads as a confirmed save,
/// on either device, and a refused write is no arrival at all (#586).
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_download_is_received_not_saved() {
    let (mut a, mut b) = paired_as(DeviceKind::Browser).await;
    let to_b = Recipient::Contact { id: b.id() };
    let rounds = [
        (None, false, Delivery::Received, Delivery::Received),
        // Saved into the page's folder: only the browser itself knows yet.
        (
            Some("Photos"),
            false,
            Delivery::Delivered,
            Delivery::Received,
        ),
        (None, true, Delivery::Failed, Delivery::Failed),
    ];
    for (n, (folder, refuses, here, there)) in rounds.into_iter().enumerate() {
        {
            let mut sunk = b.platform.sunk.lock().unwrap();
            sunk.folder = folder.map(Into::into);
            sunk.refuses = refuses;
        }
        // Two files: nothing but the sink can say where they went.
        let files = ["x", "y"].map(|f| a.file(&format!("{f}{n}.txt"), f.as_bytes()));
        let sent = (a.core.send(files.to_vec(), vec![to_b.clone()]).await)
            .unwrap()
            .transfer
            .unwrap();
        let offer = b.offered().await;
        (b.core.inner.transfers)
            .respond_into(&offer.id, ReceiveSink::Browser)
            .unwrap();
        b.finished(&offer.id).await;
        a.finished(&sent).await;

        assert_eq!(got_of(&b.core, &offer.id, &a.id()), here, "round {n}");
        assert_eq!(row_of(&b.core, &offer.id).saved_to.as_deref(), folder);
        assert_eq!(got_of(&a.core, &sent, &b.id()), there, "round {n}");
    }
    for device in [a, b] {
        device.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_link_takes_a_strangers_files_until_it_expires_or_stops() {
    let mut a = Device::start("Alpha").await;
    let mut stranger = Device::start("Stranger").await;
    // Even hidden from Nearby: the link is the permission.
    a.core.set_discoverability(Discoverability::Off).unwrap();
    let link = a.core.create_request_link().await.unwrap();
    // Shown again until it expires.
    assert_eq!(a.core.request_link(), Some(link.clone()));
    let to = Recipient::Request {
        link: link.url.clone(),
    };

    // Taken without asking, and History names who sent it.
    let sent = stranger
        .core
        .send_one(vec![stranger.file("footage.mov", b"raw footage")], to)
        .await
        .unwrap();
    assert_eq!(stranger.finished(&sent).await, TransferOutcome::Completed);
    // The sender can finish before the receiver records its History row.
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("footage.mov"), b"raw footage");
    let row = a.core.history().into_iter().next().unwrap();
    assert_eq!(row.peer_name.as_deref(), Some("Stranger"));
    // The sender's History names the asker from the link.
    let mine = stranger.core.history().into_iter().next().unwrap();
    assert_eq!(mine.peer_name.as_deref(), Some("Alpha"));

    // A made-up token is refused, and the sender hears the link is dead.
    // Everything before the token: the prefix and the device.
    let device = link.url.rsplitn(3, '.').nth(2).unwrap();
    let forged = Recipient::Request {
        link: format!("{device}.{}", peerdrop::token::Secret::generate().expose()),
    };
    let sent = stranger
        .core
        .send_one(vec![stranger.file("spam.txt", b"spam")], forged)
        .await
        .unwrap();
    assert_eq!(
        stranger.finished(&sent).await,
        TransferOutcome::Failed {
            error: CoreError::LinkExpired
        }
    );

    // So is the real one once it expires.
    *crate::platform::lock(&a.core.inner.transfers.link_lifetime) = Duration::ZERO;
    let expired = a.core.create_request_link().await.unwrap();
    let sent = stranger
        .core
        .send_one(
            vec![stranger.file("late.txt", b"late")],
            Recipient::Request { link: expired.url },
        )
        .await
        .unwrap();
    assert_eq!(
        stranger.finished(&sent).await,
        TransferOutcome::Failed {
            error: CoreError::LinkExpired
        }
    );
    assert_eq!(a.core.history().len(), 1);
    // The dead link isn't shown again; the first one still works.
    assert_eq!(a.core.request_link(), Some(link.clone()));
    assert!(a.core.contacts().is_empty());

    // Until it's stopped by hand.
    a.core.stop_request_link();
    assert_eq!(a.core.request_link(), None);
    let sent = stranger
        .core
        .send_one(
            vec![stranger.file("after.txt", b"after")],
            Recipient::Request { link: link.url },
        )
        .await
        .unwrap();
    assert_eq!(
        stranger.finished(&sent).await,
        TransferOutcome::Failed {
            error: CoreError::LinkExpired
        }
    );
    assert_eq!(a.core.history().len(), 1);

    a.core.shutdown().await;
    stranger.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_share_works_when_the_relay_never_comes_online() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let mut pic = b.file("pic.jpg", b"jpeg bytes");
    let ItemSource::Path { path } = &mut pic.source else {
        unreachable!()
    };
    *path = format!("fd:{path}");
    let sent = b.core.send_one(vec![pic], Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("pic.jpg"), b"jpeg bytes");
    let row = &a.core.history()[0];
    assert_eq!(row.items[0].name, "pic.jpg");
    assert_eq!(row.items[0].size, 10);

    b.core.cancel_transfer(&sent).unwrap();
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// The same collection can be pasted as a bare sendme-style ticket or
/// opened through a Waft link. Neither proves a save to the sender.
#[tokio::test(flavor = "multi_thread")]
async fn a_bare_ticket_download_keeps_the_share_usable() {
    let mut sender = Device::start("Sender").await;
    let mut first = Device::start("First").await;
    let mut second = Device::start("Second").await;
    let file = sender.file("shared.txt", b"collection");
    let (sent, url) = sender.share(file).await;
    let raw = url.rsplit_once('#').unwrap().1.to_owned();
    for (device, ticket) in [(&mut first, raw), (&mut second, url)] {
        let got = device
            .core
            .receive(Offer { ticket }, ReceiveSink::DownloadDir)
            .await
            .unwrap();
        assert_eq!(device.finished(&got).await, TransferOutcome::Completed);
        assert_eq!(device.downloaded("shared.txt"), b"collection");
    }
    sender
        .until(|core| link_result(core, &sent) == Some(Delivery::Served))
        .await;
    sender.core.cancel_transfer(&sent).unwrap();
    assert_eq!(sender.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(
        row_of(&sender.core, &sent).results["link"].delivery,
        Delivery::Served
    );
    for device in [first, second, sender] {
        device.core.shutdown().await;
    }
}

/// What the sender's screen knows of its one link share.
fn link_result(core: &Core, id: &TransferId) -> Option<Delivery> {
    let shown = core.transfers().into_iter().find(|t| t.id == *id)?;
    Some(shown.results["link"].delivery)
}

// Issue #585: a link reports no progress, so only the served request says it
// was downloaded, while the link goes on working.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_says_served_on_the_first_download_and_stays_usable() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let mut c = Device::start("Charlie").await;
    let file = b.file("empty.txt", b"");
    let (sent, url) = b.share(file).await;

    // Looking at what the link holds downloads nothing.
    let ticket = crate::transfer::parse_link(&url).unwrap();
    let endpoint = net::ephemeral_endpoint().await.unwrap();
    let conn = endpoint
        .connect(ticket.addr().clone(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let ai = &a.core.inner;
    let _listing = ai
        .fetch_files(ai.node.blobs.inbox(), &conn, ticket.hash())
        .await
        .unwrap();
    endpoint.close().await;
    assert_eq!(link_result(&b.core, &sent), Some(Delivery::Pending));

    for device in [&mut a, &mut c] {
        let offer = Offer {
            ticket: url.clone(),
        };
        let got = (device.core)
            .receive(offer, ReceiveSink::DownloadDir)
            .await
            .unwrap();
        assert_eq!(device.finished(&got).await, TransferOutcome::Completed);
        b.until(|core| link_result(core, &sent) == Some(Delivery::Served))
            .await;
        let shown = b.core.transfers().into_iter().find(|t| t.id == sent);
        assert_eq!(shown.unwrap().outcome, None, "the link still works");
    }

    b.core.cancel_transfer(&sent).unwrap();
    let mut seen = Vec::new();
    let ended = b.wait(|e| match e {
        CoreEvent::Transfers(all) => {
            let shown = all.iter().find(|t| t.id == sent)?;
            seen.push(shown.results["link"].delivery);
            shown.outcome.clone()
        }
        _ => None,
    });
    assert_eq!(ended.await, TransferOutcome::Completed);
    seen.dedup();
    assert_eq!(
        seen,
        [Delivery::Pending, Delivery::Served],
        "the second download took nothing back"
    );
    assert_eq!(link_result(&b.core, &sent), Some(Delivery::Served));
    let row = &b.core.history()[0];
    assert_eq!(row.results["link"].delivery, Delivery::Served);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_share_stops_serving_when_it_expires() {
    let mut b = Device::start("Bravo").await;
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(1);
    let before = crate::history::now_ms();
    let sent = b
        .core
        .send_one(vec![b.file("a.txt", b"hi")], Recipient::Link)
        .await
        .unwrap();
    let expires_at_ms = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { expires_at_ms, .. },
                ..
            }) => Some(*expires_at_ms),
            _ => None,
        })
        .await;
    assert!(expires_at_ms >= before + 1000);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Expired);
    let row = &b.core.history()[0];
    assert_eq!(row.outcome, TransferOutcome::Expired);
    assert_eq!(row.results["link"].delivery, Delivery::Expired);
    b.core.shutdown().await;
}

// Issue #187: ending a link used to shut down the store every send serves from.
#[tokio::test(flavor = "multi_thread")]
async fn sends_still_work_after_a_link_share_ends() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(1);
    let first = b
        .core
        .send_one(vec![b.file("a.txt", b"hi")], Recipient::Link)
        .await
        .unwrap();
    assert_eq!(b.finished(&first).await, TransferOutcome::Expired);
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(30);
    let second = b
        .core
        .send_one(vec![b.file("b.txt", b"again")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == second => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_downloaded_link_share_completes_when_it_expires() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(5);
    let sent = b
        .core
        .send_one(vec![b.file("a.txt", b"hi")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_opens_its_share_and_nothing_else() {
    let mut b = Device::start("Bravo").await;
    let other = b
        .core
        .inner
        .node
        .blobs
        .serving()
        .add_bytes(b"another transfer".to_vec())
        .temp_tag()
        .await
        .unwrap();
    let sent = b
        .core
        .send_one(vec![b.file("shared.txt", b"shared")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let ticket: iroh_blobs::ticket::BlobTicket = url.rsplit_once('#').unwrap().1.parse().unwrap();

    let holder = raw_endpoint(vec![]).await;
    let conn = holder
        .connect(ticket.addr().clone(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let mine = iroh_blobs::store::mem::MemStore::new();
    let fetch =
        |content: iroh_blobs::HashAndFormat| mine.remote().fetch(conn.clone(), content).complete();
    assert!(
        fetch(iroh_blobs::HashAndFormat::raw(other.hash()))
            .await
            .is_err(),
        "another hash in the sender's store stays closed"
    );
    fetch(iroh_blobs::HashAndFormat::hash_seq(ticket.hash()))
        .await
        .expect("the share opens");
    assert!(
        mine.blobs()
            .has(iroh_blobs::Hash::new(b"shared"))
            .await
            .unwrap(),
        "the shared file comes with it"
    );
    // The first answer: an observe that is let in would never end.
    let mut observed = Box::pin(mine.remote().observe(
        conn.clone(),
        iroh_blobs::protocol::ObserveRequest::new(other.hash()),
    ));
    let first = n0_future::StreamExt::next(&mut observed).await;
    assert!(
        matches!(first, Some(Err(_))),
        "observe is refused: {first:?}"
    );
    // Refused even for the shared hash: a link only takes plain `get`.
    let many = [ticket.hash()].into_iter().collect();
    assert!(
        mine.remote()
            .execute_get_many(conn.clone(), many)
            .complete()
            .await
            .is_err(),
        "get_many is refused"
    );
    // Bigger than a QUIC stream window, so a refusal reaches the pusher.
    let pushed = mine.add_bytes(vec![7; 8 << 20]).temp_tag().await.unwrap();
    let push = iroh_blobs::protocol::PushRequest::new(
        pushed.hash(),
        iroh_blobs::protocol::GetRequest::blob(pushed.hash()).ranges,
    );
    assert!(
        mine.remote()
            .execute_push(conn.clone(), push)
            .complete()
            .await
            .is_err(),
        "push is refused"
    );
    assert!(
        !b.core
            .inner
            .node
            .blobs
            .serving()
            .blobs()
            .has(pushed.hash())
            .await
            .unwrap(),
        "nothing lands in the sender's store"
    );

    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;
    holder.close().await;
    b.core.shutdown().await;
}

/// Not a check: CI's iOS job runs it beside the Simulator, which shares the
/// Mac's network, to send the app a real file (docs/ios.md). It writes a
/// `waft://receive#` link to `$WAFT_CI_LINK` and serves it for ten minutes.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "CI's iOS job runs it"]
async fn ci_serves_a_link_to_the_simulator() {
    let Ok(out) = std::env::var("WAFT_CI_LINK") else {
        return;
    };
    let mut mac = Device::start("CI Mac").await;
    // Several seconds at the Simulator's 2 to 6 MB/s: it starts in the
    // foreground and ends within iOS's ~30 s of background time.
    let file = mac.file("waft-ci.bin", &vec![7; 40 << 20]);
    mac.core
        .send_one(vec![file], Recipient::Link)
        .await
        .unwrap();
    let url = mac
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let (_, ticket) = url.rsplit_once("receive#").unwrap();
    std::fs::write(out, format!("waft://receive#{ticket}")).unwrap();
    pause(Duration::from_secs(600)).await;
}

/// A link whose listing was read but whose files never were isn't served:
/// it expires (#411).
#[tokio::test(flavor = "multi_thread")]
async fn a_link_only_listed_still_expires() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    *crate::platform::lock(&b.core.inner.transfers.link_lifetime) =
        std::time::Duration::from_secs(3);
    let big = b.big_file("big.bin", 2);
    let sent = b.core.send_one(vec![big], Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let ticket = crate::transfer::parse_link(&url).unwrap();
    let endpoint = net::ephemeral_endpoint().await.unwrap();
    let conn = endpoint
        .connect(ticket.addr().clone(), iroh_blobs::ALPN)
        .await
        .unwrap();
    let ai = &a.core.inner;
    let (files, _listing) = ai
        .fetch_files(ai.node.blobs.inbox(), &conn, ticket.hash())
        .await
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Expired);
    endpoint.close().await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}
