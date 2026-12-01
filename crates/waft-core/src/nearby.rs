//! Nearby: Waft devices on the local network (mDNS), and who may see this one.
//!
//! A device found by mDNS is listed once it answers `Hello` with its profile;
//! devices set to `contactsOnly` or `off` refuse strangers, so they stay hidden.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::Inner;
use crate::error::Result;
use crate::event::{CoreEvent, EventBus};
use crate::platform::lock;
use crate::settings::Discoverability;

/// An unpaired device seen on the local network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NearbyDevice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub photo: Option<String>,
}

/// Why Nearby can't run here (multicast blocked, no network).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct NearbyUnavailable {
    /// The network stack's own words, for a details line.
    pub reason: String,
}

pub(crate) struct Nearby {
    events: EventBus,
    devices: Mutex<Vec<NearbyDevice>>,
    unavailable: Mutex<Option<NearbyUnavailable>>,
}

impl Nearby {
    pub(crate) fn new(events: EventBus) -> Self {
        Self {
            events,
            devices: Mutex::new(Vec::new()),
            unavailable: Mutex::new(None),
        }
    }

    pub(crate) fn list(&self) -> Vec<NearbyDevice> {
        lock(&self.devices).clone()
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
            if value != Discoverability::Everyone {
                // Strangers aren't looked up any more; don't keep showing them.
                self.nearby.edit(Vec::clear);
            }
            match self.node.mdns.set(&self.node.endpoint, advertise) {
                Ok(()) => self.nearby.set_unavailable(None),
                Err(error) => self.nearby.set_unavailable(Some(NearbyUnavailable {
                    reason: error.to_string(),
                })),
            }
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
                    let known = this.nearby.list().iter().any(|d| d.id == id)
                        || this.contacts.get(&crate::ContactId(id)).is_some()
                        || peer == this.node.endpoint.id();
                    if !known {
                        let addr = endpoint_info.into_endpoint_addr();
                        n0_future::task::spawn(async move { this.look_up(addr).await });
                    }
                }
                Some(DiscoveryEvent::Expired { endpoint_id }) => {
                    let id = endpoint_id.to_string();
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
    /// Only a device visible to everyone looks others up: saying hello sends
    /// this device's id, name and photo.
    pub(crate) async fn look_up(self: std::sync::Arc<Self>, addr: iroh::EndpointAddr) {
        if self.settings.get().discoverability != Discoverability::Everyone {
            return;
        }
        let peer = addr.id;
        let connect = self.node.endpoint.connect(addr, crate::CONTROL_ALPN);
        let Ok(Ok(conn)) =
            n0_future::time::timeout(std::time::Duration::from_secs(5), connect).await
        else {
            return;
        };
        if let Ok(Some(profile)) = self.hello(&conn).await {
            let device = NearbyDevice {
                id: peer.to_string(),
                name: profile.name,
                photo: profile.photo,
            };
            self.nearby.edit(|d| {
                d.retain(|d| d.id != device.id);
                d.push(device);
            });
        }
        conn.close(0u32.into(), b"looked up");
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
