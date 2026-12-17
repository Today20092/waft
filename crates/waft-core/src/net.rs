//! The device's one long-lived iroh endpoint, its blob stores, the guest list
//! that guards the serving store, and the protocol names it speaks.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, TransportAddr};
use iroh_blobs::Hash;
use iroh_blobs::protocol::ERR_PERMISSION;
use iroh_blobs::provider::events::{
    AbortReason, ConnectMode, EventMask, EventSender, ObserveMode, ProviderMessage, RequestMode,
    ThrottleMode,
};
use n0_future::StreamExt;
use n0_future::time::Instant;

use crate::error::{CoreError, Result};
use crate::platform::{Platform, lock};
use crate::transfer::Route;

/// Pairing, presence and send offers between Waft devices.
pub const CONTROL_ALPN: &[u8] = b"waft/control/1";

const DEVICE_KEY: &str = "device-key";

/// Changes a test endpoint's builder, given the endpoint's id.
#[cfg(test)]
pub(crate) type EndpointHook =
    Arc<dyn Fn(iroh::endpoint::Builder, EndpointId) -> iroh::endpoint::Builder + Send + Sync>;

#[cfg(test)]
tokio::task_local! {
    /// Set around a test's `Core::start`, as the custom transport test does
    /// (issue #253, ADR 0018).
    pub(crate) static ENDPOINT_HOOK: EndpointHook;
}

/// How long an invited recipient may start fetching after being invited.
const GUEST_TTL: Duration = Duration::from_secs(60 * 60);
/// How long a send waits for a relay before using direct addresses only.
/// Tests' relay never answers (see `relay_mode`), so waiting there only slows them.
pub(crate) const RELAY_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(4)
};

#[cfg(not(target_family = "wasm"))]
pub(crate) mod dht;

pub(crate) struct Node {
    pub(crate) endpoint: Endpoint,
    pub(crate) blobs: crate::blobs::Blobs,
    pub(crate) guests: Arc<Guests>,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) mdns: Arc<mdns::Mdns>,
    /// Shows this device to PeerDrop apps, and finds them.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) peerdrop_mdns: Arc<mdns::Mdns>,
    router: Mutex<Option<Router>>,
}

impl Node {
    /// `held_dir` is the chosen held-sends folder; `None` keeps the store in
    /// the app's data folder.
    pub(crate) async fn start(platform: &dyn Platform, held_dir: Option<&str>) -> Result<Self> {
        let secret = device_key(platform)?;
        // Tests find each other in memory, not through n0's DNS on the internet.
        #[cfg(test)]
        let builder = test_builder();
        // n0's DNS, then the Mainline DHT while that can't be reached. It holds
        // the one pkarr publisher; don't add another.
        #[cfg(all(not(test), not(target_family = "wasm")))]
        let builder = Endpoint::builder(presets::Minimal)
            .address_lookup(dht::Lookup::n0())
            .relay_mode(relay_mode());
        // A browser has no UDP for the DHT.
        #[cfg(all(not(test), target_family = "wasm"))]
        let builder = Endpoint::builder(presets::N0).relay_mode(relay_mode());
        #[cfg(test)]
        let id = secret.public();
        let builder = builder.secret_key(secret).transport_config(transport());
        #[cfg(test)]
        let builder = match ENDPOINT_HOOK.try_with(Arc::clone) {
            Ok(hook) => hook(builder, id),
            Err(_) => builder,
        };
        let endpoint = builder.bind().await.map_err(CoreError::network)?;
        let blobs = crate::blobs::Blobs::open(platform.data_dir(), held_dir).await?;
        Ok(Self {
            #[cfg(not(target_family = "wasm"))]
            mdns: mdns::Mdns::attach(&endpoint, mdns::SERVICE)?,
            #[cfg(not(target_family = "wasm"))]
            peerdrop_mdns: mdns::Mdns::attach(&endpoint, peerdrop::nearby::SERVICE)?,
            endpoint,
            blobs,
            guests: Arc::new(Guests::default()),
            router: Mutex::new(None),
        })
    }

    /// Starts accepting connections: `control` for `waft/control/1`, `apps`
    /// for PeerDrop v1 and v2, the blob store (behind the guest list) for
    /// iroh-blobs.
    pub(crate) fn serve(
        &self,
        control: impl iroh::protocol::ProtocolHandler,
        apps: impl iroh::protocol::ProtocolHandler + Clone,
    ) {
        let events = self.guests.clone().sender();
        let blobs = Guarded {
            blobs: iroh_blobs::BlobsProtocol::new(self.blobs.serving(), None),
            events,
            guests: self.guests.clone(),
        };
        let router = Router::builder(self.endpoint.clone())
            .accept(CONTROL_ALPN, control)
            .accept(iroh_blobs::ALPN, blobs)
            .accept(peerdrop::v2::ALPN, apps.clone())
            .accept(peerdrop::ALPN, apps);
        *lock(&self.router) = Some(router.spawn());
    }

    pub(crate) fn device_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    pub(crate) async fn network_changed(&self) {
        self.endpoint.network_change().await;
    }

    pub(crate) async fn shutdown(&self) {
        let router = lock(&self.router).take();
        match router {
            Some(router) => {
                let _ = router.shutdown().await;
            }
            None => self.endpoint.close().await,
        }
        self.blobs.shutdown().await;
    }
}

/// The test endpoint: on the in-memory test LAN, or, inside
/// [`dht::TEST_NET`], on a local DHT and relay with n0's DNS down.
#[cfg(test)]
fn test_builder() -> iroh::endpoint::Builder {
    match dht::TEST_NET.try_with(Clone::clone) {
        Ok(net) => Endpoint::builder(presets::Minimal)
            .address_lookup(net.lookup())
            .relay_mode(RelayMode::Custom(net.relay))
            .ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify()),
        Err(_) => Endpoint::builder(presets::Minimal)
            .address_lookup(test_lan::Lan)
            .relay_mode(relay_mode()),
    }
}

/// A throwaway endpoint for link shares and link receives: it keeps the device
/// key out of tickets that can be forwarded, and publishes nothing to DNS.
pub(crate) async fn ephemeral_endpoint() -> Result<Endpoint> {
    Endpoint::builder(presets::Minimal)
        .relay_mode(relay_mode())
        .transport_config(transport())
        .bind()
        .await
        .map_err(CoreError::network)
}

/// A new iroh-blobs connection. With a session ticket from an earlier blob
/// connection to the same device it is `Early`: its first request leaves with
/// the handshake, a round trip sooner (#418). A blob request is a
/// content-addressed read, so a replay only serves the same bytes again;
/// `waft/control/1` never does this, as its requests change state.
#[derive(Debug, Clone)]
pub(crate) enum BlobDial {
    Full(Connection),
    Early(iroh::endpoint::OutgoingZeroRttConnection),
}

impl From<Connection> for BlobDial {
    fn from(conn: Connection) -> Self {
        Self::Full(conn)
    }
}

impl BlobDial {
    pub(crate) async fn open(endpoint: &Endpoint, addr: EndpointAddr) -> Result<Self> {
        let connecting = endpoint
            .connect_with_opts(addr, iroh_blobs::ALPN, Default::default())
            .await
            .map_err(CoreError::network)?;
        Ok(match connecting.into_0rtt() {
            Ok(early) => Self::Early(early),
            Err(connecting) => Self::Full(connecting.await.map_err(CoreError::network)?),
        })
    }

    /// A stream for one request; in 0-RTT before the handshake ends.
    pub(crate) async fn stream(&self) -> Result<iroh_blobs::get::StreamPair> {
        let (id, opened) = match self {
            Self::Full(conn) => (conn.stable_id(), conn.open_bi().await),
            Self::Early(conn) => (conn.stable_id(), conn.open_bi().await),
        };
        let (send, recv) = opened.map_err(CoreError::network)?;
        Ok(iroh_blobs::get::StreamPair::new(id as u64, recv, send))
    }

    /// The connection once its handshake ends.
    pub(crate) async fn connection(&self) -> Result<Connection> {
        use iroh::endpoint::ZeroRttStatus::{Accepted, Rejected};
        match self {
            Self::Full(conn) => Ok(conn.clone()),
            Self::Early(conn) => match conn.handshake_completed().await {
                Ok(Accepted(conn) | Rejected(conn)) => Ok(conn),
                Err(e) => Err(CoreError::network(e)),
            },
        }
    }

    /// The finished connection if the peer refused the 0-RTT data (it lost
    /// the ticket, or restarted): requests sent so far never reached it.
    pub(crate) async fn refused(&self) -> Option<Connection> {
        match self {
            Self::Early(conn) => match conn.handshake_completed().await {
                Ok(iroh::endpoint::ZeroRttStatus::Rejected(conn)) => Some(conn),
                _ => None,
            },
            Self::Full(_) => None,
        }
    }
}

/// The most a peer may send ahead on one stream, and on one connection: one
/// iroh-blobs stream carries a whole send, and QUIC caps it at window / RTT.
/// noq's 1.25 MB default held `pnpm bench wan` to 14.4 MiB/s at 50 ms and
/// 7.4 MiB/s at 100 ms; these windows (with CUBIC) gave 26.2 and 14.9. Phones
/// and browsers take half, to bound the memory a slow reader can make us buffer.
const WINDOWS: (u32, u32) = if cfg!(any(
    target_os = "android",
    target_os = "ios",
    target_family = "wasm"
)) {
    (8 << 20, 16 << 20)
} else {
    (16 << 20, 32 << 20)
};

/// The streams a PeerDrop sender may fill at once.
const UNI_STREAMS: u32 = 4;

/// A connection's window when all its streams but one may wait their turn: it
/// still has room for the one being read.
pub(crate) const ALL_STREAMS: u32 = (UNI_STREAMS + 1) * WINDOWS.0;

/// QUIC settings for every Waft endpoint.
pub(crate) fn transport() -> QuicTransportConfig {
    quic(WINDOWS.0, WINDOWS.1)
}

/// The settings for a connection to a PeerDrop app: each stream within the
/// 2 MiB its receiver should stay under (spec §4.1).
pub(crate) fn peerdrop_transport() -> QuicTransportConfig {
    quic(2 << 20, (UNI_STREAMS + 1) * (2 << 20))
}

fn quic(stream: u32, conn: u32) -> QuicTransportConfig {
    let builder = QuicTransportConfig::builder()
        // Requests are short and offers few; a peer can't open streams without end.
        .max_concurrent_bidi_streams(32u32.into())
        .max_concurrent_uni_streams(UNI_STREAMS.into())
        .stream_receive_window(stream.into())
        .receive_window(conn.into())
        // noq's 10 MB default would cap what we have in flight below the peer's window.
        .send_window(conn.into());
    // BBR, not CUBIC, which reads every lost datagram as congestion: in
    // `pnpm bench wan` (32 MiB, 1 run) 100 ms with 1% loss went 0.2 -> 0.8
    // MiB/s, and 50 ms, 100 ms and the relay 26.2/14.9/20.4 -> 27.1/16.1/25.2.
    // On loopback (`pnpm bench net`, 2 rounds of 3) BBR and CUBIC, either
    // window, all fell in 63-137 MiB/s, and peak memory in 61-66 MB.
    // Native only: browsers reach peers over the relay's TCP, where BBR saves
    // no time but adds wasm size.
    #[cfg(not(target_family = "wasm"))]
    let builder = builder
        .congestion_controller_factory(Arc::new(noq_proto::congestion::Bbr3Config::default()));
    match mobile_keep_alive() {
        // Presence holds one control connection per contact; keep it from idling out.
        None => builder.keep_alive_interval(Duration::from_secs(10)),
        // iroh caps each path at a 5 s ping and 15 s idle (it ignores larger
        // per-path values with a warning); these are the connection's.
        Some((ping, idle)) => builder
            .keep_alive_interval(ping)
            .max_idle_timeout(Some(idle.try_into().expect("idle timeout fits"))),
    }
    .build()
}

/// A phone's connection (keep-alive, idle timeout): a 20 s ping (under common
/// 30 s NAT mapping timeouts), so a vanished contact shows offline after 45 s
/// instead of 30 s. iroh still pings each path every 5 s, which it doesn't let
/// us raise. Desktop keeps iroh's defaults (fast path failover).
// shortcut: keyed on the OS, not the route; a connection's keep-alive is fixed once it opens.
fn mobile_keep_alive() -> Option<(Duration, Duration)> {
    cfg!(any(target_os = "android", target_os = "ios"))
        .then_some((Duration::from_secs(20), Duration::from_secs(45)))
}

#[cfg(test)]
#[test]
fn one_stream_fills_a_far_link_and_the_connection_holds_it() {
    let (stream, conn) = WINDOWS;
    assert!(stream <= conn, "one stream fits in the connection's window");
    // 8 MiB lets one stream run at 80 MiB/s over a 100 ms round trip.
    assert!(stream >= 8 << 20, "far above noq's 1.25 MB default");
}

#[cfg(test)]
#[test]
fn android_ping_fires_well_inside_the_idle_timeout() {
    if let Some((ping, idle)) = mobile_keep_alive() {
        assert!(ping * 2 <= idle, "one lost ping must not drop the link");
    }
}

/// n0's relays. Tests point at a relay that never answers, so they stay off
/// the internet and every link share takes the relay-timeout path.
pub(crate) fn relay_mode() -> RelayMode {
    if cfg!(test) {
        RelayMode::custom(["http://127.0.0.1:9".parse().expect("valid url")])
    } else {
        RelayMode::Default
    }
}

/// Waits briefly for a home relay; a send carries on with direct addresses
/// when none comes online (an offline LAN).
pub(crate) async fn wait_for_relay(endpoint: &Endpoint) {
    let _ = n0_future::time::timeout(RELAY_WAIT, endpoint.online()).await;
}

/// How long an invite waits for this device to have an address a peer can dial.
const ADDR_WAIT: Duration = Duration::from_secs(20);

/// This endpoint's address once it carries a route a peer can dial: a browser
/// has none until its home relay connects, and a link without one can't be joined.
pub(crate) async fn dialable_addr(endpoint: &Endpoint) -> Result<EndpointAddr> {
    let found = n0_future::time::timeout(ADDR_WAIT, async {
        // A browser shows its relay URL while the WebSocket handshake still runs;
        // only `online` says a peer dialing that relay will reach it.
        if cfg!(target_family = "wasm") {
            endpoint.online().await;
        }
        let mut addrs = iroh::Watcher::stream(endpoint.watch_addr());
        while let Some(addr) = addrs.next().await {
            if !addr.addrs.is_empty() {
                return Some(addr);
            }
        }
        None
    })
    .await;
    found.ok().flatten().ok_or_else(|| {
        CoreError::network("this device can't be reached yet; check the internet connection")
    })
}

/// Loads this device's key, creating it on first run.
fn device_key(platform: &dyn Platform) -> Result<SecretKey> {
    if let Some(bytes) = platform.load_secret(DEVICE_KEY)? {
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| CoreError::platform("stored device key has the wrong length"))?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let secret = SecretKey::generate();
    platform.store_secret(DEVICE_KEY, &secret.to_bytes())?;
    Ok(secret)
}

pub(crate) fn parse_id(id: &str) -> Result<EndpointId> {
    id.parse()
        .map_err(|_| CoreError::invalid("that isn't a device id"))
}

/// Which route a path takes, given this device's own addresses. `Local` is a
/// direct path to a private, link-local or unique-local address, to a global
/// IPv6 address in one of our own /64 prefixes (the same LAN), or over a custom
/// transport (ADR 0018, e.g. offline peer-to-peer Wi-Fi). A public IPv4 address
/// equal to ours proves nothing: carrier and campus NATs share one among
/// strangers.
pub(crate) fn route_of(addr: &TransportAddr, ours: &[IpAddr]) -> Route {
    let addr = match addr {
        TransportAddr::Ip(addr) => addr,
        TransportAddr::Custom(_) => return Route::Local,
        _ => return Route::Relay,
    };
    let ip = addr.ip();
    let same_lan = ours.iter().any(|mine| match (ip, mine) {
        (IpAddr::V6(theirs), IpAddr::V6(mine)) => theirs.segments()[..4] == mine.segments()[..4],
        _ => false,
    });
    if is_local(ip) || same_lan {
        Route::Local
    } else {
        Route::Direct
    }
}

/// This endpoint's own IP addresses (interfaces, and public ones it learned).
pub(crate) fn own_ips(endpoint: &Endpoint) -> Vec<IpAddr> {
    endpoint
        .addr()
        .addrs
        .iter()
        .filter_map(|a| match a {
            TransportAddr::Ip(addr) => Some(addr.ip()),
            _ => None,
        })
        .collect()
}

/// Whether `ip` is on this device's networks (private, link-local or
/// loopback, IPv4-mapped included).
pub(crate) fn is_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// Calls `on_route` with the connection's selected route now and whenever it
/// changes. Returns when the connection closes. Reads `endpoint`'s own
/// addresses each time: a network switch changes them (a new IPv6 prefix).
pub(crate) async fn watch_route(
    conn: &Connection,
    endpoint: &Endpoint,
    mut on_route: impl FnMut(Route),
) {
    let mut events = conn.path_events();
    if let Some(path) = conn.paths().iter().find(|p| p.is_selected()) {
        on_route(route_of(path.remote_addr(), &own_ips(endpoint)));
    }
    while let Some(event) = events.next().await {
        if let iroh::endpoint::PathEvent::Selected { remote_addr, .. } = event {
            on_route(route_of(&remote_addr, &own_ips(endpoint)));
        }
    }
}

/// Who may fetch what from the device's blob store: an invite per (transfer
/// root, guest). Checked when a connection opens and on every request; a
/// revoke closes the connections still fetching what it revoked, so a revoked
/// guest is cut off mid-transfer without a check on every chunk.
#[derive(Default)]
pub(crate) struct Guests {
    inner: Mutex<GuestState>,
}

#[derive(Default)]
struct GuestState {
    /// How many running sends invite each guest to each root, and until when
    /// a new request may start.
    invites: HashMap<(Hash, EndpointId), (usize, Instant)>,
    conns: HashMap<u64, EndpointId>,
    /// Every open blob connection, so a revoke can close one.
    handles: HashMap<u64, iroh::endpoint::IncomingZeroRttConnection>,
    /// Requests still being served.
    requests: HashMap<(u64, u64), Hash>,
}

impl Guests {
    /// Invites `guest` to fetch `root`, once per call; each call needs its `revoke`.
    pub(crate) fn invite(&self, root: Hash, guest: EndpointId) {
        let mut state = lock(&self.inner);
        let (count, expires) = state
            .invites
            .entry((root, guest))
            .or_insert((0, Instant::now()));
        *count += 1;
        *expires = Instant::now() + GUEST_TTL;
    }

    /// Restarts the clock on an invite (the guest accepted and starts now).
    pub(crate) fn refresh(&self, root: Hash, guest: EndpointId) {
        if let Some((_, expires)) = lock(&self.inner).invites.get_mut(&(root, guest)) {
            *expires = Instant::now() + GUEST_TTL;
        }
    }

    /// Ends one `invite`; the guest keeps access while other sends of the same
    /// content still invite it.
    pub(crate) fn revoke(&self, root: Hash, guest: EndpointId) {
        let mut state = lock(&self.inner);
        if let Some((count, _)) = state.invites.get_mut(&(root, guest)) {
            *count -= 1;
            if *count == 0 {
                state.invites.remove(&(root, guest));
            }
        }
        state.cut_revoked();
    }

    /// Drops `guest` from every invite (block, forget).
    pub(crate) fn revoke_everywhere(&self, guest: EndpointId) {
        let mut state = lock(&self.inner);
        state.invites.retain(|(_, invited), _| *invited != guest);
        state.cut_revoked();
    }

    fn check(&self, msg: &ProviderMessage) -> Option<std::result::Result<(), AbortReason>> {
        let mut state = lock(&self.inner);
        let allowed = match msg {
            ProviderMessage::ClientConnected(msg) => {
                state.connected(msg.connection_id, msg.endpoint_id)
            }
            ProviderMessage::ConnectionClosed(msg) => {
                let conn = msg.connection_id;
                state.conns.remove(&conn);
                state.requests.retain(|(c, _), _| *c != conn);
                return None;
            }
            ProviderMessage::GetRequestReceived(msg) => {
                // Invites expire for new requests; a fetch already running carries on.
                let key = (msg.connection_id, msg.request_id);
                let hash = msg.request.hash;
                let fresh = state.conns.get(&msg.connection_id).is_some_and(|id| {
                    state
                        .invites
                        .get(&(hash, *id))
                        .is_some_and(|(_, expires)| *expires > Instant::now())
                });
                let ok = fresh && state.admits(msg.connection_id, hash);
                if ok {
                    state.requests.insert(key, hash);
                }
                ok
            }
            _ => false,
        };
        Some(if allowed {
            Ok(())
        } else {
            Err(AbortReason::Permission)
        })
    }

    /// An [`EventSender`] that asks this guest list about every connection
    /// and request. Pattern from iroh-blobs' `examples/limit.rs` (MIT/Apache-2.0).
    fn sender(self: Arc<Self>) -> EventSender {
        let mask = EventMask {
            connected: ConnectMode::Intercept,
            get: RequestMode::Intercept,
            get_many: RequestMode::Disabled,
            push: RequestMode::Disabled,
            // Refused in `check`: it would tell anyone which blobs this device has.
            observe: ObserveMode::Intercept,
            // A per-chunk check cost a cross-task round trip every 16 KiB (#412).
            throttle: ThrottleMode::None,
        };
        let (tx, mut rx) = EventSender::channel(64, mask);
        n0_future::task::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let verdict = self.check(&msg);
                match (msg, verdict) {
                    (ProviderMessage::ClientConnected(m), Some(v)) => {
                        m.tx.send(v).await.ok();
                    }
                    (ProviderMessage::GetRequestReceived(m), Some(v)) => {
                        let key = (m.connection_id, m.request_id);
                        let mut updates = m.rx;
                        m.tx.send(v).await.ok();
                        // The updates end with the request: forget it then.
                        let guests = self.clone();
                        n0_future::task::spawn(async move {
                            while let Ok(Some(_)) = updates.recv().await {}
                            lock(&guests.inner).requests.remove(&key);
                        });
                    }
                    (ProviderMessage::ObserveRequestReceived(m), Some(v)) => {
                        m.tx.send(v).await.ok();
                    }
                    _ => {}
                }
            }
        });
        tx
    }
}

impl GuestState {
    /// Admits a connection from an invited guest. Only admitted connections are
    /// remembered: a refused one never reports `ConnectionClosed`, so recording
    /// it would let anyone grow this map without end.
    fn connected(&mut self, conn: u64, id: Option<EndpointId>) -> bool {
        let Some(id) = id else {
            return false;
        };
        let invited = self.invites.keys().any(|(_, invited)| *invited == id);
        if invited {
            self.conns.insert(conn, id);
        }
        invited
    }

    fn admits(&self, conn: u64, hash: Hash) -> bool {
        let Some(id) = self.conns.get(&conn) else {
            return false;
        };
        self.invites.contains_key(&(hash, *id))
    }

    /// Closes every connection still serving a request it no longer admits.
    /// Receives each open their own connection, so other sends to the same
    /// guest carry on.
    fn cut_revoked(&self) {
        for (&(conn, _), &hash) in &self.requests {
            if !self.admits(conn, hash)
                && let Some(handle) = self.handles.get(&conn)
            {
                handle.close(ERR_PERMISSION, b"revoked");
            }
        }
    }
}

/// The blob store behind the guest list, which keeps each connection's handle
/// while it is open so a revoke can close it.
#[derive(Debug, Clone)]
struct Guarded {
    blobs: iroh_blobs::BlobsProtocol,
    events: EventSender,
    guests: Arc<Guests>,
}

impl iroh::protocol::ProtocolHandler for Guarded {
    /// Serves the whole connection, iroh's pattern for 0-RTT: a resumed
    /// guest's first request is answered a round trip sooner (#418).
    async fn on_accepting(
        &self,
        accepting: iroh::endpoint::Accepting,
    ) -> std::result::Result<Connection, iroh::protocol::AcceptError> {
        // This also allows sending before the client proves who it is
        // (0.5-RTT); nothing is served until `id` is known.
        let conn = accepting.into_0rtt();
        // A resumed session names its client from the ticket, which only that
        // client can redeem (the PSK binder proves it; rustls sets the peer's
        // certificate from it, and takes each ticket once, so no replay). A
        // first connection waits for the certificate itself.
        let id = match conn.remote_id() {
            Ok(id) => id,
            Err(_) => conn.handshake_completed().await?.remote_id(),
        };
        let stable = conn.stable_id() as u64;
        lock(&self.guests.inner)
            .handles
            .insert(stable, conn.clone());
        serve(&conn, id, self.blobs.store().clone(), self.events.clone()).await;
        lock(&self.guests.inner).handles.remove(&stable);
        Ok(conn.handshake_completed().await?)
    }

    async fn accept(&self, _: Connection) -> std::result::Result<(), iroh::protocol::AcceptError> {
        Ok(())
    }

    async fn shutdown(&self) {
        self.blobs.shutdown().await;
    }
}

/// iroh-blobs' `provider::handle_connection` (MIT/Apache-2.0) on a connection
/// that may still be in 0-RTT, with the client `id` the caller verified.
async fn serve(
    conn: &iroh::endpoint::IncomingZeroRttConnection,
    id: EndpointId,
    store: iroh_blobs::api::Store,
    events: EventSender,
) {
    use iroh_blobs::provider::events::{ClientConnected, ConnectionClosed, HasErrorCode};
    let connection_id = conn.stable_id() as u64;
    let connected = || ClientConnected {
        connection_id,
        endpoint_id: Some(id),
    };
    if let Err(cause) = events.client_connected(connected).await {
        conn.close(cause.code(), cause.reason());
        return;
    }
    while let Ok((send, recv)) = conn.accept_bi().await {
        let pair = iroh_blobs::provider::StreamPair::new(connection_id, recv, send, events.clone());
        n0_future::task::spawn(iroh_blobs::provider::handle_stream(pair, store.clone()));
    }
    events
        .connection_closed(|| ConnectionClosed { connection_id })
        .await
        .ok();
}

impl std::fmt::Debug for Guests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Guests")
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) mod mdns {
    //! mDNS on the device endpoint, swappable so Discoverability can turn
    //! advertising on and off without rebuilding the endpoint.

    use std::sync::{Arc, RwLock};

    use iroh::Endpoint;
    use iroh::address_lookup::{AddressLookup, EndpointData, Error, Item, UserData};
    use iroh_mdns_address_lookup::MdnsAddressLookup;
    use n0_future::boxed::BoxStream;
    use tokio::sync::Notify;

    use crate::error::{CoreError, Result};

    /// Only Waft devices, not every iroh app on the network.
    pub(crate) const SERVICE: &str = "waft";

    #[derive(Debug, Default)]
    pub(crate) struct Mdns {
        service: &'static str,
        current: RwLock<Option<Arc<MdnsAddressLookup>>>,
        /// A token that changes with this device's name and photo, carried in
        /// mDNS only (never published to DNS), so Nearby peers look it up again.
        version: RwLock<Option<UserData>>,
        /// Whether `current` advertises, so a setting that keeps it doesn't rebuild.
        advertising: RwLock<Option<bool>>,
        /// Fires when `current` is replaced, so subscribers resubscribe.
        pub(crate) swapped: Notify,
    }

    impl Mdns {
        pub(super) fn attach(endpoint: &Endpoint, service: &'static str) -> Result<Arc<Self>> {
            let mdns = Arc::new(Self {
                service,
                ..Self::default()
            });
            endpoint
                .address_lookup()
                .map_err(CoreError::network)?
                .add(mdns.clone());
            Ok(mdns)
        }

        /// Starts (or restarts) mDNS; `advertise: false` listens and resolves only.
        /// Keeps a running mDNS that already advertises (or not) as asked, and
        /// returns whether it started a new one. Publishes nothing: the caller
        /// sets the version next, which publishes once.
        pub(crate) fn set(&self, endpoint: &Endpoint, advertise: bool) -> Result<bool> {
            let mut advertising = self.advertising.write().unwrap_or_else(|e| e.into_inner());
            if self.current().is_some() && *advertising == Some(advertise) {
                return Ok(false);
            }
            let next = MdnsAddressLookup::builder()
                .service_name(self.service)
                .advertise(advertise)
                .build(endpoint.id())
                .map_err(CoreError::network)?;
            *self.current.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(next));
            *advertising = Some(advertise);
            self.swapped.notify_waiters();
            Ok(true)
        }

        /// Neither advertises nor listens until the next [`Self::set`].
        pub(crate) fn stop(&self) {
            let mut advertising = self.advertising.write().unwrap_or_else(|e| e.into_inner());
            *self.current.write().unwrap_or_else(|e| e.into_inner()) = None;
            *advertising = None;
            self.swapped.notify_waiters();
        }

        /// Rebinds an active mDNS instance after a network change (such as
        /// starting or joining an Android offline hotspot) so multicast joins
        /// the new interface and announces our updated addresses.
        pub(crate) fn refresh(&self, endpoint: &Endpoint) {
            let advertise = {
                let advertising = self.advertising.read().unwrap_or_else(|e| e.into_inner());
                let Some(advertise) = *advertising else {
                    return;
                };
                advertise
            };
            match MdnsAddressLookup::builder()
                .service_name(self.service)
                .advertise(advertise)
                .build(endpoint.id())
            {
                Ok(next) => {
                    *self.current.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(next));
                    self.swapped.notify_waiters();
                    self.republish(endpoint);
                }
                Err(error) => {
                    log::warn!(
                        "couldn't refresh {} mDNS after network change: {error}",
                        self.service
                    );
                }
            }
        }

        /// Sets the profile token peers see (`None` hides it) and announces it.
        pub(crate) fn set_version(&self, endpoint: &Endpoint, version: Option<String>) {
            let version = version.and_then(|v| UserData::try_from(v).ok());
            *self.version.write().unwrap_or_else(|e| e.into_inner()) = version;
            self.republish(endpoint);
        }

        fn republish(&self, endpoint: &Endpoint) {
            self.publish(&EndpointData::new(
                endpoint.addr().addrs.into_iter().collect(),
            ));
        }

        /// The details peers see, as last set.
        pub(crate) fn version(&self) -> Option<String> {
            let version = self.version.read().unwrap_or_else(|e| e.into_inner());
            version.as_ref().map(ToString::to_string)
        }

        pub(crate) fn current(&self) -> Option<Arc<MdnsAddressLookup>> {
            self.current
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    impl AddressLookup for Mdns {
        fn publish(&self, data: &EndpointData) {
            if let Some(m) = self.current() {
                let mut data = data.clone();
                let version = self
                    .version
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                data.set_user_data(version);
                m.publish(&data);
            }
        }

        fn resolve(
            &self,
            endpoint_id: iroh::EndpointId,
        ) -> Option<BoxStream<std::result::Result<Item, Error>>> {
            self.current()?.resolve(endpoint_id)
        }
    }
}

/// One address book for every test endpoint in the process. Without it a
/// device dialled by id alone (a contact's shared holder, a contact back on a
/// new port) was found only through n0's DNS, on the internet, and tests
/// timed out whenever that lookup was slow.
#[cfg(test)]
pub(crate) mod test_lan {
    use std::sync::LazyLock;

    use iroh::address_lookup::{
        AddressLookup, AddressLookupBuilder, AddressLookupBuilderError, EndpointData, EndpointInfo,
        Error, Item, MemoryLookup,
    };
    use iroh::{Endpoint, EndpointId};
    use n0_future::boxed::BoxStream;

    static BOOK: LazyLock<MemoryLookup> = LazyLock::new(MemoryLookup::new);

    #[derive(Debug)]
    pub(crate) struct Lan;

    #[derive(Debug)]
    struct Entry(EndpointId);

    impl AddressLookupBuilder for Lan {
        fn into_address_lookup(
            self,
            endpoint: &Endpoint,
        ) -> Result<impl AddressLookup, AddressLookupBuilderError> {
            Ok(Entry(endpoint.id()))
        }
    }

    impl AddressLookup for Entry {
        fn publish(&self, data: &EndpointData) {
            BOOK.set_endpoint_info(EndpointInfo::from_parts(self.0, data.clone()));
        }

        fn resolve(&self, id: EndpointId) -> Option<BoxStream<Result<Item, Error>>> {
            BOOK.resolve(id)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_connections_are_not_remembered() {
        let guests = Guests::default();
        let stranger = SecretKey::generate().public();
        let mut state = lock(&guests.inner);
        for conn in 0..100 {
            assert!(!state.connected(conn, Some(stranger)));
        }
        assert!(!state.connected(100, None));
        assert!(state.conns.is_empty());
        drop(state);
        let guest = SecretKey::generate().public();
        guests.invite(Hash::new(b"root"), guest);
        assert!(lock(&guests.inner).connected(7, Some(guest)));
        assert_eq!(lock(&guests.inner).conns.len(), 1);
    }

    #[test]
    fn invites_count_per_root_and_guest() {
        let guests = Guests::default();
        let (root, guest) = (Hash::new(b"root"), SecretKey::generate().public());
        let other = SecretKey::generate().public();
        guests.invite(root, guest);
        guests.invite(root, guest);
        guests.invite(root, other);
        let mut state = lock(&guests.inner);
        state.conns.insert(1, guest);
        state.conns.insert(2, other);
        drop(state);
        guests.revoke(root, guest);
        assert!(
            lock(&guests.inner).admits(1, root),
            "the second send still invites"
        );
        guests.revoke(root, guest);
        assert!(!lock(&guests.inner).admits(1, root));
        assert!(
            lock(&guests.inner).admits(2, root),
            "another guest is unaffected"
        );
        guests.revoke_everywhere(other);
        assert!(!lock(&guests.inner).admits(2, root));
    }

    #[test]
    fn local_routes_are_private_link_local_ula_or_on_our_lan() {
        let ip = |s: &str| TransportAddr::Ip(format!("{s}:1").parse().unwrap());
        let none: &[IpAddr] = &[];
        assert_eq!(route_of(&ip("192.168.1.4"), none), Route::Local);
        assert_eq!(route_of(&ip("169.254.0.9"), none), Route::Local);
        assert_eq!(route_of(&ip("[fd12::1]"), none), Route::Local);
        assert_eq!(route_of(&ip("[fe80::1]"), none), Route::Local);
        assert_eq!(route_of(&ip("8.8.8.8"), none), Route::Direct);
        assert_eq!(route_of(&ip("[2001:db8::1]"), none), Route::Direct);
        assert_eq!(
            route_of(
                &TransportAddr::Relay("https://r.example".parse().unwrap()),
                none
            ),
            Route::Relay
        );
        assert_eq!(
            route_of(
                &TransportAddr::Custom(iroh_base::CustomAddr::from_parts(0x57, b"peer")),
                none
            ),
            Route::Local,
            "custom transports (ADR 0018) are local peer-to-peer links, not relays"
        );

        let ours: Vec<IpAddr> = vec![
            "2001:db8:1:2::10".parse().unwrap(),
            "203.0.113.7".parse().unwrap(),
        ];
        assert_eq!(
            route_of(&ip("[2001:db8:1:2::99]"), &ours),
            Route::Local,
            "same /64"
        );
        assert_eq!(
            route_of(&ip("[2001:db8:1:3::99]"), &ours),
            Route::Direct,
            "another /64"
        );
        assert_eq!(
            route_of(&ip("203.0.113.7"), &ours),
            Route::Direct,
            "a shared public IPv4 isn't a LAN"
        );
        assert_eq!(route_of(&ip("203.0.113.8"), &ours), Route::Direct);
    }

    #[test]
    fn only_local_addresses_count() {
        for ip in [
            "192.168.1.5",
            "10.0.0.1",
            "169.254.1.1",
            "127.0.0.1",
            "fe80::1",
            "fd00::1",
        ] {
            assert!(is_local(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "100.71.29.14", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!is_local(ip.parse().unwrap()), "{ip}");
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn mdns_refresh_keeps_version_and_stays_stopped_when_off() {
        let endpoint = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let mdns = mdns::Mdns::attach(&endpoint, mdns::SERVICE).unwrap();
        // Stopped: refresh does nothing and keeps it stopped.
        mdns.refresh(&endpoint);
        assert!(mdns.current().is_none());

        // Active: refresh swaps the instance, preserves its version, and wakes subscribers.
        assert!(mdns.set(&endpoint, true).unwrap());
        mdns.set_version(&endpoint, Some("v=2 rev=01234567".into()));
        let before = mdns.current().unwrap();
        let swapped = mdns.swapped.notified();
        mdns.refresh(&endpoint);
        swapped.await;
        let after = mdns.current().unwrap();
        assert!(!Arc::ptr_eq(&before, &after), "rebound on network change");
        assert_eq!(mdns.version().as_deref(), Some("v=2 rev=01234567"));

        mdns.stop();
        mdns.refresh(&endpoint);
        assert!(mdns.current().is_none());
        endpoint.close().await;
    }
}
