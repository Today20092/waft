//! The holder's own relay (#323, ADR 0028): off until the config names its
//! domain, and closed to devices the config doesn't open it to. Relayed traffic
//! is encrypted between the two devices, so the relay can't read it.
//!
//! PeerDrop's relay lives in its command, not its library, and serves anybody,
//! so this runs iroh's relay server directly. ADR 0028 says what would move it.

use std::net::{Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iroh_base::RelayUrl;
use iroh_relay::server::{
    Access, AccessControl, AcmeConfig, CertConfig, ClientRequest, QuicConfig, RelayConfig,
    RelayUrls, Server, ServerConfig, TlsConfig,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use waft_core::{Contact, ContactKind, Core};

/// Who may use the relay, besides the holder itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayFor {
    MyDevices,
    Contacts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaySettings {
    pub domain: String,
    pub open_to: RelayFor,
    /// Certificate chain and key, as PEM files. `None` gets them from Let's Encrypt.
    pub cert: Option<(PathBuf, PathBuf)>,
}

/// The address people enter in Waft. A name only: the certificate is for it.
pub fn url(domain: &str) -> Result<RelayUrl, String> {
    format!("https://{domain}/")
        .parse::<RelayUrl>()
        .ok()
        .filter(|url| {
            url.host_str() == Some(domain) && domain.parse::<std::net::IpAddr>().is_err()
        })
        .ok_or_else(|| {
            format!("relay_domain must be a name in small letters, like relay.example.org, not {domain:?}")
        })
}

/// Where the relay listens. Devices look for address discovery on 7842, and
/// Let's Encrypt checks the domain on 443, so these aren't settings.
pub struct Ports {
    http: SocketAddr,
    https: SocketAddr,
    quic: SocketAddr,
}

impl Default for Ports {
    fn default() -> Self {
        let on = |port| (Ipv6Addr::UNSPECIFIED, port).into();
        Self {
            http: on(80),
            https: on(443),
            quic: on(iroh_relay::defaults::DEFAULT_RELAY_QUIC_PORT),
        }
    }
}

/// Starts the relay; dropping what it returns stops it.
pub async fn start(
    settings: &RelaySettings,
    data_dir: &Path,
    ports: Ports,
    core: Arc<Core>,
) -> Result<Server, String> {
    let url = url(&settings.domain)?;
    let builder = rustls::ServerConfig::builder_with_provider(iroh_relay::tls::default_provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("relay: {e}"))?
        .with_no_client_auth();
    let cert = match &settings.cert {
        Some((cert, key)) => {
            let bad = |path: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
            let chain = CertificateDer::pem_file_iter(cert)
                .and_then(Iterator::collect::<Result<Vec<_>, _>>)
                .map_err(|e| bad(cert, &e))?;
            let secret = PrivateKeyDer::from_pem_file(key).map_err(|e| bad(key, &e))?;
            let server_config = builder
                .with_single_cert(chain, secret)
                .map_err(|e| bad(cert, &e))?;
            CertConfig::Manual { server_config }
        }
        None => CertConfig::LetsEncrypt {
            acme_config: AcmeConfig::letsencrypt(true)
                .domains(vec![settings.domain.clone()])
                .cache_path(data_dir.join("relay-certificate")),
            server_config_builder: builder,
        },
    };
    let mut relay = RelayConfig::new(ports.http);
    relay.tls = Some(TlsConfig::new(ports.https, cert));
    relay.relay_urls = Some(RelayUrls::new([url]).map_err(|e| format!("relay: {e}"))?);
    relay.access = Arc::new(Gate {
        core,
        open_to: settings.open_to,
    });
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = Some(QuicConfig::new(ports.quic));
    Server::spawn(config).await.map_err(|e| {
        format!("the relay couldn't start: {e:#}. It needs TCP ports 80 and 443 and UDP port 7842")
    })
}

/// Asks the contacts on each connection, so a new device gets in without a restart.
// shortcut: a device removed or blocked keeps the connection it has until it
// drops; close it through `Server` if that matters to someone.
struct Gate {
    core: Arc<Core>,
    open_to: RelayFor,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Gate").field(&self.open_to).finish()
    }
}

impl AccessControl for Gate {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let id = request.endpoint_id().to_string();
        if id == self.core.my_device().id || lets_in(&self.core.contacts(), &id, self.open_to) {
            return Access::Allow;
        }
        log::debug!("the relay refused {id}: not one of the devices it is for");
        Access::Deny {
            reason: Some("this relay is private".into()),
        }
    }
}

fn lets_in(contacts: &[Contact], id: &str, open_to: RelayFor) -> bool {
    contacts.iter().any(|c| {
        c.id.0 == id
            && !c.blocked
            && (c.kind == ContactKind::MyDevice || open_to == RelayFor::Contacts)
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use iroh::endpoint::presets;
    use iroh::{Endpoint, RelayMode, SecretKey};
    use serde_json::json;
    use waft_core::{HeadlessInvite, MemoryStorage, Storage};

    use super::*;
    use crate::platform::HolderPlatform;

    #[test]
    fn only_a_name_is_a_relay_domain() {
        assert_eq!(
            url("relay.example.org").unwrap().to_string(),
            "https://relay.example.org/"
        );
        for bad in [
            "",
            "https://relay.example.org",
            "relay.example.org:443",
            "relay.example.org/x",
            "192.0.2.7",
            "Relay.example.org",
        ] {
            assert!(url(bad).is_err(), "{bad}");
        }
    }

    /// Real devices at a real relay with its own certificate: mine is let in, a
    /// stranger never, a contact only when the config says so.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_relay_serves_only_who_the_config_says() {
        let [mine, friend, blocked, stranger] = [1, 2, 3, 4].map(|n| SecretKey::from([n; 32]));
        let contact = |key: &SecretKey, kind: &str, blocked: bool| {
            json!({
                "id": key.public().to_string(), "name": "x", "kind": kind,
                "blocked": blocked, "pairedAtMs": 1, "online": false,
            })
        };
        let storage = MemoryStorage::default();
        let contacts = json!([
            contact(&mine, "myDevice", false),
            contact(&friend, "person", false),
            contact(&blocked, "person", true),
        ]);
        storage.save("contacts", &contacts.to_string()).unwrap();
        // The core takes a contact as mine only while the group lists it.
        let group = json!([{
            "id": mine.public().to_string(), "name": "x", "member": true, "atMs": 1,
        }]);
        storage.save("my_devices", &group.to_string()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let platform = HolderPlatform {
            invite: HeadlessInvite::Closed,
            name: "Holder".into(),
            held_dir: dir.path().into(),
            data_dir: dir.path().into(),
        };
        let core = Core::start(Arc::new(platform), Arc::new(storage)).await;
        let core = Arc::new(core.unwrap());

        let made = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let (cert, key) = (dir.path().join("cert.pem"), dir.path().join("key.pem"));
        std::fs::write(&cert, made.cert.pem()).unwrap();
        std::fs::write(&key, made.signing_key.serialize_pem()).unwrap();

        for (open_to, friend_gets_in) in [(RelayFor::MyDevices, false), (RelayFor::Contacts, true)]
        {
            let settings = RelaySettings {
                domain: "localhost".into(),
                open_to,
                cert: Some((cert.clone(), key.clone())),
            };
            let any = || SocketAddr::from(([127, 0, 0, 1], 0));
            let ports = Ports {
                http: any(),
                https: any(),
                quic: any(),
            };
            let server = start(&settings, dir.path(), ports, core.clone())
                .await
                .unwrap();
            let port = server.https_addr().unwrap().port();
            let ask = |key| connects(key, port, made.cert.der().clone());
            assert_eq!(
                tokio::join!(ask(&mine), ask(&friend), ask(&blocked), ask(&stranger)),
                (true, friend_gets_in, false, false),
                "mine, a friend, one blocked and a stranger at a relay for {open_to:?}"
            );
        }
        core.shutdown().await;
    }

    /// Whether a device with `key` gets the relay as its home, or is told no.
    async fn connects(key: &SecretKey, port: u16, root: CertificateDer<'static>) -> bool {
        let url: RelayUrl = format!("https://localhost:{port}/").parse().unwrap();
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(key.clone())
            .relay_mode(RelayMode::custom([url]))
            .ca_tls_config(iroh::tls::CaTlsConfig::custom_roots([root]))
            .bind()
            .await
            .unwrap();
        let answer = async {
            loop {
                for relay in iroh::Watcher::get(&mut endpoint.home_relay_status()) {
                    if relay.is_connected() {
                        return true;
                    }
                    if relay.auth_denied_reason().is_some() {
                        return false;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let answer = tokio::time::timeout(Duration::from_secs(30), answer).await;
        endpoint.close().await;
        answer.expect("the relay answers")
    }
}
