//! A PeerDrop peer on its own iroh endpoint (spec §4): for programs that
//! don't have one already.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};
use noq_proto::congestion::Bbr3Config;

use crate::ALPN;
use crate::client::Session;
use crate::control::Error;
use crate::link::{Link, Mode};
use crate::nearby::Nearby;
use crate::serve::{Host, serve};
use crate::state::lock;
use crate::token::Secret;

/// Connections served at once, in all and for one peer.
const CONNECTIONS: usize = 64;
const PER_PEER: usize = 8;

#[derive(Debug, Clone, Default)]
pub struct NodeOptions {
    /// This peer's identity. Keep it to ask about or retry a delivery later.
    /// `None` makes a new one.
    pub key: Option<[u8; 32]>,
    /// Uses n0's public relays and lookup, so peers on other networks reach
    /// each other. Without it only the addresses in a link are tried.
    pub internet: bool,
    /// The UDP port to listen on; `None` takes any.
    pub port: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct Node {
    endpoint: Endpoint,
    internet: bool,
}

impl Node {
    pub async fn start(options: NodeOptions) -> Result<Self, Error> {
        let key = options.key.map(|key| SecretKey::from_bytes(&key));
        let mut builder = if options.internet {
            Endpoint::builder(presets::N0)
        } else {
            Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled)
        }
        .secret_key(key.unwrap_or_else(SecretKey::generate))
        .transport_config(transport())
        .alpns(vec![ALPN.to_vec()]);
        if let Some(port) = options.port {
            let any = SocketAddr::from(([0, 0, 0, 0], port));
            builder = builder
                .clear_ip_transports()
                .bind_addr(any)
                .map_err(Error::connection)?;
        }
        Ok(Self {
            endpoint: builder.bind().await.map_err(Error::connection)?,
            internet: options.internet,
        })
    }

    #[must_use]
    pub fn id(&self) -> String {
        self.endpoint.id().to_string()
    }

    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// A link to this peer as it can be reached now (§4.3).
    pub async fn link(&self, mode: Mode, token: Option<Secret>) -> Link {
        if self.internet {
            // Offline it works with the addresses alone.
            let online = self.endpoint.online();
            let _ = tokio::time::timeout(Duration::from_secs(10), online).await;
        }
        let addr = self.endpoint.addr();
        Link {
            peer: self.id(),
            mode,
            relays: addr.relay_urls().map(ToString::to_string).collect(),
            addrs: addr.ip_addrs().copied().collect(),
            token,
        }
    }

    /// Connects to the peer behind `link`.
    pub async fn connect(&self, link: &Link, within: Duration) -> Result<Session, Error> {
        let damaged = |_| Error::Invalid("that link is damaged".into());
        let id: EndpointId = link.peer.parse().map_err(damaged)?;
        let mut addr = EndpointAddr::new(id);
        for relay in &link.relays {
            let relay = relay
                .parse()
                .map_err(|_| Error::Invalid("that link is damaged".into()))?;
            addr = addr.with_relay_url(relay);
        }
        for ip in &link.addrs {
            addr = addr.with_ip_addr(*ip);
        }
        let connecting = self.endpoint.connect(addr, ALPN);
        let conn = tokio::time::timeout(within, connecting)
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(Error::connection)?;
        Session::open(conn, self.id()).await
    }

    /// Finds peers on this network, and shows this one if `advertise`.
    pub fn nearby(&self, advertise: bool) -> Result<Nearby, Error> {
        Nearby::start(&self.endpoint, advertise)
    }

    /// Answers peers until the endpoint closes.
    pub async fn serve(&self, host: Arc<dyn Host>) {
        let open: Arc<Mutex<HashMap<EndpointId, usize>>> = Arc::default();
        while let Some(incoming) = self.endpoint.accept().await {
            let (host, open, me) = (host.clone(), open.clone(), self.id());
            tokio::spawn(async move {
                let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(20), incoming).await
                else {
                    return;
                };
                let Some(_slot) = Slot::take(&open, &conn) else {
                    conn.close(1u32.into(), b"busy");
                    return;
                };
                // A peer that breaks the rules only loses its connection.
                let _ = serve(conn, &me, &*host).await;
            });
        }
    }

    /// Lets the last messages out, then ends every connection.
    pub async fn close(&self) {
        self.endpoint.close().await;
    }
}

/// A connection counted against the caps (§3.5).
struct Slot {
    open: Arc<Mutex<HashMap<EndpointId, usize>>>,
    peer: EndpointId,
}

impl Slot {
    fn take(open: &Arc<Mutex<HashMap<EndpointId, usize>>>, conn: &Connection) -> Option<Self> {
        let peer = conn.remote_id();
        let mut counts = lock(open);
        let all: usize = counts.values().sum();
        let theirs = counts.entry(peer).or_default();
        if all >= CONNECTIONS || *theirs >= PER_PEER {
            return None;
        }
        *theirs += 1;
        Some(Self {
            open: open.clone(),
            peer,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut counts = lock(&self.open);
        if let Some(theirs) = counts.get_mut(&self.peer) {
            *theirs -= 1;
            if *theirs == 0 {
                counts.remove(&self.peer);
            }
        }
    }
}

/// One stream may fill a far link: the default window caps it near 25 MiB/s
/// at 50 ms.
/// The most that may be on its way in one stream. noq ends the connection once
/// a stream holds more than 1024 parts with holes between them, and a burst of
/// loss makes a hole per two packets of 1200 bytes, so more than about 2.3 MB
/// is not safe (n0-computer/noq#891). It allows 20 MiB/s at 100 ms.
const WINDOW: u32 = 2 << 20;

/// BBR, not CUBIC, which reads every lost packet as congestion: on a busy PC,
/// 10 MB over loopback went from 8-40 s to 2-3 s.
fn transport() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(4u32.into())
        .stream_receive_window(WINDOW.into())
        .receive_window((4 * WINDOW).into())
        // Keeps peers with larger windows safe too.
        .send_window(WINDOW.into())
        .keep_alive_interval(Duration::from_secs(10))
        .congestion_controller_factory(Arc::new(Bbr3Config::default()))
        .build()
}
