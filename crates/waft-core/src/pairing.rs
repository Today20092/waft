//! Pairing: the handshake that makes two devices Contacts (ADR 0005). Started
//! by short code, invite link or a Nearby request: a PAKE, a proof of the
//! shared key and, by code or from Nearby, six digits both users compare.
//! Its one output is [`Inner::add_paired`], which hands Contacts the new
//! Contact and its live link.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use n0_future::time::{sleep, timeout};
use serde::{Deserialize, Serialize};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use specta::Type;
use tokio::sync::oneshot;

use crate::Inner;
use crate::contacts::Contact;
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::now_ms;
use crate::net::{self, CONTROL_ALPN};
use crate::platform::{lock, random_bytes};
use crate::settings::Discoverability;
use crate::wire::{self, InviteHint, Profile, Reply, Request};

const INVITE_TTL_MS: u64 = 10 * 60 * 1000;
/// Invites open at once; the shown one and the one it is about to replace.
const MAX_OPEN_INVITES: usize = 2;
/// How long a pairing waits for someone to confirm.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
/// Unambiguous characters for short codes (no 0/O, 1/I/L, U).
const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LEN: usize = 8;
/// Pair requests waiting for this device's user at once.
const MAX_PAIR_REQUESTS: usize = 4;
/// Pairings that may try one invite before it is withdrawn, so its secret
/// can't be guessed (#483). Only that invite goes.
const MAX_INVITE_TRIES: u32 = 5;
/// An https link, so a phone camera can open it: Android hands it to Waft
/// (App Links), and without Waft it opens the web app. `pair_by_link` still
/// takes the older `waft://pair#` links.
const PAIR_LINK_PREFIX: &str = "https://usewaft.app/pair#";
/// A Nearby request has no secret to use as a password: the codes the two users
/// compare are what authenticate it (ADR 0005).
const NEARBY_PASSWORD: &str = "waft/nearby";
/// What each device's proof of the session key is computed over.
const JOINER_PROOF: &str = "joiner";
const HOST_PROOF: &str = "host";

/// A one-time invitation to pair with this device, valid for 10 minutes: a link
/// (also shown as a QR code) and a short code to type in person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InviteLink {
    pub url: String,
    pub code: String,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct PairRequestId(pub String);

/// A pairing this device must answer with `respond_to_pair_request`: someone
/// redeemed an invite or asked from Nearby, or (when this device joined by
/// short code or asked from Nearby) its user confirms the codes match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PairRequest {
    pub id: PairRequestId,
    pub device_id: String,
    pub name: String,
    pub photo: Option<String>,
    /// The code both screens show; `None` when they redeemed an invite link.
    pub code: Option<String>,
    pub via_link: bool,
    /// The other device asked; `false` when this one confirms a pairing it
    /// started.
    pub incoming: bool,
}

/// The code to show while a device this one asked from Nearby decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PairWaiting {
    pub device_id: String,
    pub code: String,
}

/// How a pairing started, which decides who confirms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    /// An invite link: the link is the consent; nobody confirms.
    Link,
    /// A short code typed in person: both sides confirm the verification code.
    Code,
    /// A request from Nearby: no secret, so both sides confirm the
    /// verification code.
    Nearby,
}

struct Invite {
    token: String,
    code: String,
    expires_at_ms: u64,
    /// Answers `Locate` for the short code until the invite is used or expires.
    rendezvous: Option<Router>,
    /// Pairings that named it so far.
    tries: u32,
}

/// A pair request waiting for the user: who asked (`None` for a pairing this
/// device started) and where the answer goes.
type Unanswered = (Option<String>, oneshot::Sender<bool>);

/// Link payload: where the inviting device is and the one-time token.
#[derive(Serialize, Deserialize)]
struct LinkPayload {
    addr: EndpointAddr,
    token: String,
}

/// Pairing's state: open invites and pair requests waiting for the user.
pub(crate) struct Pairing {
    events: EventBus,
    invites: Mutex<Vec<Invite>>,
    requests: Mutex<HashMap<PairRequestId, Unanswered>>,
}

impl Pairing {
    pub(crate) fn new(events: EventBus) -> Self {
        Self {
            events,
            invites: Mutex::new(Vec::new()),
            requests: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn respond(&self, id: &PairRequestId, accept: bool) -> Result<()> {
        let (_, tx) = lock(&self.requests)
            .remove(id)
            .ok_or_else(|| CoreError::not_found("pair request"))?;
        let _ = tx.send(accept);
        Ok(())
    }

    /// Asks the user about `request`; resolves `false` on decline or timeout,
    /// or at once if too many requests wait or this device already asked.
    async fn ask(&self, request: PairRequest) -> bool {
        let (tx, rx) = oneshot::channel();
        let id = request.id.clone();
        let from = request.incoming.then(|| request.device_id.clone());
        {
            let mut requests = lock(&self.requests);
            // The limits are for other devices; the user started their own.
            let busy = from.is_some()
                && (requests.len() >= MAX_PAIR_REQUESTS
                    || requests.values().any(|(other, _)| *other == from));
            if busy {
                return false;
            }
            requests.insert(id.clone(), (from, tx));
        }
        self.events
            .questions_change(|q| q.pair_requests.push(request.clone()));
        self.events.emit(CoreEvent::PairRequest(request));
        let accepted = matches!(timeout(ANSWER_TIMEOUT, rx).await, Ok(Ok(true)));
        self.close_request(&id);
        accepted
    }

    /// Forgets an unanswered request and closes its question (answered, timed
    /// out, or the other side gave up).
    fn close_request(&self, id: &PairRequestId) {
        lock(&self.requests).remove(id);
        self.events
            .questions_change(|q| q.pair_requests.retain(|r| r.id != *id));
    }

    /// The open invite `hint` names: how it is redeemed and its whole secret.
    /// It stays open until [`Self::use_invite`], so a pairing that can't prove
    /// the secret doesn't burn it (#483); each try counts, and past
    /// [`MAX_INVITE_TRIES`] that invite alone is withdrawn.
    fn try_invite(&self, hint: &InviteHint) -> Option<(Flow, String)> {
        let mut invites = lock(&self.invites);
        let now = now_ms();
        invites.retain(|i| i.expires_at_ms > now);
        let index = invites.iter().position(|i| names(i, hint))?;
        invites[index].tries += 1;
        if invites[index].tries > MAX_INVITE_TRIES {
            shut_down(invites.remove(index).rendezvous);
            return None;
        }
        let invite = &invites[index];
        Some(match hint {
            InviteHint::Code(_) => (Flow::Code, invite.code.clone()),
            InviteHint::Link(_) => (Flow::Link, invite.token.clone()),
        })
    }

    /// Uses up the invite `hint` names once a pairing proved its secret; `false`
    /// if another pairing used it first.
    fn use_invite(&self, hint: &InviteHint) -> bool {
        let mut invites = lock(&self.invites);
        let Some(index) = invites.iter().position(|i| names(i, hint)) else {
            return false;
        };
        shut_down(invites.remove(index).rendezvous);
        true
    }
}

/// Whether `hint` names `invite`.
fn names(invite: &Invite, hint: &InviteHint) -> bool {
    match hint {
        InviteHint::Code(name) => invite_name(&invite.code) == name,
        InviteHint::Link(name) => invite_name(&invite.token) == name,
    }
}

fn new_code() -> String {
    // Rejection sampling: bytes at or above the last whole multiple of the
    // alphabet's size would favour its first letters.
    let limit = 256 - 256 % CODE_ALPHABET.len();
    let mut code = String::with_capacity(CODE_LEN);
    while code.len() < CODE_LEN {
        for b in random_bytes::<16>() {
            let b = usize::from(b);
            if b < limit && code.len() < CODE_LEN {
                code.push(CODE_ALPHABET[b % CODE_ALPHABET.len()] as char);
            }
        }
    }
    code
}

/// "abcd-efgh " → "ABCDEFGH", or an error if it can't be a code.
fn normalize_code(code: &str) -> Result<String> {
    let code: String = code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let valid = code.len() == CODE_LEN && code.bytes().all(|b| CODE_ALPHABET.contains(&b));
    if !valid {
        return Err(CoreError::invalid(
            "a pairing code has 8 letters and digits",
        ));
    }
    Ok(code)
}

/// An invite's public name: the first characters of its code or link token.
fn invite_name(secret: &str) -> &str {
    secret.get(..CODE_LEN / 2).unwrap_or(secret)
}

/// The rendezvous key a short code stands for. It is published to DNS and mDNS,
/// where anyone can search for it, so only the code's public half goes in.
fn rendezvous_key(code: &str) -> SecretKey {
    let hash = iroh_blobs::Hash::new(format!("waft/pair-code/2:{}", invite_name(code)));
    SecretKey::from_bytes(hash.as_bytes())
}

fn shut_down(rendezvous: Option<Router>) {
    if let Some(router) = rendezvous {
        n0_future::task::spawn(async move {
            let _ = router.shutdown().await;
        });
    }
}

/// One device's half of the pairing PAKE (SPAKE2, ADR 0005), bound to both
/// device ids: the state to finish with and the message to send.
fn start_pake(
    password: &str,
    joiner: EndpointId,
    host: EndpointId,
    joining: bool,
) -> (Spake2<Ed25519Group>, Vec<u8>) {
    let password = Password::new(password);
    let joiner = Identity::new(joiner.as_bytes());
    let host = Identity::new(host.as_bytes());
    if joining {
        Spake2::start_a(&password, &joiner, &host)
    } else {
        Spake2::start_b(&password, &joiner, &host)
    }
}

/// The session key: the same on both sides only if they used the same password
/// and saw the same two ids and messages.
fn finish_pake(state: Spake2<Ed25519Group>, theirs: &[u8]) -> Result<[u8; 32]> {
    state
        .finish(theirs)
        .ok()
        .and_then(|key| key.try_into().ok())
        .ok_or_else(unverified)
}

/// What a side sends to prove it holds `key`. Compares in constant time.
fn proof(key: &[u8; 32], side: &str) -> blake3::Hash {
    blake3::keyed_hash(key, side.as_bytes())
}

fn unverified() -> CoreError {
    CoreError::invalid("the devices couldn't verify each other; start pairing again")
}

/// Six digits from the session key, for both users to compare. The joiner
/// commits to its PAKE message before it sees the host's, so a device in the
/// middle can't search for messages that make both screens match.
fn verification_code(key: &[u8; 32]) -> String {
    let hash = proof(key, "code");
    let first = hash.as_bytes()[..8].try_into().expect("8 bytes");
    let n = u64::from_be_bytes(first) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// Answers `Locate` on a short code's rendezvous endpoint.
#[derive(Debug, Clone)]
struct Rendezvous {
    device: Endpoint,
}

impl ProtocolHandler for Rendezvous {
    async fn accept(&self, conn: Connection) -> std::result::Result<(), AcceptError> {
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            let reply = match wire::read::<Request>(&mut recv).await {
                Ok(Request::Locate) => Reply::Located(self.device.addr()),
                _ => Reply::Refused,
            };
            let _ = wire::write(&mut send, &reply).await;
            let _ = send.finish();
        }
        Ok(())
    }
}

impl Inner {
    pub(crate) async fn create_invite_link(self: &Arc<Self>) -> Result<InviteLink> {
        let token = data_encoding::BASE32_NOPAD
            .encode(&random_bytes::<16>())
            .to_lowercase();
        let code = new_code();
        // Never hand out a link that can't be joined (#192).
        let addr = net::dialable_addr(&self.node.endpoint).await?;
        let expires_at_ms = now_ms() + INVITE_TTL_MS;
        let payload = serde_json::to_vec(&LinkPayload {
            addr,
            token: token.clone(),
        })
        .map_err(CoreError::network)?;
        let url = format!(
            "{PAIR_LINK_PREFIX}{}",
            data_encoding::BASE64URL_NOPAD.encode(&payload)
        );
        {
            let mut invites = lock(&self.pairing.invites);
            // Each invite holds an endpoint and a redeemable code: opening the Add
            // contact sheet again withdraws the oldest instead of piling them up.
            let extra = invites.len().saturating_sub(MAX_OPEN_INVITES - 1);
            for old in invites.drain(..extra) {
                shut_down(old.rendezvous);
            }
            invites.push(Invite {
                token: token.clone(),
                code: code.clone(),
                expires_at_ms,
                rendezvous: None,
                tries: 0,
            });
        }
        // The link and QR don't need the rendezvous: show them while it binds.
        // A joiner typing the code meanwhile retries until it answers.
        let (inner, device, short) = (
            Arc::downgrade(self),
            self.node.endpoint.clone(),
            code.clone(),
        );
        n0_future::task::spawn(async move {
            let rendezvous = match start_rendezvous(device, &short).await {
                Ok(router) => router,
                Err(e) => {
                    log::warn!("this invite's code won't work: {e}");
                    return;
                }
            };
            let kept = inner.upgrade().is_some_and(|inner| {
                let mut invites = lock(&inner.pairing.invites);
                // Gone already: redeemed, withdrawn or replaced.
                let open = invites.iter_mut().find(|i| i.token == token);
                open.map(|i| i.rendezvous = Some(rendezvous.clone()))
                    .is_some()
            });
            if kept {
                sleep(Duration::from_millis(INVITE_TTL_MS)).await;
            }
            let _ = rendezvous.shutdown().await;
        });
        Ok(InviteLink {
            url,
            code: format!("{}-{}", &code[..4], &code[4..]),
            expires_at_ms,
        })
    }
}

/// An endpoint whose key the short code derives, published to DNS and mDNS
/// so the joiner can find `device` by the code alone.
async fn start_rendezvous(device: Endpoint, code: &str) -> Result<Router> {
    // Tests find it in memory like every test endpoint, not through mDNS that drops packets under load.
    #[cfg(test)]
    let builder = Endpoint::builder(presets::Minimal).address_lookup(net::test_lan::Lan);
    #[cfg(not(test))]
    let builder = Endpoint::builder(presets::N0);
    let builder = builder
        .relay_mode(net::relay_mode())
        .transport_config(
            iroh::endpoint::QuicTransportConfig::builder()
                // One `Locate` per joiner; a peer can't open streams without end.
                .max_concurrent_bidi_streams(8u32.into())
                .build(),
        )
        .secret_key(rendezvous_key(code));
    #[cfg(not(any(test, target_family = "wasm")))]
    let builder = builder.address_lookup(
        iroh_mdns_address_lookup::MdnsAddressLookup::builder().service_name(net::mdns::SERVICE),
    );
    let endpoint = builder.bind().await.map_err(CoreError::network)?;
    Ok(Router::builder(endpoint)
        .accept(CONTROL_ALPN, Rendezvous { device })
        .spawn())
}

impl Inner {
    pub(crate) async fn pair_by_code(self: &Arc<Self>, code: &str) -> Result<Contact> {
        let code = normalize_code(code)?;
        let rendezvous = rendezvous_key(&code).public();
        // The rendezvous may still be binding or publishing itself; keep
        // trying a little, soon at first: 0.3 s, 0.6 s, 1.2 s, then every 2 s.
        let mut tries = 0;
        let conn = loop {
            let attempt = timeout(
                DIAL_TIMEOUT,
                self.node.endpoint.connect(rendezvous, CONTROL_ALPN),
            )
            .await;
            match attempt {
                Ok(Ok(conn)) => break conn,
                _ if tries < 7 => {
                    sleep(Duration::from_millis(300 << tries).min(Duration::from_secs(2))).await;
                    tries += 1;
                }
                _ => return Err(CoreError::network("no device answered this code")),
            }
        };
        let (mut send, mut recv) = conn.open_bi().await.map_err(wire::closed)?;
        wire::write(&mut send, &Request::Locate).await?;
        let addr = match wire::read(&mut recv).await? {
            Reply::Located(addr) => addr,
            _ => return Err(CoreError::network("no device answered this code")),
        };
        conn.close(0u32.into(), b"located");
        self.pair_with(addr, Some(code), Flow::Code).await
    }

    pub(crate) async fn pair_by_link(self: &Arc<Self>, link: &str) -> Result<Contact> {
        let link = link.trim();
        let not_ours = || CoreError::invalid("this isn't a Waft invite link");
        let (_, encoded) = link.rsplit_once("pair#").ok_or_else(not_ours)?;
        let payload: LinkPayload = data_encoding::BASE64URL_NOPAD
            .decode(encoded.as_bytes())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or_else(not_ours)?;
        self.pair_with(payload.addr, Some(payload.token), Flow::Link)
            .await
    }

    pub(crate) async fn request_nearby_pair(self: &Arc<Self>, device_id: &str) -> Result<Contact> {
        if crate::nearby::is_localsend(device_id) || crate::nearby::peerdrop_id(device_id).is_some()
        {
            return Err(CoreError::NotPairable);
        }
        if !self.nearby.list().iter().any(|d| d.id == device_id) {
            return Err(CoreError::not_found("nearby device"));
        }
        let peer = net::parse_id(device_id)?;
        self.pair_with(peer.into(), None, Flow::Nearby).await
    }

    /// The joining side of pairing. `secret` is the invite's short code or link
    /// token; a Nearby request has none.
    pub(crate) async fn pair_with(
        self: &Arc<Self>,
        addr: EndpointAddr,
        secret: Option<String>,
        flow: Flow,
    ) -> Result<Contact> {
        let peer = addr.id;
        if peer == self.node.endpoint.id() {
            return Err(CoreError::invalid("that's this device"));
        }
        let conn = timeout(DIAL_TIMEOUT, self.node.endpoint.connect(addr, CONTROL_ALPN))
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))?
            .map_err(wire::closed)?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(wire::closed)?;
        let invite = secret.as_deref().map(|secret| {
            let name = invite_name(secret).to_owned();
            match flow {
                Flow::Code => InviteHint::Code(name),
                _ => InviteHint::Link(name),
            }
        });
        let password = secret.as_deref().unwrap_or(NEARBY_PASSWORD);
        let (pake, mine) = start_pake(password, self.node.endpoint.id(), peer, true);
        let request = Request::Pair {
            invite,
            commit: blake3::hash(&mine).into(),
        };
        wire::write(&mut send, &request).await?;
        let theirs = match wire::read(&mut recv).await? {
            Reply::PairHello { pake } => pake,
            _ => return Err(CoreError::invalid("the device refused to pair")),
        };
        let key = finish_pake(pake, &theirs)?;
        let reveal = Reply::Reveal {
            pake: mine,
            proof: proof(&key, JOINER_PROOF).into(),
        };
        wire::write(&mut send, &reveal).await?;
        let profile = match wire::read(&mut recv).await? {
            Reply::Confirm {
                proof: theirs,
                profile,
            } if proof(&key, HOST_PROOF) == theirs => profile,
            _ => return Err(unverified()),
        };
        wire::write(&mut send, &Reply::Hello(self.contact_profile())).await?;
        let paired = self
            .agree(&conn, &profile, flow, false, &key, (&mut send, &mut recv))
            .await?;
        if !paired {
            return Err(CoreError::invalid("pairing was declined"));
        }
        self.add_paired(peer, conn, profile, true)
    }

    /// Handles `Pair` from `conn`'s device: the inviting (or asked) side.
    pub(crate) async fn on_pair(
        self: &Arc<Self>,
        conn: Connection,
        invite: Option<InviteHint>,
        commit: [u8; 32],
        mut send: SendStream,
        mut recv: RecvStream,
    ) {
        let peer = conn.remote_id();
        // A request without an invite comes only from a device this one lists
        // in Nearby, and only while this device is visible to everyone.
        let found = match &invite {
            Some(hint) => self.pairing.try_invite(hint),
            None => (self.settings.get().discoverability == Discoverability::Everyone
                && self.nearby.lists(peer))
            .then(|| (Flow::Nearby, NEARBY_PASSWORD.to_owned())),
        };
        let Some((flow, password)) = found else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        let (pake, mine) = start_pake(&password, peer, self.node.endpoint.id(), false);
        let hello = Reply::PairHello { pake: mine };
        if wire::write(&mut send, &hello).await.is_err() {
            return;
        }
        let Ok(Reply::Reveal {
            pake: theirs,
            proof: claimed,
        }) = wire::read(&mut recv).await
        else {
            return;
        };
        // The joiner proves the key first; until it has, nobody is asked and
        // nothing is saved.
        let key = (blake3::hash(&theirs) == commit)
            .then(|| finish_pake(pake, &theirs).ok())
            .flatten()
            .filter(|key| proof(key, JOINER_PROOF) == claimed);
        // Used up only now: a wrong guess leaves the invite for its owner (#483).
        let used =
            (invite.as_ref()).is_none_or(|hint| key.is_some() && self.pairing.use_invite(hint));
        let Some(key) = key.filter(|_| used) else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        let confirm = Reply::Confirm {
            proof: proof(&key, HOST_PROOF).into(),
            profile: self.contact_profile(),
        };
        if wire::write(&mut send, &confirm).await.is_err() {
            return;
        }
        let Ok(Reply::Hello(profile)) = wire::read(&mut recv).await else {
            return;
        };
        if let Ok(true) = self
            .agree(&conn, &profile, flow, true, &key, (&mut send, &mut recv))
            .await
        {
            // The joiner already heard yes: closing the link is how it learns this side failed.
            if let Err(err) = self.add_paired(peer, conn.clone(), profile, false) {
                log::warn!("couldn't save the paired device: {err}");
                conn.close(1u32.into(), b"pairing failed");
            } else if self.platform.headless() {
                // Only a link pairing gets here; its device confirms on its own screen.
                let id = crate::contacts::ContactId(peer.to_string());
                if let Err(err) = self.ask_my_device(&id) {
                    log::warn!("couldn't ask the paired device to join My devices: {err}");
                }
            }
        }
    }

    /// Both sides send their answer and read the other's; paired only if both agree.
    async fn agree(
        &self,
        conn: &Connection,
        peer_profile: &Profile,
        flow: Flow,
        incoming: bool,
        key: &[u8; 32],
        (send, recv): (&mut SendStream, &mut RecvStream),
    ) -> Result<bool> {
        let peer = conn.remote_id();
        // The asked device always answers. The joiner compares the code too, or
        // a device in the middle could accept on its own; a link is the
        // joiner's consent already.
        let must_answer = incoming || flow != Flow::Link;
        let code = (flow != Flow::Link).then(|| verification_code(key));
        // After the user confirms a Nearby request of theirs, the code stays up
        // while the other device still decides.
        let waiting = code
            .clone()
            .filter(|_| !incoming && flow == Flow::Nearby)
            .map(|code| PairWaiting {
                device_id: peer.to_string(),
                code,
            });
        let heard = AtomicBool::new(false);
        let request = PairRequest {
            id: PairRequestId(data_encoding::BASE32_NOPAD.encode(&random_bytes::<10>())),
            device_id: peer.to_string(),
            name: peer_profile.name.clone(),
            photo: peer_profile.photo.clone(),
            code,
            via_link: flow == Flow::Link,
            incoming,
        };
        let id = request.id.clone();
        let mine = async {
            let accepted = if incoming && self.platform.headless() {
                flow == Flow::Link
            } else {
                !must_answer || self.pairing.ask(request).await
            };
            if let Some(waiting) = waiting
                && accepted
                && !heard.load(Ordering::Relaxed)
            {
                self.events.emit(CoreEvent::PairWaiting(waiting));
            }
            wire::write(send, &Reply::Paired { accepted }).await?;
            Ok::<_, CoreError>(accepted)
        };
        let theirs = async {
            // The other side's person may still be deciding.
            match wire::read_within::<Reply>(recv, ANSWER_TIMEOUT * 2).await {
                Ok(Reply::Paired { accepted }) => accepted,
                _ => false,
            }
        };
        tokio::pin!(mine, theirs);
        tokio::select! {
            mine = &mut mine => Ok(mine? && theirs.await),
            theirs = &mut theirs => {
                if !theirs {
                    // They declined or left: stop asking here.
                    self.pairing.close_request(&id);
                    return Ok(false);
                }
                heard.store(true, Ordering::Relaxed);
                mine.await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing() -> Pairing {
        Pairing::new(EventBus::new())
    }

    #[test]
    fn codes_normalize_and_reject_lookalikes() {
        let code = new_code();
        assert_eq!(normalize_code(&code.to_lowercase()).unwrap(), code);
        assert_eq!(normalize_code("abcd-efgh").unwrap(), "ABCDEFGH");
        assert!(
            normalize_code("ABCD-EFG0").is_err(),
            "0 isn't in the alphabet"
        );
        assert!(normalize_code("ABC").is_err());
    }

    fn invite(c: &Pairing) {
        lock(&c.invites).push(Invite {
            token: "token-secret".into(),
            code: "ABCDEFGH".into(),
            expires_at_ms: now_ms() + 60_000,
            rendezvous: None,
            tries: 0,
        });
    }

    #[test]
    fn invites_are_one_time() {
        let c = pairing();
        let by_link = InviteHint::Link("toke".into());
        invite(&c);
        let found = Some((Flow::Link, "token-secret".into()));
        assert_eq!(c.try_invite(&by_link), found);
        // Not proven yet: still open (#483).
        assert_eq!(c.try_invite(&by_link), found);
        assert!(c.use_invite(&by_link));
        assert_eq!(c.try_invite(&by_link), None);
        assert!(!c.use_invite(&by_link), "used once");
        invite(&c);
        let by_code = InviteHint::Code("ABCD".into());
        assert_eq!(
            c.try_invite(&by_code),
            Some((Flow::Code, "ABCDEFGH".into()))
        );
        assert!(c.use_invite(&by_code));
        assert_eq!(c.try_invite(&by_link), None, "one invite, both halves");
    }

    #[test]
    fn the_rendezvous_key_carries_only_the_codes_public_half() {
        let key = |code| rendezvous_key(code).public();
        assert_eq!(key("ABCDEFGH"), key("ABCDZZZZ"));
        assert_ne!(key("ABCDEFGH"), key("ABCEEFGH"));
    }

    /// Both sides of one exchange; each is told which two ids it sees.
    fn exchange(
        passwords: (&str, &str),
        joiner_sees: (EndpointId, EndpointId),
        host_sees: (EndpointId, EndpointId),
    ) -> ([u8; 32], [u8; 32]) {
        let (joiner, to_host) = start_pake(passwords.0, joiner_sees.0, joiner_sees.1, true);
        let (host, to_joiner) = start_pake(passwords.1, host_sees.0, host_sees.1, false);
        (
            finish_pake(joiner, &to_joiner).unwrap(),
            finish_pake(host, &to_host).unwrap(),
        )
    }

    #[test]
    fn a_session_key_needs_the_same_password_and_the_same_two_devices() {
        let [a, b, middle] = [(); 3].map(|()| SecretKey::generate().public());
        let (joiner, host) = exchange(("pw", "pw"), (a, b), (a, b));
        assert_eq!(joiner, host);
        assert_eq!(verification_code(&joiner).len(), 7);
        let again = exchange(("pw", "pw"), (a, b), (a, b)).0;
        assert_ne!(joiner, again, "each session has its own key and code");

        let (joiner, host) = exchange(("pw", "px"), (a, b), (a, b));
        assert_ne!(joiner, host, "wrong password");
        let (joiner, host) = exchange(("pw", "pw"), (a, middle), (middle, b));
        assert_ne!(joiner, host, "relayed by a device in the middle");
    }

    #[tokio::test]
    async fn the_users_own_request_can_wait_beside_one_from_the_same_device() {
        let c = pairing();
        let request = |id: &str, incoming| PairRequest {
            id: PairRequestId(id.into()),
            device_id: "d".into(),
            name: "D".into(),
            photo: None,
            code: None,
            via_link: false,
            incoming,
        };
        let answer = async {
            for id in ["theirs", "mine"] {
                c.respond(&PairRequestId(id.into()), true).unwrap();
            }
        };
        let (theirs, again, mine, ()) = tokio::join!(
            c.ask(request("theirs", true)),
            c.ask(request("again", true)),
            c.ask(request("mine", false)),
            answer,
        );
        assert!(theirs && mine);
        assert!(!again, "one request per device");
    }

    /// Probes naming no invite withdraw nothing; too many tries of one invite
    /// withdraw only that one (#483).
    #[test]
    fn tries_withdraw_only_the_invite_tried() {
        let c = pairing();
        invite(&c);
        lock(&c.invites).push(Invite {
            token: "otherlink".into(),
            code: "WXYZWXYZ".into(),
            expires_at_ms: now_ms() + 60_000,
            rendezvous: None,
            tries: 0,
        });
        for _ in 0..100 {
            assert_eq!(c.try_invite(&InviteHint::Link("nope".into())), None);
        }
        let tried = InviteHint::Link("toke".into());
        for _ in 0..MAX_INVITE_TRIES {
            assert!(c.try_invite(&tried).is_some());
        }
        assert_eq!(c.try_invite(&tried), None, "the invite was withdrawn");
        assert!(c.try_invite(&InviteHint::Link("othe".into())).is_some());
    }

    #[test]
    fn codes_use_the_whole_alphabet_evenly() {
        let mut counts = [0u32; 30];
        for _ in 0..3000 {
            for b in new_code().bytes() {
                let i = CODE_ALPHABET.iter().position(|a| *a == b).unwrap();
                counts[i] += 1;
            }
        }
        // 24 000 letters, 800 expected each: the old modulo bias gave the first
        // 16 letters 9/8 of the rest.
        let (lo, hi) = (counts.iter().min().unwrap(), counts.iter().max().unwrap());
        assert!(*lo > 650 && *hi < 950, "{counts:?}");
    }
}
