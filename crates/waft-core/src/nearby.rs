//! Nearby: Waft and LocalSend devices on the local network, and who may see
//! this one.
//!
//! Two ways in, one list: a device found by PeerDrop's local discovery is
//! listed once it says who it is. A Waft device answers `x-waft-profile` with
//! its profile, and is listed once, under its own id; another PeerDrop app
//! answers `probe`. Devices set to `contactsOnly` or `off` refuse strangers, so
//! they stay hidden. A LocalSend device is listed when its multicast
//! announcement or `/register` arrives (see `localsend`). Nearby remembers which
//! protocol reaches each id; the UI treats ids as opaque.
//! A phone heard over Bluetooth has the same id. Prefer the network while it lasts.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::Result;
use crate::event::{CoreEvent, EventBus};
#[cfg(not(target_family = "wasm"))]
use crate::peer_link::Sighting;
use crate::platform::lock;
use crate::settings::Discoverability;
use crate::{DeviceKind, Inner};

/// An unpaired device seen on the local network or over Bluetooth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NearbyDevice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub photo: Option<String>,
    #[serde(default)]
    pub device_kind: DeviceKind,
    pub app: NearbyApp,
    /// What a PeerDrop app calls itself.
    #[serde(default)]
    pub app_name: Option<String>,
    /// Only Bluetooth reaches it (ADR 0025): it isn't on this network.
    #[serde(default)]
    pub over_bluetooth: bool,
}

/// What a Nearby device runs. Only Waft devices can be paired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum NearbyApp {
    Waft,
    LocalSend,
    /// Any app that speaks PeerDrop (ADR 0019).
    PeerDrop,
}

/// LocalSend devices' ids: their certificate fingerprint behind this prefix,
/// so they can't collide with Waft device ids.
const LOCALSEND_PREFIX: &str = "localsend:";

/// Whether a Nearby id names a LocalSend device.
pub(crate) fn is_localsend(id: &str) -> bool {
    id.starts_with(LOCALSEND_PREFIX)
}

/// PeerDrop devices' ids: their key behind this prefix. A Waft device has the
/// same key under both protocols, and is listed as itself.
const PEERDROP_PREFIX: &str = "peerdrop:";

/// The Nearby id of the PeerDrop device with key `peer`.
pub(crate) fn peerdrop_device(peer: &str) -> String {
    format!("{PEERDROP_PREFIX}{peer}")
}

/// The key of the PeerDrop device a Nearby id names, if it names one.
pub(crate) fn peerdrop_id(id: &str) -> Option<&str> {
    id.strip_prefix(PEERDROP_PREFIX)
}

/// PeerDrop's mDNS details without a code's slot.
#[cfg(not(target_family = "wasm"))]
fn without_slot(details: &str) -> String {
    let parts = details.split(' ').filter(|part| !part.starts_with("slot="));
    parts.collect::<Vec<_>>().join(" ")
}

/// Whether a PeerDrop app's mDNS details (`v=2 rev=…`) name v2 or later. One
/// that names none speaks v1.
#[cfg(not(target_family = "wasm"))]
fn speaks_v2(details: Option<&str>) -> bool {
    let mut parts = details.unwrap_or_default().split(' ');
    let version = parts.find_map(|part| part.strip_prefix("v="));
    version.and_then(|v| v.parse::<u32>().ok()).unwrap_or(1) >= 2
}

/// Why Nearby can't run here (multicast blocked, no network).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct NearbyUnavailable {
    /// The network stack's own words, for a details line.
    pub reason: String,
}

/// At most this many devices are listed, looked up at once, and remembered.
#[cfg_attr(
    target_family = "wasm",
    expect(dead_code, reason = "no mDNS in browsers")
)]
const MAX_DEVICES: usize = 64;
/// Lookups at once, per carrier: Waft's and PeerDrop's mDNS probes and
/// LocalSend's `/register` answers each have their own, so one can't starve
/// another (#462).
const MAX_LOOKUPS: usize = 8;
/// How a LocalSend lookup's key starts.
pub(crate) const LOCALSEND_LOOKUP: &str = "register:";
const MAX_ASKED: usize = 256;

#[cfg(not(target_family = "wasm"))]
type Heard = (Option<NearbyDevice>, Sighting, n0_future::time::Instant);

pub(crate) struct Nearby {
    events: EventBus,
    devices: Mutex<Vec<NearbyDevice>>,
    unavailable: Mutex<Option<NearbyUnavailable>>,
    /// Devices already asked, listed or refused, with the profile token they
    /// advertised then: asked again only when the token changes.
    asked: Mutex<HashMap<String, Option<String>>>,
    /// Lookups running now, so a burst of announcements dials once.
    asking: Mutex<HashSet<String>>,
    /// Where each listed PeerDrop device was heard, and whether it speaks v2.
    peerdrop: Mutex<HashMap<String, (iroh::EndpointAddr, bool)>>,
    /// Where each listed Waft device was heard (from mDNS or `look_back`), so
    /// offline links with one-way multicast still dial its direct address.
    waft_addrs: Mutex<HashMap<String, iroh::EndpointAddr>>,
    /// Waft devices Bluetooth hears: how each showed itself there (`None` for
    /// a Contact, which isn't listed here), where, and when it was last heard.
    #[cfg(not(target_family = "wasm"))]
    bluetooth: Mutex<HashMap<String, Heard>>,
    /// How to reach each listed LocalSend device, and when it was last heard;
    /// `true` once the device proved its fingerprint.
    #[cfg(not(target_family = "wasm"))]
    localsend: Mutex<HashMap<String, (crate::localsend::Peer, std::time::Instant, bool)>>,
    /// Proven LocalSend devices forgotten for being quiet: only a proven
    /// message lists them again, so a claim can't take over their entry.
    #[cfg(not(target_family = "wasm"))]
    proven_gone: Mutex<HashSet<String>>,
}

impl Nearby {
    pub(crate) fn new(events: EventBus) -> Self {
        Self {
            events,
            devices: Mutex::new(Vec::new()),
            unavailable: Mutex::new(None),
            asked: Mutex::new(HashMap::new()),
            asking: Mutex::new(HashSet::new()),
            peerdrop: Mutex::default(),
            waft_addrs: Mutex::default(),
            #[cfg(not(target_family = "wasm"))]
            bluetooth: Mutex::default(),
            #[cfg(not(target_family = "wasm"))]
            localsend: Mutex::new(HashMap::new()),
            #[cfg(not(target_family = "wasm"))]
            proven_gone: Mutex::new(HashSet::new()),
        }
    }

    pub(crate) fn list(&self) -> Vec<NearbyDevice> {
        lock(&self.devices).clone()
    }

    /// Whether to look `id` up for an announcement carrying `version`; if so it
    /// counts as in flight until [`Nearby::asked`].
    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no mDNS in browsers")
    )]
    fn should_ask(&self, id: &str, version: &Option<String>) -> bool {
        let unchanged = lock(&self.asked).get(id) == Some(version);
        // A device skipped while busy is asked at its next announcement.
        !unchanged && self.start_lookup(id)
    }

    /// Takes one of the lookup slots for `key`'s carrier; false when they're
    /// all taken or `key` is already being looked up. [`Nearby::end_lookup`]
    /// frees it.
    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no discovery in browsers")
    )]
    pub(crate) fn start_lookup(&self, key: &str) -> bool {
        let mut asking = lock(&self.asking);
        let carrier = |k: &str| (k.starts_with(LOCALSEND_LOOKUP), peerdrop_id(k).is_some());
        let same = asking.iter().filter(|k| carrier(k) == carrier(key));
        same.count() < MAX_LOOKUPS && asking.insert(key.to_owned())
    }

    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no discovery in browsers")
    )]
    pub(crate) fn end_lookup(&self, key: &str) {
        lock(&self.asking).remove(key);
    }

    /// A lookup ended; `answered` is false when it never reached the device.
    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no mDNS in browsers")
    )]
    fn asked(&self, id: &str, version: Option<String>, answered: bool) {
        self.end_lookup(id);
        if answered {
            let mut asked = lock(&self.asked);
            if asked.len() >= MAX_ASKED && !asked.contains_key(id) {
                // shortcut: forget everyone rather than track age; they are
                // asked again at their next announcement.
                asked.clear();
            }
            asked.insert(id.to_owned(), version);
        }
    }

    /// Whether `peer` is listed in Nearby now.
    pub(crate) fn lists(&self, peer: iroh::EndpointId) -> bool {
        let id = peer.to_string();
        lock(&self.devices).iter().any(|d| d.id == id)
    }

    /// Where a listed PeerDrop device was heard, and whether it speaks v2.
    pub(crate) fn peerdrop_addr(&self, id: &str) -> Option<(iroh::EndpointAddr, bool)> {
        lock(&self.peerdrop).get(id).cloned()
    }

    /// Where a listed Nearby Waft device was heard, if its address is known.
    pub(crate) fn waft_addr(&self, peer: iroh::EndpointId) -> Option<iroh::EndpointAddr> {
        lock(&self.waft_addrs).get(&peer.to_string()).cloned()
    }

    pub(crate) fn unavailable(&self) -> Option<NearbyUnavailable> {
        lock(&self.unavailable).clone()
    }

    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no mDNS in browsers")
    )]
    fn set_unavailable(&self, value: Option<NearbyUnavailable>) {
        let mut current = lock(&self.unavailable);
        if *current != value {
            current.clone_from(&value);
            drop(current);
            self.events.emit(CoreEvent::NearbyUnavailable(value));
        }
    }

    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no mDNS in browsers")
    )]
    fn edit(&self, edit: impl FnOnce(&mut Vec<NearbyDevice>)) {
        let mut devices = lock(&self.devices);
        let before = devices.clone();
        edit(&mut devices);
        if *devices != before {
            let snapshot = devices.clone();
            drop(devices);
            self.events.emit(CoreEvent::Nearby(snapshot));
        }
    }
}

impl Inner {
    /// Applies Discoverability to mDNS: `off` still listens and resolves, so
    /// contacts are found on the LAN, but doesn't advertise. Strangers find
    /// this device through PeerDrop's discovery, only while it is visible to
    /// everyone.
    pub(crate) fn apply_discoverability(
        self: &std::sync::Arc<Self>,
        value: Discoverability,
    ) -> Result<()> {
        #[cfg(not(target_family = "wasm"))]
        {
            let advertise = value != Discoverability::Off;
            // A Wi-Fi change invalidates LAN sightings, not Bluetooth ones.
            // The joining phone must still know the sender when its offer arrives.
            let mut heard = lock(&self.nearby.bluetooth);
            match value {
                Discoverability::Everyone => {}
                Discoverability::ContactsOnly => heard.retain(|_, (device, ..)| device.is_none()),
                Discoverability::Off => heard.clear(),
            }
            self.nearby.edit(|devices| {
                devices.clear();
                devices.extend(heard.values().filter_map(|(device, ..)| device.clone()));
            });
            drop(heard);
            lock(&self.nearby.asked).clear();
            lock(&self.nearby.localsend).clear();
            lock(&self.nearby.proven_gone).clear();
            // LocalSend opens a LAN port and accepts strangers' offers: only for everyone.
            self.localsend
                .set_enabled(value == Discoverability::Everyone);
            // Other apps too: they see this device, and it them, only for
            // everyone, or while it shows an invite's code.
            lock(&self.nearby.peerdrop).clear();
            lock(&self.nearby.waft_addrs).clear();
            self.node.peerdrop_mdns.stop();
            if (value == Discoverability::Everyone || self.pairing.slot().is_some())
                && let Err(e) = self.node.peerdrop_mdns.set(&self.node.endpoint, true)
            {
                log::warn!("PeerDrop apps can't find this device: {e}");
            }
            // PeerDrop's restarts above, so it reports every device again.
            match self.node.mdns.set(&self.node.endpoint, advertise) {
                Ok(_) => self.check_multicast(),
                Err(error) => self.nearby.set_unavailable(Some(NearbyUnavailable {
                    reason: error.to_string(),
                })),
            }
            self.announce_profile();
        }
        let _ = value;
        Ok(())
    }

    /// mDNS can start and still never be heard: a VPN that takes all traffic
    /// (common on phones) refuses every multicast send. Says so, or clears it.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn check_multicast(&self) {
        // mDNS that failed to start keeps its own reason.
        if self.node.mdns.current().is_none() {
            return;
        }
        let refused = multicast_refused()
            .map(|error| format!("this network or a VPN blocks local discovery ({error})"))
            // Sends succeed then, but go into the tunnel: searching would never end.
            .or_else(|| {
                self.platform.vpn_takes_lan().then(|| {
                    "a VPN on this device sends local network traffic through its tunnel; exclude Waft from it, or pair with a link"
                        .to_owned()
                })
            })
            .map(|reason| NearbyUnavailable { reason });
        self.nearby.set_unavailable(refused);
    }
}

/// Sends one empty mDNS query (valid, and nothing answers it) and returns the
/// error if the system refuses multicast outright.
#[cfg(not(target_family = "wasm"))]
fn multicast_refused() -> Option<std::io::Error> {
    use std::net::{Ipv4Addr, UdpSocket};
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    let _ = socket.set_multicast_ttl_v4(1);
    match socket.send_to(&[0u8; 12], (Ipv4Addr::new(224, 0, 0, 251), 5353)) {
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Some(error),
        _ => None,
    }
}

/// Follows mDNS discoveries, of PeerDrop peers (Waft devices among them) or
/// of Waft's own service, which finds only Contacts, until the endpoint closes.
#[cfg(not(target_family = "wasm"))]
pub(crate) async fn run_discovery(inner: std::sync::Weak<Inner>, peerdrop: bool) {
    use iroh_mdns_address_lookup::DiscoveryEvent;
    use n0_future::StreamExt;

    loop {
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        let mdns = if peerdrop {
            this.node.peerdrop_mdns.clone()
        } else {
            this.node.mdns.clone()
        };
        let swapped = mdns.swapped.notified();
        let Some(current) = mdns.current() else {
            drop(this);
            swapped.await;
            continue;
        };
        let mut found = current.subscribe().await;
        drop(this);
        tokio::pin!(swapped);
        loop {
            let event = tokio::select! {
                event = found.next() => event,
                () = &mut swapped => break,
            };
            let Some(this) = inner.upgrade() else { return };
            match event {
                Some(DiscoveryEvent::Discovered { endpoint_info, .. }) => {
                    let version = endpoint_info.user_data().map(ToString::to_string);
                    let addr = endpoint_info.into_endpoint_addr();
                    if peerdrop {
                        this.discovered_app(addr, version);
                    } else {
                        this.discovered(addr);
                    }
                }
                Some(DiscoveryEvent::Expired { endpoint_id }) if peerdrop => {
                    let key = endpoint_id.to_string();
                    let id = peerdrop_device(&key);
                    this.nearby.forget_app(&id);
                    this.nearby.left_network(&key);
                }
                Some(_) => {}
                None => break,
            }
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl Inner {
    /// Waft's own mDNS reported a device at `addr`: an offline Contact heard
    /// on the LAN is reachable now, so don't leave it waiting out presence's
    /// backoff. Strangers are found through PeerDrop's discovery instead.
    pub(crate) fn discovered(self: &std::sync::Arc<Self>, addr: iroh::EndpointAddr) {
        let peer = addr.id;
        if let Some(c) = self.contacts.get(&crate::ContactId(peer.to_string()))
            && !c.blocked
            && self.contacts.link(peer).is_none()
        {
            self.contacts.heard_nearby(peer);
        }
    }

    /// Asks a discovered device who it is, and lists it if it says. Only a
    /// device visible to everyone looks others up: asking shows them its id.
    /// Returns whether the device answered (with who it is, or a refusal).
    pub(crate) async fn look_up(self: std::sync::Arc<Self>, addr: iroh::EndpointAddr) -> bool {
        match self.ask_waft(addr.clone()).await {
            Some(true) => true,
            Some(false) => self.look_up_app(addr, true).await.is_some(),
            None => false,
        }
    }

    /// Asks a device for its Waft profile over PeerDrop (`x-waft-profile`
    /// without one of this device's own: `Probe`), and lists it as a Waft
    /// device if it answers, or drops it if it hides now. `Some(false)`: it
    /// isn't a Waft device of this version; `None`: it never answered.
    async fn ask_waft(self: &std::sync::Arc<Self>, addr: iroh::EndpointAddr) -> Option<bool> {
        use crate::waft_profile::{X_WAFT_PROFILE, body};
        let visible = || self.settings.get().discoverability == Discoverability::Everyone;
        if !visible() {
            return None;
        }
        let peer = addr.id;
        let id = peer.to_string();
        let ask = async {
            let session = match self.waft_session(addr.clone(), false).await {
                Ok(Some((_, session))) => session,
                Ok(None) => return Some(None),
                Err(e) if crate::contacts::is_older_waft(&e) => return Some(None),
                Err(_) => return None,
            };
            let answer = session.extension(X_WAFT_PROFILE, body(None)).await.ok()?;
            Some(Some(answer.and_then(crate::waft_profile::profile)))
        };
        let within = std::time::Duration::from_secs(10);
        let answer = n0_future::time::timeout(within, ask).await.ok()??;
        let Some(answer) = answer else {
            return Some(false);
        };
        match answer {
            Some(profile) if visible() => {
                // Before the list shows it, so that a tap finds its direct address.
                lock(&self.nearby.waft_addrs).insert(id.clone(), addr);
                let listed = self.nearby.list_stranger(NearbyDevice {
                    id,
                    name: crate::text::clean_name(&profile.name),
                    // Older peers may include a personal picture before pairing.
                    photo: None,
                    app: NearbyApp::Waft,
                    device_kind: profile.kind,
                    app_name: None,
                    over_bluetooth: false,
                });
                if !listed {
                    lock(&self.nearby.waft_addrs).remove(&peer.to_string());
                }
            }
            Some(_) => return None,
            // It hides from strangers now: stop showing it.
            None => self.nearby.drop_waft(&id),
        }
        Some(true)
    }

    /// Gives this device's profile a new token in its mDNS announcement (only
    /// while visible to everyone), so Nearby peers notice a new name or photo.
    pub(crate) fn announce_profile(&self) {
        let visible = self.settings.get().discoverability == Discoverability::Everyone;
        let token =
            visible.then(|| data_encoding::HEXLOWER.encode(&crate::platform::random_bytes::<6>()));
        self.node.mdns.set_version(&self.node.endpoint, token);
        // A Wi-Fi change reannounces mDNS. Rotating the Bluetooth hint
        // here would also invalidate the next handover during a send.
        let rev = data_encoding::HEXLOWER.encode(&crate::platform::random_bytes::<4>());
        // It answers v1 too; the newest is the one named.
        let details = format!("v={} rev={rev}", peerdrop::v2::PROTOCOL);
        self.publish_details(&details);
    }

    /// Publishes PeerDrop's mDNS `details`, with the slot of an open invite's
    /// code, where a joiner looks for it (PeerDrop v2 §11.2).
    fn publish_details(&self, details: &str) {
        let slot = (self.pairing.slot()).map_or_else(String::new, |s| format!(" slot={s}"));
        let details = format!("{}{slot}", without_slot(details));
        self.node
            .peerdrop_mdns
            .set_version(&self.node.endpoint, Some(details));
    }

    /// Shows the slot of an open invite's code on PeerDrop's mDNS, or stops
    /// showing it. While hidden from everyone, that mDNS runs only meanwhile.
    pub(crate) fn show_code_slot(&self) {
        if self.settings.get().discoverability != Discoverability::Everyone {
            if self.pairing.slot().is_none() {
                self.node.peerdrop_mdns.stop();
            } else if let Err(e) = self.node.peerdrop_mdns.set(&self.node.endpoint, true) {
                log::warn!("nobody here can find this device by its code: {e}");
            }
        }
        // The same `rev`: Nearby peers have no reason to look this device up again.
        match self.node.peerdrop_mdns.version() {
            Some(details) => self.publish_details(&details),
            None => self.announce_profile(),
        }
    }

    /// PeerDrop's mDNS reported a peer at `addr`, with its details `version`.
    pub(crate) fn discovered_app(
        self: &std::sync::Arc<Self>,
        addr: iroh::EndpointAddr,
        version: Option<String>,
    ) {
        let addr = peerdrop::nearby::on_this_network(addr);
        let key = addr.id.to_string();
        if self.contacts.get(&crate::ContactId(key.clone())).is_some() {
            self.discovered(addr);
            return;
        }
        if addr.id == self.node.endpoint.id() {
            return;
        }
        let id = peerdrop_device(&key);
        let v2 = speaks_v2(version.as_deref());
        if let Some(listed) = lock(&self.nearby.peerdrop).get_mut(&id) {
            *listed = (addr.clone(), v2);
        }
        if !addr.addrs.is_empty()
            && let Some(listed) = lock(&self.nearby.waft_addrs).get_mut(&key)
        {
            *listed = addr.clone();
        }
        // A code's slot coming or going is no new profile.
        let version = version.as_deref().map(without_slot);
        if !self.nearby.should_ask(&id, &version) {
            return;
        }
        let this = self.clone();
        n0_future::task::spawn(async move {
            let answered = match v2 {
                true => this.clone().look_up(addr).await,
                false => this.look_up_app(addr, false).await.is_some(),
            };
            this.nearby.asked(&id, version, answered);
        });
    }

    /// Asks a PeerDrop app who it is, and lists it if it says. `None` if it
    /// never answered. Only a device visible to everyone asks: asking shows
    /// them this device's id.
    async fn look_up_app(&self, addr: iroh::EndpointAddr, v2: bool) -> Option<()> {
        let visible = || self.settings.get().discoverability == Discoverability::Everyone;
        if !visible() {
            return None;
        }
        let ask = async {
            let alpn = if v2 {
                peerdrop::v2::ALPN
            } else {
                peerdrop::ALPN
            };
            let conn = self.node.endpoint.connect(addr.clone(), alpn).await.ok()?;
            if v2 {
                return peerdrop::v2::probe(&conn).await.ok();
            }
            let session = peerdrop::Session::open(conn, self.node.device_id()).await;
            session.ok()?.probe().await.ok()
        };
        // It may first wait to see a path on this network.
        let within = std::time::Duration::from_secs(10);
        let answer = n0_future::time::timeout(within, ask).await.ok()??;
        let id = peerdrop_device(&addr.id.to_string());
        let Some(app) = answer else {
            self.nearby.forget_app(&id);
            return Some(());
        };
        if !visible() {
            return None;
        }
        let app_name = crate::text::clean_name(&app.profile.app);
        let name = crate::text::clean_name(&app.profile.device_name);
        let device = NearbyDevice {
            name: if name.is_empty() {
                app_name.clone()
            } else {
                name
            },
            id: id.clone(),
            photo: None,
            device_kind: crate::pairing::kind_of(app.profile.device_kind),
            app: NearbyApp::PeerDrop,
            app_name: Some(app_name).filter(|n| !n.is_empty()),
            over_bluetooth: false,
        };
        // Before the list shows it, so that a tap finds it.
        lock(&self.nearby.peerdrop).insert(id.clone(), (addr, v2));
        if !self.nearby.list_stranger(device) {
            lock(&self.nearby.peerdrop).remove(&id);
        }
        Some(())
    }
}

#[cfg(not(target_family = "wasm"))]
impl Nearby {
    /// Lists, or refreshes, a LocalSend device heard at `ip`. Returns its id,
    /// also when it isn't listed: the list is full, it's a Waft device (listed
    /// through mDNS instead), or it speaks only HTTP (Waft sends over HTTPS).
    ///
    /// `proven`: the device showed the certificate its fingerprint names (a
    /// pinned TLS exchange). An unproven message only claims the fingerprint,
    /// so it can add a new device but never move or rename a listed one; from
    /// another address it gets an unlisted `localsend:unverified@<ip>` id.
    pub(crate) fn saw_localsend(
        &self,
        info: &crate::localsend::Info,
        ip: std::net::IpAddr,
        proven: bool,
    ) -> String {
        let id = format!(
            "{LOCALSEND_PREFIX}{}",
            info.fingerprint.to_ascii_uppercase()
        );
        let peer = crate::localsend::Peer::of(info, ip);
        if !proven && lock(&self.proven_gone).contains(&id) {
            return format!("{LOCALSEND_PREFIX}unverified@{ip}");
        }
        if !proven && let Some((known, seen, _)) = lock(&self.localsend).get_mut(&id) {
            if *known == peer {
                *seen = std::time::Instant::now();
                return id;
            }
            // Someone else claiming a listed fingerprint: never lend them its id or name.
            return format!("{LOCALSEND_PREFIX}unverified@{ip}");
        }
        if info.device_model.as_deref() == Some(crate::localsend::WAFT_MODEL)
            || info.protocol.as_deref() == Some("http")
        {
            return id;
        }
        let name = crate::text::clean_name(&info.alias);
        let device = NearbyDevice {
            id: id.clone(),
            name,
            photo: None,
            device_kind: match info.device_type.as_deref() {
                Some("mobile") => DeviceKind::Phone,
                Some("web") => DeviceKind::Browser,
                _ => DeviceKind::Computer,
            },
            app: NearbyApp::LocalSend,
            app_name: None,
            over_bluetooth: false,
        };
        if self.list_stranger(device) {
            lock(&self.proven_gone).remove(&id);
            let mut peers = lock(&self.localsend);
            let was_proven = peers.get(&id).is_some_and(|(_, _, p)| *p);
            peers.insert(
                id.clone(),
                (peer, std::time::Instant::now(), proven || was_proven),
            );
        }
        id
    }

    /// Lists, or refreshes, a device of another app; false when there is no room.
    pub(crate) fn list_stranger(&self, device: NearbyDevice) -> bool {
        let mut listed = false;
        self.edit(|d| {
            // Anyone can multicast made-up devices: each other app gets a part
            // of the list, so a flood can't crowd out Waft devices.
            let same = d.iter().filter(|d| d.app == device.app).count();
            let most = match device.app {
                NearbyApp::Waft => MAX_DEVICES,
                NearbyApp::LocalSend => MAX_DEVICES / 2,
                NearbyApp::PeerDrop => MAX_DEVICES / 4,
            };
            let full = d.len() >= MAX_DEVICES || same >= most;
            match d.iter_mut().find(|d| d.id == device.id) {
                Some(old) => {
                    *old = device;
                    listed = true;
                }
                None if !full => {
                    d.push(device);
                    listed = true;
                }
                None => {}
            }
        });
        listed
    }

    /// Lists a device that proved its key over Bluetooth, unless the network
    /// shows it already, which says more.
    pub(crate) fn saw_bluetooth(
        &self,
        device: NearbyDevice,
        seen: Sighting,
        now: n0_future::time::Instant,
    ) {
        {
            let mut bluetooth = lock(&self.bluetooth);
            // Anyone can make devices up: they can't fill the whole list.
            if bluetooth.len() >= MAX_DEVICES / 2 && !bluetooth.contains_key(&device.id) {
                return;
            }
            bluetooth.insert(device.id.clone(), (Some(device.clone()), seen, now));
        }
        if !lock(&self.waft_addrs).contains_key(&device.id) {
            self.list_stranger(device);
        }
    }

    /// Contact `id` proved its key over Bluetooth.
    pub(crate) fn saw_contact(&self, id: String, seen: Sighting, now: n0_future::time::Instant) {
        lock(&self.bluetooth).insert(id, (None, seen, now));
    }

    /// The Contacts Bluetooth hears.
    pub(crate) fn contacts_heard(&self) -> HashSet<String> {
        (lock(&self.bluetooth).iter())
            .filter(|(_, (device, ..))| device.is_none())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Bluetooth hears `seen`: whether that is a device it knows, unchanged.
    pub(crate) fn heard_bluetooth(&self, seen: &Sighting, now: n0_future::time::Instant) -> bool {
        let mut bluetooth = lock(&self.bluetooth);
        let known = bluetooth.values_mut().find(|(_, s, _)| s == seen);
        known.map(|(_, _, at)| *at = now).is_some()
    }

    /// Device `id` proved it is still here; false if Bluetooth never listed it.
    pub(crate) fn keep_bluetooth(&self, id: &str, now: n0_future::time::Instant) -> bool {
        let mut bluetooth = lock(&self.bluetooth);
        bluetooth.get_mut(id).map(|(_, _, at)| *at = now).is_some()
    }

    /// Opting out removes Bluetooth-only devices immediately. A Wi-Fi
    /// sighting of the same device remains usable.
    pub(crate) fn stop_bluetooth(&self) {
        lock(&self.bluetooth).clear();
        self.edit(|devices| devices.retain(|d| !d.over_bluetooth));
    }

    /// Drops devices Bluetooth hasn't heard for a while.
    pub(crate) fn forget_quiet_bluetooth(&self, now: n0_future::time::Instant) {
        let quiet = |at| now.duration_since(at) >= crate::peer_link::FORGET_AFTER;
        let gone: HashSet<String> = lock(&self.bluetooth)
            .extract_if(|_, (_, _, at)| quiet(*at))
            .map(|(id, _)| id)
            .collect();
        if !gone.is_empty() {
            let mut gone = gone;
            let addresses = lock(&self.waft_addrs);
            gone.retain(|id| !addresses.contains_key(id));
            drop(addresses);
            self.edit(|d| d.retain(|d| !gone.contains(&d.id)));
        }
    }

    /// Where Bluetooth hears a device the network doesn't reach.
    pub(crate) fn bluetooth_only(&self, id: &str) -> Option<Sighting> {
        if lock(&self.waft_addrs).contains_key(id) {
            return None;
        }
        self.bluetooth_sighting(id)
    }

    /// Where Bluetooth hears a device, even on a temporary Wi-Fi network.
    pub(crate) fn bluetooth_sighting(&self, id: &str) -> Option<Sighting> {
        lock(&self.bluetooth)
            .get(id)
            .map(|(_, seen, _)| seen.clone())
    }

    /// A Waft device left the network, or this one did; Bluetooth may still
    /// hear it. It is asked again when the network shows it again.
    pub(crate) fn left_network(&self, id: &str) {
        lock(&self.asked).remove(&peerdrop_device(id));
        lock(&self.waft_addrs).remove(id);
        let heard = (lock(&self.bluetooth).get(id)).and_then(|(d, ..)| d.clone());
        match heard {
            Some(device) => {
                self.list_stranger(device);
            }
            None => self.edit(|d| d.retain(|d| d.id != id)),
        }
    }

    /// Takes a Waft device off the list, however it was found.
    fn drop_waft(&self, id: &str) {
        lock(&self.waft_addrs).remove(id);
        lock(&self.bluetooth).remove(id);
        self.edit(|d| d.retain(|d| d.id != id));
    }

    /// Takes a PeerDrop device off the list.
    fn forget_app(&self, id: &str) {
        lock(&self.peerdrop).remove(id);
        self.edit(|d| d.retain(|d| d.id != id));
    }

    /// How to reach a listed LocalSend device.
    pub(crate) fn localsend_peer(&self, id: &str) -> Option<crate::localsend::Peer> {
        lock(&self.localsend).get(id).map(|(peer, ..)| peer.clone())
    }

    /// Drops LocalSend devices not heard from for `after`.
    pub(crate) fn forget_quiet_localsend(&self, after: std::time::Duration) {
        let gone: Vec<String> = {
            let mut peers = lock(&self.localsend);
            let gone: Vec<_> = peers
                .iter()
                .filter(|(_, (_, seen, _))| seen.elapsed() > after)
                .map(|(id, _)| id.clone())
                .collect();
            let mut proven_gone = lock(&self.proven_gone);
            for id in &gone {
                if let Some((_, _, true)) = peers.remove(id) {
                    if proven_gone.len() >= MAX_ASKED {
                        // shortcut: forget them all rather than track age;
                        // only after 256 proven devices have gone quiet.
                        proven_gone.clear();
                    }
                    proven_gone.insert(id.clone());
                }
            }
            gone
        };
        if !gone.is_empty() {
            self.edit(|d| d.retain(|d| !gone.contains(&d.id)));
        }
    }
}

/// Removes a device from Nearby once it is a contact.
impl Nearby {
    pub(crate) fn forget(&self, id: &str) {
        #[cfg(not(target_family = "wasm"))]
        {
            self.drop_waft(id);
            self.forget_app(&peerdrop_device(id));
        }
        let _ = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peerdrop_app_is_dialled_in_the_version_it_names() {
        assert!(speaks_v2(Some("v=2 rev=0a1b2c3d")));
        assert!(speaks_v2(Some("later=1 v=3 rev=x slot=12")));
        assert!(!speaks_v2(Some("v=1 rev=x")));
        assert!(!speaks_v2(Some("rev=x")));
        assert!(!speaks_v2(None));
    }

    #[test]
    fn a_device_is_asked_once_per_profile_token() {
        let nearby = Nearby::new(EventBus::new());
        let v1 = Some("v1".to_owned());
        assert!(nearby.should_ask("d", &v1));
        assert!(!nearby.should_ask("d", &v1), "already being asked");
        nearby.asked("d", v1.clone(), true);
        assert!(!nearby.should_ask("d", &v1), "asked with this token");
        assert!(
            nearby.should_ask("d", &Some("v2".into())),
            "the profile changed"
        );
        nearby.asked("d", None, false);
        assert!(
            nearby.should_ask("d", &Some("v2".into())),
            "unreachable isn't remembered"
        );
    }

    #[test]
    fn lookups_and_memory_are_bounded() {
        let nearby = Nearby::new(EventBus::new());
        for i in 0..MAX_LOOKUPS {
            assert!(nearby.should_ask(&format!("d{i}"), &None));
        }
        assert!(!nearby.should_ask("one-more", &None), "at most 8 at once");
        let localsend = format!("{LOCALSEND_LOOKUP}fp@1.2.3.4:53317");
        assert!(
            nearby.start_lookup(&localsend),
            "LocalSend has its own slots"
        );
        nearby.end_lookup(&localsend);
        for i in 0..MAX_LOOKUPS {
            nearby.asked(&format!("d{i}"), None, true);
        }
        for i in 0..MAX_ASKED * 2 {
            let id = format!("e{i}");
            assert!(nearby.should_ask(&id, &None));
            nearby.asked(&id, None, true);
        }
        assert!(lock(&nearby.asked).len() <= MAX_ASKED);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn a_device_on_the_network_and_bluetooth_is_listed_once() {
        use crate::peer_link::FORGET_AFTER;
        let nearby = Nearby::new(EventBus::new());
        let now = n0_future::time::Instant::now();
        let device = |id: &str, name: &str| NearbyDevice {
            id: id.into(),
            name: name.into(),
            photo: None,
            device_kind: DeviceKind::Phone,
            app: NearbyApp::Waft,
            app_name: None,
            over_bluetooth: false,
        };
        let at = |peer: &str| Sighting {
            peer: peer.into(),
            hint: None,
        };
        let names = || {
            let names = nearby.list().into_iter().map(|d| d.name);
            names.collect::<Vec<_>>()
        };
        nearby.saw_bluetooth(device("b", "by Bluetooth"), at("mac 1"), now);
        assert_eq!(names(), ["by Bluetooth"]);
        assert_eq!(nearby.bluetooth_only("b"), Some(at("mac 1")));

        // The network shows it too: that counts while it lasts.
        lock(&nearby.waft_addrs).insert("b".into(), iroh::SecretKey::generate().public().into());
        nearby.list_stranger(device("b", "by network"));
        nearby.saw_bluetooth(device("b", "by Bluetooth"), at("mac 2"), now);
        assert_eq!(names(), ["by network"]);
        assert_eq!(nearby.bluetooth_only("b"), None);
        nearby.left_network("b");
        assert_eq!(names(), ["by Bluetooth"]);
        assert_eq!(nearby.bluetooth_only("b"), Some(at("mac 2")));

        // Heard again, it stays; quiet, it goes.
        let later = now + FORGET_AFTER / 2;
        assert!(nearby.heard_bluetooth(&at("mac 2"), later));
        assert!(!nearby.heard_bluetooth(&at("mac 1"), later), "moved on");
        nearby.forget_quiet_bluetooth(now + FORGET_AFTER);
        assert_eq!(names(), ["by Bluetooth"]);
        nearby.forget_quiet_bluetooth(later + FORGET_AFTER);
        assert!(names().is_empty());

        // Quiet on Bluetooth, but still on the network.
        lock(&nearby.waft_addrs).insert("b".into(), iroh::SecretKey::generate().public().into());
        nearby.list_stranger(device("b", "by network"));
        nearby.saw_bluetooth(device("b", "by Bluetooth"), at("mac 2"), now);
        nearby.forget_quiet_bluetooth(now + FORGET_AFTER);
        assert_eq!(names(), ["by network"]);

        // Made-up devices leave room for others.
        for i in 0..MAX_DEVICES {
            nearby.saw_bluetooth(device(&i.to_string(), "fake"), at(&i.to_string()), now);
        }
        assert_eq!(nearby.list().len(), MAX_DEVICES / 2 + 1);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn localsend_devices_fill_at_most_half_the_list() {
        let nearby = Nearby::new(EventBus::new());
        for i in 0..MAX_DEVICES {
            let info = crate::localsend::Info {
                alias: format!("fake {i}"),
                version: "2.1".into(),
                device_model: None,
                device_type: None,
                fingerprint: format!("f{i}"),
                port: Some(53317),
                protocol: Some("https".into()),
                download: false,
                announce: Some(true),
            };
            nearby.saw_localsend(&info, "192.168.1.66".parse().unwrap(), false);
        }
        assert_eq!(nearby.list().len(), MAX_DEVICES / 2);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn only_a_proven_localsend_device_moves_its_entry() {
        let nearby = Nearby::new(EventBus::new());
        let info = |alias: &str, port: u16, protocol: &str| crate::localsend::Info {
            alias: alias.into(),
            version: "2.1".into(),
            device_model: None,
            device_type: None,
            fingerprint: "ab".into(),
            port: Some(port),
            protocol: Some(protocol.into()),
            download: false,
            announce: None,
        };
        let (alice, mallory) = (
            "192.168.1.5".parse().unwrap(),
            "192.168.1.66".parse().unwrap(),
        );
        let addr = |nearby: &Nearby| nearby.localsend_peer("localsend:AB").map(|p| p.addr);

        // HTTP-only devices aren't listed: files would go in cleartext.
        let id = nearby.saw_localsend(&info("Alice", 1, "http"), alice, false);
        assert_eq!((id.as_str(), nearby.list().len()), ("localsend:AB", 0));

        nearby.saw_localsend(&info("Alice", 1, "https"), alice, false);
        assert_eq!(addr(&nearby), Some("192.168.1.5:1".parse().unwrap()));
        // Someone else claiming the fingerprint can't move or rename the entry.
        let id = nearby.saw_localsend(&info("Mallory", 2, "https"), mallory, false);
        // Nor borrow its id, so an offer can't show up under Alice's name.
        assert_eq!(id, "localsend:unverified@192.168.1.66");
        assert!(nearby.list().iter().all(|d| d.id != id));
        let id = nearby.saw_localsend(&info("Mallory", 1, "http"), mallory, false);
        assert_eq!(id, "localsend:unverified@192.168.1.66");
        nearby.saw_localsend(&info("Mallory", 1, "http"), alice, false);
        assert_eq!(addr(&nearby), Some("192.168.1.5:1".parse().unwrap()));
        assert_eq!(nearby.list()[0].name, "Alice");
        // The device itself, over pinned TLS, can.
        nearby.saw_localsend(&info("Alice's phone", 3, "https"), mallory, true);
        assert_eq!(addr(&nearby), Some("192.168.1.66:3".parse().unwrap()));
        assert_eq!(nearby.list()[0].name, "Alice's phone");

        // Once forgotten for being quiet, a claim still can't take its entry.
        std::thread::sleep(std::time::Duration::from_millis(2));
        nearby.forget_quiet_localsend(std::time::Duration::ZERO);
        assert!(nearby.list().is_empty());
        let id = nearby.saw_localsend(&info("Mallory", 2, "https"), mallory, false);
        assert_eq!(id, "localsend:unverified@192.168.1.66");
        assert!(nearby.list().is_empty() && addr(&nearby).is_none());
        // Proving it again lists it.
        nearby.saw_localsend(&info("Alice", 1, "https"), alice, true);
        assert_eq!(addr(&nearby), Some("192.168.1.5:1".parse().unwrap()));
        assert_eq!(nearby.list()[0].name, "Alice");
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn a_forgotten_unproven_device_can_be_claimed_again() {
        let nearby = Nearby::new(EventBus::new());
        let info = crate::localsend::Info {
            alias: "Bob".into(),
            version: "2.1".into(),
            device_model: None,
            device_type: None,
            fingerprint: "cd".into(),
            port: Some(1),
            protocol: Some("https".into()),
            download: false,
            announce: None,
        };
        let ip = "192.168.1.7".parse().unwrap();
        nearby.saw_localsend(&info, ip, false);
        std::thread::sleep(std::time::Duration::from_millis(2));
        nearby.forget_quiet_localsend(std::time::Duration::ZERO);
        assert_eq!(nearby.saw_localsend(&info, ip, false), "localsend:CD");
        assert_eq!(nearby.list().len(), 1);
    }
}
