//! Waft devices over PeerDrop v2 (ADR 0022): a direct send to a Contact, or to
//! a Waft device in Nearby, is a PeerDrop transfer on a session where both
//! list `x-waft-profile`. A text's words ride `x-text`, and a send to a
//! person withdraws its other offers with `x-waft-taken` (#309). A Drop
//! folder's send names its folder with `x-drop-folder`, and a send to a
//! request link proves the link's capability token (#644). Held sends use
//! `x-hold` on PeerDrop (#647).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ::iroh::EndpointId;
use ::iroh::endpoint::Connection;
use iroh_blobs::Hash;
use n0_future::time::timeout;
use peerdrop::wire::DeclineReason::DeliveryConflict;
use peerdrop::{Canceller, Event, Events, SendEnd, SendOptions, SendReport, v2};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use super::{Said, error, sent};
use crate::contacts::{OLDER_WAFT, is_older_waft};
use crate::drop_folder::DropTag;
use crate::error::CoreError;
use crate::transfer::carrier::{End, Ended, Race, Reporter, Step, until_cancelled};
use crate::transfer::content::SourceFile;
use crate::transfer::delivery::{DeliveryCheck, SentDelivery};
use crate::transfer::{
    Content, ItemSource, MAX_TEXT, Recipient, RecipientResult, TransferId, parse_request,
};
use crate::{ContactId, Inner};

/// The open experiment that carries a text's words before its offer, so the
/// receiver shows them ready to copy (`docs/protocol/x-text.md`).
pub(crate) const X_TEXT: &str = "x-text";
/// Waft's own: another of the person's devices took this delivery, so the
/// offer that follows is withdrawn, not cancelled, and leaves no History row.
pub(crate) const X_WAFT_TAKEN: &str = "x-waft-taken";
/// The open experiment that names the Drop folder a delivery comes from, so
/// the receiver can keep taking its files (`docs/protocol/x-drop-folder.md`).
pub(crate) const X_DROP_FOLDER: &str = "x-drop-folder";
/// A retry keeps the PeerDrop delivery id for deduplication. Only its
/// own standby shares the answer to this attempt.
pub(super) const X_WAFT_ATTEMPT: &str = "x-waft-attempt";
/// What a Waft device lists in its `hello`: these, My devices' (#646) and
/// holding's (#647).
pub(crate) const WAFT_EXPERIMENTS: [&str; 17] = {
    use crate::holding::x_hold::KINDS as HOLD;
    use crate::my_devices::x_waft::KINDS;
    [
        crate::waft_profile::X_WAFT_PROFILE,
        X_TEXT,
        X_WAFT_TAKEN,
        X_WAFT_ATTEMPT,
        X_DROP_FOLDER,
        KINDS[0],
        KINDS[1],
        KINDS[2],
        KINDS[3],
        KINDS[4],
        KINDS[5],
        KINDS[6],
        HOLD[0],
        HOLD[1],
        HOLD[2],
        HOLD[3],
        HOLD[4],
    ]
};

/// How long a withdrawn offer's device has to hear why.
const WITHDRAW_WAIT: Duration = Duration::from_secs(3);
/// The deliveries one connection keeps words or withdrawals for.
const KEPT: usize = 16;

/// A session with a Waft device, and whether this send opened it.
struct Link {
    session: v2::Persistent,
    conn: Connection,
    own: bool,
}

impl Link {
    /// Ends a session this send opened; a presence link stays.
    fn done(self) {
        if self.own {
            n0_future::task::spawn(async move {
                let _ = timeout(WITHDRAW_WAIT, self.session.end()).await;
            });
        }
    }
}

/// The words of each text file, by item id.
fn texts_of(files: &[SourceFile]) -> Vec<(String, String)> {
    let text = |f: &SourceFile| match &f.source {
        ItemSource::Text { text } if text.len() <= MAX_TEXT => Some(text.clone()),
        _ => None,
    };
    let of = |f: &SourceFile| Some((super::item_id(&f.name), text(f)?));
    files.iter().filter_map(of).collect()
}

/// An `x-text` message: the words of `texts`, for the delivery that follows.
pub(super) fn text_body(delivery: &str, texts: &[(String, String)]) -> Map<String, Value> {
    let texts: Vec<_> = (texts.iter())
        .map(|(item, text)| json!({ "item": item, "text": text }))
        .collect();
    let body = json!({ "delivery_id": delivery, "texts": texts });
    body.as_object().cloned().unwrap_or_default()
}

/// Reads an `x-text` message: its delivery, and each text by item id. Words
/// longer than a text send's are left out.
pub(super) fn read_texts(body: &Map<String, Value>) -> Option<(String, HashMap<String, String>)> {
    let delivery = body.get("delivery_id")?.as_str()?.to_owned();
    let texts = body.get("texts")?.as_array()?;
    let one = |t: &Value| {
        let (item, text) = (t.get("item")?.as_str()?, t.get("text")?.as_str()?);
        (text.len() <= MAX_TEXT).then(|| (item.to_owned(), text.to_owned()))
    };
    Some((delivery, texts.iter().filter_map(one).collect()))
}

/// An `x-drop-folder` message: the Drop folder `tag` sends the delivery that follows.
fn folder_body(delivery: &str, tag: &DropTag) -> Map<String, Value> {
    let body = json!({ "delivery_id": delivery, "folder": { "id": tag.id, "name": tag.name } });
    body.as_object().cloned().unwrap_or_default()
}

/// Reads an `x-drop-folder` message: its delivery, and the folder, cleaned.
fn read_folder(body: &Map<String, Value>) -> Option<(String, DropTag)> {
    let delivery = body.get("delivery_id")?.as_str()?.to_owned();
    let tag: DropTag = serde_json::from_value(body.get("folder")?.clone()).ok()?;
    (!tag.id.is_empty()).then_some((delivery, tag))
}

/// The capability token in a request link (#140), where it is a PeerDrop one;
/// an older Waft's link holds a token only `waft/control/1` takes.
pub(super) fn request_token(recipient: &Recipient) -> Option<peerdrop::token::Secret> {
    let Recipient::Request { link } = recipient else {
        return None;
    };
    peerdrop::token::Secret::parse(&parse_request(link).ok()?.1).ok()
}

/// What one connection was told of its deliveries before their offers.
#[derive(Default)]
pub(super) struct Told {
    pub attempts: HashMap<String, (String, Option<iroh_blobs::Hash>)>,
    /// The words of texts, by delivery and item.
    pub texts: HashMap<String, HashMap<String, String>>,
    /// The Drop folder each delivery comes from.
    pub folders: HashMap<String, DropTag>,
    /// Deliveries another of this person's devices took.
    pub taken: Vec<String>,
}

impl Told {
    /// Reply on this attempt's stream. A synced save can settle a retry,
    /// but only the device that kept the bytes may sign a holder receipt.
    pub(super) fn attempt(
        &mut self,
        inner: &Inner,
        peer: &str,
        body: &Map<String, Value>,
    ) -> Option<Map<String, Value>> {
        use crate::transfer::held_receive::{delivery_key, scope};
        let delivery = body.get("delivery_id")?.as_str()?;
        let attempt = body.get("attempt")?.as_str()?;
        let plain = body
            .get("plain")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok());
        if let Some(root) = plain
            && let Some(contact) = inner.waft_contact(peer)
        {
            let sender = scope(&contact, &inner.node.device_id());
            // Or it all came with a first try, which goes out without its root.
            let arrived = |root| {
                let key = delivery_key(&sender, delivery, root);
                inner.held_receives.confirmed(&key)
            };
            if arrived(Some(root)) || arrived(None) {
                inner.paused_receives.settle(peer, delivery);
                return Some(Map::from_iter([("saved".into(), true.into())]));
            }
        }
        if self.attempts.len() >= KEPT && !self.attempts.contains_key(delivery) {
            return None;
        }
        self.attempts
            .insert(delivery.into(), (attempt.into(), plain));
        Some(Map::new())
    }

    /// Answers delivery extensions, or `None` for an unknown or invalid request.
    pub(super) fn hear(&mut self, kind: &str, body: &Map<String, Value>) -> Option<()> {
        match kind {
            X_TEXT => {
                let (delivery, texts) = read_texts(body)?;
                if self.texts.len() >= KEPT && !self.texts.contains_key(&delivery) {
                    return None;
                }
                self.texts.insert(delivery, texts);
            }
            X_DROP_FOLDER => {
                let (delivery, tag) = read_folder(body)?;
                if self.folders.len() >= KEPT && !self.folders.contains_key(&delivery) {
                    return None;
                }
                self.folders.insert(delivery, tag);
            }
            X_WAFT_TAKEN => {
                let delivery = body.get("delivery_id")?.as_str()?.to_owned();
                if self.taken.len() >= KEPT {
                    self.taken.remove(0);
                }
                self.taken.push(delivery);
            }
            _ => return None,
        }
        Some(())
    }
}

/// Names this attempt at `delivery` to the receiver, and to a Contact which
/// bytes it brings (`root`). True when they already have it.
async fn tell_attempt(
    link: &Link,
    id: &TransferId,
    delivery: &str,
    root: Option<Hash>,
) -> Ended<bool> {
    let mut body = delivery_body(delivery);
    body.insert("attempt".into(), id.0.clone().into());
    if let Some(root) = root {
        body.insert("plain".into(), root.to_string().into());
    }
    // The reply belongs to this request, even on a busy shared session.
    // Older receivers acknowledge with an empty object.
    let Ok(Some(reply)) = link.session.extension(X_WAFT_ATTEMPT, body).await else {
        return Err(End::Unreachable(CoreError::network(
            "the device missed the attempt id",
        )));
    };
    Ok(root.is_some() && reply.get("saved").and_then(Value::as_bool) == Some(true))
}

fn delivery_body(delivery: &str) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("delivery_id".into(), delivery.into());
    body
}

impl Inner {
    /// Sends `content` to the Waft device `peer` over PeerDrop v2. `race` is
    /// the send to a person that this offer is one of (#309).
    #[allow(clippy::too_many_arguments)]
    pub(in crate::transfer) async fn send_waft(
        self: &Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: &Recipient,
        peer: EndpointId,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
        race: Option<&Race>,
    ) -> Ended {
        if matches!(recipient, Recipient::Request { .. }) && request_token(recipient).is_none() {
            return Err(End::Failed(CoreError::invalid(
                "that link was made by an older version of Waft; update Waft on the other device and ask for a new link",
            )));
        }
        if race.is_none_or(|r| r.winner().is_none()) {
            report.report(Step::Connecting);
        }
        let Some(link) = self
            .waft_link(peer, race.is_none().then_some(id), cancel)
            .await?
        else {
            return Err(End::Failed(CoreError::invalid(OLDER_WAFT)));
        };
        self.send_kept(id, content, recipient, peer, link, cancel, report, race)
            .await
    }

    /// A session for Waft with `peer`: its presence link, or a new one.
    /// `None`: it takes none, so it is not a PeerDrop v2 Waft device.
    async fn waft_link(
        self: &Arc<Self>,
        peer: EndpointId,
        transfer: Option<&TransferId>,
        cancel: &watch::Receiver<bool>,
    ) -> Ended<Option<Link>> {
        #[cfg(test)]
        if crate::platform::lock(&self.cut_off).contains(&peer) {
            let error = CoreError::network("couldn't connect to the device");
            return Err(End::Unreachable(error));
        }
        #[cfg(target_family = "wasm")]
        let _ = transfer;
        #[cfg(not(target_family = "wasm"))]
        if let Some((conn, session)) = self
            .peer_links
            .connection(peer, transfer)
            .map_err(End::Unreachable)?
        {
            return Ok(Some(Link {
                session,
                conn,
                own: false,
            }));
        }
        if let Some(presence) = self.contacts.presence(peer) {
            let own = false;
            return Ok(Some(Link {
                session: presence.session().clone(),
                conn: presence.conn().clone(),
                own,
            }));
        }
        let addr = self.nearby.waft_addr(peer).unwrap_or_else(|| peer.into());
        let dial = async { Ok(self.waft_session(addr, true).await) };
        match until_cancelled(cancel.clone(), dial).await? {
            Ok(link) => Ok(link.map(|(conn, session)| Link {
                session,
                conn,
                own: true,
            })),
            Err(e) if is_older_waft(&e) => {
                self.mark_older_contact(peer);
                Err(End::Failed(e))
            }
            Err(e) => Err(End::Unreachable(e)),
        }
    }

    /// Sends `content` over `link`, as [`Inner::send_peerdrop`] sends to any
    /// app, and again from where it stopped after a pause.
    #[allow(clippy::too_many_arguments)]
    async fn send_kept(
        self: &Arc<Self>,
        id: &TransferId,
        content: &Content,
        recipient: &Recipient,
        peer: EndpointId,
        mut link: Link,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
        race: Option<&Race>,
    ) -> Ended {
        let direct = race.is_none().then_some(id);
        let files = match &content.files {
            Some(files) => files.clone(),
            None => {
                let files = until_cancelled(cancel.clone(), async {
                    Ok(self.list_files(&content.sources).await?)
                });
                match files.await {
                    Ok(files) => files,
                    Err(end) => {
                        link.done();
                        return Err(end);
                    }
                }
            }
        };
        let texts = texts_of(&files);
        let token = request_token(recipient);
        let (outgoing, items, changed) = self.outgoing_for_send(id, files);
        // Its attempts share it, so a receiver never saves one twice.
        let mut delivery = (content.delivery.clone()).unwrap_or_else(|| id.0.clone());
        let mut again = content.delivery.is_some();
        let to_contact = matches!(recipient, Recipient::Contact { .. });
        let mut root = (to_contact && content.read()).then_some(content.root);
        loop {
            if race.is_none_or(|r| r.winner().is_none()) {
                report.report(Step::Waiting);
            }
            if (delivery != id.0 || root.is_some()) && link.session.negotiated().has(X_WAFT_ATTEMPT)
            {
                let saved = match tell_attempt(&link, id, &delivery, root).await {
                    Ok(saved) => saved,
                    Err(end) => {
                        link.done();
                        return Err(end);
                    }
                };
                if saved {
                    link.done();
                    if race.is_some_and(|r| !r.claim(peer)) {
                        return Err(End::Cancelled);
                    }
                    self.outbox.unsure(id, None);
                    return Ok(End::Done);
                }
            }
            if !texts.is_empty() && link.session.negotiated().has(X_TEXT) {
                let told = link.session.extension(X_TEXT, text_body(&delivery, &texts));
                if let Err(e) = told.await {
                    log::debug!("the words of a text didn't go ahead of it: {e}");
                }
            }
            // Without it, the receiver asks about each file as about any send.
            if let Some(tag) = &content.drop_folder
                && link.session.negotiated().has(X_DROP_FOLDER)
            {
                let told = link
                    .session
                    .extension(X_DROP_FOLDER, folder_body(&delivery, tag));
                if let Err(e) = told.await {
                    log::debug!("a Drop folder's send went without its name: {e}");
                }
            }
            let canceller = Canceller::default();
            let (accepted, answers) = mpsc::unbounded_channel();
            let options = SendOptions {
                delivery_id: Some(delivery.clone()),
                cancel: canceller.token(),
                events: accepting(report.clone(), content.total, accepted),
                ..SendOptions::default()
            };
            let sending = link.session.send(outgoing.clone(), token.as_ref(), options);
            let offer = Offer {
                id,
                peer,
                link: &link,
                delivery: &delivery,
                race,
                canceller: canceller.clone(),
                report,
            };
            let racing = self.answered(offer, answers, sending);
            let ((result, withdrawn), paused) = self
                .with_route(&link.conn, report, canceller, cancel, true, racing)
                .await;
            // PeerDrop can see the stream end before QUIC reports the
            // connection closed. Check both before we close our own link.
            let failure = match &result {
                Ok(report) => report.error.as_ref(),
                Err(error) => Some(error),
            };
            let gone = link.conn.close_reason().is_some()
                || (to_contact && matches!(failure, Some(peerdrop::Error::Connection(_))));
            link.done();
            if withdrawn {
                return Err(End::Cancelled);
            }
            // A retry of files touched since, though the same: a new delivery.
            let conflict = (result.as_ref()).is_ok_and(|r| r.declined == Some(DeliveryConflict));
            if conflict && (again || root.is_some()) {
                link = match self.waft_link(peer, direct, cancel).await? {
                    Some(link) => link,
                    None => return Err(End::Unreachable(CoreError::network("the device left"))),
                };
                // Or a holder brought it meanwhile: the receiver says so now,
                // and again at the top.
                let asks = root.is_some() && link.session.negotiated().has(X_WAFT_ATTEMPT);
                if asks && tell_attempt(&link, id, &delivery, root).await? {
                    continue;
                }
                if std::mem::take(&mut again) {
                    delivery = TransferId::random().0;
                    self.history
                        .replace_delivery(id, peer.to_string(), delivery.clone());
                    continue;
                }
                link.done();
            }
            if paused && was_paused(&result) {
                let _ = self.backgrounded.subscribe().wait_for(|away| !*away).await;
                // A holder may have brought its copy meanwhile: the receiver
                // knows it by its bytes.
                if to_contact {
                    let read = async { Ok(self.late_root(content).await?) };
                    root = Some(until_cancelled(cancel.clone(), read).await?);
                }
                link = match self.waft_link(peer, direct, cancel).await? {
                    Some(link) => link,
                    None => return Err(End::Unreachable(CoreError::network("the device left"))),
                };
                continue;
            }
            let to = Sent {
                id,
                recipient,
                peer,
                race,
                folder: content.drop_folder.as_ref(),
                gone,
                ours: *cancel.borrow(),
            };
            let ended = self.sent_to(to, result, &items, report);
            if changed.load(std::sync::atomic::Ordering::SeqCst)
                && matches!(ended, Err(End::Failed(_)))
            {
                return Err(End::Failed(CoreError::invalid(
                    "a file changed while it was being sent — send it again",
                )));
            }
            return ended;
        }
    }

    /// Follows an offer to its answer: it claims `race` once accepted, and is
    /// withdrawn once another device claimed it. True when withdrawn.
    async fn answered<T>(
        &self,
        offer: Offer<'_>,
        mut answers: mpsc::UnboundedReceiver<()>,
        sending: impl Future<Output = T>,
    ) -> (T, bool) {
        let Offer {
            id,
            peer,
            link,
            delivery,
            race,
            canceller,
            report,
        } = offer;
        let mut sending = std::pin::pin!(sending);
        let (mut answered, mut withdrawn) = (false, false);
        loop {
            let decided = async {
                match race {
                    Some(race) => race.decided().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                done = &mut sending => return (done, withdrawn),
                Some(()) = answers.recv(), if !answered && !withdrawn => {
                    answered = true;
                    if race.is_some_and(|r| !r.claim(peer)) {
                        // shortcut: a second Accept in the same instant is
                        // cancelled on its device.
                        withdrawn = true;
                        canceller.cancel();
                        continue;
                    }
                    // It asked its person or took it: it doesn't have it already.
                    self.outbox.unsure(id, None);
                    if race.is_some() {
                        report.report(Step::Taken {
                            by: ContactId(peer.to_string()),
                            name: (self.contacts.get(&ContactId(peer.to_string()))).map(|c| c.name),
                        });
                    }
                }
                () = decided, if !answered && !withdrawn => {
                    withdrawn = true;
                    if link.session.negotiated().has(X_WAFT_TAKEN) {
                        let told = link.session.extension(X_WAFT_TAKEN, delivery_body(delivery));
                        let _ = timeout(WITHDRAW_WAIT, told).await;
                    }
                    canceller.cancel();
                }
            }
        }
    }

    /// How a send to a Waft device ended, from its report.
    fn sent_to(
        &self,
        to: Sent<'_>,
        result: Result<SendReport, peerdrop::Error>,
        items: &[u32],
        report: &Reporter,
    ) -> Ended {
        let Sent {
            id,
            recipient,
            peer,
            race,
            folder,
            gone,
            ours,
        } = to;
        let device = || ContactId(peer.to_string());
        let said = match result {
            Ok(said) => Said::from(said),
            // Gone before it answered: the Outbox keeps it for a Contact.
            Err(e) if gone => return Err(End::Unreachable(error(e))),
            Err(e) => return Err(End::Failed(error(e))),
        };
        if let Some(reason) = said.declined {
            use peerdrop::wire::DeclineReason as R;
            // Only a person's no answers for the person; busy is one device out.
            if let Some(race) = race
                && reason == R::UserDeclined
                && !race.claim(peer)
            {
                return Err(End::Cancelled);
            }
            // A person's no to a Drop folder pauses it until its owner resumes it.
            if let Some(tag) = folder
                && reason == R::UserDeclined
                && let Err(e) = self.drop_folders.set_declined(&tag.id, true)
            {
                log::warn!("couldn't pause a declined Drop folder: {e}");
            }
            // An offer slot can be full during a burst after a restart.
            // Nobody said no, so keep a contact's delivery in the Outbox.
            if reason == R::Busy && matches!(recipient, Recipient::Contact { .. }) {
                return Err(End::Unreachable(CoreError::Busy));
            }
            // A refusal reads as a no.
            if matches!(reason, R::UserDeclined | R::Unauthorized | R::Busy) {
                return Ok(End::Declined);
            }
            return sent(&said, items, report);
        }
        // Their cancel: what arrived before it stays, and with nothing yet it
        // is a no (ADR 0021).
        let theirs = !ours && said.cancelled;
        let arrived = |e: &SendEnd| matches!(e, SendEnd::Saved | SendEnd::Received);
        if theirs && !said.ends.iter().any(arrived) {
            return Ok(End::Declined);
        }
        let said = Said {
            cancelled: said.cancelled || theirs,
            ..said
        };
        if said.ends.contains(&SendEnd::Unconfirmed) {
            self.outbox.unsure(id, Some(device()));
        }
        match sent(&said, items, report) {
            // Gone partway: the Outbox tries again, and their device carries
            // on from the part it has.
            Err(End::Failed(e) | End::Tallied(e, _))
                if gone
                    && said.error.is_some()
                    && !said.cancelled
                    && e != CoreError::Unconfirmed
                    && matches!(recipient, Recipient::Contact { .. }) =>
            {
                Err(End::Unreachable(e))
            }
            ended => ended,
        }
    }

    /// Asks a Waft device over PeerDrop how the delivery `sent` ended there.
    /// `None`: it has no session for Waft.
    pub(in crate::transfer) async fn check_waft(
        self: &Arc<Self>,
        sent: &SentDelivery,
        peer: EndpointId,
    ) -> crate::error::Result<Option<(DeliveryCheck, Option<RecipientResult>)>> {
        let (_, cancel) = watch::channel(false);
        let link = match self.waft_link(peer, None, &cancel).await {
            Ok(Some(link)) => link,
            Ok(None) => return Ok(None),
            Err(_) => return Err(CoreError::network("the device is offline")),
        };
        let delivery = sent.replacements.get(&peer.to_string()).unwrap_or(&sent.id);
        let answer = link.session.check(delivery).await;
        link.done();
        super::checked(sent, answer).map(Some)
    }
}

/// A send that ended, as [`Inner::sent_to`] reads it.
struct Sent<'a> {
    id: &'a TransferId,
    recipient: &'a Recipient,
    peer: EndpointId,
    race: Option<&'a Race>,
    /// The Drop folder it came from.
    folder: Option<&'a DropTag>,
    /// The connection closed under it.
    gone: bool,
    /// Cancelled here.
    ours: bool,
}

/// One offer of a send, as [`Inner::answered`] follows it.
struct Offer<'a> {
    id: &'a TransferId,
    peer: EndpointId,
    link: &'a Link,
    delivery: &'a str,
    race: Option<&'a Race>,
    canceller: Canceller,
    report: &'a Reporter,
}

/// The events of a send, also saying on `accepted` when the receiver took it.
fn accepting(report: Reporter, total: u64, accepted: mpsc::UnboundedSender<()>) -> Events {
    let resumed = std::sync::atomic::AtomicU64::new(0);
    Events::new(move |event| {
        if matches!(event, Event::Accepted) {
            let _ = accepted.send(());
        }
        super::on_event(&report, total, &resumed, event);
    })
}

fn was_paused(result: &Result<SendReport, peerdrop::Error>) -> bool {
    matches!(result, Err(peerdrop::Error::Paused))
        || (result.as_ref()).is_ok_and(|r| r.items.iter().any(|i| i.end == SendEnd::Paused))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_texts_words_go_ahead_of_it_and_only_if_they_fit() {
        let long = "x".repeat(MAX_TEXT + 1);
        let texts = vec![("a".into(), "hello".into()), ("b".into(), long)];
        let (delivery, read) = read_texts(&text_body("d1", &texts)).unwrap();
        assert_eq!(delivery, "d1");
        assert_eq!(read.len(), 1);
        assert_eq!(read["a"], "hello");
        assert!(read_texts(&Map::new()).is_none());
    }

    #[test]
    fn a_connection_keeps_what_it_was_told_of_a_few_deliveries() {
        let mut told = Told::default();
        for n in 0..KEPT {
            let body = text_body(&n.to_string(), &[("a".into(), "hi".into())]);
            assert_eq!(told.hear(X_TEXT, &body), Some(()));
        }
        let more = text_body("more", &[("a".into(), "hi".into())]);
        assert_eq!(told.hear(X_TEXT, &more), None, "one more is refused");
        for n in 0..=KEPT {
            told.hear(X_WAFT_TAKEN, &delivery_body(&n.to_string()));
        }
        assert_eq!(told.taken.len(), KEPT, "the oldest withdrawal goes");
        assert!(!told.taken.contains(&"0".into()));
        assert_eq!(told.hear("x-other", &Map::new()), None);
    }

    #[test]
    fn a_drop_folders_name_goes_ahead_of_its_send_cleaned() {
        let tag = DropTag {
            id: "f1".into(),
            name: "Scans".into(),
        };
        let mut told = Told::default();
        assert_eq!(told.hear(X_DROP_FOLDER, &folder_body("d1", &tag)), Some(()));
        assert_eq!(told.folders["d1"], tag);
        // A name from a peer is cleaned; a folder with no id is no folder.
        let body =
            json!({ "delivery_id": "d2", "folder": { "id": "f2", "name": "Sc\u{202e}ans" } });
        assert!(
            told.hear(X_DROP_FOLDER, body.as_object().unwrap())
                .is_some()
        );
        assert_eq!(told.folders["d2"].name, "Scans");
        let body = json!({ "delivery_id": "d3", "folder": { "id": "", "name": "x" } });
        assert_eq!(told.hear(X_DROP_FOLDER, body.as_object().unwrap()), None);
    }

    #[test]
    fn a_request_link_holds_a_peerdrop_token_or_an_older_one() {
        let secret = peerdrop::token::Secret::generate();
        let device = ::iroh::SecretKey::generate().public();
        let link = |token: &str| Recipient::Request {
            link: format!("https://usewaft.app/request#{device}.{token}.QQ"),
        };
        assert!(request_token(&link(&secret.expose())) == Some(secret));
        assert!(request_token(&link("abcdefgh")).is_none());
        assert!(request_token(&Recipient::Link).is_none());
    }
}
