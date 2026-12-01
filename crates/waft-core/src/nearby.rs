//! Nearby: Waft devices on the local network (mDNS), and who may see this one.
//!
//! A device found by mDNS is listed once it answers `Probe` with its profile;
//! devices set to `contactsOnly` or `off` refuse strangers, so they stay hidden.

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
const MAX_LOOKUPS: usize = 8;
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
}

impl Nearby {
    pub(crate) fn new(events: EventBus) -> Self {
        Self {
            events,
            devices: Mutex::new(Vec::new()),
            unavailable: Mutex::new(None),
            asked: Mutex::new(HashMap::new()),
            asking: Mutex::new(HashSet::new()),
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
        let mut asking = lock(&self.asking);
        // A device skipped while busy is asked at its next announcement.
        !unchanged && asking.len() < MAX_LOOKUPS && asking.insert(id.to_owned())
    }

    /// A lookup ended; `answered` is false when it never reached the device.
    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no mDNS in browsers")
    )]
    fn asked(&self, id: &str, version: Option<String>, answered: bool) {
        lock(&self.asking).remove(id);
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
    pub(crate) fn apply_discoverability(&self, value: Discoverability) -> Result<()> {
        #[cfg(not(target_family = "wasm"))]
        {
            let advertise = value != Discoverability::Off;
            // Strangers aren't looked up while hidden; start afresh either way.
            self.nearby.edit(Vec::clear);
            lock(&self.nearby.asked).clear();
            match self.node.mdns.set(&self.node.endpoint, advertise) {
                Ok(()) => self.nearby.set_unavailable(None),
                Err(error) => self.nearby.set_unavailable(Some(NearbyUnavailable {
                    reason: error.to_string(),
                })),
            }
            self.announce_profile();
        }
        let _ = value;
        Ok(())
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
                    let peer = endpoint_info.endpoint_id;
                    let id = peer.to_string();
                    let version = endpoint_info.user_data().map(ToString::to_string);
                    let skip = this.contacts.get(&crate::ContactId(id.clone())).is_some()
                        || peer == this.node.endpoint.id()
                        || !this.nearby.should_ask(&id, &version);
                    if !skip {
                        let addr = endpoint_info.into_endpoint_addr();
                        n0_future::task::spawn(async move {
                            let answered = this.clone().look_up(addr).await;
                            this.nearby.asked(&id, version, answered);
                        });
                    }
                }
                Some(DiscoveryEvent::Expired { endpoint_id }) => {
                    let id = endpoint_id.to_string();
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
        let token = visible.then(|| {
            let mut bytes = [0u8; 6];
            getrandom::fill(&mut bytes).expect("the OS random source is available");
            data_encoding::HEXLOWER.encode(&bytes)
        });
        self.node.mdns.set_version(&self.node.endpoint, token);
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
}
