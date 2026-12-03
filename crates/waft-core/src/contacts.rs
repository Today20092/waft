//! Contacts: paired devices, mine or other people's. Pair (by short code,
//! invite link or a Nearby request), presence, profiles, trust, rename, block,
//! forget.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use n0_future::time::{sleep, timeout};
use serde::{Deserialize, Serialize};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use specta::Type;
use tokio::sync::{Notify, oneshot};

use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::now_ms;
use crate::net::{self, CONTROL_ALPN};
use crate::platform::{Storage, load_json, lock, random_bytes, save_json};
use crate::settings::Discoverability;
use crate::text;
use crate::wire::{self, InviteHint, Profile, Reply, Request};
use crate::{DeviceKind, Inner};

const KEY: &str = "contacts";
const INVITE_TTL_MS: u64 = 10 * 60 * 1000;
/// How long a pairing waits for someone to confirm.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
const PRESENCE_EVERY: Duration = Duration::from_secs(30);
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
/// Unambiguous characters for short codes (no 0/O, 1/I/L, U).
const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LEN: usize = 8;
/// Pair requests waiting for this device's user at once.
const MAX_PAIR_REQUESTS: usize = 4;
/// Wrong invite tokens tolerated before every open invite is withdrawn.
const MAX_WRONG_TOKENS: u32 = 20;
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

/// A contact's device key (its iroh endpoint id).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct ContactId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ContactKind {
    /// Another device of mine.
    MyDevice,
    /// Someone else's device.
    Person,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub id: ContactId,
    pub name: String,
    pub kind: ContactKind,
    /// Trusted contacts can send without a prompt.
    pub trusted: bool,
    /// Blocked contacts can't reach this device; they stay listed so the block sticks.
    pub blocked: bool,
    pub paired_at_ms: u64,
    pub online: bool,
    /// When the contact was last connected; `None` if never since pairing.
    #[serde(default)]
    pub last_seen_ms: Option<u64>,
    /// The contact's own profile photo (an image data URL).
    #[serde(default)]
    pub photo: Option<String>,
    /// What sort of device the contact says it is.
    #[serde(default)]
    pub device_kind: DeviceKind,
    /// The name was set here, so the contact's own profile name no longer replaces it.
    #[serde(default)]
    pub renamed: bool,
}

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

pub(crate) struct Contacts {
    storage: Arc<dyn Storage>,
    events: EventBus,
    list: Mutex<Vec<Contact>>,
    /// The live control connection to each online contact.
    /// Each with whether it is the one both sides keep (see `connected`).
    links: Mutex<HashMap<EndpointId, (Connection, bool)>>,
    invites: Mutex<Vec<Invite>>,
    requests: Mutex<HashMap<PairRequestId, Unanswered>>,
    wrong_tokens: AtomicU32,
    /// Wakes presence to dial contacts now (start-up, network change).
    pub(crate) wake: Arc<Notify>,
}

impl Contacts {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        let mut list: Vec<Contact> = load_json(storage.as_ref(), KEY);
        // Presence is live state; nobody is online until the network says so.
        for contact in &mut list {
            contact.online = false;
        }
        Self {
            storage,
            events,
            list: Mutex::new(list),
            links: Mutex::new(HashMap::new()),
            invites: Mutex::new(Vec::new()),
            requests: Mutex::new(HashMap::new()),
            wrong_tokens: AtomicU32::new(0),
            wake: Arc::new(Notify::new()),
        }
    }

    pub(crate) fn list(&self) -> Vec<Contact> {
        lock(&self.list).clone()
    }

    pub(crate) fn get(&self, id: &ContactId) -> Option<Contact> {
        lock(&self.list).iter().find(|c| &c.id == id).cloned()
    }

    fn by_peer(&self, peer: EndpointId) -> Option<Contact> {
        self.get(&ContactId(peer.to_string()))
    }

    pub(crate) fn is_blocked(&self, peer: EndpointId) -> bool {
        self.by_peer(peer).is_some_and(|c| c.blocked)
    }

    pub(crate) fn rename(&self, id: &ContactId, name: &str) -> Result<()> {
        let name = valid_name(name)?;
        self.update(id, |c| {
            c.name = name;
            c.renamed = true;
        })
    }

    pub(crate) fn set_trusted(&self, id: &ContactId, trusted: bool) -> Result<()> {
        self.update(id, |c| c.trusted = trusted)
    }

    pub(crate) fn set_kind(&self, id: &ContactId, kind: ContactKind) -> Result<()> {
        self.update(id, |c| c.kind = kind)
    }

    /// Blocks or unblocks. The caller drops live connections (see `Inner::drop_peer`).
    pub(crate) fn set_blocked(&self, id: &ContactId, blocked: bool) -> Result<()> {
        self.update(id, |c| {
            c.blocked = blocked;
            if blocked {
                c.trusted = false;
                c.online = false;
            }
        })
    }

    pub(crate) fn forget(&self, id: &ContactId) -> Result<()> {
        self.change(|list| {
            let before = list.len();
            list.retain(|c| &c.id != id);
            if list.len() == before {
                Err(CoreError::not_found("contact"))
            } else {
                Ok(())
            }
        })
    }

    /// Adds or replaces a contact.
    pub(crate) fn upsert(&self, contact: Contact) -> Result<()> {
        self.change(|list| {
            match list.iter_mut().find(|c| c.id == contact.id) {
                Some(existing) => *existing = contact,
                None => list.push(contact),
            }
            Ok(())
        })
    }

    /// The live control connection to `peer`, if it is online.
    pub(crate) fn link(&self, peer: EndpointId) -> Option<Connection> {
        lock(&self.links)
            .get(&peer)
            .map(|(c, _)| c)
            .filter(|c| c.close_reason().is_none())
            .cloned()
    }

    /// Marks a contact online on `conn` and takes in its profile. When both
    /// devices dial at once there are two links; both sides keep the one the
    /// lower device id dialed (`preferred`) and close the other.
    /// Records `conn` as `peer`'s link and its profile; true when `conn` is a
    /// link to watch (not the one already kept, nor a losing duplicate).
    fn connected(
        &self,
        peer: EndpointId,
        conn: Connection,
        profile: Profile,
        preferred: bool,
    ) -> bool {
        if self.by_peer(peer).is_none_or(|c| c.blocked) {
            return false;
        }
        let kept = {
            let mut links = lock(&self.links);
            match links.get(&peer) {
                // A new Hello on the live link (a changed name or photo): keep it as is.
                Some((old, _)) if old.stable_id() == conn.stable_id() => false,
                Some((old, old_preferred))
                    if old.close_reason().is_none() && old.stable_id() != conn.stable_id() =>
                {
                    // A newer link of the same kind (a reconnect from the same
                    // side) replaces the old one; only the other side's
                    // simultaneous dial loses.
                    if keep_new(preferred, *old_preferred) {
                        old.close(0u32.into(), b"duplicate");
                        links.insert(peer, (conn, preferred));
                        true
                    } else {
                        conn.close(0u32.into(), b"duplicate");
                        false
                    }
                }
                _ => {
                    links.insert(peer, (conn, preferred));
                    true
                }
            }
        };
        let _ = self.update(&ContactId(peer.to_string()), |c| {
            c.online = true;
            c.last_seen_ms = Some(now_ms());
            c.photo = profile.photo;
            c.device_kind = profile.kind;
            if !c.renamed
                && let Ok(name) = valid_name(&profile.name)
            {
                c.name = name;
            }
        });
        kept
    }

    /// Marks a contact offline when its current link closes.
    fn disconnected(&self, peer: EndpointId, conn: &Connection) {
        {
            let mut links = lock(&self.links);
            match links.get(&peer) {
                Some((current, _)) if current.stable_id() == conn.stable_id() => {
                    links.remove(&peer);
                }
                _ => return,
            }
        }
        let _ = self.update(&ContactId(peer.to_string()), |c| {
            c.online = false;
            c.last_seen_ms = Some(now_ms());
        });
    }

    /// Every live control connection, one per online contact.
    pub(crate) fn live_links(&self) -> Vec<Connection> {
        lock(&self.links)
            .values()
            .map(|(c, _)| c.clone())
            .filter(|c| c.close_reason().is_none())
            .collect()
    }

    /// Closes the live connection to `peer` (block, forget).
    pub(crate) fn drop_link(&self, peer: EndpointId) {
        if let Some((conn, _)) = lock(&self.links).remove(&peer) {
            conn.close(0u32.into(), b"blocked");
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
        self.events.emit(CoreEvent::PairRequest(request));
        let accepted = matches!(timeout(ANSWER_TIMEOUT, rx).await, Ok(Ok(true)));
        self.close_request(&id);
        accepted
    }

    /// Forgets an unanswered request and tells the UI to close its sheet
    /// (answered, timed out, or the other side gave up).
    fn close_request(&self, id: &PairRequestId) {
        lock(&self.requests).remove(id);
        self.events.emit(CoreEvent::PairRequestClosed(id.clone()));
    }

    /// Uses up the invite `hint` names: one try per invite, whether or not the
    /// pairing then proves it knows the rest. Returns how it was redeemed and
    /// the invite's whole secret.
    fn take_invite(&self, hint: &InviteHint) -> Option<(Flow, String)> {
        let mut invites = lock(&self.invites);
        let now = now_ms();
        invites.retain(|i| i.expires_at_ms > now);
        let found = invites.iter().position(|i| match hint {
            InviteHint::Code(name) => invite_name(&i.code) == name,
            InviteHint::Link(name) => invite_name(&i.token) == name,
        });
        let Some(index) = found else {
            drop(invites);
            self.count_miss();
            return None;
        };
        let invite = invites.remove(index);
        shut_down(invite.rendezvous);
        Some(match hint {
            InviteHint::Code(_) => (Flow::Code, invite.code),
            InviteHint::Link(_) => (Flow::Link, invite.token),
        })
    }

    /// A pairing named no open invite or didn't prove its secret. After too many
    /// every open invite is withdrawn, so codes can't be guessed.
    fn count_miss(&self) {
        let misses = self.wrong_tokens.fetch_add(1, Ordering::Relaxed) + 1;
        if misses >= MAX_WRONG_TOKENS {
            for invite in lock(&self.invites).drain(..) {
                shut_down(invite.rendezvous);
            }
            self.wrong_tokens.store(0, Ordering::Relaxed);
        }
    }

    fn update(&self, id: &ContactId, edit: impl FnOnce(&mut Contact)) -> Result<()> {
        self.change(|list| {
            let contact = list
                .iter_mut()
                .find(|c| &c.id == id)
                .ok_or_else(|| CoreError::not_found("contact"))?;
            edit(contact);
            Ok(())
        })
    }

    /// Applies `edit` to a copy, persists it, then swaps it in and announces it.
    fn change(&self, edit: impl FnOnce(&mut Vec<Contact>) -> Result<()>) -> Result<()> {
        let mut list = lock(&self.list);
        let mut next = list.clone();
        edit(&mut next)?;
        if next == *list {
            return Ok(());
        }
        save_json(self.storage.as_ref(), KEY, &next)?;
        *list = next.clone();
        drop(list);
        self.events.emit(CoreEvent::Contacts(next));
        Ok(())
    }
}

/// Between two live links to one contact: keep the new one unless the old one
/// is the preferred kind and the new one isn't.
fn keep_new(new_preferred: bool, old_preferred: bool) -> bool {
    new_preferred >= old_preferred
}

/// A name with something visible in it, after [`text::clean_name`].
fn valid_name(name: &str) -> Result<String> {
    let name = text::clean_name(name);
    if name.is_empty() {
        return Err(CoreError::invalid(format!(
            "a name needs 1 to {} visible characters",
            text::MAX_NAME_CHARS
        )));
    }
    Ok(name)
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
    pub(crate) async fn create_invite_link(&self) -> Result<InviteLink> {
        let token = data_encoding::BASE32_NOPAD
            .encode(&random_bytes::<16>())
            .to_lowercase();
        let code = new_code();
        let expires_at_ms = now_ms() + INVITE_TTL_MS;
        let rendezvous = self.start_rendezvous(&code).await?;
        let payload = serde_json::to_vec(&LinkPayload {
            addr: self.node.endpoint.addr(),
            token: token.clone(),
        })
        .map_err(CoreError::network)?;
        let url = format!(
            "{PAIR_LINK_PREFIX}{}",
            data_encoding::BASE64URL_NOPAD.encode(&payload)
        );
        lock(&self.contacts.invites).push(Invite {
            token,
            code: code.clone(),
            expires_at_ms,
            rendezvous: Some(rendezvous.clone()),
        });
        n0_future::task::spawn(async move {
            sleep(Duration::from_millis(INVITE_TTL_MS)).await;
            let _ = rendezvous.shutdown().await;
        });
        Ok(InviteLink {
            url,
            code: format!("{}-{}", &code[..4], &code[4..]),
            expires_at_ms,
        })
    }

    /// An endpoint whose key the short code derives, published to DNS and mDNS
    /// so the joiner can find this device by the code alone.
    async fn start_rendezvous(&self, code: &str) -> Result<Router> {
        let builder = Endpoint::builder(presets::N0)
            .relay_mode(net::relay_mode())
            .transport_config(
                iroh::endpoint::QuicTransportConfig::builder()
                    // One `Locate` per joiner; a peer can't open streams without end.
                    .max_concurrent_bidi_streams(8u32.into())
                    .build(),
            )
            .secret_key(rendezvous_key(code));
        #[cfg(not(target_family = "wasm"))]
        let builder = builder.address_lookup(
            iroh_mdns_address_lookup::MdnsAddressLookup::builder().service_name(net::mdns::SERVICE),
        );
        let endpoint = builder.bind().await.map_err(CoreError::network)?;
        Ok(Router::builder(endpoint)
            .accept(
                CONTROL_ALPN,
                Rendezvous {
                    device: self.node.endpoint.clone(),
                },
            )
            .spawn())
    }

    pub(crate) async fn pair_by_code(self: &Arc<Self>, code: &str) -> Result<Contact> {
        let code = normalize_code(code)?;
        let rendezvous = rendezvous_key(&code).public();
        // The rendezvous may still be publishing itself; keep trying a little.
        let mut tries = 0;
        let conn = loop {
            let attempt = timeout(
                DIAL_TIMEOUT,
                self.node.endpoint.connect(rendezvous, CONTROL_ALPN),
            )
            .await;
            match attempt {
                Ok(Ok(conn)) => break conn,
                _ if tries < 5 => {
                    tries += 1;
                    sleep(Duration::from_secs(2)).await;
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
        if crate::nearby::is_localsend(device_id) {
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
        wire::write(&mut send, &Reply::Hello(self.profile())).await?;
        let paired = self
            .agree(&conn, &profile, flow, false, &key, (&mut send, &mut recv))
            .await?;
        if !paired {
            return Err(CoreError::invalid("pairing was declined"));
        }
        self.finish_pairing(peer, conn, profile, true)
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
            Some(hint) => self.contacts.take_invite(hint),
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
        let Some(key) = key else {
            if invite.is_some() {
                self.contacts.count_miss();
            }
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        let confirm = Reply::Confirm {
            proof: proof(&key, HOST_PROOF).into(),
            profile: self.profile(),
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
            let _ = self.finish_pairing(peer, conn, profile, false);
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
            let accepted = !must_answer || self.contacts.ask(request).await;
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
                    self.contacts.close_request(&id);
                    return Ok(false);
                }
                heard.store(true, Ordering::Relaxed);
                mine.await
            }
        }
    }

    fn finish_pairing(
        self: &Arc<Self>,
        peer: EndpointId,
        conn: Connection,
        profile: Profile,
        dialed: bool,
    ) -> Result<Contact> {
        let id = ContactId(peer.to_string());
        let mut contact = self.contacts.get(&id).unwrap_or(Contact {
            id: id.clone(),
            name: String::new(),
            kind: ContactKind::Person,
            trusted: false,
            blocked: false,
            paired_at_ms: now_ms(),
            online: false,
            last_seen_ms: None,
            photo: None,
            device_kind: profile.kind,
            renamed: false,
        });
        contact.blocked = false;
        contact.paired_at_ms = now_ms();
        if !contact.renamed {
            contact.name = valid_name(&profile.name).unwrap_or_else(|_| "Device".into());
        }
        self.contacts.upsert(contact)?;
        self.keep_link(peer, conn, profile, dialed);
        self.contacts
            .get(&id)
            .ok_or_else(|| CoreError::not_found("contact"))
    }

    /// Holds `conn` as `peer`'s presence link until it closes. A link this
    /// device `dialed` also gets the request loop accepted ones have.
    fn keep_link(
        self: &Arc<Self>,
        peer: EndpointId,
        conn: Connection,
        profile: Profile,
        dialed: bool,
    ) {
        let lower_dialed = dialed == (self.node.endpoint.id().as_bytes() < peer.as_bytes());
        if !self
            .contacts
            .connected(peer, conn.clone(), profile, lower_dialed)
        {
            return;
        }
        let inner = Arc::downgrade(self);
        if dialed {
            n0_future::task::spawn(crate::control::serve(inner.clone(), conn.clone()));
        }
        n0_future::task::spawn(async move {
            conn.closed().await;
            if let Some(inner) = inner.upgrade() {
                inner.contacts.disconnected(peer, &conn);
            }
        });
    }

    /// Handles `Hello` (presence for contacts) and `Probe` (a Nearby look-up,
    /// which carries no profile).
    pub(crate) async fn on_hello(
        self: &Arc<Self>,
        conn: Connection,
        profile: Option<Profile>,
        mut send: SendStream,
    ) {
        let peer = conn.remote_id();
        let contact = self.contacts.by_peer(peer);
        let visible = self.settings.get().discoverability == Discoverability::Everyone;
        let reply = match &contact {
            Some(c) if !c.blocked => Reply::Hello(self.profile()),
            None if visible => Reply::Hello(self.profile()),
            _ => Reply::Refused,
        };
        let ok = matches!(reply, Reply::Hello(_));
        #[cfg(not(target_family = "wasm"))]
        let probe = profile.is_none();
        if wire::write(&mut send, &reply).await.is_err() {
            return;
        }
        let _ = send.finish();
        if ok
            && contact.is_some()
            && let Some(profile) = profile
        {
            self.keep_link(peer, conn, profile, false);
        }
        // A stranger's Probe means it heard this device on the network, so it
        // is nearby too: look it up in turn. Some networks pass multicast one
        // way only (a PC's never reached a phone), and pairing from Nearby
        // needs each device to list the other.
        // shortcut: a device listed this way leaves Nearby only when mDNS
        // expires it or the app restarts; track last-seen if that shows.
        #[cfg(not(target_family = "wasm"))]
        if ok && probe && contact.is_none() && !self.nearby.lists(peer) {
            let id = peer.to_string();
            if self.nearby.start_lookup(&id) {
                let inner = self.clone();
                n0_future::task::spawn(async move {
                    inner.clone().look_up(peer.into()).await;
                    inner.nearby.end_lookup(&id);
                });
            }
        }
    }

    /// Sends `request` (`Hello` or `Probe`) and returns the peer's profile, or
    /// `None` if it refused.
    pub(crate) async fn ask_profile(
        &self,
        conn: &Connection,
        request: &Request,
    ) -> Result<Option<Profile>> {
        let (mut send, mut recv) = conn.open_bi().await.map_err(wire::closed)?;
        wire::write(&mut send, request).await?;
        Ok(match wire::read(&mut recv).await? {
            Reply::Hello(profile) => Some(profile),
            _ => None,
        })
    }

    /// Tells every contact online now this device's new name or photo; the
    /// others get it when they next connect.
    pub(crate) fn announce_to_contacts(self: &Arc<Self>) {
        let links = self.contacts.live_links();
        log::debug!("telling {} online contacts the new profile", links.len());
        for conn in links {
            let inner = self.clone();
            n0_future::task::spawn(async move {
                let hello = Request::Hello(inner.profile());
                if let Err(e) = inner.ask_profile(&conn, &hello).await {
                    log::debug!("a contact missed the new profile: {e}");
                }
            });
        }
    }

    async fn dial(self: &Arc<Self>, peer: EndpointId) -> Result<()> {
        let conn = timeout(DIAL_TIMEOUT, self.node.endpoint.connect(peer, CONTROL_ALPN))
            .await
            .map_err(|_| CoreError::network("offline"))?
            .map_err(CoreError::network)?;
        let hello = Request::Hello(self.profile());
        match self.ask_profile(&conn, &hello).await? {
            Some(profile) => {
                self.keep_link(peer, conn, profile, true);
                Ok(())
            }
            None => Err(CoreError::network("refused")),
        }
    }

    /// Blocking or forgetting: cut every live connection and revoke access.
    pub(crate) fn drop_peer(&self, id: &ContactId) {
        let Ok(peer) = net::parse_id(&id.0) else {
            return;
        };
        self.contacts.drop_link(peer);
        self.node.guests.revoke_everywhere(peer);
        self.transfers.cancel_with(peer);
    }
}

/// Keeps a control connection to every contact that is reachable, so presence
/// and sends use a warm route.
pub(crate) async fn run_presence(inner: Weak<Inner>) {
    let Some(wake) = inner.upgrade().map(|i| i.contacts.wake.clone()) else {
        return;
    };
    let dialing = Arc::new(Mutex::new(std::collections::HashSet::new()));
    loop {
        {
            let Some(this) = inner.upgrade() else { return };
            if this.node.endpoint.is_closed() {
                return;
            }
            for contact in this.contacts.list() {
                let Ok(peer) = net::parse_id(&contact.id.0) else {
                    continue;
                };
                if contact.blocked
                    || this.contacts.link(peer).is_some()
                    || !lock(&dialing).insert(peer)
                {
                    continue;
                }
                let (this, dialing) = (this.clone(), dialing.clone());
                n0_future::task::spawn(async move {
                    let _ = this.dial(peer).await;
                    lock(&dialing).remove(&peer);
                });
            }
        }
        tokio::select! {
            () = sleep(PRESENCE_EVERY) => {}
            () = wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    fn contact(id: &str) -> Contact {
        Contact {
            id: ContactId(id.into()),
            name: format!("Device {id}"),
            kind: ContactKind::Person,
            trusted: true,
            blocked: false,
            paired_at_ms: 1,
            online: true,
            last_seen_ms: None,
            photo: None,
            device_kind: DeviceKind::default(),
            renamed: false,
        }
    }

    fn contacts() -> (Contacts, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        let c = Contacts::load(storage.clone(), EventBus::new());
        c.upsert(contact("a")).unwrap();
        (c, storage)
    }

    #[test]
    fn rename_trims_and_persists_offline() {
        let (c, storage) = contacts();
        c.rename(&ContactId("a".into()), "  Mum's phone ").unwrap();
        let reloaded = Contacts::load(storage, EventBus::new());
        let a = reloaded.get(&ContactId("a".into())).unwrap();
        assert_eq!(a.name, "Mum's phone");
        assert!(a.renamed);
        assert!(!a.online, "presence is not persisted");
    }

    #[test]
    fn rename_rejects_blank_names_and_unknown_ids() {
        let (c, _) = contacts();
        assert!(c.rename(&ContactId("a".into()), "  ").is_err());
        assert!(matches!(
            c.rename(&ContactId("zz".into()), "x"),
            Err(CoreError::NotFound { .. })
        ));
    }

    #[test]
    fn blocking_revokes_trust() {
        let (c, _) = contacts();
        let id = ContactId("a".into());
        c.set_blocked(&id, true).unwrap();
        let a = c.get(&id).unwrap();
        assert!(a.blocked && !a.trusted);
    }

    #[test]
    fn set_kind_marks_my_device() {
        let (c, _) = contacts();
        let id = ContactId("a".into());
        c.set_kind(&id, ContactKind::MyDevice).unwrap();
        assert_eq!(c.get(&id).unwrap().kind, ContactKind::MyDevice);
    }

    #[test]
    fn forget_removes_once() {
        let (c, _) = contacts();
        let id = ContactId("a".into());
        c.forget(&id).unwrap();
        assert!(c.list().is_empty());
        assert!(c.forget(&id).is_err());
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

    #[test]
    fn a_reconnect_replaces_the_old_link_but_a_crossed_dial_loses() {
        assert!(keep_new(true, true), "same side reconnected");
        assert!(keep_new(false, false), "same side reconnected");
        assert!(keep_new(true, false), "the preferred link wins");
        assert!(
            !keep_new(false, true),
            "the other side's crossed dial loses"
        );
    }

    fn invite(c: &Contacts) {
        lock(&c.invites).push(Invite {
            token: "token-secret".into(),
            code: "ABCDEFGH".into(),
            expires_at_ms: now_ms() + 60_000,
            rendezvous: None,
        });
    }

    #[test]
    fn invites_are_one_time() {
        let (c, _) = contacts();
        let by_link = InviteHint::Link("toke".into());
        invite(&c);
        assert_eq!(
            c.take_invite(&by_link),
            Some((Flow::Link, "token-secret".into()))
        );
        assert_eq!(c.take_invite(&by_link), None);
        invite(&c);
        assert_eq!(
            c.take_invite(&InviteHint::Code("ABCD".into())),
            Some((Flow::Code, "ABCDEFGH".into()))
        );
        assert_eq!(c.take_invite(&by_link), None, "one invite, one try");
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
        let (c, _) = contacts();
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

    #[test]
    fn wrong_tokens_withdraw_open_invites() {
        let (c, _) = contacts();
        invite(&c);
        for _ in 0..MAX_WRONG_TOKENS {
            assert_eq!(c.take_invite(&InviteHint::Link("nope".into())), None);
        }
        assert_eq!(
            c.take_invite(&InviteHint::Link("toke".into())),
            None,
            "the invite was withdrawn"
        );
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
