//! The two PeerDrop transfers of a sealed send. The session binds the
//! x-hold prelude, its numbered files and the recipient's signed answer.
use super::*;
use crate::held::{HeldFor, HeldOutcome, Receipt};
use crate::holding::x_hold::{self, HoldRequest, X_HOLD, X_HOLD_ENDED};
use crate::seal::Sealed;
use crate::transfer::offer_policy::Gate;
use crate::transfer::{HandOff, HoldAsk, Withdrawn};
use data_encoding::BASE64;
use iroh_blobs::Hash;
use serde_json::{Map, Value, json};
use std::time::Duration;

mod destination;
mod receive;

type Body = Map<String, Value>;
type AnswerBody = BoxFuture<Option<Body>>;
type Proof = oneshot::Sender<Body>;
/// The same in tests: a busy test machine can take seconds to store a send
/// (#716, #831).
const WAIT: Duration = Duration::from_secs(15);
/// How long opening a session may take. Tests dial devices that are off.
const DIAL_WAIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 15 });

#[derive(serde::Deserialize)]
pub(super) struct Hold {
    delivery_id: String,
    id: String,
    #[serde(rename = "for")]
    target: String,
    size: u64,
    #[serde(deserialize_with = "header")]
    header: Sealed,
    #[serde(default)]
    held: bool,
    #[cfg(not(target_family = "wasm"))]
    #[serde(default)]
    standby: bool,
    expires_at_ms: Option<u64>,
    #[cfg(not(target_family = "wasm"))]
    #[serde(default)]
    also: Vec<String>,
    #[cfg(not(target_family = "wasm"))]
    push: Option<String>,
}

fn header<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Sealed, D::Error> {
    use serde::{Deserialize, de::Error};
    let text = String::deserialize(d)?;
    let bytes = BASE64.decode(text.as_bytes()).map_err(D::Error::custom)?;
    serde_json::from_slice(&bytes).map_err(D::Error::custom)
}

/// Whether `id` is a device id in the one spelling Waft compares by.
fn plain_id(id: &str) -> bool {
    net::parse_id(id).is_ok_and(|parsed| parsed.to_string() == id)
}

impl Hold {
    fn group(&self, inner: &Inner, peer: &str) -> Option<HeldFor> {
        let signer = self.header.sender().to_string();
        let relayed = inner.group.is_member(peer);
        let group = inner.may_hold(&signer, &self.target, relayed)?;
        (signer == peer || (relayed && group == HeldFor::MyDevices)).then_some(group)
    }

    fn gate(&self, inner: &Inner, peer: EndpointId) -> Gate {
        let target = (self.target != inner.node.device_id()).then_some(&self.target);
        inner.gate_delivery(peer, true, None, target, Some(&self.header), &self.id)
    }

    fn sizes(&self, offer: &Incoming) -> Option<Vec<u64>> {
        if offer.items.is_empty() || offer.token.is_some() {
            return None;
        }
        let mut total = 0u64;
        let mut sizes = Vec::new();
        for (i, item) in offer.items.iter().enumerate() {
            let n = item.size?;
            if item.kind != ItemKind::File || item.path.as_deref() != Some(&i.to_string()) || n < 16
            {
                return None;
            }
            total = total.checked_add(n)?;
            sizes.push(n);
        }
        (total == self.size).then_some(sizes)
    }
}

pub(super) enum Next {
    Store(Hold),
    Receive(Hold, Proof),
}

#[derive(Default)]
pub(super) struct Holds {
    parts: crate::my_devices::x_waft::Parts,
    pending: HashMap<String, (n0_future::time::Instant, Next)>,
    proofs: std::collections::VecDeque<(String, oneshot::Receiver<Body>)>,
}

impl Holds {
    pub(super) fn take(&mut self, id: &str) -> Option<Next> {
        self.pending.remove(id).map(|(_, next)| next)
    }

    pub(super) fn extension(
        &mut self,
        inner: &Inner,
        peer: &str,
        kind: &str,
        body: &Body,
    ) -> Option<AnswerBody> {
        if kind == X_HOLD_ENDED && !body.contains_key("id") {
            let proof = body
                .get("delivery_id")
                .and_then(Value::as_str)
                .and_then(|id| self.proofs.iter().position(|(d, _)| d == id))
                .and_then(|i| self.proofs.remove(i));
            return Some(Box::pin(
                async move { timeout(WAIT, proof?.1).await.ok()?.ok() },
            ));
        }
        if kind != X_HOLD {
            return None;
        }
        // A large file list can exceed one PeerDrop control frame. Parts
        // are bounded independently of My devices, even for unknown peers.
        let result = if body.contains_key("data") {
            self.parts.add(body).map(|()| Body::new())
        } else {
            self.parts
                .body(body.clone())
                .and_then(|body| self.hear(inner, peer, body))
        };
        Some(Box::pin(async move { result }))
    }

    fn hear(&mut self, inner: &Inner, peer: &str, body: Body) -> Option<Body> {
        let msg: Hold = serde_json::from_value(Value::Object(body)).ok()?;
        if msg.expires_at_ms.is_some_and(|until| {
            let grace = if msg.held {
                crate::transfer::held_receive::SKEW_MS
            } else {
                0
            };
            until.saturating_add(grace) <= crate::history::now_ms()
        }) {
            // A missing body means refusal to older holders. Leave their
            // copy in place until their own clock reaches its deadline.
            return Some(Map::from_iter([("busy".into(), true.into())]));
        }
        msg.id.parse::<Hash>().ok()?;
        // Its other spelling (base32) would pass a list of blocked or refused ids.
        if !plain_id(&msg.target) {
            return None;
        }
        let id = msg.delivery_id.clone();
        self.pending
            .retain(|_, (at, _)| at.elapsed() < Duration::from_secs(120));
        if self.pending.len() >= 16 {
            return Some(Map::from_iter([("busy".into(), true.into())]));
        }
        if id.is_empty() || self.pending.contains_key(&id) {
            return None;
        }
        let next = if msg.held {
            match msg.gate(inner, net::parse_id(peer).ok()?) {
                Gate::Open { .. } => {}
                Gate::Outdated => return Some(Map::from_iter([("outdated".into(), true.into())])),
                _ => return None,
            }
            let (send, recv) = oneshot::channel();
            if self.proofs.len() >= 32 {
                self.proofs.pop_front();
            }
            self.proofs.push_back((id.clone(), recv));
            Next::Receive(msg, send)
        } else {
            let group = msg.group(inner, peer)?;
            if inner.held.header(&msg.id, &msg.target).as_ref() == Some(&msg.header) {
                #[cfg(test)]
                if inner.fail_hold_retry.swap(false, Ordering::SeqCst) {
                    return Some(Map::from_iter([("busy".into(), true.into())]));
                }
                #[cfg(not(target_family = "wasm"))]
                if group == HeldFor::MyDevices
                    && let Some(push) = msg.push.filter(|p| crate::waft_profile::valid_push_id(p))
                {
                    inner.held.set_push(&msg.id, &msg.target, push);
                    inner.held.wake.notify_one();
                }
                #[cfg(target_family = "wasm")]
                let _ = group;
                return Some(Map::from_iter([("kept".into(), true.into())]));
            }
            Next::Store(msg)
        };
        self.pending
            .insert(id, (n0_future::time::Instant::now(), next));
        Some(Map::new())
    }
}

pub(super) fn store(
    inner: Arc<Inner>,
    offer: Incoming,
    msg: Hold,
) -> BoxFuture<std::result::Result<Accepted, DeclineReason>> {
    Box::pin(async move {
        let group = msg
            .group(&inner, &offer.peer)
            .ok_or(DeclineReason::Unauthorized)?;
        let sizes = msg.sizes(&offer).ok_or(DeclineReason::ManifestInvalid)?;
        let cancel = Canceller::default();
        let token = cancel.token();
        let dest = destination::keeping(inner, &offer, msg, group, sizes, cancel)?;
        Ok(Accepted::new(dest, token))
    })
}

struct SendHold<'a> {
    root: Hash,
    size: u64,
    header: &'a Sealed,
    target: &'a str,
    ask: Option<&'a HoldAsk>,
    expires_at_ms: Option<u64>,
}

impl SendHold<'_> {
    fn body(&self, id: &str, waft_peer: bool) -> Result<Value> {
        let header = serde_json::to_vec(self.header).map_err(CoreError::storage)?;
        let mut body = json!({
            "id": self.root.to_string(),
            "size": self.size,
            "for": self.target,
            "header": BASE64.encode(&header),
            "delivery_id": id,
            "held": self.ask.is_none(),
        });
        if let Some(deadline) = self.expires_at_ms {
            body["expires_at_ms"] = deadline.into();
        }
        if let Some(ask) = self.ask {
            body["also"] = json!(ask.also);
            body["standby"] = ask.standby.into();
            if waft_peer && let Some(push) = &ask.push {
                body["push"] = json!(push);
            }
        }
        Ok(body)
    }

    async fn tell(&self, session: &v2::Persistent, id: &str) -> Result<Option<Body>> {
        let waft_peer = session
            .negotiated()
            .has(crate::waft_profile::X_WAFT_PROFILE);
        let mut body = self.body(id, waft_peer)?;
        let told = async {
            let text = body.to_string();
            if text.len() > 60 * 1024 {
                for data in crate::my_devices::x_waft::pieces(&text) {
                    let part =
                        Body::from_iter([("id".into(), id.into()), ("data".into(), data.into())]);
                    if session.extension(X_HOLD, part).await?.is_none() {
                        return Ok(None);
                    }
                }
                body = json!({"parts":id});
            }
            session
                .extension(X_HOLD, body.as_object().cloned().unwrap_or_default())
                .await
        };
        timeout(WAIT, told)
            .await
            .map_err(|_| CoreError::network("the holder didn't answer"))?
            .map_err(CoreError::network)
    }
}

impl Inner {
    /// Use a presence session when possible. A recipient and the sender's
    /// desktop need not know each other, so either leg may need a fresh one.
    pub(crate) async fn on_hold_link<T, F>(
        self: &Arc<Self>,
        peer: EndpointId,
        mut call: impl FnMut(Connection, v2::Persistent) -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        for attempt in 0..2 {
            let (conn, session, own) = match self.contacts.presence(peer) {
                Some(presence) => (presence.conn().clone(), presence.session().clone(), false),
                None => {
                    let opened = timeout(DIAL_WAIT, self.peer_session(peer.into(), false, None))
                        .await
                        .map_err(|_| CoreError::network("offline"))??;
                    let (conn, session) =
                        opened.ok_or_else(|| CoreError::network("no PeerDrop session"))?;
                    (conn, session, true)
                }
            };
            let result = call(conn.clone(), session.clone()).await;
            let lost = conn.close_reason().is_some();
            if own {
                n0_future::task::spawn(async move {
                    let _ = timeout(WAIT, session.end()).await;
                });
            }
            if result.is_ok() || attempt == 1 || !lost {
                return result;
            }
        }
        unreachable!()
    }

    /// A sender reads its existing sealed collection. A holder (including
    /// one copying to a second holder) reads its numbered files directly.
    async fn ciphertext(&self, root: Hash, target: &str) -> Result<Vec<Outgoing>> {
        let mut files = Vec::new();
        let mut add = |size, source| {
            let name = files.len().to_string();
            files.push(Outgoing {
                item: Item {
                    id: item_id(&name),
                    kind: ItemKind::File,
                    path: Some(name),
                    size: Some(size),
                    ..Item::default()
                },
                source: Some(source),
            });
        };
        #[cfg(not(target_family = "wasm"))]
        if let Some((dir, sizes)) = self.held.files(&root.to_string(), target) {
            let stranger = self.held.delivery(&root.to_string(), target);
            for (i, size) in sizes.into_iter().enumerate() {
                let (path, stranger) = (dir.join(i.to_string()), stranger.clone());
                add(
                    size,
                    Source::new(move || {
                        let (path, stranger) = (path.clone(), stranger.clone());
                        Box::pin(async move {
                            if let Some(delivery) = stranger {
                                return Ok(Box::pin(delivery.open(path).await?) as SourceReader);
                            }
                            Ok(Box::pin(tokio::fs::File::open(path).await?) as SourceReader)
                        })
                    }),
                );
            }
            return Ok(files);
        }
        #[cfg(target_family = "wasm")]
        let _ = target;
        let store = self.node.blobs.serving();
        let collection = iroh_blobs::format::collection::Collection::load(root, store)
            .await
            .map_err(CoreError::storage)?;
        for (_, hash) in collection.iter() {
            use iroh_blobs::api::proto::BlobStatus;
            let hash = *hash;
            let BlobStatus::Complete { size } = store
                .blobs()
                .status(hash)
                .await
                .map_err(CoreError::storage)?
            else {
                return Err(CoreError::storage("incomplete sealed send"));
            };
            let store = store.clone();
            add(
                size,
                Source::new(move || {
                    // Whole chunk groups: `blobs().reader` reads 1 KiB at a
                    // time, which held a hand-off to about 5 MiB/s (#325). A
                    // short store ends the pipe early and the item fails.
                    #[cfg(not(target_family = "wasm"))]
                    let reader = {
                        use n0_future::StreamExt;
                        use tokio::io::AsyncWriteExt;
                        let (pipe, mut writer) = tokio::io::duplex(1024 * 1024);
                        let chunks = crate::transfer::blob_bytes(&store, hash);
                        n0_future::task::spawn(async move {
                            let mut chunks = std::pin::pin!(chunks);
                            while let Some(Ok(chunk)) = chunks.next().await {
                                if writer.write_all(&chunk).await.is_err() {
                                    break;
                                }
                            }
                        });
                        pipe
                    };
                    // A browser blob reader is local to its task. Only the
                    // bounded pipe crosses PeerDrop's Send boundary there.
                    #[cfg(target_family = "wasm")]
                    let reader = {
                        let (pipe, mut writer) = tokio::io::duplex(64 * 1024);
                        let mut reader = store.blobs().reader(hash);
                        n0_future::task::spawn(async move {
                            let _ = tokio::io::copy(&mut reader, &mut writer).await;
                        });
                        pipe
                    };
                    Box::pin(async move { Ok(Box::pin(reader) as SourceReader) })
                }),
            );
        }
        Ok(files)
    }

    pub(crate) async fn hand_off(
        self: &Arc<Self>,
        holder: EndpointId,
        content: &Content,
        for_device: EndpointId,
        ask: HoldAsk,
        copied: impl Fn(u64),
    ) -> Result<HandOff> {
        let sealed = content
            .sealed
            .clone()
            .ok_or_else(|| CoreError::invalid("only a sealed send can be held"))?;
        self.hold_at(
            holder,
            (content.root, content.total, sealed),
            for_device,
            ask,
            copied,
        )
        .await
    }

    pub(crate) async fn hold_at(
        self: &Arc<Self>,
        holder: EndpointId,
        (root, size, header): (Hash, u64, Sealed),
        for_device: EndpointId,
        ask: HoldAsk,
        copied: impl Fn(u64),
    ) -> Result<HandOff> {
        let target = for_device.to_string();
        let hold = &SendHold {
            root,
            size,
            header: &header,
            target: &target,
            ask: Some(&ask),
            expires_at_ms: ask.expires_at_ms,
        };
        let copied = &copied;
        self.on_hold_link(holder, |_, session| async move {
            let id = TransferId::random().0;
            let Some(reply) = hold.tell(&session, &id).await? else {
                return Ok(HandOff::Refused);
            };
            if reply.get("kept") == Some(&Value::Bool(true)) {
                return Ok(HandOff::Held);
            }
            if reply.contains_key("busy") {
                return Err(CoreError::network("holder busy"));
            }
            let files = self.ciphertext(root, hold.target).await?;
            let (progress, mut rx) = watch::channel(0u64);
            let options = SendOptions {
                delivery_id: Some(id),
                answer_within: WAIT,
                events: Events::new(move |event| {
                    if let Event::Progress { done, .. } = event {
                        progress.send_replace(done);
                    }
                }),
                ..SendOptions::default()
            };
            let mut sending = std::pin::pin!(session.send(files, None, options));
            loop {
                tokio::select! {
                    result = &mut sending => {
                        let report = result.map_err(CoreError::network)?;
                        return match report.declined {
                            Some(DeclineReason::StorageFull) => Ok(HandOff::Full),
                            Some(DeclineReason::Unauthorized) => Ok(HandOff::Refused),
                            None if report.arrived() => Ok(HandOff::Held),
                            _ => Err(CoreError::network("the holder didn't keep the send")),
                        }
                    }
                    Ok(()) = rx.changed() => copied(*rx.borrow_and_update()),
                }
            }
        })
        .await
    }

    pub(crate) async fn offer_held(
        &self,
        session: &v2::Persistent,
        root: Hash,
        size: u64,
        header: Sealed,
        target: &str,
        withdraw: impl Future<Output = Withdrawn>,
    ) -> Result<(HeldOutcome, Option<Receipt>)> {
        // Connection setup, a retry or preparing the files can cross the
        // local expiry between scheduling and actually sending the offer.
        let (local_expiry, deadline) = self
            .held
            .deadlines(&root.to_string(), target)
            .ok_or_else(|| CoreError::network("offer withdrawn"))?;
        if crate::history::now_ms() >= local_expiry {
            return Ok((HeldOutcome::Expired, None));
        }
        let hold = SendHold {
            root,
            size,
            header: &header,
            target,
            ask: None,
            expires_at_ms: Some(deadline),
        };
        let id = TransferId::random().0;
        let Some(reply) = hold.tell(session, &id).await? else {
            return Ok((HeldOutcome::Declined, None));
        };
        if reply.contains_key("busy") {
            return Err(CoreError::network("recipient busy"));
        }
        if reply.contains_key("outdated") {
            return Ok((HeldOutcome::Outdated, None));
        }
        let files = self.ciphertext(root, target).await?;
        if crate::history::now_ms() >= local_expiry {
            return Ok((HeldOutcome::Expired, None));
        }
        let cancel = Canceller::default();
        let options = SendOptions {
            delivery_id: Some(id.clone()),
            answer_within: crate::transfer::ANSWER_WAIT,
            cancel: cancel.token(),
            ..SendOptions::default()
        };
        let longest = (self.held.delivery(&root.to_string(), target))
            .map(|_| crate::transfer::ANSWER_WAIT + self.held.volunteers.time_for(size));
        let mut sending = std::pin::pin!(session.send(files, None, options));
        let report = tokio::select! {
            sent = &mut sending => sent.map_err(CoreError::network)?,
            // A stranger's recipient can't keep a place by reading slowly.
            () = async {
                match longest {
                    Some(longest) => n0_future::time::sleep(longest).await,
                    None => std::future::pending().await,
                }
            } => {
                cancel.cancel();
                let _ = timeout(WAIT, &mut sending).await;
                return Err(CoreError::network("the delivery took too long"));
            }
            why = withdraw => {
                if why == Withdrawn::Delivered && session.negotiated().has(waft::X_WAFT_TAKEN) {
                    let body = Body::from_iter([("delivery_id".into(), id.into())]);
                    let _ = timeout(WAIT, session.extension(waft::X_WAFT_TAKEN, body)).await;
                }
                cancel.cancel();
                let _ = timeout(WAIT, &mut sending).await;
                return Err(CoreError::network("offer withdrawn"))
            }
        };
        match report.declined {
            Some(DeclineReason::UserDeclined | DeclineReason::Unauthorized) => {
                return Ok((HeldOutcome::Declined, None));
            }
            Some(DeclineReason::NoAnswer) => return Ok((HeldOutcome::NoAnswer, None)),
            Some(DeclineReason::DeliveryConflict) => {}
            None if report.arrived() => {}
            None if report.cancelled => return Ok((HeldOutcome::Declined, None)),
            _ => return Err(CoreError::network("held send interrupted")),
        }
        let query = Body::from_iter([("delivery_id".into(), id.into())]);
        let proof = timeout(WAIT, session.extension(X_HOLD_ENDED, query))
            .await
            .ok()
            .and_then(|r| r.ok().flatten());
        let Some(HoldRequest::Ended {
            root: received,
            for_device,
            outcome: HeldOutcome::Delivered,
            receipt,
            ..
        }) = proof
            .as_ref()
            .and_then(|b| x_hold::request(X_HOLD_ENDED, b))
        else {
            return Err(CoreError::network("no receipt for the held send"));
        };
        if received != root.to_string() || for_device != target {
            return Err(CoreError::network("wrong held send"));
        }
        Ok((
            HeldOutcome::Delivered,
            receipt.filter(|_| self.signs_receipts()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed_sample() -> (Hash, String, Sealed) {
        let sender = ::iroh::SecretKey::generate();
        let recipient = ::iroh::SecretKey::generate().public();
        let root = Hash::new(b"ciphertext");
        let key = crate::seal::new_key();
        let files = vec![("a.txt".into(), 5)];
        let header = crate::seal::seal(&sender, &[recipient], root, &key, files, None).unwrap();
        (root, recipient.to_string(), header)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn holder_copy_clock_skew_is_never_a_user_decline() {
        use crate::tests_network::{Device, pair};
        let mut sender = Device::start("Sender").await;
        let r = Device::start("Recipient").await;
        pair(&mut sender, &r).await;
        let holder = Device::start("Holder").await;
        let target = r.id().0;
        let inner = &sender.core.inner;
        let plain = inner
            .import(&[sender.file("one.txt", b"one")])
            .await
            .unwrap();
        let content = inner
            .seal_content(&plain, &[net::parse_id(&target).unwrap()])
            .await
            .unwrap();
        let now = crate::history::now_ms();
        let hear = |age| {
            let body = SendHold {
                root: content.root,
                size: content.total,
                header: content.sealed.as_ref().unwrap(),
                target: &target,
                ask: None,
                expires_at_ms: Some(now - age),
            }
            .body("offer", true)
            .unwrap();
            Holds::default().hear(
                &r.core.inner,
                &holder.id().0,
                body.as_object().unwrap().clone(),
            )
        };
        assert_eq!(hear(180_000u64), Some(Body::new()));
        assert_eq!(
            hear(8 * 86_400_000u64).unwrap().get("busy"),
            Some(&json!(true))
        );
        for d in [sender, r, holder] {
            d.core.shutdown().await;
        }
    }

    /// A device id has a second spelling, which a refused or blocked one
    /// would pass under.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_target_has_one_spelling() {
        use crate::tests_network::Device;
        let v = Device::start("Victor").await;
        let (root, target, header) = sealed_sample();
        let volunteer = |refused| crate::Volunteer {
            on: true,
            refused,
            ..crate::Volunteer::default()
        };
        let hear = |target: &str| {
            let hold = SendHold {
                root,
                size: 21,
                header: &header,
                target,
                ask: Some(&HoldAsk::default()),
                expires_at_ms: None,
            };
            let body = hold.body("d", true).unwrap();
            let from = header.sender().to_string();
            Holds::default().hear(&v.core.inner, &from, body.as_object().unwrap().clone())
        };
        let other = data_encoding::BASE32_NOPAD.encode(net::parse_id(&target).unwrap().as_bytes());
        v.core.set_volunteer(volunteer(Vec::new())).unwrap();
        assert_eq!(hear(&target), Some(Body::new()));
        v.core
            .set_volunteer(volunteer(vec![target.clone()]))
            .unwrap();
        assert_eq!(hear(&target), None);
        assert_eq!(hear(&other), None);
        v.core.shutdown().await;
    }

    #[test]
    fn x_hold_carries_push_only_to_waft_holders_and_omits_it_otherwise() {
        let (root, target, header) = sealed_sample();
        let with_push = HoldAsk {
            push: Some("push-id-for-holder-01".into()),
            ..HoldAsk::default()
        };
        let hold = SendHold {
            root,
            size: 21,
            header: &header,
            target: &target,
            ask: Some(&with_push),
            expires_at_ms: None,
        };
        let waft = hold.body("d1", true).unwrap();
        assert_eq!(waft.get("push"), Some(&json!("push-id-for-holder-01")));
        assert_eq!(waft.get("held"), Some(&json!(false)));

        let other_app = hold.body("d2", false).unwrap();
        assert!(
            other_app.get("push").is_none(),
            "non-Waft x-hold peer never sees push"
        );

        let without_push = HoldAsk::default();
        let no_push = SendHold {
            ask: Some(&without_push),
            ..hold
        }
        .body("d3", true)
        .unwrap();
        assert!(
            no_push.get("push").is_none(),
            "absent push is omitted, not null"
        );

        let offer = SendHold { ask: None, ..hold }.body("d4", true).unwrap();
        assert_eq!(offer.get("held"), Some(&json!(true)));
        assert!(offer.get("push").is_none());
    }
}
