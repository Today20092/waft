//! Contacts: paired devices, mine or other people's. Pair (by short code,
//! invite link or a Nearby request), presence, profiles, trust, rename, block,
//! forget.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use n0_future::time::{sleep, timeout};
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::{Notify, oneshot};

use crate::Inner;
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::now_ms;
use crate::net::{self, CONTROL_ALPN};
use crate::platform::{Storage, load_json, lock, save_json};
use crate::settings::Discoverability;
use crate::text;
use crate::wire::{self, Profile, Reply, Request};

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
const PAIR_LINK_PREFIX: &str = "waft://pair#";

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
/// redeemed an invite or asked from Nearby, or (when joining by short code)
/// this device confirms the codes match.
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
enum Flow {
    /// An invite link: the link is the consent; nobody confirms.
    Link,
    /// A short code typed in person: both sides confirm the verification code.
    Code,
    /// A request from Nearby: the asked device confirms.
    Nearby,
}

struct Invite {
    token: String,
    code: String,
    expires_at_ms: u64,
    /// Answers `Locate` for the short code until the invite is used or expires.
    rendezvous: Option<Router>,
}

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
    /// Pair requests waiting for the user, by id.
    /// Pair requests waiting for the user: the asking device and the answer.
    requests: Mutex<HashMap<PairRequestId, (String, oneshot::Sender<bool>)>>,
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
    fn connected(&self, peer: EndpointId, conn: Connection, profile: Profile, preferred: bool) {
        if self.by_peer(peer).is_none_or(|c| c.blocked) {
            return;
        }
        {
            let mut links = lock(&self.links);
            match links.get(&peer) {
                Some((old, old_preferred))
                    if old.close_reason().is_none() && old.stable_id() != conn.stable_id() =>
                {
                    // A newer link of the same kind (a reconnect from the same
                    // side) replaces the old one; only the other side's
                    // simultaneous dial loses.
                    if keep_new(preferred, *old_preferred) {
                        old.close(0u32.into(), b"duplicate");
                        links.insert(peer, (conn, preferred));
                    } else {
                        conn.close(0u32.into(), b"duplicate");
                    }
                }
                _ => {
                    links.insert(peer, (conn, preferred));
                }
            }
        }
        let _ = self.update(&ContactId(peer.to_string()), |c| {
            c.online = true;
            c.last_seen_ms = Some(now_ms());
            c.photo = profile.photo;
            if !c.renamed
                && let Ok(name) = valid_name(&profile.name)
            {
                c.name = name;
            }
        });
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
    /// or at once if this device already asks about too many (one per device).
    async fn ask(&self, request: PairRequest) -> bool {
        let (tx, rx) = oneshot::channel();
        let id = request.id.clone();
        {
            let mut requests = lock(&self.requests);
            let busy = requests.len() >= MAX_PAIR_REQUESTS
                || requests
                    .values()
                    .any(|(device, _)| *device == request.device_id);
            if busy {
                return false;
            }
            requests.insert(id.clone(), (request.device_id.clone(), tx));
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

    /// Uses up the invite `token` names: one try per invite. After too many
    /// wrong tokens every open invite is withdrawn, so codes can't be guessed.
    fn take_invite(&self, token: &str) -> Option<Flow> {
        let mut invites = lock(&self.invites);
        let now = now_ms();
        invites.retain(|i| i.expires_at_ms > now);
        let Some(index) = invites
            .iter()
            .position(|i| i.token == token || i.code == token)
        else {
            let misses = self.wrong_tokens.fetch_add(1, Ordering::Relaxed) + 1;
            if misses >= MAX_WRONG_TOKENS {
                for invite in invites.drain(..) {
                    if let Some(router) = invite.rendezvous {
                        n0_future::task::spawn(async move {
                            let _ = router.shutdown().await;
                        });
                    }
                }
                self.wrong_tokens.store(0, Ordering::Relaxed);
            }
            return None;
        };
        let invite = invites.remove(index);
        if let Some(router) = invite.rendezvous {
            n0_future::task::spawn(async move {
                let _ = router.shutdown().await;
            });
        }
        Some(if invite.token == token {
            Flow::Link
        } else {
            Flow::Code
        })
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

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    bytes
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

/// The rendezvous key a short code stands for: anyone with the code can find
/// the inviting device; the verification code then guards against a squatter.
fn rendezvous_key(code: &str) -> SecretKey {
    let hash = iroh_blobs::Hash::new(format!("waft/pair-code/1:{code}"));
    SecretKey::from_bytes(hash.as_bytes())
}

/// Six digits both devices derive from their two ids and this session's two
/// nonces. The joiner commits to its nonce before it sees the host's, and the
/// host picks its nonce before it sees the joiner's, so a device in the middle
/// can't search for keys or nonces that make both screens match.
fn verification_code(a: EndpointId, b: EndpointId, nonces: &Nonces) -> String {
    let (lo, hi) = if a.as_bytes() <= b.as_bytes() {
        (a, b)
    } else {
        (b, a)
    };
    let mut input = b"waft/verify/2:".to_vec();
    input.extend_from_slice(lo.as_bytes());
    input.extend_from_slice(hi.as_bytes());
    input.extend_from_slice(&nonces.joiner);
    input.extend_from_slice(&nonces.host);
    let hash = iroh_blobs::Hash::new(input);
    let n = u32::from_be_bytes(hash.as_bytes()[..4].try_into().expect("4 bytes")) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// The two random values a pairing session mixes into its verification code.
struct Nonces {
    joiner: [u8; 32],
    host: [u8; 32],
}

fn commitment(nonce: &[u8; 32]) -> String {
    iroh_blobs::Hash::new(nonce).to_hex().to_string()
}

fn parse_nonce(hex: &str) -> Result<[u8; 32]> {
    data_encoding::HEXLOWER
        .decode(hex.as_bytes())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| CoreError::network("bad pairing nonce"))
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
        let (mut send, mut recv) = conn.open_bi().await.map_err(CoreError::network)?;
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

    /// The joining side of pairing.
    async fn pair_with(
        self: &Arc<Self>,
        addr: EndpointAddr,
        token: Option<String>,
        flow: Flow,
    ) -> Result<Contact> {
        let peer = addr.id;
        if peer == self.node.endpoint.id() {
            return Err(CoreError::invalid("that's this device"));
        }
        let conn = timeout(DIAL_TIMEOUT, self.node.endpoint.connect(addr, CONTROL_ALPN))
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))?
            .map_err(CoreError::network)?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(CoreError::network)?;
        let joiner = random_bytes::<32>();
        let request = Request::Pair {
            token,
            profile: self.profile(),
            commit: commitment(&joiner),
        };
        wire::write(&mut send, &request).await?;
        let (profile, host) = match wire::read(&mut recv).await? {
            Reply::PairHello { profile, nonce } => (profile, parse_nonce(&nonce)?),
            _ => return Err(CoreError::invalid("the device refused to pair")),
        };
        let reveal = Reply::Reveal {
            nonce: data_encoding::HEXLOWER.encode(&joiner),
        };
        wire::write(&mut send, &reveal).await?;
        let nonces = Nonces { joiner, host };
        let paired = self
            .agree(
                &conn,
                &profile,
                flow,
                false,
                &nonces,
                (&mut send, &mut recv),
            )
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
        token: Option<String>,
        profile: Profile,
        commit: String,
        mut send: SendStream,
        mut recv: RecvStream,
    ) {
        let peer = conn.remote_id();
        // A request without an invite comes only from a device this one lists
        // in Nearby, and only while this device is visible to everyone.
        let flow = match &token {
            Some(token) => self.contacts.take_invite(token),
            None => (self.settings.get().discoverability == Discoverability::Everyone
                && self.nearby.lists(peer))
            .then_some(Flow::Nearby),
        };
        let Some(flow) = flow else {
            let _ = wire::write(&mut send, &Reply::Refused).await;
            return;
        };
        let host = random_bytes::<32>();
        let hello = Reply::PairHello {
            profile: self.profile(),
            nonce: data_encoding::HEXLOWER.encode(&host),
        };
        if wire::write(&mut send, &hello).await.is_err() {
            return;
        }
        let joiner = match wire::read(&mut recv).await {
            Ok(Reply::Reveal { nonce }) => match parse_nonce(&nonce) {
                Ok(nonce) if commitment(&nonce) == commit => nonce,
                _ => return,
            },
            _ => return,
        };
        let nonces = Nonces { joiner, host };
        if let Ok(true) = self
            .agree(&conn, &profile, flow, true, &nonces, (&mut send, &mut recv))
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
        nonces: &Nonces,
        (send, recv): (&mut SendStream, &mut RecvStream),
    ) -> Result<bool> {
        let peer = conn.remote_id();
        // The asked device always answers; the joiner confirms only a short code
        // (a link or a Nearby request it started is its consent already).
        let must_answer = incoming || flow == Flow::Code;
        let code =
            (flow != Flow::Link).then(|| verification_code(self.node.endpoint.id(), peer, nonces));
        if let (false, Flow::Nearby, Some(code)) = (incoming, flow, &code) {
            self.events.emit(CoreEvent::PairWaiting(PairWaiting {
                device_id: peer.to_string(),
                code: code.clone(),
            }));
        }
        let request = PairRequest {
            id: PairRequestId(data_encoding::BASE32_NOPAD.encode(&random_bytes::<10>())),
            device_id: peer.to_string(),
            name: peer_profile.name.clone(),
            photo: peer_profile.photo.clone(),
            code,
            via_link: flow == Flow::Link,
        };
        let id = request.id.clone();
        let mine = async {
            let accepted = !must_answer || self.contacts.ask(request).await;
            wire::write(send, &Reply::Paired { accepted }).await?;
            Ok::<_, CoreError>(accepted)
        };
        let theirs = async {
            match timeout(ANSWER_TIMEOUT * 2, wire::read::<Reply>(recv)).await {
                Ok(Ok(Reply::Paired { accepted })) => accepted,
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
        self.contacts
            .connected(peer, conn.clone(), profile, lower_dialed);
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

    /// Handles `Hello`: presence for contacts, a name lookup for Nearby.
    pub(crate) async fn on_hello(
        self: &Arc<Self>,
        conn: Connection,
        profile: Profile,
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
        if wire::write(&mut send, &reply).await.is_err() {
            return;
        }
        let _ = send.finish();
        if ok && contact.is_some() {
            self.keep_link(peer, conn, profile, false);
        }
    }

    /// Says hello to `peer` and returns its profile, or `None` if it refused.
    pub(crate) async fn hello(&self, conn: &Connection) -> Result<Option<Profile>> {
        let (mut send, mut recv) = conn.open_bi().await.map_err(CoreError::network)?;
        wire::write(&mut send, &Request::Hello(self.profile())).await?;
        Ok(match wire::read(&mut recv).await? {
            Reply::Hello(profile) => Some(profile),
            _ => None,
        })
    }

    async fn dial(self: &Arc<Self>, peer: EndpointId) -> Result<()> {
        let conn = timeout(DIAL_TIMEOUT, self.node.endpoint.connect(peer, CONTROL_ALPN))
            .await
            .map_err(|_| CoreError::network("offline"))?
            .map_err(CoreError::network)?;
        match self.hello(&conn).await? {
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

    #[test]
    fn invites_are_one_time() {
        let (c, _) = contacts();
        lock(&c.invites).push(Invite {
            token: "t".into(),
            code: "C".into(),
            expires_at_ms: now_ms() + 1000,
            rendezvous: None,
        });
        assert_eq!(c.take_invite("t"), Some(Flow::Link));
        assert_eq!(c.take_invite("t"), None);
    }

    #[test]
    fn verification_codes_match_on_both_sides_and_change_per_session() {
        let a = SecretKey::generate().public();
        let b = SecretKey::generate().public();
        let nonces = Nonces {
            joiner: random_bytes(),
            host: random_bytes(),
        };
        let code = verification_code(a, b, &nonces);
        assert_eq!(code, verification_code(b, a, &nonces));
        assert_eq!(code.len(), 7);
        let other = Nonces {
            joiner: nonces.joiner,
            host: random_bytes(),
        };
        let codes: std::collections::HashSet<_> = (0..4)
            .map(|_| {
                verification_code(
                    a,
                    b,
                    &Nonces {
                        joiner: random_bytes(),
                        host: other.host,
                    },
                )
            })
            .collect();
        assert!(codes.len() > 1, "the joiner nonce changes the code");
        assert_eq!(
            parse_nonce(&data_encoding::HEXLOWER.encode(&nonces.host)).unwrap(),
            nonces.host
        );
        assert!(parse_nonce("zz").is_err());
    }

    #[test]
    fn wrong_tokens_withdraw_open_invites() {
        let (c, _) = contacts();
        lock(&c.invites).push(Invite {
            token: "t".into(),
            code: "C".into(),
            expires_at_ms: now_ms() + 60_000,
            rendezvous: None,
        });
        for _ in 0..MAX_WRONG_TOKENS {
            assert_eq!(c.take_invite("guess"), None);
        }
        assert_eq!(c.take_invite("t"), None, "the invite was withdrawn");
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
