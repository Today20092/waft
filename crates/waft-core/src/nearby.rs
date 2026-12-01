//! Nearby: devices on the local network, and who may see this one.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{CoreError, Result};
use crate::platform::lock;

/// An unpaired device seen on the local network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NearbyDevice {
    pub id: String,
    pub name: String,
}

pub(crate) struct Nearby {
    devices: Mutex<Vec<NearbyDevice>>,
}

impl Nearby {
    pub(crate) fn new() -> Self {
        // TODO(waft): register iroh mDNS address lookup on the device endpoint.
        // Everyone: advertise; ContactsOnly and Off: `.advertise(false)` so paired
        // contacts still resolve over the LAN. Emit CoreEvent::Nearby on changes.
        Self {
            devices: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn list(&self) -> Vec<NearbyDevice> {
        lock(&self.devices).clone()
    }

    pub(crate) async fn request_pair(&self, device_id: &str) -> Result<()> {
        if !lock(&self.devices).iter().any(|d| d.id == device_id) {
            return Err(CoreError::not_found("nearby device"));
        }
        // TODO(waft): send a pair request over `waft/control/1` and hand the
        // verification code to Contacts.
        Err(CoreError::unimplemented("pairing with a nearby device"))
    }
}
