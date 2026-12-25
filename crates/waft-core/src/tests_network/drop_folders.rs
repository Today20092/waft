//! Drop folders, and the folder a contact's files are saved to.

use super::*;

/// What `a` has received, by name, from History.
fn received_names(a: &Device) -> Vec<String> {
    let mut names: Vec<String> = a
        .core
        .history()
        .into_iter()
        .filter(|h| h.direction == Direction::Receive)
        .flat_map(|h| h.items.into_iter().map(|i| i.name))
        .collect();
    names.sort();
    names
}

/// `b` watches a new folder for `to`, and gives the watcher time to see what
/// is already in it.
async fn drop_folder(b: &Device, to: &ContactId) -> PathBuf {
    let dir = b.data_dir().join("Scans");
    std::fs::create_dir_all(&dir).unwrap();
    let folder = b
        .core
        .add_drop_folder(to, dir.to_string_lossy().into_owned())
        .unwrap();
    // Watching once its starting record is kept: files saved from now on go.
    b.until(|core| core.inner.drop_folders.sent(&folder.id).is_some())
        .await;
    assert_eq!(b.core.drop_folders(), vec![folder]);
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_sends_each_settled_file_once_and_survives_a_restart() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = b.data_dir().join("Scans");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("already.txt"), b"there before").unwrap();
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("scan.txt"), b"saved into the folder").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("scan.txt"), b"saved into the folder");

    // A slow, chunked write: nothing goes until it stops growing, even after
    // a stall long enough to settle (a busy disk), while it waits to go (#392).
    let mut slow = std::fs::File::create(dir.join("slow.bin")).unwrap();
    for chunk in 0..6 {
        std::io::Write::write_all(&mut slow, &[7u8; 1000]).unwrap();
        slow.sync_all().unwrap();
        let stall = if chunk == 0 { 1200 } else { 300 };
        pause(Duration::from_millis(stall)).await;
    }
    drop(slow);
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("slow.bin"), vec![7u8; 6000]);

    // Still watched after a restart.
    let b = b.restart().await;
    assert_eq!(b.core.drop_folders().len(), 1);
    // Written before or after the watcher's first look, it is new to the kept record.
    std::fs::write(dir.join("after.txt"), b"after the restart").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("after.txt"), b"after the restart");

    // Each once; the file already there isn't sent.
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(received_names(&a), ["after.txt", "scan.txt", "slow.bin"]);

    // Removed: later files stay put.
    let id = b.core.drop_folders()[0].id.clone();
    b.core.remove_drop_folder(&id).unwrap();
    assert!(b.core.drop_folders().is_empty());
    std::fs::write(dir.join("unsent.txt"), b"not watched").unwrap();
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(received_names(&a).len(), 3);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_catches_up_after_a_restart_and_never_sends_twice() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;
    std::fs::write(dir.join("sent.txt"), b"first").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);

    // Saved while Waft is closed: it goes on the next start, and the file
    // already sent doesn't go again.
    let Device {
        core,
        platform,
        storage,
        ..
    } = b;
    core.shutdown().await;
    drop(core);
    std::fs::write(dir.join("while-closed.txt"), b"saved while closed").unwrap();
    let b = Device::open(platform, storage).await;
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("while-closed.txt"), b"saved while closed");

    // Edited: the new version goes, once, beside the old one (PeerDrop
    // numbers a name that is taken).
    std::fs::write(dir.join("sent.txt"), b"second version").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("sent (2).txt"), b"second version");

    // Renamed: the receiver has its bytes, so they don't go again.
    std::fs::rename(dir.join("while-closed.txt"), dir.join("renamed.txt")).unwrap();
    // Rescans with nothing new send nothing.
    quiet_for(Duration::from_secs(3)).await;
    assert_eq!(
        received_names(&a),
        ["sent.txt", "sent.txt", "while-closed.txt"]
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_file_whose_send_fails_goes_on_a_later_scan() {
    let (mut a, b) = paired().await;
    let a_id = a.id();
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a_id).await;

    // Blocked on the sender's side: the send can't start or queue.
    b.core.set_contact_blocked(&a_id, true).unwrap();
    std::fs::write(dir.join("retry.txt"), b"not lost").unwrap();
    quiet_for(Duration::from_secs(3)).await;
    assert!(received_names(&a).is_empty());
    assert!(b.core.outbox().is_empty());

    // Not recorded as sent, so it goes once sending works again.
    b.core.set_contact_blocked(&a_id, false).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("retry.txt"), b"not lost");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_file_reaches_an_offline_contact_through_the_outbox() {
    let (mut a, b) = paired().await;
    let (a_id, b_id) = (a.id(), b.id());
    let dir = drop_folder(&b, &a_id).await;

    a.core.set_contact_blocked(&b_id, true).unwrap();
    seen_offline(&b, &a_id).await;
    std::fs::write(dir.join("later.txt"), b"queued").unwrap();
    b.until(|core| core.outbox().len() == 1).await;
    // Its offer will name the folder, so an accepted one stays unasked.
    assert_eq!(
        b.core.outbox()[0].drop_folder,
        Some(b.core.drop_folders()[0].id.clone())
    );

    a.core.set_contact_blocked(&b_id, false).unwrap();
    a.accept_from(&b_id);
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("later.txt"), b"queued");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsent_drop_folder_file_never_leaves_and_goes_once_edited() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("oops.txt"), b"wrong file").unwrap();
    b.until(|core| !core.drop_folder_pending().is_empty()).await;
    let pending = b.core.drop_folder_pending();
    assert_eq!(pending[0].name, "oops.txt");
    assert_eq!(pending[0].folder, b.core.drop_folders()[0].id);
    b.core
        .unsend_drop_file(&pending[0].folder, &pending[0].path)
        .unwrap();
    assert!(b.core.drop_folder_pending().is_empty());

    // It never leaves, it stays in the folder, and later scans skip it.
    quiet_for(Duration::from_secs(4)).await;
    assert!(received_names(&a).is_empty());
    assert!(b.core.outbox().is_empty());
    assert_eq!(std::fs::read(dir.join("oops.txt")).unwrap(), b"wrong file");

    // Edited later: the new version goes.
    std::fs::write(dir.join("oops.txt"), b"right file").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("oops.txt"), b"right file");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_drop_folder_sends_nothing_then_the_files_saved_meanwhile_go_once() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;
    let id = b.core.drop_folders()[0].id.clone();

    b.core.set_drop_folder_paused(&id, true).unwrap();
    let folder = &b.core.drop_folders()[0];
    assert!(folder.paused && !folder.declined, "told apart from a no");
    std::fs::write(dir.join("one.txt"), b"one").unwrap();
    std::fs::write(dir.join("two.txt"), b"two").unwrap();
    quiet_for(Duration::from_secs(4)).await;
    assert!(received_names(&a).is_empty());
    assert!(b.core.drop_folder_pending().is_empty());

    b.core.set_drop_folder_paused(&id, false).unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    quiet_for(Duration::from_secs(4)).await;
    assert_eq!(received_names(&a), ["one.txt", "two.txt"]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_waiting_when_its_folder_pauses_can_still_be_unsent_after_resuming() {
    let (a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;
    let id = b.core.drop_folders()[0].id.clone();

    std::fs::write(dir.join("oops.txt"), b"wrong file").unwrap();
    b.until(|core| !core.drop_folder_pending().is_empty()).await;
    b.core.set_drop_folder_paused(&id, true).unwrap();
    // Paused for longer than the unsend delay.
    pause(Duration::from_secs(3)).await;

    b.core.set_drop_folder_paused(&id, false).unwrap();
    // Past a watcher tick: its delay starts again, so it hasn't gone yet.
    quiet_for(Duration::from_millis(500)).await;
    let pending = b.core.drop_folder_pending();
    assert_eq!(pending.len(), 1, "still waiting after resume");
    b.core
        .unsend_drop_file(&pending[0].folder, &pending[0].path)
        .unwrap();
    quiet_for(Duration::from_secs(3)).await;
    assert!(received_names(&a).is_empty());

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_drop_folder_without_a_record_still_catches_up_after_restarts() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let dir = drop_folder(&b, &a.id()).await;

    // As a folder added before records were kept: no record in storage.
    let Device {
        core,
        platform,
        storage,
        ..
    } = b;
    core.shutdown().await;
    drop(core);
    storage.save("drop_folders_sent", "{}").unwrap();
    // The watcher builds a starting record from the empty folder and keeps it.
    let b = Device::open(platform, storage).await;
    let id = b.core.drop_folders()[0].id.clone();
    b.until(|core| core.inner.drop_folders.sent(&id).is_some())
        .await;
    let Device {
        core,
        platform,
        storage,
        ..
    } = b;
    core.shutdown().await;
    drop(core);

    std::fs::write(dir.join("while-closed.txt"), b"saved while closed").unwrap();
    let b = Device::open(platform, storage).await;
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("while-closed.txt"), b"saved while closed");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_asks_once_then_its_files_arrive_unasked_where_chosen() {
    let (mut a, b) = paired().await;
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.drop_folder.as_deref(), Some("Scans"));
    let chosen = a.data_dir().join("From B");
    std::fs::create_dir_all(&chosen).unwrap();
    a.core
        .accept_offer_into(&offer.id, chosen.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(chosen.join("one.txt")).unwrap(), b"first");
    let accepted = contact_of(&a.core, &b.id()).unwrap().accepted_drop_folders;
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0].id, b.core.drop_folders()[0].id);
    assert_eq!(accepted[0].name, "Scans");

    // Unasked from now on: nobody answers, and it still completes.
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(chosen.join("two.txt")).unwrap(), b"second");

    // A one-off send from the same contact is still asked.
    let item = b.file("once.txt", b"one-off");
    b.core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.drop_folder, None);
    a.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Declined);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// `a` saves `b`'s files into a new folder of its own; returns it.
fn save_from(a: &Device, b: &Device, name: &str) -> PathBuf {
    let dir = a.data_dir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    a.core
        .set_contact_save_dir(&b.id(), Some(dir.to_string_lossy().into_owned()))
        .unwrap();
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contacts_save_folder_takes_its_files_asked_or_not_and_survives_a_restart() {
    let (mut a, mut b) = paired().await;
    let mine = save_from(&a, &b, "From B");

    // Asked: a yes saves into the contact's folder.
    let item = b.file("asked.txt", b"asked first");
    b.core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = offered(&mut a).await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(
        std::fs::read(mine.join("asked.txt")).unwrap(),
        b"asked first"
    );
    assert!(!a.downloads_dir().join("asked.txt").exists());

    // Accepted from now on: the same folder, after a restart.
    a.accept_from(&b.id());
    let mut a = a.restart().await;
    let saved = contact_of(&a.core, &b.id()).unwrap().save_dir;
    assert_eq!(saved, Some(mine.to_string_lossy().into_owned()));
    let a_id = a.id();
    b.until(|core| core.contacts().iter().any(|c| c.id == a_id && c.online))
        .await;
    let sent = b
        .core
        .send_one(
            vec![b.file("auto.txt", b"unasked")],
            Recipient::Contact { id: a_id.clone() },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(mine.join("auto.txt")).unwrap(), b"unasked");

    // Reset: back to the normal save folder.
    a.core.set_contact_save_dir(&b.id(), None).unwrap();
    b.core
        .send_one(
            vec![b.file("normal.txt", b"downloads")],
            Recipient::Contact { id: a_id },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("normal.txt"), b"downloads");
    assert!(
        a.core
            .set_contact_save_dir(&b.id(), Some(" ".into()))
            .is_err()
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_contact_folder_saves_to_the_normal_one_and_says_so() {
    let (mut a, b) = paired().await;
    a.accept_from(&b.id());
    let gone = save_from(&a, &b, "Unplugged");
    std::fs::remove_dir(&gone).unwrap();

    b.core
        .send_one(
            vec![b.file("safe.txt", b"not lost")],
            Recipient::Contact { id: a.id() },
        )
        .await
        .unwrap();
    let got = a.incoming().await;
    let missing = a
        .wait(|e| match e {
            CoreEvent::SaveFolderMissing(m) => Some(m.clone()),
            _ => None,
        })
        .await;
    assert_eq!(missing.contact, b.id());
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("safe.txt"), b"not lost");
    assert!(!gone.exists(), "the missing folder isn't made again");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_accepted_drop_folder_saves_where_chosen_over_the_contacts_folder() {
    let (mut a, mut b) = paired().await;
    let mine = save_from(&a, &b, "From B");
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    let chosen = a.data_dir().join("Scans from B");
    std::fs::create_dir_all(&chosen).unwrap();
    a.core
        .accept_offer_into(&offer.id, chosen.to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(chosen.join("two.txt")).unwrap(), b"second");
    assert!(!mine.join("two.txt").exists());

    // A one-off send from the same contact goes to its folder.
    let item = b.file("once.txt", b"one-off");
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = offered(&mut a).await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(std::fs::read(mine.join("once.txt")).unwrap(), b"one-off");

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn declining_a_drop_folder_pauses_it_and_one_off_sends_still_ask() {
    let (mut a, b) = paired().await;
    let dir = drop_folder(&b, &a.id()).await;
    let id = b.core.drop_folders()[0].id.clone();

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    a.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Declined);
    b.until(|core| core.drop_folders()[0].declined).await;
    assert!(
        contact_of(&a.core, &b.id())
            .unwrap()
            .accepted_drop_folders
            .is_empty()
    );

    // Paused: a file saved now waits, and a one-off send is asked as usual.
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    pause(Duration::from_secs(2)).await;
    let item = b.file("once.txt", b"one-off");
    b.core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.drop_folder, None, "nothing from the paused folder");
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);

    // An entry queued for it waits too, and goes once it is tried again.
    let item = b.file("queued.txt", b"queued");
    (b.core.inner.outbox)
        .enqueue(a.id(), vec![item], Some(id.clone()))
        .unwrap();
    (b.core.inner.events).emit(CoreEvent::Contacts(b.core.contacts()));
    quiet_for(Duration::from_secs(2)).await;
    assert_eq!(b.core.outbox()[0].state, OutboxState::Queued);

    // Tried again: what was saved meanwhile goes, and it asks again.
    b.core.resume_drop_folder(&id).unwrap();
    let mut names = Vec::new();
    for _ in 0..2 {
        let offer = offered(&mut a).await;
        assert_eq!(offer.drop_folder.as_deref(), Some("Scans"));
        names.push(offer.items[0].name.clone());
    }
    names.sort();
    assert_eq!(names, ["queued.txt", "two.txt"]);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_an_accepted_drop_folder_makes_it_ask_again() {
    let (mut a, b) = paired().await;
    let dir = drop_folder(&b, &a.id()).await;
    let id = b.core.drop_folders()[0].id.clone();

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(a.downloaded("one.txt"), b"first");

    a.core.stop_drop_folder(&b.id(), &id).unwrap();
    assert!(a.core.stop_drop_folder(&b.id(), &id).is_err());
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.drop_folder.as_deref(), Some("Scans"));
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);

    // Blocking forgets the yes too.
    a.core.set_contact_blocked(&b.id(), true).unwrap();
    assert!(
        contact_of(&a.core, &b.id())
            .unwrap()
            .accepted_drop_folders
            .is_empty()
    );

    a.core.shutdown().await;
    b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_refused_for_too_many_waiting_offers_stays_active() {
    let (mut a, mut b) = paired().await;
    let dir = drop_folder(&b, &a.id()).await;

    // Two prompts left open fill this sender's place; the third is refused
    // without anyone saying no.
    for name in ["one.txt", "two.txt"] {
        std::fs::write(dir.join(name), name).unwrap();
        offered(&mut a).await;
    }
    std::fs::write(dir.join("three.txt"), b"three").unwrap();
    b.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent {
            change: TransferChange::Finished { outcome },
            ..
        }) => Some(outcome.clone()),
        _ => None,
    })
    .await;
    assert!(!b.core.drop_folders()[0].declined);

    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// Only a person's no pauses a Drop folder (#773).
#[tokio::test(flavor = "multi_thread")]
async fn a_drop_folder_nobody_answers_stays_active() {
    let (mut a, b) = paired().await;
    answers_within(&a, Duration::from_millis(300));
    let dir = drop_folder(&b, &a.id()).await;

    std::fs::write(dir.join("one.txt"), b"first").unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Cancelled);
    b.until(|core| core.history().first().map(|h| &h.outcome) == Some(&nobody_answered()))
        .await;
    assert!(!b.core.drop_folders()[0].declined);

    // So the next file is offered, without Try again.
    answers_within(&a, WAIT);
    std::fs::write(dir.join("two.txt"), b"second").unwrap();
    let offer = offered(&mut a).await;
    assert_eq!(offer.items[0].name, "two.txt");
    a.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(a.finished(&offer.id).await, TransferOutcome::Completed);

    a.core.shutdown().await;
    b.core.shutdown().await;
}
