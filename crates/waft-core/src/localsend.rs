//! LocalSend (<https://github.com/localsend/protocol>): how Waft reaches
//! LocalSend devices, next to iroh for Waft devices (ADR 0009). The protocol is
//! PeerDrop's adapter crate `peerdrop-localsend` (ADR 0026). This keeps the
//! device's certificate, runs the listener while this device is visible to
//! everyone, and hands sightings to Nearby and offers to Transfer. Desktop and
//! Android only: browsers can't listen on a port or join a multicast group.

#[cfg(test)]
mod loopback;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use n0_future::boxed::BoxFuture;
use peerdrop::wire::DeclineReason;
use peerdrop::{Accepted, Cancel, Canceller};
use peerdrop_localsend::{Host, Identity, Offer, Profile, ReceiveReport, Seen};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};

use crate::Inner;
use crate::error::{CoreError, Result};
use crate::platform::{Platform, Storage, lock};

pub(crate) use peerdrop_localsend::Peer;

/// What Waft calls itself as a device model. Waft devices answer over mDNS and
/// iroh, so Nearby skips them here rather than list them twice.
pub(crate) const WAFT_MODEL: &str = "Waft";
/// LocalSend devices answer every announcement, 30 s apart: one that stops
/// answering leaves Nearby.
const FORGET_AFTER: Duration = Duration::from_secs(100);
const FORGET_EVERY: Duration = Duration::from_secs(30);

const STORAGE_KEY: &str = "localsend-identity";
/// The private key's name in the OS secret store (#483).
const SECRET: &str = "localsend-key";

pub(crate) struct LocalSend {
    pub(crate) device: Option<peerdrop_localsend::LocalSend>,
    #[cfg(test)]
    pub(crate) fingerprint: String,
    /// Whether the listener and announcer run: Discoverability `everyone`.
    enabled: watch::Sender<bool>,
    /// Ends them for good.
    stop: Canceller,
}

impl Drop for LocalSend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl LocalSend {
    pub(crate) fn load(storage: &dyn Storage, secrets: &dyn Platform) -> Result<Self> {
        let identity = identity(storage, secrets)?;
        Ok(Self {
            #[cfg(test)]
            fingerprint: identity
                .as_ref()
                .map(|i| i.fingerprint().to_owned())
                .unwrap_or_default(),
            device: identity.map(peerdrop_localsend::LocalSend::new),
            enabled: watch::Sender::new(false),
            stop: Canceller::default(),
        })
    }

    /// Starts or stops the listener and announcer (they start in [`run`]). A
    /// receive that was accepted goes on, and holds the listener until its end.
    pub(crate) fn set_enabled(&self, on: bool) {
        if let Some(device) = &self.device {
            device.set_open(on);
            self.enabled.send_replace(on);
        }
    }

    /// Cancels what is being received too.
    pub(crate) fn shutdown(&self) {
        self.stop.cancel();
    }

    /// Announces this device again at once: the network changed, so devices
    /// on the new one haven't heard of it.
    pub(crate) fn announce_now(&self) {
        if let Some(device) = &self.device {
            device.announce_now();
        }
    }

    /// The port the listener is on, while it runs.
    #[cfg(test)]
    pub(crate) fn port(&self) -> Option<u16> {
        self.device.as_ref()?.port()
    }
}

/// Runs the LocalSend listener and announcer whenever they're enabled, until
/// the core goes away.
pub(crate) async fn run(inner: Weak<Inner>) {
    let Some(this) = inner.upgrade() else { return };
    let Some(device) = this.localsend.device.clone() else {
        return;
    };
    let stop = this.localsend.stop.token();
    let mut enabled = this.localsend.enabled.subscribe();
    drop(this);
    let host = Arc::new(Here {
        inner: inner.clone(),
        receiving: Arc::default(),
    });
    let forgetting = async {
        loop {
            tokio::time::sleep(FORGET_EVERY).await;
            let Some(this) = inner.upgrade() else { return };
            this.nearby.forget_quiet_localsend(FORGET_AFTER);
        }
    };
    let running = async {
        while !stop.is_cancelled() && enabled.wait_for(|on| *on).await.is_ok() {
            if let Err(error) = device.run(host.clone(), stop.clone()).await {
                // No network permission, for one: again at the next switch.
                log::warn!("LocalSend devices can't find this device: {error}");
                if enabled.wait_for(|on| !*on).await.is_err() {
                    return;
                }
            }
        }
    };
    tokio::select! {
        () = forgetting => {}
        () = running => {}
    }
}

impl Inner {
    /// What this device tells LocalSend devices about itself.
    pub(crate) fn localsend_profile(&self) -> Profile {
        use peerdrop::wire::DeviceKind;
        let phone = cfg!(any(target_os = "android", target_os = "ios"));
        Profile {
            alias: self.device_name(),
            model: Some(WAFT_MODEL.into()),
            kind: if phone {
                DeviceKind::Phone
            } else {
                DeviceKind::Desktop
            },
        }
    }
}

/// This device, as the crate asks about it.
struct Here {
    inner: Weak<Inner>,
    /// Hears how the one receive that runs ends.
    receiving: Arc<Mutex<Option<oneshot::Sender<ReceiveReport>>>>,
}

impl Host for Here {
    fn profile(&self) -> Profile {
        let gone = || Profile {
            alias: String::new(),
            model: None,
            kind: peerdrop::wire::DeviceKind::Other,
        };
        (self.inner.upgrade()).map_or_else(gone, |inner| inner.localsend_profile())
    }

    fn interfaces(&self) -> Vec<Ipv4Addr> {
        let Some(inner) = self.inner.upgrade() else {
            return Vec::new();
        };
        let ours = crate::net::own_ips(&inner.node.endpoint).into_iter();
        ours.filter_map(|ip| match ip {
            IpAddr::V4(v4) => Some(v4),
            IpAddr::V6(_) => None,
        })
        .collect()
    }

    /// As long as for other offers (#773).
    fn answer_within(&self) -> Duration {
        (self.inner.upgrade()).map_or(Duration::ZERO, |inner| inner.transfers.prompt_wait())
    }

    fn seen(&self, seen: Seen) {
        if let Some(inner) = self.inner.upgrade() {
            inner.nearby.saw_localsend(&seen);
        }
    }

    fn incoming(
        &self,
        offer: Offer,
        _: Cancel,
    ) -> BoxFuture<std::result::Result<Accepted, DeclineReason>> {
        let (answer, mut answered) = mpsc::channel(1);
        let (done, report) = oneshot::channel();
        if let Some(inner) = self.inner.upgrade() {
            n0_future::task::spawn(inner.receive_localsend(offer, answer, report));
        }
        let receiving = self.receiving.clone();
        Box::pin(async move {
            let answer = answered.recv().await;
            let accepted = answer.unwrap_or(Err(DeclineReason::Internal))?;
            // Only now: a question that ends just before the yes is heard drops
            // `done` with this future, and the receive ends as cancelled.
            *lock(&receiving) = Some(done);
            Ok(accepted)
        })
    }

    fn finished(&self, _: String, report: ReceiveReport) {
        if let Some(done) = lock(&self.receiving).take() {
            let _ = done.send(report);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    cert: String,
    /// The private key, kept here before #483; now in the OS secret store.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    key: String,
}

/// Loads the certificate from Storage and its private key from the OS secret
/// store, or creates and stores both. It never expires, so the fingerprint
/// LocalSend devices remember stays valid. A key Storage still holds moves to
/// the secret store once (#483).
fn identity(storage: &dyn Storage, secrets: &dyn Platform) -> Result<Option<Identity>> {
    let stored =
        (storage.load(STORAGE_KEY)?).and_then(|json| serde_json::from_str::<Stored>(&json).ok());
    let decode = |s: &str| {
        let bytes = data_encoding::BASE64.decode(s.as_bytes()).ok();
        bytes.filter(|b| !b.is_empty())
    };
    let cert = stored.as_ref().and_then(|s| decode(&s.cert));
    let old_key = stored.as_ref().and_then(|s| decode(&s.key));
    let key = secrets.load_secret(SECRET)?;
    let migrate = key.is_none();
    let clean = old_key.is_some();
    if let (Some(cert), Some(key)) = (cert, key.or(old_key)) {
        let Ok(kept) = Identity::from_der(cert, key) else {
            log::warn!("LocalSend disabled: the saved certificate and key could not be used");
            return Ok(None);
        };
        if migrate {
            secrets.store_secret(SECRET, kept.private_key())?;
        }
        if clean {
            save_cert(storage, kept.certificate())?;
        }
        return Ok(Some(kept));
    }
    let made = Identity::generate().map_err(CoreError::platform)?;
    secrets.store_secret(SECRET, made.private_key())?;
    save_cert(storage, made.certificate())?;
    Ok(Some(made))
}

/// Keeps the certificate in Storage: it is public, unlike its key.
fn save_cert(storage: &dyn Storage, cert: &[u8]) -> Result<()> {
    let stored = Stored {
        cert: data_encoding::BASE64.encode(cert),
        key: String::new(),
    };
    let json = serde_json::to_string(&stored).map_err(CoreError::storage)?;
    storage.save(STORAGE_KEY, &json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;
    use crate::platform::test_double::PlainPlatform;

    #[test]
    fn mismatched_keys_leave_the_identity_intact_and_only_localsend_off() {
        let (storage, secrets) = (MemoryStorage::default(), PlainPlatform::default());
        let original = Identity::generate().unwrap();
        let other = Identity::generate().unwrap();
        let stored = serde_json::to_string(&Stored {
            cert: data_encoding::BASE64.encode(original.certificate()),
            key: data_encoding::BASE64.encode(original.private_key()),
        })
        .unwrap();
        storage.save(STORAGE_KEY, &stored).unwrap();
        secrets.store_secret(SECRET, other.private_key()).unwrap();

        let local = LocalSend::load(&storage, &secrets).unwrap();
        assert!(local.device.is_none());
        assert!(storage.load(STORAGE_KEY).unwrap().as_ref() == Some(&stored));
        assert!(secrets.load_secret(SECRET).unwrap().as_deref() == Some(other.private_key()));
    }

    #[test]
    fn the_certificate_is_created_once_and_kept() {
        let (storage, secrets) = (MemoryStorage::default(), PlainPlatform::default());
        let first = identity(&storage, &secrets).unwrap().unwrap();
        let again = identity(&storage, &secrets).unwrap().unwrap();
        assert_eq!(again.fingerprint(), first.fingerprint());
        // The key is in the secret store only (#483).
        assert!(!storage.load(STORAGE_KEY).unwrap().unwrap().contains("key"));
        assert_eq!(
            secrets.load_secret(SECRET).unwrap().as_deref(),
            Some(first.private_key())
        );
    }

    /// A key kept in Storage before #483 moves to the secret store, and
    /// Storage keeps only the certificate: the fingerprint stays the same.
    #[test]
    fn a_key_in_storage_moves_to_the_secret_store() {
        let (storage, secrets) = (MemoryStorage::default(), PlainPlatform::default());
        let made = Identity::generate().unwrap();
        let b64 = data_encoding::BASE64;
        let old = Stored {
            cert: b64.encode(made.certificate()),
            key: b64.encode(made.private_key()),
        };
        storage
            .save(STORAGE_KEY, &serde_json::to_string(&old).unwrap())
            .unwrap();
        for _ in 0..2 {
            let kept = identity(&storage, &secrets).unwrap().unwrap();
            assert_eq!(kept.fingerprint(), made.fingerprint());
            assert_eq!(kept.certificate(), made.certificate());
        }
        assert_eq!(
            secrets.load_secret(SECRET).unwrap().as_deref(),
            Some(made.private_key())
        );
        assert!(!storage.load(STORAGE_KEY).unwrap().unwrap().contains("key"));
    }
}
