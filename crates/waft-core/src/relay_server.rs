//! The relay `waft-holder` runs for its owner's devices (#323, ADR 0028), on
//! PeerDrop's relay server (ADR 0026). Here is what PeerDrop leaves to the app:
//! who gets in, the certificate, and keeping the month's count over a restart.

use std::collections::HashSet;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, RwLock, Weak};
use std::time::Duration;

use iroh::{EndpointId, RelayUrl};
use n0_future::StreamExt;
use peerdrop::relay_server::{Access, Config, Limits, Relay, Tls};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio_rustls_acme::caches::DirCache;
use tokio_rustls_acme::{AcmeConfig, AcmeState, EventOk};

use crate::Inner;
use crate::contacts::ContactKind;
use crate::error::{CoreError, Result};
use crate::event::CoreEvent;
use crate::net::own_relays;

/// A relay's address in Waft is a name without a port, and Let's Encrypt checks
/// the name here.
const PORT: u16 = 443;
/// Devices ask for their own public address on this port and no other.
const DISCOVERY_PORT: u16 = 7842;
/// How much of the month's count a crash may lose.
const SAVE: Duration = Duration::from_secs(60);

/// Who may use the relay, besides the device that runs it. Never one it blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayFor {
    MyDevices,
    /// My devices and every Person contact.
    Contacts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConfig {
    /// The name that leads to this machine, such as `relay.example.org`.
    pub domain: String,
    pub open_to: RelayFor,
    /// Certificate chain and key, as PEM files. `None` gets them from Let's Encrypt.
    pub cert: Option<(PathBuf, PathBuf)>,
    /// What may pass in a calendar month (UTC), in and out together.
    pub month_bytes: u64,
}

impl RelayConfig {
    /// The address people add in Waft, or why the domain can't be one.
    pub fn url(&self) -> Result<String> {
        let url = format!("https://{}/", self.domain);
        // The cleaned form differs when there was a path or a capital letter.
        if self.domain.contains(':') || own_relays::clean(&url).as_ref() != Some(&url) {
            return Err(CoreError::invalid(format!(
                "a relay's domain is a name in small letters, like relay.example.org, not {:?}",
                self.domain
            )));
        }
        Ok(url)
    }
}

/// The devices that get in. Asked for every connection and again each second,
/// so it is this small set and not the contacts with their photos.
type Allowed = Arc<RwLock<HashSet<EndpointId>>>;

/// A relay that works while [`run`](Self::run) is awaited. Dropping it stops it.
pub struct RunningRelay {
    relay: Relay,
    inner: Weak<Inner>,
    events: broadcast::Receiver<CoreEvent>,
    open_to: RelayFor,
    allowed: Allowed,
    certificate: Option<AcmeState<io::Error>>,
    usage: PathBuf,
}

pub(crate) async fn start(inner: &Arc<Inner>, config: &RelayConfig) -> Result<RunningRelay> {
    let url = config.url()?.parse().map_err(CoreError::network)?;
    let in_use = |port: &str, e: io::Error| {
        CoreError::network(format!("the relay needs {port} on this machine: {e}"))
    };
    let listener = TcpListener::bind(&everywhere(PORT)[..])
        .await
        .map_err(|e| in_use("TCP port 443", e))?;
    let discovery =
        UdpSocket::bind(&everywhere(DISCOVERY_PORT)[..]).map_err(|e| in_use("UDP port 7842", e))?;
    serve(inner, config, url, listener, Some(discovery))
}

/// IPv6 and IPv4 together, or IPv4 alone where the system has no IPv6.
// shortcut: on Windows the first takes IPv6 only; set `only_v6` with socket2
// once somebody runs a relay there.
fn everywhere(port: u16) -> [SocketAddr; 2] {
    [
        (Ipv6Addr::UNSPECIFIED, port).into(),
        (Ipv4Addr::UNSPECIFIED, port).into(),
    ]
}

/// `url` is the address devices dial, which for a test has a port.
pub(crate) fn serve(
    inner: &Arc<Inner>,
    config: &RelayConfig,
    url: RelayUrl,
    listener: TcpListener,
    discovery: Option<UdpSocket>,
) -> Result<RunningRelay> {
    let folder = (inner.platform.data_dir())
        .ok_or_else(|| CoreError::platform("a relay needs a data folder"))?;
    let (tls, certificate) = match &config.cert {
        Some((cert, key)) => (Tls::files(cert, key).map_err(CoreError::storage)?, None),
        None => {
            let (tls, state) = lets_encrypt(&config.domain, folder.join("relay-certificate"))?;
            (tls, Some(state))
        }
    };
    // Before the first look at the contacts, so no change falls in between.
    let events = inner.events.subscribe();
    let allowed: Allowed = Arc::new(RwLock::new(users(inner, config.open_to)));
    let ids = allowed.clone();
    let access = Access::Check(Arc::new(move |id| {
        ids.read().is_ok_and(|ids| ids.contains(&id))
    }));
    let mut limits = Limits::default();
    limits.cap = Some(config.month_bytes);
    let mut server = Config::new(url, tls, access, limits);
    server.address_discovery = discovery;
    let usage = folder.join("relay-usage.json");
    match server.usage().load(&usage) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            log::warn!("the relay counts this month's data from zero: {e}");
        }
        _ => {}
    }
    Ok(RunningRelay {
        relay: server.start(listener).map_err(CoreError::network)?,
        inner: Arc::downgrade(inner),
        events,
        open_to: config.open_to,
        allowed,
        certificate,
        usage,
    })
}

/// A certificate for `domain` that renews itself for as long as the state is
/// polled. Let's Encrypt checks the name through the relay's own port.
fn lets_encrypt(domain: &str, cache: PathBuf) -> Result<(Tls, AcmeState<io::Error>)> {
    let state = AcmeConfig::new([domain])
        .directory_lets_encrypt(true)
        .cache(DirCache::new(cache))
        .state();
    let server = rustls::ServerConfig::builder_with_provider(state.crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(CoreError::network)?
        .with_no_client_auth()
        .with_cert_resolver(state.resolver());
    Ok((Tls::Acme(state.acceptor(), Arc::new(server)), state))
}

fn users(inner: &Inner, open_to: RelayFor) -> HashSet<EndpointId> {
    let mut ids: HashSet<_> = (inner.contacts)
        .peers_that(|c| c.kind == ContactKind::MyDevice || open_to == RelayFor::Contacts)
        .into_iter()
        .collect();
    ids.insert(inner.node.endpoint.id());
    ids
}

impl RunningRelay {
    /// Keeps the list of devices, the certificate and the month's count up to
    /// date. Returns only if the relay ends by itself.
    pub async fn run(&mut self) {
        let mut save = tokio::time::interval(SAVE);
        let mut was_open = true;
        loop {
            let certificate = async {
                match &mut self.certificate {
                    Some(state) => state.next().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = self.relay.closed() => return,
                event = self.events.recv() => match event {
                    Ok(CoreEvent::Contacts(_)) | Err(RecvError::Lagged(_)) => {
                        let Some(inner) = self.inner.upgrade() else { return };
                        // The server asks again each second, which cuts off
                        // whoever is no longer in here.
                        let users = users(&inner, self.open_to);
                        *self.allowed.write().unwrap_or_else(|e| e.into_inner()) = users;
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                },
                Some(event) = certificate => match event {
                    Ok(EventOk::DeployedNewCert | EventOk::DeployedCachedCert) => {
                        log::info!("the relay has its certificate");
                    }
                    Ok(_) => {}
                    Err(e) => log::warn!(
                        "no certificate for the relay yet, trying again later. Its domain must \
                         lead here, and TCP port 443 must be open to the internet: {e}"
                    ),
                },
                _ = save.tick() => {
                    self.save();
                    let open = self.relay.usage().open();
                    if was_open && !open {
                        log::warn!("the relay reached its data limit: it is closed until next month");
                    }
                    was_open = open;
                }
            }
        }
    }

    fn save(&self) {
        if let Err(e) = self.relay.usage().save(&self.usage) {
            log::warn!("the relay's count of this month's data wasn't saved: {e}");
        }
    }

    /// Ends every connection and keeps the month's count.
    pub async fn stop(self) {
        self.relay.stop().await;
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_name_is_a_relays_domain() {
        let url = |domain: &str| {
            RelayConfig {
                domain: domain.into(),
                open_to: RelayFor::MyDevices,
                cert: None,
                month_bytes: 1,
            }
            .url()
        };
        assert_eq!(
            url("relay.example.org").unwrap(),
            "https://relay.example.org/"
        );
        for bad in [
            "",
            "https://relay.example.org",
            "relay.example.org:7443",
            "relay.example.org/x",
            "user@relay.example.org",
            "192.0.2.7",
            "Relay.example.org",
        ] {
            assert!(url(bad).is_err(), "{bad}");
        }
    }
}
