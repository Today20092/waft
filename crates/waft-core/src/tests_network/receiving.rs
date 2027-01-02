//! Receiving: the Receive target, conflicts, names, kept parts and disk room.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_at_the_conflict_question_drops_the_partial_download() {
    let (mut a, mut b) = paired().await;
    std::fs::write(a.platform.downloads.path().join("note.txt"), b"old").unwrap();
    // The question and the transfer both wake on cancel, so one try can pass
    // by luck.
    let sent = b
        .core
        .send_one(vec![b.file("note.txt", b"new")], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == sent => Some(url.clone()),
            _ => None,
        })
        .await;
    for _ in 0..8 {
        let got = a
            .core
            .receive(
                Offer {
                    ticket: url.clone(),
                },
                ReceiveSink::DownloadDir,
            )
            .await
            .unwrap();
        a.conflict().await;
        a.core.cancel_transfer(&got).unwrap();
        assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
        assert_eq!(a.core.inner.node.blobs.partials().await, vec![]);
    }
    assert_eq!(a.downloaded("note.txt"), b"old");
    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Every file under `dir` at least `size` bytes long.
fn files_of_size(dir: &std::path::Path, size: u64) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files_of_size(&path, size));
        } else if entry.metadata().unwrap().len() >= size {
            out.push(path);
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_received_file_is_moved_out_of_the_store_not_copied() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // Past the 16 KiB the store keeps inline, so it gets a data file.
    let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let sent = b.file("big.bin", &body);
    b.core.send_one(vec![sent], Recipient::Link).await.unwrap();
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
    assert_eq!(a.downloaded("big.bin"), body);
    assert_eq!(
        files_of_size(a.platform.data.path(), 200_000),
        Vec::<PathBuf>::new()
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_file_received_again_after_moving_the_first_copy_arrives_whole() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let (_, url) = b.share(b.file("big.bin", &body)).await;
    let got = a
        .core
        .receive(
            Offer {
                ticket: url.clone(),
            },
            ReceiveSink::DownloadDir,
        )
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    // The user moves the saved file away (or edits it) before the same file comes again.
    let saved = a.platform.downloads.path().join("big.bin");
    std::fs::rename(&saved, a.platform.data.path().join("moved.bin")).unwrap();

    let again = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("big.bin"), body);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_receives_into_one_folder_never_pick_the_same_name() {
    let a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    std::fs::write(a.downloads_dir().join("photo.jpg"), "old").unwrap();
    let mut got = Vec::new();
    for body in ["one", "two"] {
        let mut item = b.file(&format!("{body}.jpg"), body.as_bytes());
        item.name = "photo.jpg".into();
        let (_, url) = b.share(item).await;
        let ticket = Offer { ticket: url };
        got.push(
            a.core
                .receive(ticket, ReceiveSink::DownloadDir)
                .await
                .unwrap(),
        );
    }
    // Both find "photo.jpg" taken and ask at once; keep both, answered back
    // to back, so both choose names at once.
    a.until(|c| c.questions().conflicts.len() == 2).await;
    for id in &got {
        a.core.resolve_conflict(id, false).unwrap();
    }
    for id in &got {
        a.until(|c| {
            c.history()
                .iter()
                .any(|h| &h.id == id && h.outcome == TransferOutcome::Completed)
        })
        .await;
    }
    let mut saved = [a.downloaded("photo (1).jpg"), a.downloaded("photo (2).jpg")];
    saved.sort();
    assert_eq!(saved, [b"one".to_vec(), b"two".to_vec()]);
    assert_eq!(a.downloaded("photo.jpg"), b"old");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_receive_into_a_folder_saves_while_another_waits_on_its_question() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    std::fs::write(a.downloads_dir().join("photo.jpg"), "old").unwrap();
    let (_, url) = b.share(b.file("photo.jpg", b"new")).await;
    let asking = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.conflict().await.transfer, asking);

    // Same folder, question still open: this one saves anyway.
    let (_, url) = b.share(b.file("other.txt", b"meanwhile")).await;
    let other = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&other).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("other.txt"), b"meanwhile");
    assert_eq!(a.core.questions().conflicts.len(), 1);

    a.core.resolve_conflict(&asking, false).unwrap();
    assert_eq!(a.finished(&asking).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("photo (1).jpg"), b"new");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_receive_streams_each_file_into_the_sink() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // Bigger than a few chunks, and not one repeated block.
    let big: Vec<u8> = (0..3_000_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    a.platform
        .sunk
        .lock()
        .unwrap()
        .taken
        .push("note.txt".into());
    let items = vec![b.file("big.bin", &big), b.file("note.txt", b"hello")];
    let (sent, url) = {
        let sent = b.core.send_one(items, Recipient::Link).await.unwrap();
        let url = b
            .wait(|e| match e {
                CoreEvent::Transfer(TransferEvent {
                    change: TransferChange::LinkReady { url, .. },
                    ..
                }) => Some(url.clone()),
                _ => None,
            })
            .await;
        (sent, url)
    };
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::Browser)
        .await
        .unwrap();
    // `note.txt` is already there: keep both.
    a.conflict().await;
    a.core.resolve_conflict(&got, false).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);

    // The file went through, not into the blob store (in the browser, that's memory).
    let held = a
        .core
        .inner
        .node
        .blobs
        .serving()
        .blobs()
        .has(iroh_blobs::Hash::new(&big))
        .await
        .unwrap();
    assert!(!held, "the receiver kept the whole file");
    {
        let sunk = a.platform.sunk.lock().unwrap();
        assert_eq!(sunk.files["big.bin"], big);
        assert_eq!(sunk.files["note (1).txt"], b"hello");
        assert!(sunk.finished && !sunk.aborted);
        assert!(
            sunk.biggest_chunk <= 1 << 20,
            "pieces stay small, got {}",
            sunk.biggest_chunk
        );
    }

    b.core.cancel_transfer(&sent).unwrap();
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn items_with_one_name_are_numbered_not_overwritten() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let mem = |name: &str, text: &str| SendItem {
        name: name.into(),
        size: text.len() as u64,
        files: None,
        source: ItemSource::Path {
            path: format!("mem:{text}"),
        },
    };
    let items = vec![
        mem("a.txt", "one"),
        mem("a.txt", "two"),
        mem("Trip/b.txt", "three"),
        mem("Trip/b.txt", "four"),
    ];
    let sent = b.core.send_one(items, Recipient::Link).await.unwrap();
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
    assert_eq!(a.downloaded("a.txt"), b"one");
    assert_eq!(a.downloaded("a (2).txt"), b"two");
    assert_eq!(a.downloaded("Trip/b.txt"), b"three");
    assert_eq!(a.downloaded("Trip/b (2).txt"), b"four");

    b.core.cancel_transfer(&sent).unwrap();
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_receive_into_a_picked_android_folder_reports_the_file_when_it_is_one() {
    let mut a = Device::start("Alpha").await;
    let folder = "content://tree/Pictures";
    for (names, saved_to) in [
        (vec!["one.jpg"], "content://saved/one.jpg"),
        (vec!["x.jpg", "y.jpg"], folder),
    ] {
        // A fresh sender each round (a second send from one test device fails in its store).
        let mut b = Device::start("Bravo").await;
        let items = names.iter().map(|n| b.file(n, b"pic")).collect();
        let (sent, url) = {
            let sent = b.core.send_one(items, Recipient::Link).await.unwrap();
            let url = b
                .wait(|e| match e {
                    CoreEvent::Transfer(TransferEvent {
                        change: TransferChange::LinkReady { url, .. },
                        ..
                    }) => Some(url.clone()),
                    _ => None,
                })
                .await;
            (sent, url)
        };
        let sink = ReceiveSink::Directory {
            path: folder.into(),
        };
        let got = a.core.receive(Offer { ticket: url }, sink).await.unwrap();
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        let row = a.core.history().into_iter().find(|r| r.id == got).unwrap();
        assert_eq!(row.saved_to.as_deref(), Some(saved_to));
        for n in &names {
            assert_eq!(a.downloaded(n), b"pic");
            let part = a.platform.downloads.path().join(format!("{n}.part"));
            assert!(!part.exists());
        }
        b.core.cancel_transfer(&sent).unwrap();
        b.finished(&sent).await;
        b.core.shutdown().await;
    }
    a.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_saved_through_a_link_in_the_download_folder() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let outside = tempfile::tempdir().unwrap();
    link_dir(outside.path(), &a.platform.downloads.path().join("docs"));

    let folder = b.platform.data.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), b"a").unwrap();
    let item = SendItem {
        name: "docs".into(),
        size: 1,
        files: None,
        source: ItemSource::Path {
            path: folder.to_string_lossy().into_owned(),
        },
    };
    let (sent, url) = b.share(item).await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let outcome = a.finished(&got).await;
    assert!(
        matches!(&outcome, TransferOutcome::Failed { error } if error.to_string().contains("through a link")),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);

    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn folder_files_whose_names_clean_alike_both_arrive() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let folder = b.platform.data.path().join("docs");
    std::fs::create_dir(&folder).unwrap();
    // A zero-width space is cleaned to "_", so both are "a_.txt" when sent.
    std::fs::write(folder.join("a\u{200B}.txt"), b"hidden").unwrap();
    std::fs::write(folder.join("a_.txt"), b"plain").unwrap();
    let item = SendItem {
        name: "docs".into(),
        size: 11,
        files: None,
        source: ItemSource::Path {
            path: folder.to_string_lossy().into_owned(),
        },
    };
    let (sent, url) = b.share(item).await;
    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    let mut both = [a.downloaded("docs/a_.txt"), a.downloaded("docs/a_ (2).txt")];
    both.sort();
    assert_eq!(both, [b"hidden".to_vec(), b"plain".to_vec()]);

    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Who presses Cancel in the tests below: the sender, or the receiver.
const SIDES: [bool; 2] = [true, false];

/// Sends `items` from `b` into `a`'s picked folder: the send and the receive.
async fn send_to_tree(
    a: &mut Device,
    b: &Device,
    items: Vec<SendItem>,
) -> (TransferId, TransferId) {
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(items, to).await.unwrap();
    (sent, a.incoming().await)
}

/// Holds `a`'s next file once it is in its folder, before its close returns:
/// resolves when it is there, and lets it go on with the sender returned.
fn hold_close(
    a: &Device,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (reached, there) = tokio::sync::oneshot::channel();
    let (go, wait) = tokio::sync::oneshot::channel();
    *a.platform.closing.lock().unwrap() = Some((reached, wait));
    (there, go)
}

/// A cancel that comes while the last file is being put in place is too late:
/// both sides say the send arrived, whoever pressed it (#587).
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_save_wins_over_a_cancel() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    for by_sender in SIDES {
        let (there, go) = hold_close(&a);
        let name = format!("late-{by_sender}.txt");
        let items = vec![b.file(&name, b"saved")];
        let (sent, got) = send_to_tree(&mut a, &b, items).await;
        there.await.unwrap();
        if by_sender {
            b.core.cancel_transfer(&sent).unwrap();
            b.until(|core| {
                core.transfers()
                    .iter()
                    .any(|t| t.id == sent && t.cancelling)
            })
            .await;
        } else {
            a.core.cancel_transfer(&got).unwrap();
            a.until(|core| core.transfers().iter().any(|t| t.id == got && t.cancelling))
                .await;
        }
        go.send(()).unwrap();
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
        assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Delivered);
        assert_eq!(a.downloaded(&name), b"saved");
    }
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A cancel between two files keeps the one saved and stops the other, and
/// both sides say so (#587).
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_keeps_the_files_already_saved() {
    let (mut a, mut b) = paired().await;
    save_to_tree(&a, "content://tree/Waft");
    for by_sender in SIDES {
        let name = |n: &str| format!("{n}-{by_sender}.bin");
        let (one, two) = (b.big_file(&name("one"), 1), b.big_file(&name("two"), 8));
        let to = Recipient::Contact { id: a.id() };
        let sent = b.core.send_one(vec![one, two.clone()], to).await.unwrap();
        let got = a.offered().await.id;
        // Both files come at once and the folder takes one at a time, so the
        // second is sent only once the first is saved (#677).
        let let_go = stall_source(&b, &two, 2 * M);
        a.core.respond_to_offer(&got, true).unwrap();
        a.until(|_| a.platform.downloads.path().join(name("one")).exists())
            .await;
        let_go.send(()).unwrap();
        a.until(|_| part_len(&a, &name("two")) >= Some(M)).await;
        if by_sender {
            b.core.cancel_transfer(&sent).unwrap();
        } else {
            a.core.cancel_transfer(&got).unwrap();
        }
        assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
        assert_eq!(b.finished(&sent).await, TransferOutcome::Cancelled);
        for (device, id) in [(&a, &got), (&b, &sent)] {
            let result = row_of(&device.core, id).results.into_values().next();
            let result = result.unwrap();
            let items = result.items.unwrap();
            assert_eq!(result.delivery, Delivery::Partial);
            assert_eq!((items.total, items.delivered), (2, 1));
            assert_eq!((items.cancelled, items.failed), (1, 0));
        }
        assert!(a.platform.downloads.path().join(name("one")).exists());
        assert!(!a.platform.downloads.path().join(name("two")).exists());
        assert!(part_len(&a, &name("two")).is_none(), "part kept");
    }
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A cut-off link download keeps what arrived, and receiving the link again
/// carries on from there instead of starting over.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_download_resumes_when_sent_again() {
    let (mut a, mut b) = paired().await;
    let item = b.big_file("resume.bin", 128);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == sent => Some(url.clone()),
            _ => None,
        })
        .await;
    // Cut once the first bytes arrive: on a fast loopback the whole file
    // could arrive before a block from b lands (#476).
    (a.core.inner.cut_download).store(true, std::sync::atomic::Ordering::SeqCst);
    let got = a
        .core
        .receive(
            Offer {
                ticket: url.clone(),
            },
            ReceiveSink::DownloadDir,
        )
        .await
        .unwrap();
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);

    let kept = a.core.inner.node.blobs.partials().await;
    assert_eq!(kept.len(), 1, "the partial download is kept");
    let inbox = a.core.inner.node.blobs.inbox();
    let files = iroh_blobs::format::collection::Collection::load(kept[0].hash, inbox)
        .await
        .unwrap();
    let hash = files.iter().next().unwrap().1;
    let have = inbox.observe(hash).await.unwrap().total_bytes();
    assert!(have > 0, "some bytes arrived before the cut");

    let got = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let first = a.progress(&got).await;
    assert!(
        first >= have.min(item.size),
        "{first} < {have}: started over"
    );
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("resume.bin", &item));
    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Each link carries on only its own cut-off download: another one with the
/// same file fetches all of it, and the first then starts over.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_download_is_carried_on_by_its_own_link() {
    use std::sync::atomic::Ordering::SeqCst;
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let mut c = Device::start("Charlie").await;
    let data: Vec<u8> = (0..32 * MIB).map(|i| (i % 251) as u8).collect();
    let (_, first) = b.share(b.file("same.bin", &data)).await;
    let (_, second) = c.share(c.file("same.bin", &data)).await;
    let open = async |a: &Device, url: &String| {
        let offer = Offer {
            ticket: url.clone(),
        };
        let got = a.core.receive(offer, ReceiveSink::DownloadDir).await;
        got.unwrap()
    };
    a.core.inner.cut_download.store(true, SeqCst);
    let got = open(&a, &first).await;
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
    let blobs = &a.core.inner.node.blobs;
    assert_eq!(
        blobs.partials().await.len(),
        1,
        "the partial download is kept"
    );
    let have = blobs
        .inbox()
        .observe(iroh_blobs::Hash::new(&data))
        .await
        .unwrap()
        .total_bytes();
    assert!(have > 0, "some bytes arrived before the cut");

    // The other one asks for everything, so nothing stays to carry on.
    a.core.inner.cut_download.store(true, SeqCst);
    let got = open(&a, &second).await;
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
    assert!(a.core.inner.node.blobs.partials().await.is_empty());
    let got = open(&a, &second).await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("same.bin"), data);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

/// Changes one byte in the middle of the file at `path`, keeping its ends.
/// Returns how long it is.
fn damage(path: &std::path::Path) -> u64 {
    use std::io::{Seek, SeekFrom, Write};
    let mut bytes = std::fs::read(path).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start(middle as u64)).unwrap();
    file.write_all(&bytes[middle..=middle]).unwrap();
    bytes.len() as u64
}

/// A byte of the kept part changed on disk while the transfer was cut off,
/// its first and last 64 KiB intact: the resumed file still arrives as sent,
/// on a desktop link receive and in an Android folder, one copy of it (#590).
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_part_never_reaches_the_folder() {
    for tree in [false, true] {
        let (mut a, mut b) = paired().await;
        a.accept_from(&b.id());
        let item = b.big_file("resume.bin", 64);
        if tree {
            save_to_tree(&a, "content://tree/Waft");
            let sent;
            (a, sent) = cut_off_restart(a, &mut b, vec![item.clone()]).await;
            let part = a.platform.downloads.path().join("resume.bin.part");
            assert!(
                damage(&part) > 2 * 64 * 1024 + 2,
                "a part big enough to hide it"
            );
            let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
            let got = a.incoming().await;
            assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
            assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
        } else {
            let sent = b
                .core
                .send_one(vec![item.clone()], Recipient::Link)
                .await
                .unwrap();
            let url = b
                .wait(|e| match e {
                    CoreEvent::Transfer(TransferEvent {
                        id,
                        change: TransferChange::LinkReady { url, .. },
                    }) if *id == sent => Some(url.clone()),
                    _ => None,
                })
                .await;
            (a.core.inner.cut_download).store(true, std::sync::atomic::Ordering::SeqCst);
            let got = a
                .core
                .receive(
                    Offer {
                        ticket: url.clone(),
                    },
                    ReceiveSink::DownloadDir,
                )
                .await
                .unwrap();
            assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
            a = a.restart().await;
            let ItemSource::Path { path } = &item.source else {
                unreachable!()
            };
            let hash = iroh_blobs::Hash::new(std::fs::read(path).unwrap());
            let part = (a.data_dir().join("inbox/data")).join(format!("{}.data", hash.to_hex()));
            assert!(
                damage(&part) > 2 * 64 * 1024 + 2,
                "a part big enough to hide it"
            );
            let got = a
                .core
                .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
                .await
                .unwrap();
            assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
            b.core.cancel_transfer(&sent).unwrap();
            b.finished(&sent).await;
        }
        assert!(a.downloaded_matches("resume.bin", &item), "tree {tree}");
        assert_eq!(saved_names(&a), ["resume.bin"]);

        a.core.shutdown().await;
        b.core.shutdown().await;
    }
}

/// Sends `items` from `b` to `a`, cutting `a` off by restarting it 3 MiB in so
/// the unpublished `.part` file is kept for resume; waits for `b` to see `a`
/// back online before returning `(a, sent)` for `resend`.
async fn cut_off_restart(
    mut a: Device,
    b: &mut Device,
    items: Vec<SendItem>,
) -> (Device, TransferId) {
    let a_id = a.id();
    stop_writes_after(&a, 3 * MIB as u64, true);
    let sent = b
        .core
        .send_one(items, Recipient::Contact { id: a_id.clone() })
        .await
        .unwrap();
    let _got = a.incoming().await;
    a.until(|_| a.platform.sink_stop.lock().unwrap().is_none())
        .await;
    let a = a.restart().await;
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    b.until(|core| contact_of(core, &a_id).is_some_and(|c| c.online))
        .await;
    (a, sent)
}

/// The receiver saved one of two files: the sender says one of two, not "failed"
/// and not "sent" (#584).
#[tokio::test(flavor = "multi_thread")]
async fn a_receive_that_saves_some_of_its_files_is_delivered_in_part() {
    let (mut a, mut b) = paired().await;
    save_to_tree(&a, "content://tree/Waft");
    a.accept_from(&b.id());
    let items = vec![b.big_file("one.bin", 2), b.big_file("two.bin", 2)];
    let sent = cut_off_send(&mut a, &mut b, items).await;
    assert_eq!(got_of(&b.core, &sent, &a.id()), Delivery::Partial);
    let row = row_of(&b.core, &sent);
    let items = row.results.into_values().next().unwrap().items.unwrap();
    assert_eq!((items.total, items.delivered, items.failed), (2, 1, 1));
    assert_eq!(row.missed, vec![Recipient::Contact { id: a.id() }]);

    for device in [a, b] {
        device.core.shutdown().await;
    }
}

/// An Android receive streams into the folder, never into the store (1x
/// disk), keeps the file it was writing when cut off, and a send of the same
/// files carries on from there: files already saved stay and don't come again.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_android_receive_carries_on_from_its_part() {
    let (a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    // Either stream can take the folder first. At the 3 MiB cut one file
    // has closed and the other is partway through, in either order.
    let one = b.big_file("one.bin", 2);
    let two = b.file("two.bin", &vec![42; 2 * MIB]);
    let (mut a, sent) = cut_off_restart(a, &mut b, vec![one.clone(), two.clone()]).await;
    let (saved, item) = if part_len(&a, &one.name).is_some() {
        (two, one)
    } else {
        (one, two)
    };
    assert!(a.downloaded_matches(&saved.name, &saved));
    let held = part_len(&a, &item.name).expect("the cut-off file is kept");
    assert!(held > 0 && held < item.size, "expected a partial file");
    assert!(!a.downloads_dir().join(&item.name).exists());
    assert!(
        a.core.inner.node.blobs.partials().await.is_empty(),
        "a streamed receive keeps nothing in the store"
    );
    let ItemSource::Path { path } = &item.source else {
        unreachable!()
    };
    let hash = iroh_blobs::Hash::new(std::fs::read(path).unwrap());
    let stored = (a.core.inner.node.blobs.inbox().remote())
        .local(iroh_blobs::HashAndFormat::raw(hash))
        .await;
    assert_eq!(
        stored.unwrap().local_bytes(),
        0,
        "the file went through the store"
    );

    // Rewriting the saved file or starting the partial file over would fail.
    stop_writes_after(&a, item.size - held, false);
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    let first = a.progress(&got).await;
    assert!(first >= held, "{first} < {held}: started over");
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches(&item.name, &item));
    assert!(a.downloaded_matches(&saved.name, &saved));
    assert_eq!(
        saved_names(&a),
        ["one.bin", "two.bin"],
        "no copies, no parts"
    );
    let row = a.core.history().into_iter().find(|r| r.id == got).unwrap();
    assert_eq!(row.saved_to.as_deref(), Some("content://tree/Waft"));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A file an Android folder already has, byte for byte, isn't fetched or
/// written again: the receive ends as received and History points at it (#400).
#[tokio::test(flavor = "multi_thread")]
async fn an_android_receive_of_a_file_already_there_skips_it() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let item = b.big_file("same.bin", 2);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);

    // Any write now fails, so finishing proves nothing was written.
    stop_writes_after(&a, 0, false);
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
    assert!(a.core.questions().conflicts.is_empty());
    assert!(a.downloaded_matches("same.bin", &item));
    let row = a.core.history().into_iter().find(|r| r.id == got).unwrap();
    assert!(row.already_here);
    assert_eq!(row.saved_to.as_deref(), Some("content://saved/same.bin"));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Only a file that this contact sent before counts as already here: one from
/// elsewhere stays as it is, and theirs is saved beside it (PeerDrop v2 §9.6).
#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_file_is_saved_beside_one_they_did_not_send() {
    for tree in [false, true] {
        let (mut a, mut b) = paired().await;
        a.accept_from(&b.id());
        if tree {
            save_to_tree(&a, "content://tree/Waft");
        }
        let item = b.big_file("same.bin", 1);
        let ItemSource::Path { path } = &item.source else {
            unreachable!()
        };
        std::fs::copy(path, a.downloads_dir().join("same.bin")).unwrap();
        let sent = b
            .core
            .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
            .await
            .unwrap();
        let got = a.incoming().await;
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
        assert_eq!(saved_names(&a), ["same (2).bin", "same.bin"]);
        assert!(a.downloaded_matches("same.bin", &item));
        assert!(a.downloaded_matches("same (2).bin", &item));
        assert!(a.platform.opened_existing.lock().unwrap().is_empty());
        let row = a.core.history().into_iter().find(|r| r.id == got).unwrap();
        assert!(!row.already_here);

        a.core.shutdown().await;
        b.core.shutdown().await;
    }
}

/// A link's file gets the usual question when its name is used, whatever that
/// file holds, and keep both saves every file of the link.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_into_an_android_folder_asks_about_every_used_name() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    save_to_tree(&a, "content://tree/Waft");
    std::fs::write(a.downloads_dir().join("one.txt"), b"one").unwrap();
    let items = vec![b.file("one.txt", b"one"), b.file("two.txt", b"two")];
    b.core.send_one(items, Recipient::Link).await.unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::LinkReady { url, .. },
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .await;
    let offer = Offer { ticket: url };
    let got = a
        .core
        .receive(offer, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    a.conflict().await;
    a.core.resolve_conflict(&got, false).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(saved_names(&a), ["one (1).txt", "one.txt", "two.txt"]);
    assert_eq!(a.downloaded("one (1).txt"), b"one");
    assert_eq!(a.downloaded("two.txt"), b"two");
    assert!(a.platform.opened_existing.lock().unwrap().is_empty());

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A link cut off midway carries on from its part when it is opened again; each
/// link carries on only its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_android_link_carries_on_when_opened_again() {
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    let mut c = Device::start("Charlie").await;
    save_to_tree(&a, "content://tree/Waft");
    let data = vec![42; 3 * MIB];
    let (_, first) = b.share(b.file("big.bin", &data)).await;
    let (_, second) = c.share(c.file("big.bin", &data)).await;
    let open = async |a: &Device, url: &String| {
        let offer = Offer {
            ticket: url.clone(),
        };
        let got = a.core.receive(offer, ReceiveSink::DownloadDir).await;
        got.unwrap()
    };

    stop_writes_after(&a, 2 * MIB as u64, false);
    let got = open(&a, &first).await;
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
    let held = part_len(&a, "big.bin").expect("the cut-off file is kept");
    assert!(held > 0);

    stop_writes_after(&a, 0, false);
    let got = open(&a, &first).await;
    let carried = a.progress(&got).await;
    assert!(carried >= held, "{carried} < {held}: started over");
    assert_ne!(a.finished(&got).await, TransferOutcome::Completed);

    *a.platform.sink_stop.lock().unwrap() = None;
    let got = open(&a, &second).await;
    assert_eq!(a.progress(&got).await, 0);
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("big.bin"), data);

    for device in [a, b, c] {
        device.core.shutdown().await;
    }
}

/// A file another app saves at the last moment stays, for a link and a contact.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_appears_as_ours_closes_is_not_replaced() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    *a.platform.appears_late.lock().unwrap() = Some("linked.txt".into());
    let (_, url) = b.share(b.file("linked.txt", b"theirs")).await;
    let offer = Offer { ticket: url };
    let got = a
        .core
        .receive(offer, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    a.finished(&got).await;
    assert_eq!(a.downloaded("linked.txt"), b"not from a peer");

    *a.platform.appears_late.lock().unwrap() = Some("sent.txt".into());
    let to_a = Recipient::Contact { id: a.id() };
    let item = b.file("sent.txt", b"theirs");
    b.core.send_one(vec![item], to_a).await.unwrap();
    let got = a.incoming().await;
    a.finished(&got).await;
    assert_eq!(a.downloaded("sent.txt"), b"not from a peer");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A picked folder that can't say whether a name is free gets no file under it.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_cant_be_listed_keeps_its_files() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let text = SendItem {
        name: "Text.txt".into(),
        size: 6,
        files: None,
        source: ItemSource::Text {
            text: "theirs".into(),
        },
    };
    for item in [b.file("note.txt", b"theirs"), text] {
        std::fs::write(a.downloads_dir().join(&item.name), b"mine").unwrap();
        let listed = |no| {
            a.platform
                .unlisted
                .store(no, std::sync::atomic::Ordering::Relaxed)
        };
        listed(true);
        let to_a = Recipient::Contact { id: a.id() };
        let name = item.name.clone();
        let sent = b.core.send_one(vec![item], to_a).await.unwrap();
        let got = a.incoming().await;
        assert_ne!(a.finished(&got).await, TransferOutcome::Completed);
        assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
        assert_eq!(a.downloaded(&name), b"mine");
    }

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A file changed since its contact sent it stays, and theirs is saved beside
/// it, also when its length and time still look the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_changed_since_it_was_sent_is_kept() {
    for tree in [false, true] {
        let (mut a, mut b) = paired().await;
        a.accept_from(&b.id());
        if tree {
            save_to_tree(&a, "content://tree/Waft");
        }
        let item = b.big_file("same.bin", 1);
        let to_a = Recipient::Contact { id: a.id() };
        let sent = b.core.send_one(vec![item.clone()], to_a).await.unwrap();
        let got = a.incoming().await;
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);

        let at = a.downloads_dir().join("same.bin");
        let saved = std::fs::metadata(&at).unwrap().modified().unwrap();
        let mine = vec![7; MIB];
        std::fs::write(&at, &mine).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&at).unwrap();
        file.set_modified(saved).unwrap();
        drop(file);

        let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
        let got = a.incoming().await;
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        assert_eq!(b.finished(&again).await, TransferOutcome::Completed);
        assert_eq!(saved_names(&a), ["same (2).bin", "same.bin"]);
        assert_eq!(std::fs::read(&at).unwrap(), mine);
        assert!(a.downloaded_matches("same (2).bin", &item));

        a.core.shutdown().await;
        b.core.shutdown().await;
    }
}

/// Declining a send of the same files on purpose drops the kept part, and a
/// folder that can't append starts the file afresh but still finishes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_part_goes_on_cancel_and_restarts_where_it_cant_append() {
    let (a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/no-append");
    let item = b.big_file("resume.bin", 8);
    let (mut a, sent) = cut_off_restart(a, &mut b, vec![item.clone()]).await;
    assert!(part_len(&a, "resume.bin").is_some_and(|n| n > 0));

    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    b.finished(&again).await;
    assert!(a.downloaded_matches("resume.bin", &item));
    assert!(part_len(&a, "resume.bin").is_none());

    std::fs::remove_file(a.platform.downloads.path().join("resume.bin")).unwrap();
    let (mut a, sent) = cut_off_restart(a, &mut b, vec![item.clone()]).await;
    assert!(part_len(&a, "resume.bin").is_some());
    let resume = stop_writes_after(&a, 2 * MIB as u64, true);
    let again = b.core.resend(&sent, None).await.unwrap().transfer.unwrap();
    let got = a.incoming().await;
    a.progress(&got).await;
    a.core.cancel_transfer(&got).unwrap();
    resume.notify_one();
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    b.finished(&again).await;
    assert!(
        part_len(&a, "resume.bin").is_none(),
        "a cancel keeps nothing"
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A part nobody carried on for a week is deleted.
#[tokio::test(flavor = "multi_thread")]
async fn a_week_old_kept_part_is_swept() {
    let a = Device::start("a").await;
    let part = a.platform.downloads.path().join("old.bin.part");
    std::fs::write(&part, b"half").unwrap();
    let stale: crate::transfer::kept::Kept = serde_json::from_value(serde_json::json!({
        "root": iroh_blobs::Hash::new(b"old").to_string(),
        "folder": "content://tree/Waft",
        "touched": 1,
        "names": ["old.bin"],
        "saved": 0,
        "saved_bytes": 0,
        "part": part.to_string_lossy(),
    }))
    .unwrap();
    a.core.inner.kept.put(&stale);
    a.core.inner.sweep_kept().await;
    // The startup sweep may have taken the record and still be deleting its part.
    a.until(|_| !part.exists()).await;
    assert!(a.core.inner.kept.take_old().is_empty());
    a.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_platform_write_leaves_no_file_behind() {
    let a = Device::start("a").await;
    // Not in the store, so reading it fails once the file is created.
    let missing = iroh_blobs::Hash::new(b"never stored");
    let inner = &a.core.inner;
    let sink = ReceiveSink::Directory {
        path: "content://tree/Waft".into(),
    };
    let target = inner.target(&sink, 1).await.unwrap();
    let files = vec![("photo.jpg".into(), missing)];
    let held = hold(inner, &target, &["photo.jpg"], false);
    let saved = target
        .save(
            &inner.node.blobs,
            files,
            &[None],
            None,
            &held,
            &Default::default(),
        )
        .await;
    assert!(saved.is_err(), "a failed write reported success");
    let left: Vec<_> = std::fs::read_dir(a.platform.downloads.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
    a.core.shutdown().await;
}

/// The files in `dir` whose names end in `.waft-part`.
fn part_files(dir: &std::path::Path) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n.to_string_lossy().ends_with(".waft-part"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_cancelled_midway_leaves_no_part_file() {
    let a = Device::start("a").await;
    let inner = &a.core.inner;
    let dir = tempfile::tempdir().unwrap();
    // Two names, one content: the second is copied from the first on a blocking thread.
    let tag = inner
        .node
        .blobs
        .inbox()
        .add_bytes(vec![7u8; 64 << 20])
        .temp_tag()
        .await
        .unwrap();
    let hash = tag.hash();
    let folder = ReceiveSink::Directory {
        path: dir.path().to_string_lossy().into(),
    };
    let target = inner.target(&folder, 1).await.unwrap();
    let files = vec![("a.bin".into(), hash), ("b.bin".into(), hash)];
    let held = hold(inner, &target, &["a.bin", "b.bin"], false);
    let landed = Default::default();
    let save = target.save(
        &inner.node.blobs,
        files,
        &[None, None],
        None,
        &held,
        &landed,
    );
    let mut save = Box::pin(save);
    // Cancelled once the first file is saved and the second's copy is under way.
    // Not as soon as a.bin lands: b's copy is then only queued, so its part file
    // would appear after the check below found none.
    let copying = || {
        part_files(dir.path())
            .iter()
            .any(|n| n.to_string_lossy().starts_with(".b.bin."))
    };
    let mut stopped = false;
    for _ in 0..100_000 {
        let done = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(std::future::Future::poll(save.as_mut(), cx).is_ready())
        })
        .await;
        if done {
            break;
        }
        if copying() {
            stopped = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(stopped, "the save finished before it could be cancelled");
    assert!(dir.path().join("a.bin").exists());
    drop(save);
    // The copy runs on to its end, then deletes its part file.
    a.until(|_| part_files(dir.path()).is_empty()).await;
    assert!(
        !dir.path().join("b.bin").exists(),
        "a cancelled file was saved"
    );
    a.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_rename_keeps_the_download_under_a_numbered_name() {
    let a = Device::start("a").await;
    let inner = &a.core.inner;
    let dir = tempfile::tempdir().unwrap();
    let tag = inner
        .node
        .blobs
        .inbox()
        .add_bytes(b"the only copy".to_vec())
        .temp_tag()
        .await
        .unwrap();
    // Nothing can be renamed over a folder that has something in it.
    std::fs::create_dir(dir.path().join("photo.jpg")).unwrap();
    std::fs::write(dir.path().join("photo.jpg").join("x"), b"").unwrap();
    let folder = ReceiveSink::Directory {
        path: dir.path().to_string_lossy().into(),
    };
    let target = inner.target(&folder, 1).await.unwrap();
    let files = vec![("photo.jpg".into(), tag.hash())];
    // The user said to replace it.
    let held = hold(inner, &target, &["photo.jpg"], true);
    let saved = target
        .save(
            &inner.node.blobs,
            files,
            &[None],
            None,
            &held,
            &Default::default(),
        )
        .await;
    let error = saved
        .expect_err("a failed rename reported success")
        .error
        .to_string();
    assert!(error.contains("photo (1).jpg"), "not reported: {error}");
    assert_eq!(
        std::fs::read(dir.path().join("photo (1).jpg")).unwrap(),
        b"the only copy"
    );
    assert_eq!(part_files(dir.path()), Vec::<std::ffi::OsString>::new());
    a.core.shutdown().await;
}

/// A file put in the folder between choosing names and the save, by another
/// app or a second receive path, is kept and the received one numbered (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_appears_before_a_folder_save_is_not_replaced() {
    let a = Device::start("a").await;
    let inner = &a.core.inner;
    let dir = tempfile::tempdir().unwrap();
    let add = |bytes: &'static [u8]| inner.node.blobs.inbox().add_bytes(bytes).temp_tag();
    let (one, two) = (add(b"one").await.unwrap(), add(b"two").await.unwrap());
    let folder = ReceiveSink::Directory {
        path: dir.path().to_string_lossy().into(),
    };
    let target = inner.target(&folder, 2).await.unwrap();
    let files = vec![("a.txt".into(), one.hash()), ("b.txt".into(), two.hash())];
    let held = hold(inner, &target, &["a.txt", "b.txt"], false);
    std::fs::write(dir.path().join("a.txt"), b"mine").unwrap();
    (target.save(
        &inner.node.blobs,
        files,
        &[None, None],
        None,
        &held,
        &Default::default(),
    ))
    .await
    .unwrap();
    let read = |name: &str| std::fs::read(dir.path().join(name)).unwrap();
    assert_eq!(read("a.txt"), b"mine");
    assert_eq!(read("a (1).txt"), b"one");
    assert_eq!(read("b.txt"), b"two");
    assert_eq!(part_files(dir.path()), Vec::<std::ffi::OsString>::new());
    a.core.shutdown().await;
}

/// A save the folder refuses ends with a storage error that names no local
/// path to the sender, leaves nothing that looks received, and frees its room.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_refuses_writes_fails_the_receive_and_frees_its_room() {
    let (mut a, mut b) = paired().await;
    // A file stands where the folder should be, so nothing can be made in it.
    let not_a_folder = a.data_dir().join("blocked");
    std::fs::write(&not_a_folder, b"in the way").unwrap();
    disk_has(&a, 10 * M);
    let item = b.big_file("big.bin", 8);
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = a.offered().await;
    let path = not_a_folder.to_string_lossy().into_owned();
    a.core.accept_offer_into(&offer.id, path).unwrap();
    let outcome = a.finished(&offer.id).await;
    assert!(
        matches!(&outcome, TransferOutcome::Failed { error } if matches!(error, CoreError::Storage { .. })),
        "{outcome:?}"
    );
    let told = format!("{:?}", b.finished(&sent).await);
    assert!(!told.contains("blocked"), "{told}");
    assert_eq!(std::fs::read(&not_a_folder).unwrap(), b"in the way");
    assert!(has_room(&a, 9 * M), "the failed receive still holds room");
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Receives under way hold their room: two can't each count the same free
/// space, and it is free again once one ends (#483).
#[tokio::test(flavor = "multi_thread")]
async fn receives_together_hold_their_room() {
    let a = Device::start("Alpha").await;
    let inner = &a.core.inner;
    let sink = ReceiveSink::Directory {
        path: a.data_dir().to_string_lossy().into_owned(),
    };
    let free = transfer::free_space(a.data_dir()).expect("a disk with free space");
    let most = free / 10 * 6;
    let first = inner.check_room(&sink, most, most, false).unwrap();
    assert!(inner.check_room(&sink, most, most, false).is_err());
    drop(first);
    drop(inner.check_room(&sink, most, most, false).unwrap());
    a.core.shutdown().await;
}

/// Tests say every disk has `bytes` free.
fn disk_has(a: &Device, bytes: u64) {
    *a.core.inner.transfers.free.lock().unwrap() = Some(bytes);
}

/// Whether a receive of `bytes` more into the Download folder has room.
fn has_room(a: &Device, bytes: u64) -> bool {
    let sink = ReceiveSink::DownloadDir;
    a.core.inner.check_room(&sink, bytes, bytes, false).is_ok()
}

const M: u64 = MIB as u64;

/// What landed has left the disk's free space already, so only what is still
/// to come counts against the next receive; a cancel gives that back too (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_receive_holds_room_only_for_what_is_still_to_come() {
    let (mut a, b) = paired().await;
    save_to_tree(&a, "content://tree/Waft");
    let item = b.big_file("big.bin", 8);
    b.core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.offered().await.id;
    stall_source(&b, &item, 6 * M).send(()).unwrap();
    a.core.respond_to_offer(&got, true).unwrap();
    // The last piece may wait for the rest of the file.
    a.until(|_| part_len(&a, "big.bin") >= Some(6 * M - M / 2))
        .await;

    disk_has(&a, 4 * M);
    assert!(has_room(&a, M), "2 MiB to come and 1 more fit in 4");
    assert!(!has_room(&a, 3 * M), "2 MiB to come and 3 more don't");
    a.core.cancel_transfer(&got).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    assert!(has_room(&a, 3 * M), "a cancelled receive holds nothing");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Two sends that each fit but not together: the second fails with the sizes
/// and leaves nothing, and goes through once the first let go (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_second_receive_that_no_longer_fits_is_refused_until_the_first_ends() {
    let (mut a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    disk_has(&a, 12 * M);
    let resume = stop_writes_after(&a, 0, true);
    let to = Recipient::Contact { id: a.id() };
    let first = b.big_file("first.bin", 8);
    b.core.send_one(vec![first], to.clone()).await.unwrap();
    let first = a.incoming().await;
    a.until(|_| a.platform.sink_stop.lock().unwrap().is_none())
        .await;

    let item = b.big_file("second.bin", 7);
    let sent = b.core.send_one(vec![item.clone()], to).await.unwrap();
    let second = a.incoming().await;
    let TransferOutcome::Failed { error } = a.finished(&second).await else {
        panic!("both were let in");
    };
    assert!(matches!(error, CoreError::Storage { .. }), "{error:?}");
    assert!(error.to_string().contains("not enough free space"));
    assert_eq!(part_len(&a, "second.bin"), None, "nothing was started");
    b.finished(&sent).await;

    a.core.cancel_transfer(&first).unwrap();
    resume.notify_one();
    a.finished(&first).await;
    b.core.resend(&sent, None).await.unwrap();
    let again = a.incoming().await;
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("second.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A cut-off file carries on when the disk has room for the rest, though not
/// for the whole file again (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_receive_needs_room_only_for_the_rest() {
    let (a, mut b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let item = b.big_file("resume.bin", 8);
    let (mut a, sent) = cut_off_restart(a, &mut b, vec![item.clone()]).await;
    let held = part_len(&a, "resume.bin").unwrap();
    assert!(held >= 2 * M, "{held}");

    disk_has(&a, 7 * M);
    b.core.resend(&sent, None).await.unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("resume.bin", &item));

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A file that takes the name while a receive runs was never asked about: it
/// stays, and the received one is numbered (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_appears_during_a_receive_is_not_replaced() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    *a.platform.appears.lock().unwrap() = Some("photo.jpg".into());
    let item = b.big_file("photo.jpg", 3);
    b.core
        .send_one(vec![item.clone()], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("photo.jpg"), b"not from a peer");
    assert!(a.downloaded_matches("photo (1).jpg", &item));
    assert_eq!(part_len(&a, "photo.jpg"), None);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A replacement cut off midway leaves the old file as it was, and the retry
/// still replaces it when told to (#594).
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_replacement_leaves_the_old_file() {
    let (mut a, mut b) = paired().await;
    save_to_tree(&a, "content://tree/Waft");
    std::fs::write(a.downloads_dir().join("photo.jpg"), b"old").unwrap();
    stop_writes_after(&a, 2 * M, false);
    let item = b.big_file("photo.jpg", 4);
    let sent = b
        .core
        .send_one(vec![item.clone()], Recipient::Link)
        .await
        .unwrap();
    let url = b
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::LinkReady { url, .. },
            }) if *id == sent => Some(url.clone()),
            _ => None,
        })
        .await;
    let got = a
        .core
        .receive(
            Offer {
                ticket: url.clone(),
            },
            ReceiveSink::DownloadDir,
        )
        .await
        .unwrap();
    let conflict = a.conflict().await.transfer;
    assert_eq!(conflict, got);
    a.core.resolve_conflict(&got, true).unwrap();
    let ended = a.finished(&got).await;
    assert!(
        matches!(
            &ended,
            TransferOutcome::Failed {
                error: CoreError::Storage { .. }
            }
        ),
        "{ended:?}"
    );
    assert_eq!(a.downloaded("photo.jpg"), b"old");

    let again = a
        .core
        .receive(Offer { ticket: url }, ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let conflict = a.conflict().await.transfer;
    assert_eq!(conflict, again);
    a.core.resolve_conflict(&again, true).unwrap();
    assert_eq!(a.finished(&again).await, TransferOutcome::Completed);
    assert!(a.downloaded_matches("photo.jpg", &item));
    b.core.cancel_transfer(&sent).unwrap();
    b.finished(&sent).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A folder of many small and empty files arrives whole on both kinds of
/// folder and leaves no part, partial download or held room (#594).
#[tokio::test(flavor = "multi_thread")]
async fn many_small_and_empty_files_arrive_and_leave_nothing_behind() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    for tree in [false, true] {
        let name = if tree { "tree" } else { "folder" };
        if tree {
            save_to_tree(&a, "content://tree/Waft");
        }
        let items = (0..300)
            .map(|n| b.file(&format!("{name} {n}.txt"), "x".repeat(n % 3).as_bytes()))
            .collect();
        b.core
            .send_one(items, Recipient::Contact { id: a.id() })
            .await
            .unwrap();
        let got = a.incoming().await;
        assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
        for n in 0..300 {
            let saved = a.downloaded(&format!("{name} {n}.txt"));
            assert_eq!(saved, "x".repeat(n % 3).as_bytes());
        }
    }
    let left = std::fs::read_dir(a.downloads_dir()).unwrap().count();
    assert_eq!(left, 600, "no parts");
    assert!(a.core.inner.node.blobs.partials().await.is_empty());
    disk_has(&a, 100);
    assert!(has_room(&a, 100), "no room is held");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Parts a crash left are swept at start from every folder receives save to,
/// not only the Download folder (#594).
#[tokio::test(flavor = "multi_thread")]
async fn old_parts_are_swept_from_a_contacts_folder_at_start() {
    let (a, b) = paired().await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_string_lossy().into_owned();
    (a.core.set_contact_save_dir(&b.id(), Some(folder))).unwrap();
    let part = dir.path().join(".a.jpg.0011223344556677.waft-part");
    let old = std::time::SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    let file = std::fs::File::create(&part).unwrap();
    file.set_modified(old).unwrap();
    drop(file);
    let a = a.restart().await;
    a.until(|_| !part.exists()).await;

    a.core.shutdown().await;
    b.core.shutdown().await;
}
