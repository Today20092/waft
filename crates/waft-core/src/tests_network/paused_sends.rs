//! A send whose app leaves the screen partway (#886): paused, not failed.

use super::*;

/// How `d`'s transfer `id` goes with its one recipient.
fn state_of(core: &Core, id: &TransferId) -> Option<RecipientState> {
    let transfer = core.transfers().into_iter().find(|t| t.id == *id)?;
    transfer.states.into_values().next()
}

async fn waits(d: &Device, id: &TransferId) {
    d.until(|core| state_of(core, id) == Some(RecipientState::Waiting))
        .await;
}

/// `b` sends a small file and a big one to `a`, and its app leaves the screen
/// partway through the big one. Returns the send, the receive, which waits,
/// and the big file.
async fn paused_send(a: &mut Device, b: &mut Device) -> (TransferId, TransferId, SendItem) {
    let big = b.big_file("big.bin", 16);
    let items = vec![b.file("small.txt", b"first"), big.clone()];
    let to = Recipient::Contact { id: a.id() };
    let sent = b.core.send_one(items, to).await.unwrap();
    let offer = a.offered().await;
    // It can't finish before the pause, however late that takes effect.
    stall_source(b, &big, 8 * MIB as u64).send(()).unwrap();
    a.core.respond_to_offer(&offer.id, true).unwrap();
    a.progress(&offer.id).await;
    b.core.set_backgrounded(true);
    waits(a, &offer.id).await;
    (sent, offer.id, big)
}

/// The names in `d`'s Download folder that a person sees.
fn shown(d: &Device) -> Vec<String> {
    let mut names = saved_names(d);
    names.retain(|name| !name.starts_with('.'));
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_paused_in_the_background_waits_and_leaves_one_row() {
    let (mut a, mut b) = paired().await;
    let (sent, got, big) = paused_send(&mut a, &mut b).await;
    assert!(a.core.history().is_empty(), "nothing ended yet");
    assert!(!shown(&a).contains(&"big.bin".to_owned()), "not saved yet");

    b.core.set_backgrounded(false);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert!(a.core.questions().offers.is_empty(), "asked again");
    assert!(a.downloaded_matches("big.bin", &big));
    assert_eq!(a.downloaded("small.txt"), b"first");
    assert_eq!(shown(&a), ["big.bin", "small.txt"]);
    let rows: Vec<_> = a.core.history().into_iter().map(|r| r.id).collect();
    assert_eq!(rows, [got], "one row");
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_send_nobody_goes_on_with_ends_as_failed() {
    let (mut a, mut b) = paired().await;
    answers_within(&a, Duration::from_secs(10));
    let (_, got, _) = paused_send(&mut a, &mut b).await;
    let outcome = a.finished(&got).await;
    assert!(
        matches!(outcome, TransferOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(a.core.history().len(), 1);
    assert!(
        !shown(&a).contains(&"big.bin".to_owned()),
        "a part is not saved"
    );
    for d in [a, b] {
        d.core.shutdown().await;
    }
}

/// The person here stops waiting: the sender hears a no once it is back, and
/// nobody is asked again.
#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_paused_receive_is_not_asked_about_again() {
    let (mut a, mut b) = paired().await;
    let (sent, got, _) = paused_send(&mut a, &mut b).await;
    a.core.cancel_transfer(&got).unwrap();
    assert_eq!(a.finished(&got).await, TransferOutcome::Cancelled);
    b.core.set_backgrounded(false);
    assert_ne!(b.finished(&sent).await, TransferOutcome::Completed);
    assert!(a.core.questions().offers.is_empty(), "asked again");
    assert_eq!(a.core.history().len(), 1);
    assert!(!shown(&a).contains(&"big.bin".to_owned()));
    for d in [a, b] {
        d.core.shutdown().await;
    }
}
