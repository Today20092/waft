//! Nearby: Waft and LocalSend devices on the local network, and who may see
//! this one.
//!
//! Two ways in, one list: a Waft device found by mDNS is listed once it answers
//! `Probe` with its profile (devices set to `contactsOnly` or `off` refuse
//! strangers, so they stay hidden); a LocalSend device is listed when its
//! multicast announcement or `/register` arrives (see `localsend`). Nearby
//! remembers which protocol reaches each id; the UI treats ids as opaque.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::Result;
use crate::event::{CoreEvent, EventBus};
use crate::platform::lock;
use crate::settings::Discoverability;
use crate::{DeviceKind, Inner};

/// An unpaired device seen on the local network.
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
}

/// What a Nearby device runs. Only Waft devices can be paired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum NearbyApp {
    Waft,
    LocalSend,
}

/// LocalSend devices' ids: their certificate fingerprint behind this prefix,
/// so they can't collide with Waft device ids.
const LOCALSEND_PREFIX: &str = "localsend:";

/// Whether a Nearby id names a LocalSend device.
pub(crate) fn is_localsend(id: &str) -> bool {
    id.starts_with(LOCALSEND_PREFIX)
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
/// Lookups at once, per carrier: Waft's mDNS probes and LocalSend's
/// `/register` answers each have their own, so one can't starve the other (#462).
const MAX_LOOKUPS: usize = 8;
/// How a LocalSend lookup's key starts.
pub(crate) const LOCALSEND_LOOKUP: &str = "register:";
const MAX_ASKED: usize = 256;

pub(crate) struct Nearby {
    events: EventBus,
    devices: Mutex<Vec<NearbyDevice>>,
    unavailable: Mutex<Option<NearbyUnavailable>>,
    /// Devices already asked, listed or refused, with the profile token they
    /// advertised then: asked again only when the token changes.
    asked: Mutex<HashMap<String, Option<String>>>,
    /// Lookups running now, so a burst of announcements dials once.
    asking: Mutex<HashSet<String>>,
    /// Strangers mDNS reported and hasn't expired, with the profile token they
    /// advertised: mDNS reports each once, so turning visible looks them up here.
    #[cfg(not(target_family = "wasm"))]
    heard: Mutex<HashMap<String, (iroh::EndpointAddr, Option<String>)>>,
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
            #[cfg(not(target_family = "wasm"))]
            heard: Mutex::new(HashMap::new()),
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
        let localsend = |k: &str| k.starts_with(LOCALSEND_LOOKUP);
        let same = asking.iter().filter(|k| localsend(k) == localsend(key));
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
    /// contacts are found on the LAN, but doesn't advertise.
    pub(crate) fn apply_discoverability(
        self: &std::sync::Arc<Self>,
        value: Discoverability,
    ) -> Result<()> {
        #[cfg(not(target_family = "wasm"))]
        {
            let advertise = value != Discoverability::Off;
            // Strangers aren't looked up while hidden; start afresh either way.
            self.nearby.edit(Vec::clear);
            lock(&self.nearby.asked).clear();
            lock(&self.nearby.localsend).clear();
            lock(&self.nearby.proven_gone).clear();
            // LocalSend opens a LAN port and accepts strangers' offers: only for everyone.
            self.localsend
                .set_enabled(value == Discoverability::Everyone);
            match self.node.mdns.set(&self.node.endpoint, advertise) {
                Ok(started) => {
                    self.check_multicast();
                    // A kept mDNS won't report devices it already heard again.
                    if !started && value == Discoverability::Everyone {
                        let heard: Vec<_> = lock(&self.nearby.heard).values().cloned().collect();
                        for (addr, version) in heard {
                            // Some became Contacts since, and aren't strangers.
                            if self
                                .contacts
                                .get(&crate::ContactId(addr.id.to_string()))
                                .is_none()
                            {
                                self.consider(addr, version);
                            }
                        }
                    }
                }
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
                    "a VPN on this device sends local network traffic through its tunnel;                      exclude Waft from it, or pair with a code"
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

/// Follows mDNS discoveries until the endpoint closes.
#[cfg(not(target_family = "wasm"))]
pub(crate) async fn run_discovery(inner: std::sync::Weak<Inner>) {
    use iroh_mdns_address_lookup::DiscoveryEvent;
    use n0_future::StreamExt;

    loop {
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        let mdns = this.node.mdns.clone();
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
                    this.discovered(endpoint_info.into_endpoint_addr(), version);
                }
                Some(DiscoveryEvent::Expired { endpoint_id }) => {
                    let id = endpoint_id.to_string();
                    lock(&this.nearby.heard).remove(&id);
                    lock(&this.nearby.asked).remove(&id);
                    this.nearby.edit(|d| d.retain(|d| d.id != id));
                }
                Some(_) => {}
                None => break,
            }
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl Inner {
    /// mDNS reported a device at `addr` advertising profile token `version`.
    pub(crate) fn discovered(
        self: &std::sync::Arc<Self>,
        addr: iroh::EndpointAddr,
        version: Option<String>,
    ) {
        let peer = addr.id;
        if peer == self.node.endpoint.id() {
            return;
        }
        let Some(c) = self.contacts.get(&crate::ContactId(peer.to_string())) else {
            self.consider(addr, version);
            return;
        };
        // An offline Contact heard on the LAN is reachable now: don't leave
        // it waiting out presence's backoff.
        if !c.blocked && self.contacts.link(peer).is_none() {
            self.contacts.heard_nearby(peer);
        }
    }

    /// A stranger mDNS reported: remembers it, and looks it up unless it was
    /// already asked with this profile token.
    fn consider(self: &std::sync::Arc<Self>, addr: iroh::EndpointAddr, version: Option<String>) {
        let id = addr.id.to_string();
        {
            let mut heard = lock(&self.nearby.heard);
            if heard.len() >= MAX_ASKED && !heard.contains_key(&id) {
                // shortcut: forget everyone rather than track age, as `asked` does.
                heard.clear();
            }
            heard.insert(id.clone(), (addr.clone(), version.clone()));
        }
        if !self.nearby.should_ask(&id, &version) {
            return;
        }
        let this = self.clone();
        n0_future::task::spawn(async move {
            let answered = this.clone().look_up(addr).await;
            this.nearby.asked(&id, version, answered);
        });
    }

    /// Asks a discovered device for its profile and lists it if it answers.
    /// Only a device visible to everyone looks others up: even a `Probe`, which
    /// carries no profile, shows them this device's id.
    /// Returns whether the device answered (with a profile or a refusal).
    pub(crate) async fn look_up(self: std::sync::Arc<Self>, addr: iroh::EndpointAddr) -> bool {
        if self.settings.get().discoverability != Discoverability::Everyone {
            return false;
        }
        let id = addr.id.to_string();
        let connect = self.node.endpoint.connect(addr, crate::CONTROL_ALPN);
        let Ok(Ok(conn)) =
            n0_future::time::timeout(std::time::Duration::from_secs(5), connect).await
        else {
            return false;
        };
        let answer = self.ask_profile(&conn, &crate::wire::Request::Probe).await;
        conn.close(0u32.into(), b"looked up");
        match answer {
            Ok(Some(profile)) => {
                let device = NearbyDevice {
                    id,
                    name: profile.name,
                    photo: profile.photo,
                    app: NearbyApp::Waft,
                    device_kind: profile.kind,
                };
                self.nearby.edit(|d| {
                    let full = d.len() >= MAX_DEVICES;
                    match d.iter_mut().find(|d| d.id == device.id) {
                        Some(listed) => *listed = device,
                        None if !full => d.push(device),
                        None => {}
                    }
                });
                true
            }
            // It hides from strangers now: stop showing it.
            Ok(None) => {
                self.nearby.edit(|d| d.retain(|d| d.id != id));
                true
            }
            Err(_) => false,
        }
    }

    /// Gives this device's profile a new token in its mDNS announcement (only
    /// while visible to everyone), so Nearby peers notice a new name or photo.
    pub(crate) fn announce_profile(&self) {
        let visible = self.settings.get().discoverability == Discoverability::Everyone;
        let token =
            visible.then(|| data_encoding::HEXLOWER.encode(&crate::platform::random_bytes::<6>()));
        self.node.mdns.set_version(&self.node.endpoint, token);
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
        };
        let mut listed = false;
        self.edit(|d| {
            // Anyone can multicast made-up devices: LocalSend gets half the list,
            // so a flood can't crowd out Waft devices found by mDNS.
            let local_send = d.iter().filter(|d| d.app == NearbyApp::LocalSend).count();
            let full = d.len() >= MAX_DEVICES || local_send >= MAX_DEVICES / 2;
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
        if listed {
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
        self.edit(|d| d.retain(|d| d.id != id));
        let _ = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
