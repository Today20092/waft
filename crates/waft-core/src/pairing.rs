//! Pairing: the handshake that makes two devices Contacts (ADR 0005). Over
//! PeerDrop v2's `x-pake-pair` (ADR 0022): by its spoken code, found by the
//! code's slot on this network; by invite link or QR code, whose
//! secret the joiner proves; or by a Nearby request, where both users compare
//! the joiner's fingerprint. By code or from Nearby, both users confirm.
//!
//! A browser pairs by link over PeerDrop too; it opens no code, having no
//! local network to show it on.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::{EndpointAddr, EndpointId};
use n0_future::time::timeout;
use peerdrop::token::Secret;
use peerdrop::v2;
use peerdrop::wire::DeclineReason;
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::oneshot;

use crate::contacts::{Contact, ContactId, OLDER_WAFT};
use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::history::now_ms;
use crate::net;
use crate::platform::{DeviceKind, lock, random_bytes};
use crate::settings::Discoverability;
use crate::waft_profile::Profile;
use crate::{HeadlessInvite, Inner};

const INVITE_TTL: Duration = Duration::from_secs(10 * 60);
/// Invites open at once; the shown one and the one it is about to replace.
/// Only the newest one's code works.
const MAX_OPEN_INVITES: usize = 2;
/// How long a pairing waits for someone to confirm.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
/// Pair requests waiting for this device's user at once.
const MAX_PAIR_REQUESTS: usize = 4;
/// An https link, so a phone camera can open it: Android hands it to Waft
/// (App Links), and without Waft it opens the web app. `pair_by_link` still
/// takes the older `waft://pair#` links.
const PAIR_LINK_PREFIX: &str = "https://usewaft.app/pair#";
/// How long a joiner looks on this network for the device that shows its
/// code's slot; the host may still be publishing it.
#[cfg(not(target_family = "wasm"))]
const FIND_SLOT: Duration = Duration::from_secs(15);
/// How long it then looks for a second device that shows the same slot.
#[cfg(not(target_family = "wasm"))]
const OTHERS: Duration = Duration::from_secs(2);
/// How long a joiner waits for the new contact's profile to arrive.
const PROFILE_WAIT: Duration = Duration::from_secs(10);

/// An invitation to pair (normally once within 10 minutes): a link
/// (also shown as a QR code) and a short code to say in person, such as
/// `417-apple-river-stone` (PeerDrop's `x-pake-pair`). The code is empty where
/// this device takes none: a headless holder, or a browser.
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
    /// Empty when this device joined by code: the other one says its name
    /// only once both confirmed.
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
    /// An invite link: the link is the joiner's consent; only the host confirms.
    Link,
    /// A short code said in person: both sides confirm the number both show.
    Code,
    /// A request from Nearby: no secret, so both sides confirm the joiner's
    /// fingerprint, which a device in the middle can't show on both.
    Nearby,
}

struct Invite {
    /// The link's one-time secret, proven over PeerDrop v2.
    secret: Secret,
    /// The slot of its code, while this device shows it. None in a browser,
    /// which has no local network to show a code on.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    slot: Option<u16>,
    expires_at_ms: u64,
}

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

/// A pair request waiting for the user: who asked (`None` for a pairing this
/// device started) and where the answer goes.
type Unanswered = (Option<String>, oneshot::Sender<bool>);

/// Closes a question when its asking ends, also when it is dropped because
/// the other device gave up.
struct Asking<'a>(&'a Pairing, PairRequestId);

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0.close_request(&self.1);
    }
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
        let _asking = Asking(self, id);
        self.events
            .questions_change(|q| q.pair_requests.push(request.clone()));
        self.events.emit(CoreEvent::PairRequest(request));
        matches!(timeout(ANSWER_TIMEOUT, rx).await, Ok(Ok(true)))
    }

    /// Forgets an unanswered request and closes its question (answered, timed
    /// out, or the other side gave up).
    fn close_request(&self, id: &PairRequestId) {
        lock(&self.requests).remove(id);
        self.events
            .questions_change(|q| q.pair_requests.retain(|r| r.id != *id));
    }

    /// Invites that still work.
    fn open(&self) -> std::sync::MutexGuard<'_, Vec<Invite>> {
        let mut invites = lock(&self.invites);
        let now = now_ms();
        invites.retain(|i| i.expires_at_ms > now);
        invites
    }

    /// The slot of the newest invite's code, while it works.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub(crate) fn slot(&self) -> Option<u16> {
        self.open().last().and_then(|i| i.slot)
    }

    /// Whether `proof` proves the secret of an open invite's link. A wrong
    /// guess leaves it open (#483).
    fn redeem(&self, proof: &v2::LinkProof, reusable: bool) -> bool {
        let mut invites = self.open();
        let valid = invites
            .iter()
            .any(|i| v2::token_id(&i.secret) == proof.token_id() && proof.proves(&i.secret));
        // Check and consume under one lock, even for simultaneous joiners.
        if valid && !reusable {
            invites.clear();
        }
        valid
    }
}

fn unverified() -> CoreError {
    CoreError::invalid("the devices couldn't verify each other; start pairing again")
}

fn declined() -> CoreError {
    CoreError::invalid("pairing was declined")
}

/// What a PeerDrop pairing that failed tells this device's user. The other
/// device's words never reach it: a wrong code, a used one and a device in
/// the middle all read the same.
fn pair_error(error: peerdrop::Error) -> CoreError {
    use peerdrop::Error as E;
    match error {
        E::Declined(DeclineReason::UserDeclined) => declined(),
        E::Declined(DeclineReason::NoAnswer) => CoreError::NoAnswer,
        E::Connection(_) | E::Timeout => CoreError::network("the device stopped answering"),
        E::Unsupported(_) => CoreError::invalid("that device can't pair with Waft"),
        E::State(e) => CoreError::storage(e),
        _ => unverified(),
    }
}

/// What sort of device a PeerDrop peer says it is.
pub(crate) fn kind_of(kind: peerdrop::wire::DeviceKind) -> DeviceKind {
    use peerdrop::wire::DeviceKind as Kind;
    match kind {
        Kind::Phone => DeviceKind::Phone,
        Kind::Tablet => DeviceKind::Tablet,
        Kind::Web => DeviceKind::Browser,
        _ => DeviceKind::Computer,
    }
}

fn new_request_id() -> PairRequestId {
    PairRequestId(data_encoding::BASE32_NOPAD.encode(&random_bytes::<10>()))
}

impl Inner {
    pub(crate) async fn create_invite_link(self: &Arc<Self>) -> Result<InviteLink> {
        let ttl = if self.platform.headless() {
            match self.platform.headless_invite() {
                HeadlessInvite::Closed => return Err(CoreError::invalid("pairing is disabled")),
                HeadlessInvite::Owner => INVITE_TTL,
                HeadlessInvite::Contacts { minutes, .. } => {
                    Duration::from_secs(u64::from(minutes) * 60)
                }
            }
        } else {
            INVITE_TTL
        };
        let secret = Secret::generate();
        // Never hand out a link that can't be joined (#192).
        let addr = net::dialable_addr(&self.node.endpoint, &self.settings.get().relays).await?;
        let expires_at_ms = now_ms() + ttl.as_millis() as u64;
        let payload = serde_json::to_vec(&LinkPayload {
            addr,
            token: secret.expose(),
        })
        .map_err(CoreError::network)?;
        let url = format!(
            "{PAIR_LINK_PREFIX}{}",
            data_encoding::BASE64URL_NOPAD.encode(&payload)
        );
        let code = self.open_code().await?;
        {
            let mut invites = self.pairing.open();
            // Opening the Add contact sheet again withdraws the oldest
            // instead of piling them up.
            let extra = invites.len().saturating_sub(MAX_OPEN_INVITES - 1);
            invites.drain(..extra);
            invites.push(Invite {
                secret,
                slot: code.as_ref().map(v2::Code::slot),
                expires_at_ms,
            });
        }
        #[cfg(not(target_family = "wasm"))]
        if code.is_some() {
            self.show_code_slot();
            // Hidden again once it no longer works.
            let inner = Arc::downgrade(self);
            n0_future::task::spawn(async move {
                n0_future::time::sleep(INVITE_TTL).await;
                if let Some(inner) = inner.upgrade() {
                    inner.show_code_slot();
                }
            });
        }
        Ok(InviteLink {
            url,
            code: code.map(|c| c.expose().to_owned()).unwrap_or_default(),
            expires_at_ms,
        })
    }

    /// A new code for `x-pake-pair`, ending the earlier ones. `None` on a
    /// headless holder, which takes no codes (#295).
    #[cfg(not(target_family = "wasm"))]
    async fn open_code(&self) -> Result<Option<v2::Code>> {
        if self.platform.headless() {
            return Ok(None);
        }
        let state = self.app_state.clone();
        // Making a code's password takes 32 MiB and a tenth of a second.
        let opened = tokio::task::spawn_blocking(move || {
            state.close_codes(v2::capability::X_PAKE_PAIR)?;
            // shortcut: picks among all slots, not only those free on this
            // network; a joiner that finds two devices in one slot refuses
            // both, and its person asks for a new code.
            let taken = std::collections::HashSet::new();
            state.open_code(v2::capability::X_PAKE_PAIR, INVITE_TTL, &taken)
        });
        let opened = opened.await.map_err(CoreError::storage)?;
        opened.map(Some).map_err(CoreError::storage)
    }

    /// A browser has no local network to show a code on.
    #[cfg(target_family = "wasm")]
    async fn open_code(&self) -> Result<Option<v2::Code>> {
        Ok(None)
    }

    /// An invite was used: every code ends with it, and its slot is no
    /// longer shown.
    fn invites_used(&self) {
        if let Err(e) = self.app_state.close_codes(v2::capability::X_PAKE_PAIR) {
            log::warn!("an invite's code still works: {e}");
        }
        #[cfg(not(target_family = "wasm"))]
        self.show_code_slot();
    }

    /// Whether and how `peer` may pair with this device over PeerDrop now:
    /// while an invite is open, and from Nearby while this device is visible
    /// to everyone and lists `peer`. [`Self::answer_pair`] decides the rest.
    pub(crate) fn pairing_for(&self, peer: &str) -> Option<v2::PairBy> {
        let invited = !self.pairing.open().is_empty();
        let nearby = peer.parse().is_ok_and(|peer| self.lists_nearby(peer));
        (invited || nearby).then_some(v2::PairBy::Qr)
    }

    /// Whether `peer` may ask to pair from Nearby: a device with a person,
    /// visible to everyone, that lists `peer`.
    fn lists_nearby(&self, peer: EndpointId) -> bool {
        !self.platform.headless()
            && self.settings.get().discoverability == Discoverability::Everyone
            && self.nearby.lists(peer)
    }

    /// Answers a PeerDrop pairing whose joiner already said yes: what it
    /// claims to be, once this device's user (or, on a headless holder, its
    /// own link) said yes too.
    pub(crate) async fn answer_pair(
        &self,
        request: v2::PairRequest,
    ) -> std::result::Result<Profile, DeclineReason> {
        let peer: EndpointId = request
            .peer
            .parse()
            .map_err(|_| DeclineReason::Unauthorized)?;
        let flow = match (&request.link_proof, &request.number) {
            (Some(proof), _) => {
                let reusable = matches!(
                    self.platform.headless_invite(),
                    HeadlessInvite::Contacts { reusable: true, .. }
                );
                self.pairing.redeem(proof, reusable).then_some(Flow::Link)
            }
            // The library used up the code. Withdraw its links too.
            (None, Some(_)) => {
                self.pairing.open().clear();
                Some(Flow::Code)
            }
            (None, None) => self.lists_nearby(peer).then_some(Flow::Nearby),
        };
        let Some(flow) = flow else {
            return Err(DeclineReason::Unauthorized);
        };
        if flow != Flow::Nearby && !self.platform.headless() {
            self.invites_used();
        }
        let claims = request.claims;
        let name = crate::text::clean_name(claims.device_name.as_deref().unwrap_or_default());
        let kind = claims.device_kind.map_or(DeviceKind::Computer, kind_of);
        let accepted = if self.platform.headless() {
            // Nobody answers there: its own link is the consent.
            flow == Flow::Link
        } else {
            let code = match flow {
                Flow::Code => request.number,
                Flow::Nearby => Some(request.fingerprint),
                Flow::Link => None,
            };
            self.pairing
                .ask(PairRequest {
                    id: new_request_id(),
                    device_id: peer.to_string(),
                    name: name.clone(),
                    photo: None,
                    code,
                    via_link: flow == Flow::Link,
                    incoming: true,
                })
                .await
        };
        if !accepted {
            return Err(DeclineReason::UserDeclined);
        }
        Ok(claimed(name, kind))
    }

    /// PeerDrop stored `peer` as paired here, as `profile` claims: it becomes
    /// a Contact, whose presence link the joiner opens. Only owner setup
    /// asks it to join My devices.
    pub(crate) fn paired_by_peerdrop(self: &Arc<Self>, peer: &str, profile: &Profile) {
        let saved =
            net::parse_id(peer).and_then(|id| self.save_paired(id, &profile.name, profile.kind));
        let id = match saved {
            Ok(id) => id,
            Err(err) => {
                log::warn!("couldn't save the paired device: {err}");
                return;
            }
        };
        // Not dialled from here too: two crossed dials end one link, and a
        // send on it.
        if self.platform.headless_invite() == HeadlessInvite::Owner
            && let Err(err) = self.ask_my_device(&id)
        {
            log::warn!("couldn't ask the paired device to join My devices: {err}");
        }
    }

    /// Records every Contact paired before PeerDrop kept pairings as paired
    /// there too, under its id, so nobody pairs again (ADR 0022). Once is
    /// enough: one paired already keeps its record.
    pub(crate) fn import_paired(&self) {
        for contact in self.contacts.list().into_iter().filter(|c| !c.blocked) {
            self.import_paired_contact(&contact);
        }
    }

    pub(crate) fn import_paired_contact(&self, contact: &Contact) {
        let link = peerdrop::link::Link::new(contact.id.0.clone(), peerdrop::link::Mode::Push);
        let imported = self
            .app_state
            .import_paired(link, &contact.id.0, contact.paired_at_ms);
        if let Err(e) = imported {
            log::warn!("a contact's pairing didn't carry over: {e}");
        }
    }

    /// Forgets `id`'s pairing in PeerDrop's records too. If that fails, the
    /// device may still be let in, so its contact must stay.
    pub(crate) fn unpair(&self, id: &ContactId) -> Result<()> {
        self.app_state.unpair(&id.0).map(|_| ()).map_err(|e| {
            log::warn!("couldn't forget a pairing: {e}");
            CoreError::storage(
                "this device couldn't be unpaired, so it is still in your contacts; \
                 check that there is free disk space, then try again",
            )
        })
    }
}

/// A Profile with only what a pairing tells: the rest comes with presence.
fn claimed(name: String, kind: DeviceKind) -> Profile {
    Profile {
        name,
        kind,
        photo: None,
        seals: false,
        holds_mine: false,
        holds_contacts: false,
        holds_now: false,
        can_hold: false,
        push: None,
        receipts: false,
        protocol: 0,
        app_version: None,
    }
}

// Joining over PeerDrop

#[cfg(not(target_family = "wasm"))]
impl Inner {
    pub(crate) async fn pair_by_code(self: &Arc<Self>, code: &str) -> Result<Contact> {
        let code = v2::Code::parse(code).map_err(|_| {
            CoreError::invalid(
                "a pairing code is a number and three words, such as 417-apple-river-stone",
            )
        })?;
        let addr = self.find_slot(code.slot()).await?;
        self.pair_peerdrop(addr, None, Some(code), Flow::Code).await
    }

    /// The one device on this network that shows a code in `slot` (PeerDrop
    /// v2 §11.2). It listens apart from Nearby, which runs only while this
    /// device is visible to everyone.
    async fn find_slot(&self, slot: u16) -> Result<EndpointAddr> {
        use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
        use n0_future::StreamExt;

        let mdns = MdnsAddressLookup::builder()
            .service_name(peerdrop::nearby::SERVICE)
            .advertise(false)
            .build(self.node.endpoint.id())
            .map_err(CoreError::network)?;
        let mut events = mdns.subscribe().await;
        let mut found = HashMap::new();
        let mut watch = async |until: Option<u16>| {
            while let Some(event) = events.next().await {
                match event {
                    DiscoveryEvent::Discovered { endpoint_info, .. } => {
                        let shown = endpoint_info
                            .data
                            .user_data()
                            .and_then(|d| slot_in(d.as_ref()));
                        let addr = endpoint_info.into_endpoint_addr();
                        if shown == Some(slot) {
                            found.insert(addr.id, peerdrop::nearby::on_this_network(addr));
                            if until.is_some() {
                                return;
                            }
                        } else {
                            found.remove(&addr.id);
                        }
                    }
                    DiscoveryEvent::Expired { endpoint_id } => {
                        found.remove(&endpoint_id);
                    }
                    _ => {}
                }
            }
        };
        let nobody = || CoreError::network("no device on this network shows this code");
        timeout(FIND_SLOT, watch(Some(slot)))
            .await
            .map_err(|_| nobody())?;
        let _ = timeout(OTHERS, watch(None)).await;
        found.remove(&self.node.endpoint.id());
        let mut found = found.into_values();
        match (found.next(), found.next()) {
            (Some(addr), None) => Ok(addr),
            (None, _) => Err(nobody()),
            // One of them may be after the code.
            _ => Err(CoreError::invalid(
                "two devices show a code with this number; ask for a new code",
            )),
        }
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
        let addr = self.nearby.waft_addr(peer).unwrap_or_else(|| peer.into());
        self.pair_peerdrop(addr, None, None, Flow::Nearby).await
    }
}

impl Inner {
    /// The joining side of a PeerDrop pairing with the device at `addr`:
    /// `secret` is its link's, `code` its short code; from Nearby, neither.
    pub(crate) async fn pair_peerdrop(
        self: &Arc<Self>,
        addr: EndpointAddr,
        secret: Option<Secret>,
        code: Option<v2::Code>,
        flow: Flow,
    ) -> Result<Contact> {
        let peer = addr.id;
        if peer == self.node.endpoint.id() {
            return Err(CoreError::invalid("that's this device"));
        }
        let mut link = peerdrop::link::Link::new(peer.to_string(), peerdrop::link::Mode::Push);
        link.relays = addr.relay_urls().map(ToString::to_string).collect();
        link.addrs = addr.ip_addrs().copied().collect();
        link.token = secret;
        let options =
            iroh::endpoint::ConnectOptions::new().with_transport_config(net::peerdrop_transport());
        let connecting = async {
            let endpoint = &self.node.endpoint;
            let connecting = endpoint
                .connect_with_opts(addr, v2::ALPN, options)
                .await
                .map_err(|_| CoreError::network("the device didn't answer"))?;
            connecting.await.map_err(|err| {
                if net::is_alpn_mismatch(&err) {
                    CoreError::invalid(OLDER_WAFT)
                } else {
                    CoreError::network("the device didn't answer")
                }
            })
        };
        let conn = timeout(DIAL_TIMEOUT, connecting)
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))??;
        let me = self.node.device_id();
        let pairing = v2::Pairing::open(conn.clone(), &me, &link, &self.app_state, code.as_ref())
            .await
            .map_err(pair_error)?;
        // From Nearby, its name and face as it showed them there.
        let seen = self.nearby.list().into_iter().find(|d| d.id == link.peer);
        let shown = match flow {
            Flow::Code => pairing.number().map(str::to_owned),
            Flow::Nearby => Some(v2::fingerprint(&self.node.endpoint.id())),
            Flow::Link => None,
        };
        // A link is its person's yes already.
        if let Some(code) = shown.filter(|_| flow != Flow::Link) {
            let request = PairRequest {
                id: new_request_id(),
                device_id: link.peer.clone(),
                name: seen.as_ref().map(|d| d.name.clone()).unwrap_or_default(),
                photo: seen.as_ref().and_then(|d| d.photo.clone()),
                code: Some(code.clone()),
                via_link: false,
                incoming: false,
            };
            let said = tokio::select! {
                said = self.pairing.ask(request) => said,
                // They gave up meanwhile.
                _ = conn.closed() => false,
            };
            if !said {
                pairing.decline().await;
                return Err(declined());
            }
            // The code stays up while they decide.
            if flow == Flow::Nearby {
                self.events.emit(CoreEvent::PairWaiting(PairWaiting {
                    device_id: link.peer.clone(),
                    code,
                }));
            }
        }
        // Each record under its device's id: two devices with one name stay
        // two contacts, as before PeerDrop.
        let how = v2::PairAs {
            label: Some(link.peer.clone()),
            replace: None,
        };
        let us = crate::transfer::peerdrop_profile(self);
        pairing
            .confirm(&self.app_state, &us, how)
            .await
            .map_err(pair_error)?;
        let (name, kind) = seen.map_or((String::new(), DeviceKind::Computer), |d| {
            (d.name, d.device_kind)
        });
        let id = self.save_paired(peer, &name, kind)?;
        let mut events = self.events.subscribe();
        self.contacts.wake();
        // It says its name and face once presence meets it.
        let online = |list: &[Contact]| list.iter().any(|c| c.id == id && c.online);
        if !online(&self.contacts.list()) {
            let _ = timeout(PROFILE_WAIT, async {
                loop {
                    match events.recv().await {
                        Ok(CoreEvent::Contacts(list)) if online(&list) => return,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        _ => {}
                    }
                }
            })
            .await;
        }
        self.contacts
            .get(&id)
            .ok_or_else(|| CoreError::not_found("contact"))
    }
}

/// The slot a PeerDrop peer's mDNS details show, as `slot=417`.
#[cfg(not(target_family = "wasm"))]
fn slot_in(details: &str) -> Option<u16> {
    details
        .split(' ')
        .find_map(|part| part.strip_prefix("slot=")?.parse().ok())
}

#[cfg(target_family = "wasm")]
impl Inner {
    pub(crate) async fn pair_by_code(self: &Arc<Self>, _code: &str) -> Result<Contact> {
        // A code's device is found by its slot on the local network, which a page can't see.
        Err(CoreError::invalid("in a browser, pair with a link"))
    }

    pub(crate) async fn request_nearby_pair(self: &Arc<Self>, _device_id: &str) -> Result<Contact> {
        Err(CoreError::not_found("nearby device"))
    }
}

impl Inner {
    pub(crate) async fn pair_by_link(self: &Arc<Self>, link: &str) -> Result<Contact> {
        let link = link.trim();
        let not_ours = || CoreError::invalid("this isn't a Waft invite link");
        let (_, encoded) = link.rsplit_once("pair#").ok_or_else(not_ours)?;
        let payload: LinkPayload = data_encoding::BASE64URL_NOPAD
            .decode(encoded.as_bytes())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or_else(not_ours)?;
        let secret = Secret::parse(&payload.token).map_err(|_| {
            CoreError::invalid(
                "that invite was made by an older version of Waft; update Waft on the other device",
            )
        })?;
        self.pair_peerdrop(payload.addr, Some(secret), None, Flow::Link)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing() -> Pairing {
        Pairing::new(EventBus::new())
    }

    fn invite(c: &Pairing) -> Secret {
        let secret = Secret::generate();
        lock(&c.invites).push(Invite {
            secret: secret.clone(),
            slot: Some(417),
            expires_at_ms: now_ms() + 60_000,
        });
        secret
    }

    #[test]
    fn the_newest_invite_shows_its_codes_slot_until_it_ends() {
        let c = pairing();
        assert_eq!(c.slot(), None);
        invite(&c);
        assert_eq!(c.slot(), Some(417));
        lock(&c.invites)[0].expires_at_ms = now_ms() - 1;
        assert_eq!(c.slot(), None, "expired");
        assert!(c.open().is_empty());
    }

    #[test]
    fn a_slot_is_read_from_the_details_beside_it() {
        assert_eq!(slot_in("v=2 rev=0a1b2c3d slot=417"), Some(417));
        assert_eq!(slot_in("v=2 rev=0a1b2c3d"), None);
        assert_eq!(slot_in("slot=x"), None);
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

    /// A question whose pairing the other device gave up closes.
    #[tokio::test]
    async fn a_dropped_question_closes() {
        let c = pairing();
        let request = PairRequest {
            id: PairRequestId("q".into()),
            device_id: "d".into(),
            name: "D".into(),
            photo: None,
            code: None,
            via_link: false,
            incoming: true,
        };
        let asked = c.ask(request);
        let gave_up = timeout(Duration::from_millis(50), asked).await;
        assert!(gave_up.is_err());
        assert!(lock(&c.requests).is_empty());
        assert!(c.events.questions().pair_requests.is_empty());
    }
}
