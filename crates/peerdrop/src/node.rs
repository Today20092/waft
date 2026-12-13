//! A PeerDrop peer on its own iroh endpoint (spec §4): for programs that
//! don't have one already.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};
use noq_proto::congestion::Bbr3Config;

use crate::ALPN;
use crate::client::Session;
use crate::control::Error;
use crate::link::{Link, Mode};
use crate::nearby::Nearby;
use crate::serve::{Host, serve_known};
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
        let slots: Arc<Slots> = Arc::default();
        while let Some(incoming) = self.endpoint.accept().await {
            let (host, slots, me) = (host.clone(), slots.clone(), self.id());
            tokio::spawn(async move {
                let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(20), incoming).await
                else {
                    return;
                };
                let Some(slot) = slots.take(&conn) else {
                    conn.close(1u32.into(), b"busy");
                    return;
                };
                // A peer that breaks the rules only loses its connection.
                let _ = serve_known(conn, &me, &*host, &slot.known).await;
            });
        }
    }

    /// Lets the last messages out, then ends every connection.
    pub async fn close(&self) {
        self.endpoint.close().await;
    }
}

/// The connections being served, held to the caps (§3.5).
#[derive(Default)]
struct Slots(Mutex<Vec<Served>>);

struct Served {
    conn: Connection,
    since: Instant,
    /// Whether the host let it do something. The others are strangers.
    known: Arc<AtomicBool>,
}

impl Slots {
    /// A place for `conn`, or `None`. When every place is taken, the stranger
    /// that has been here longest leaves: idle ones must not lock others out.
    fn take(self: &Arc<Self>, conn: &Connection) -> Option<Slot> {
        let mut served = lock(&self.0);
        let peer = conn.remote_id();
        if served.iter().filter(|s| s.conn.remote_id() == peer).count() >= PER_PEER {
            return None;
        }
        if served.len() >= CONNECTIONS {
            let stranger = |s: &&Served| !s.known.load(Ordering::Relaxed);
            let oldest = served.iter().filter(stranger).min_by_key(|s| s.since)?;
            let id = oldest.conn.stable_id();
            oldest.conn.close(1u32.into(), b"busy");
            served.retain(|s| s.conn.stable_id() != id);
        }
        let known = Arc::new(AtomicBool::new(false));
        served.push(Served {
            conn: conn.clone(),
            since: Instant::now(),
            known: known.clone(),
        });
        Some(Slot {
            slots: self.clone(),
            id: conn.stable_id(),
            known,
        })
    }
}

struct Slot {
    slots: Arc<Slots>,
    id: usize,
    known: Arc<AtomicBool>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock(&self.slots.0).retain(|s| s.conn.stable_id() != self.id);
    }
}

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
