//! Capability tokens end to end: what they open, what they refuse, and how
//! their uses are counted (spec §3.4).
#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::sync::Arc;

use common::*;
use peerdrop::link::{Link, Mode};
use peerdrop::state::{Memory, State};
use peerdrop::token::{Grant, Operation, Token};
use peerdrop::wire::{Auth, DeclineReason, Hello, Item, Message, Offer, PROTOCOL, capability};
use peerdrop::{
    Destination, Error, FetchOptions, Folder, FolderOptions, Node, ReceiveReport, SendEnd,
    SendOptions, from_reader,
};

/// A proof made by hand for the greeting `hello`.
fn prove(token: &Token, hello: &Hello, link: &Link, me: &Node, operation: Operation) -> Auth {
    let challenge = hello.challenge.as_ref().unwrap();
    let challenge = data_encoding::HEXLOWER.decode(challenge.as_bytes());
    let challenge = challenge.unwrap().try_into().unwrap();
    token
        .secret
        .prove(&challenge, &link.peer, &me.id(), operation)
}

async fn fetch(
    node: &Node,
    link: &Link,
    state: &Arc<State>,
    to: &Path,
    options: FetchOptions,
) -> Result<ReceiveReport, Error> {
    let folder = Folder::open(to, FolderOptions::default()).unwrap();
    let peer = link.peer.clone();
    let session = dial(node, link).await;
    let choose = async move |offer: &Offer, items: Vec<Item>| {
        let to: Box<dyn Destination> = Box::new(folder.delivery(&peer, offer.delivery()));
        Ok((items, to))
    };
    session
        .fetch(state, link.token.as_ref(), options, choose)
        .await
}

#[tokio::test]
async fn a_token_opens_one_folder_and_nothing_else() {
    let receiver = Receiver::start(false).await;
    let token = receiver.token(Grant::Push("only-here".into()), None);
    let sender = node(None).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a");
    std::fs::write(&path, "x").unwrap();
    let link = receiver.link(Mode::Push, Some(&token)).await;
    assert!(send(&sender, &link, &[&path], "d").await.arrived());
    assert_eq!(receiver.names(), ["only-here/a"]);
    // The same token does not fetch.
    let state = Arc::new(State::new(Memory::default()));
    let to = tempfile::tempdir().unwrap();
    let fetched = fetch(&sender, &link, &state, to.path(), FetchOptions::default()).await;
    assert!(
        matches!(fetched, Err(Error::Declined(DeclineReason::TokenInvalid))),
        "{fetched:?}"
    );
    receiver.host.state.revoke(&token.id()).unwrap();
    let report = send(&sender, &link, &[&path], "d2").await;
    assert_eq!(report.declined, Some(DeclineReason::TokenInvalid));
}

#[tokio::test]
async fn a_proof_works_once() {
    let receiver = Receiver::start(false).await;
    let token = receiver.token(Grant::Push(".".into()), None);
    let sender = node(None).await;
    let link = receiver.link(Mode::Push, Some(&token)).await;
    // A good proof gets as far as the items, of which none can be taken.
    let (good, bad) = (DeclineReason::Unsupported, DeclineReason::TokenInvalid);
    let mut raw = Raw::dial(&sender, &link).await;
    let mut steps = 0;
    let mut offered = async |raw: &mut Raw, auth: &Auth, expected| {
        steps += 1;
        let id = format!("t{steps}");
        let mut offer = offer(&id, &id, vec![file("1", "../x", Some(0))]);
        offer.auth = Some(auth.clone());
        raw.say(Message::Offer(offer)).await;
        let Some(Message::Decline { reason, .. }) = raw.hear().await else {
            panic!("not declined");
        };
        assert_eq!(reason, expected, "step {steps}");
    };
    let hello = raw.greet(&capability::ALL).await;
    let auth = prove(&token, &hello, &link, &sender, Operation::Offer);
    offered(&mut raw, &auth, good).await;
    offered(&mut raw, &auth, bad).await;
    // A new greeting on the same stream brings a new challenge.
    raw.greet(&capability::ALL).await;
    offered(&mut raw, &auth, bad).await;
    let hello = raw.greet(&capability::ALL).await;
    let auth = prove(&token, &hello, &link, &sender, Operation::Offer);
    offered(&mut raw, &auth, good).await;
    // Without a greeting there is nothing to prove against.
    let mut raw = Raw::dial(&sender, &link).await;
    offered(&mut raw, &auth, bad).await;
}

#[tokio::test]
async fn one_use_lets_one_delivery_in_and_lets_it_finish() {
    let receiver = Receiver::start(false).await;
    let token = receiver.token(Grant::Push(".".into()), Some(1));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a");
    std::fs::write(&path, noise(100_000)).unwrap();
    let link = receiver.link(Mode::Push, Some(&token)).await;
    let sender = node(None).await;
    let answer = &receiver.host.answer;
    // A refused offer gives the use back.
    answer.send_replace(Some(Err(DeclineReason::UserDeclined)));
    let report = send(&sender, &link, &[&path], "refused").await;
    assert_eq!(report.declined, Some(DeclineReason::UserDeclined));
    // Two race: the second finds it reserved, then gone.
    answer.send_replace(None);
    let racing = {
        let (sender, link, path) = (sender.clone(), link.clone(), path.clone());
        tokio::spawn(async move { send(&sender, &link, &[&path], "winner").await })
    };
    let offers = &receiver.host.offers;
    until("the first is asked", || offers.lock().unwrap().len() == 2).await;
    let report = send(&sender, &link, &[&path], "loser").await;
    assert_eq!(report.declined, Some(DeclineReason::Busy));
    answer.send_replace(Some(Ok(())));
    assert!(racing.await.unwrap().arrived());
    let report = send(&sender, &link, &[&path], "loser").await;
    assert_eq!(report.declined, Some(DeclineReason::TokenUsedUp));
    // The winner may come back, also after a restart; another peer may not.
    let receiver = receiver.restart().await;
    let link = receiver.link(Mode::Push, Some(&token)).await;
    assert!(send(&sender, &link, &[&path], "winner").await.arrived());
    let report = send(&node(None).await, &link, &[&path], "winner").await;
    assert_eq!(report.declined, Some(DeclineReason::TokenUsedUp));
    assert_eq!(receiver.names(), ["a"]);
}

#[tokio::test]
async fn revoking_a_token_stops_what_it_started() {
    let mut receiver = Receiver::start(false).await;
    let token = receiver.token(Grant::Push(".".into()), None);
    let link = receiver.link(Mode::Push, Some(&token)).await;
    let sender = node(None).await;
    let (mut endless, reader) = tokio::io::duplex(1 << 20);
    tokio::io::AsyncWriteExt::write_all(&mut endless, &noise(600_000))
        .await
        .unwrap();
    let items = vec![from_reader("endless", Box::pin(reader)).unwrap()];
    let session = dial(&sender, &link).await;
    let secret = token.secret.clone();
    let sending = tokio::spawn(async move {
        session
            .send(items, Some(&secret), SendOptions::default())
            .await
    });
    let inbox = receiver.host.inbox.clone();
    until("it started", || !partials(&inbox).is_empty()).await;
    receiver.host.state.revoke(&token.id()).unwrap();
    let report = sending.await.unwrap().unwrap();
    assert_eq!(report.items[0].end, SendEnd::Cancelled);
    assert!(receiver.report().await.cancelled);
}

#[tokio::test]
async fn a_share_is_fetched_once_per_use_and_carried_on_by_its_id() {
    let receiver = Receiver::start(false).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "album").unwrap();
    *receiver.host.share.lock().unwrap() = vec![dir.path().join("a")];
    *receiver.host.text.lock().unwrap() = Some("a note".into());
    let token = receiver.token(Grant::Pull("album".into()), Some(1));
    let link = receiver.link(Mode::Pull, Some(&token)).await;
    let to = tempfile::tempdir().unwrap();
    let state = Arc::new(State::new(Memory::default()));
    let me = node(None).await;
    let first = fetch(&me, &link, &state, to.path(), FetchOptions::default())
        .await
        .unwrap();
    assert!(first.arrived() && first.error.is_none(), "{first:?}");
    let saved = |name: &str| std::fs::read_to_string(to.path().join(name)).unwrap();
    assert_eq!(saved("a"), "album");
    assert_eq!(saved("message.txt"), "a note");
    let shared = &receiver.host.shared;
    until("the sender knows", || shared.lock().unwrap().len() == 1).await;
    assert!(shared.lock().unwrap()[0].arrived());
    // The same delivery again costs no use and makes no copy.
    let again = FetchOptions {
        delivery_id: Some(first.delivery_id.clone()),
        ..FetchOptions::default()
    };
    let second = fetch(&me, &link, &state, to.path(), again.clone())
        .await
        .unwrap();
    assert!(second.arrived());
    assert_eq!(second.delivery_id, first.delivery_id);
    assert_eq!(std::fs::read_dir(to.path()).unwrap().count(), 2);
    // A new delivery needs a use of its own.
    let third = fetch(&me, &link, &state, to.path(), FetchOptions::default()).await;
    assert!(
        matches!(third, Err(Error::Declined(DeclineReason::TokenUsedUp))),
        "{third:?}"
    );
    // On another token that delivery is unknown: nothing is taken unasked.
    let token = receiver.token(Grant::Pull("album".into()), None);
    let link = receiver.link(Mode::Pull, Some(&token)).await;
    let gone = fetch(&me, &link, &state, to.path(), again).await;
    assert!(matches!(gone, Err(Error::DeliveryGone)), "{gone:?}");
}

#[tokio::test]
async fn a_text_whose_offer_was_lost_is_fetched_again_on_the_same_use() {
    let receiver = Receiver::start(false).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "album").unwrap();
    *receiver.host.share.lock().unwrap() = vec![dir.path().join("a")];
    *receiver.host.text.lock().unwrap() = Some("a note".into());
    let token = receiver.token(Grant::Pull("note".into()), Some(1));
    let link = receiver.link(Mode::Pull, Some(&token)).await;
    let me = node(None).await;
    let mut raw = Raw::dial(&me, &link).await;
    let hello = raw.greet(&capability::ALL).await;
    raw.say(Message::Fetch {
        protocol: PROTOCOL,
        auth: Some(prove(&token, &hello, &link, &me, Operation::Fetch)),
        delivery_id: None,
    })
    .await;
    let Some(Message::Offer(lost)) = raw.hear().await else {
        panic!("no offer");
    };
    raw.conn.close(9u32.into(), b"lost");
    let state = Arc::new(State::new(Memory::default()));
    let to = tempfile::tempdir().unwrap();
    let report = fetch(&me, &link, &state, to.path(), FetchOptions::default())
        .await
        .unwrap();
    assert_eq!(report.delivery_id, lost.delivery());
    assert!(report.arrived());
}
