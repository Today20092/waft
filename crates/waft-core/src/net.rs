//! The device's one long-lived iroh endpoint and the protocol names it speaks.

use iroh::endpoint::presets;
use iroh::{Endpoint, SecretKey};

use crate::error::{CoreError, Result};
use crate::platform::Platform;

/// Pairing, presence and send offers between Waft devices.
pub const CONTROL_ALPN: &[u8] = b"waft/control/1";

const DEVICE_KEY: &str = "device-key";

pub(crate) struct Node {
    endpoint: Endpoint,
}

impl Node {
    pub(crate) async fn start(platform: &dyn Platform) -> Result<Self> {
        let secret = device_key(platform)?;
        // TODO(waft): register ALPN handlers (control, iroh-blobs) with a Router once
        // Transfer and Contacts speak them; until then the endpoint only gives identity.
        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(secret)
            .bind()
            .await
            .map_err(|err| CoreError::Network {
                reason: err.to_string(),
            })?;
        Ok(Self { endpoint })
    }

    pub(crate) fn device_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    pub(crate) async fn network_changed(&self) {
        self.endpoint.network_change().await;
    }

    pub(crate) async fn shutdown(&self) {
        self.endpoint.close().await;
    }
}

/// Loads this device's key, creating it on first run.
fn device_key(platform: &dyn Platform) -> Result<SecretKey> {
    if let Some(bytes) = platform.load_secret(DEVICE_KEY)? {
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| CoreError::Platform {
            reason: "stored device key has the wrong length".into(),
        })?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let secret = SecretKey::generate();
    platform.store_secret(DEVICE_KEY, &secret.to_bytes())?;
    Ok(secret)
}
