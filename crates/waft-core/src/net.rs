//! The device's one long-lived iroh endpoint, its blob stores, and the
//! protocol names it speaks.

use std::net::IpAddr;
#[cfg(not(target_family = "wasm"))]
use std::sync::Arc;
use std::sync::{Mutex, Weak};
use std::time::Duration;

use iroh::endpoint::{
    ConnectError, ConnectOptions, ConnectingError, Connection, ConnectionError,
    QuicTransportConfig, TransportErrorCode, presets,
};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, TransportAddr};
use n0_future::StreamExt;
use n0_future::time::timeout;

use crate::Inner;
use crate::error::{CoreError, Result};
use crate::platform::{Platform, lock};
use crate::transfer::Route;

/// The retired `waft/control/1` ALPN, answered only to tell older Wafts to update.
pub(crate) const LEGACY_CONTROL_ALPN: &[u8] = b"waft/control/1";

/// The secret that is this device's identity ([`Platform::load_secret`]).
pub const DEVICE_KEY: &str = "device-key";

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

/// How long a send waits for a relay before using direct addresses only.
/// Tests' relay never answers (see `relay_mode`), so waiting there only slows them.
pub(crate) const RELAY_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(4)
};

#[cfg(not(target_family = "wasm"))]
pub(crate) mod dht;
pub(crate) mod own_relays;

pub(crate) struct Node {
    pub(crate) endpoint: Endpoint,
    /// Dials every PeerDrop connection, also to a device of which not every address works.
    dialer: peerdrop::Dialer,
    /// The network that Android last reported.
    network: Mutex<Option<i64>>,
    pub(crate) blobs: crate::blobs::Blobs,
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
            mdns: mdns::Mdns::new(Some(mdns::SERVICE)),
            #[cfg(not(target_family = "wasm"))]
            peerdrop_mdns: mdns::Mdns::new(None),
            dialer: peerdrop::Dialer::new(endpoint.clone()),
            network: Mutex::default(),
            endpoint,
            blobs,
            router: Mutex::new(None),
        })
    }

    /// Starts accepting connections: `apps` for PeerDrop v2 and v1, and
    /// `outdated` on `waft/control/1` so older Wafts hear they need to update.
    pub(crate) fn serve(&self, apps: impl ProtocolHandler + Clone, outdated: impl ProtocolHandler) {
        let router = Router::builder(self.endpoint.clone())
            .accept(peerdrop::v2::ALPN, apps.clone())
            .accept(peerdrop::ALPN, apps)
            .accept(LEGACY_CONTROL_ALPN, outdated);
        *lock(&self.router) = Some(router.spawn());
    }

    /// Connects to `addr`, which may be an id only, to speak PeerDrop.
    pub(crate) async fn connect(
        &self,
        addr: impl Into<EndpointAddr>,
        alpn: &[u8],
    ) -> std::result::Result<Connection, ConnectError> {
        let options = ConnectOptions::new().with_transport_config(peerdrop_transport());
        self.dialer.connect(addr, alpn, options).await
    }

    pub(crate) fn device_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    pub(crate) async fn network_changed(&self) {
        self.endpoint.network_change().await;
    }

    /// Ends the connections that the dialer made to one address alone, if Android
    /// uses another `network` than at its last report. They have sockets of their
    /// own, which hear nothing of it there, so a send would wait until they time
    /// out (#966). Whoever used one connects again.
    ///
    /// Android also reports the same network for a new address or DNS server, or
    /// when this phone's hotspot starts: that ends nothing. Nor does 0, no
    /// network: there is nothing better to connect to yet.
    pub(crate) fn end_fixed(&self, network: i64) {
        if network == 0 || lock(&self.network).replace(network) == Some(network) {
            return;
        }
        let dialer = self.dialer.clone();
        // Closing waits for the other device, which may be gone.
        n0_future::task::spawn(async move { dialer.close().await });
    }

    pub(crate) async fn shutdown(&self) {
        let router = lock(&self.router).take();
        match router {
            Some(router) => {
                let _ = router.shutdown().await;
            }
            None => self.endpoint.close().await,
        }
        #[cfg(not(target_family = "wasm"))]
        {
            self.mdns.stop();
            self.peerdrop_mdns.stop();
        }
        self.dialer.close().await;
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
/// key out of tickets that can be forwarded, and publishes nothing to DNS. On
/// n0's relays only, never the person's own (see `own_relays`).
pub(crate) async fn ephemeral_endpoint() -> Result<Endpoint> {
    Endpoint::builder(presets::Minimal)
        .relay_mode(relay_mode())
        .transport_config(transport())
        .bind()
        .await
        .map_err(CoreError::network)
}

/// TLS alert 120 (`no_application_protocol`): the peer answered the QUIC
/// handshake but doesn't speak the requested ALPN (e.g. an older Waft that
/// doesn't speak `/peerdrop/2`).
pub(crate) fn is_alpn_mismatch(err: &ConnectError) -> bool {
    let source = match err {
        ConnectError::Connection { source, .. }
        | ConnectError::Connecting {
            source: ConnectingError::ConnectionError { source, .. },
            ..
        } => source,
        _ => return false,
    };
    let alpn = TransportErrorCode::crypto(120);
    matches!(source, ConnectionError::ConnectionClosed(close) if close.error_code == alpn)
        || matches!(source, ConnectionError::TransportError(t) if t.code == alpn)
}

/// Answers connections on the retired `waft/control/1` ALPN so an older Waft
/// learns it needs to update instead of hanging or failing silently (ADR 0022).
#[derive(Clone)]
pub(crate) struct OutdatedControl(Weak<Inner>);

impl OutdatedControl {
    pub(crate) fn new(inner: Weak<Inner>) -> Self {
        Self(inner)
    }
}

impl std::fmt::Debug for OutdatedControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OutdatedControl")
    }
}

/// Framed `waft/control/1` `Reply::Unsupported`: big-endian length 13 + `"Unsupported"`.
const UNSUPPORTED_REPLY: &[u8] = b"\x00\x00\x00\x0d\"Unsupported\"";

impl ProtocolHandler for OutdatedControl {
    async fn accept(&self, conn: Connection) -> std::result::Result<(), AcceptError> {
        if let Some(inner) = self.0.upgrade() {
            inner.mark_older_contact(conn.remote_id());
        }
        // Answer the first stream with `Reply::Unsupported`, then close with a
        // plain reason so logs and older peers see why immediately.
        if let Ok(Ok((mut send, mut recv))) =
            timeout(Duration::from_secs(5), conn.accept_bi()).await
        {
            let mut len = [0u8; 4];
            let _ = timeout(Duration::from_secs(2), recv.read_exact(&mut len)).await;
            let _ = send.write_all(UNSUPPORTED_REPLY).await;
            let _ = send.finish();
            let _ = timeout(Duration::from_secs(2), send.stopped()).await;
        }
        conn.close(1u32.into(), b"update Waft");
        Ok(())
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
const UNI_STREAMS: u32 = peerdrop::v2::Limits::OURS.max_concurrent_streams as u32;

/// A connection's window when all its streams but one may wait their turn: it
/// still has room for the one being read.
pub(crate) const ALL_STREAMS: u32 = (UNI_STREAMS + 1) * WINDOWS.0;

/// QUIC settings for every Waft endpoint.
pub(crate) fn transport() -> QuicTransportConfig {
    quic(WINDOWS.0, WINDOWS.1)
}

/// The settings for a connection to a PeerDrop app: each stream within the
/// 2 MiB its receiver should stay under (spec §4.1).
fn peerdrop_transport() -> QuicTransportConfig {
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
    // PeerDrop's BBR: noq's own counts an idle session's pings as a full line, and
    // the next send starts far too slow (#938).
    // Native only: browsers reach peers over the relay's TCP, where BBR saves
    // no time but adds wasm size.
    #[cfg(not(target_family = "wasm"))]
    let builder = builder.congestion_controller_factory(peerdrop::v2::congestion());
    match mobile_keep_alive() {
        // Presence holds one session per contact; keep it from idling out.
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
    let streams = peerdrop::v2::Limits::OURS.max_concurrent_streams;
    assert!(
        u64::from(ALL_STREAMS) > streams * u64::from(stream),
        "a serial writer must leave room for control traffic at the full v2 limit"
    );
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
const ADDR_WAIT: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 20 });

/// Settings can change while we wait, and iroh can still report a removed
/// relay. Only the built-in relays belong in a link meant for strangers.
fn link_addr(mut addr: EndpointAddr) -> Option<EndpointAddr> {
    let public = relay_mode().relay_map();
    addr.addrs.retain(|a| match a {
        TransportAddr::Relay(url) => public.contains(url),
        _ => true,
    });
    (!addr.addrs.is_empty()).then_some(addr)
}

/// This endpoint's address once it carries a route a peer can dial: a browser
/// has none until its home relay connects, and a link without one can't be joined.
pub(crate) async fn dialable_addr(endpoint: &Endpoint) -> Result<EndpointAddr> {
    let found = n0_future::time::timeout(ADDR_WAIT, async {
        // A browser shows its relay URL while the WebSocket handshake still runs;
        // only `online` says a peer dialing that relay will reach it.
        if cfg!(target_family = "wasm") {
            endpoint.online().await;
        }
        iroh::Watcher::stream(endpoint.watch_addr())
            .find_map(link_addr)
            .await
    })
    .await;
    found.ok().flatten().ok_or_else(|| {
        CoreError::network(
            "Waft couldn't reach its relay server; check your internet connection and any VPN, then try again",
        )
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

#[cfg(not(target_family = "wasm"))]
pub(crate) mod mdns {
    //! PeerDrop's search on the local network, switched by Discoverability.

    use std::sync::{Arc, Mutex};

    use iroh::Endpoint;
    use peerdrop::nearby::{Nearby, NearbyOptions};
    use tokio::sync::Notify;

    use crate::error::{CoreError, Result};
    use crate::platform::lock;

    /// Only Waft devices, not every iroh app on the network.
    pub(crate) const SERVICE: &str = "waft";

    #[cfg(test)]
    tokio::task_local! {
        /// Set around a test's `Core::start`: no search from the start.
        pub(crate) static OFF: ();
    }

    /// One service's search. A running one asks the network who is there even
    /// while it doesn't show this device; a stopped one sends nothing.
    pub(crate) struct Mdns {
        /// Waft's own service, or `None` for PeerDrop's.
        service: Option<&'static str>,
        running: Mutex<Option<Arc<Nearby>>>,
        /// Wakes the watcher on start, refresh or stop, including shutdown.
        pub(crate) changed: Notify,
        /// Stays off whatever is asked: a count or a test without discovery.
        #[cfg(test)]
        pub(crate) off: std::sync::atomic::AtomicBool,
    }

    impl Mdns {
        pub(super) fn new(service: Option<&'static str>) -> Arc<Self> {
            Arc::new(Self {
                service,
                running: Mutex::default(),
                changed: Notify::new(),
                #[cfg(test)]
                off: OFF.try_with(|()| true).unwrap_or_default().into(),
            })
        }

        /// Starts the search, or keeps the one that runs. `advertise: false`
        /// only finds others.
        pub(crate) fn set(&self, endpoint: &Endpoint, advertise: bool) -> Result<()> {
            #[cfg(test)]
            if self.off.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(());
            }
            let mut running = lock(&self.running);
            if let Some(nearby) = &*running {
                nearby.set_advertise(advertise);
                return Ok(());
            }
            let options = NearbyOptions {
                advertise,
                service: self.service.map(str::to_owned),
                ..NearbyOptions::default()
            };
            let nearby = Nearby::attach_with(endpoint, options).map_err(CoreError::network)?;
            *running = Some(Arc::new(nearby));
            self.changed.notify_waiters();
            Ok(())
        }

        /// Neither shows this device nor looks for others until the next [`Self::set`].
        pub(crate) fn stop(&self) {
            lock(&self.running).take();
            self.changed.notify_waiters();
        }

        /// Starts a running search over on the networks this device is on now
        /// (such as after starting or joining an Android offline hotspot), so it
        /// reports every device again.
        pub(crate) fn refresh(&self) {
            // Held to the end: a device hidden meanwhile must not show again.
            if let Some(nearby) = &*lock(&self.running) {
                match nearby.refresh() {
                    Ok(()) => self.changed.notify_waiters(),
                    Err(error) => {
                        log::warn!("couldn't refresh mDNS after a network change: {error}")
                    }
                }
            }
        }

        /// Not to be kept: the search goes on while someone holds it.
        pub(crate) fn current(&self) -> Option<Arc<Nearby>> {
            lock(&self.running).clone()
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
    fn alpn_mismatch_survives_a_dialer_retry() {
        let alert =
            iroh::endpoint::TransportError::new(TransportErrorCode::crypto(120), String::new());
        let refusal = ConnectionError::ConnectionClosed(alert.into());
        assert!(is_alpn_mismatch(
            &ConnectingError::from(refusal.clone()).into()
        ));
        assert!(is_alpn_mismatch(&refusal.into()));
        assert!(!is_alpn_mismatch(&ConnectionError::TimedOut.into()));
    }

    #[test]
    fn links_exclude_unlisted_relays_even_when_settings_are_empty() {
        let addr = EndpointAddr::new(SecretKey::generate().public());
        let own: iroh::RelayUrl = "https://own.example/".parse().unwrap();
        assert_eq!(link_addr(addr.clone().with_relay_url(own.clone())), None);
        let public = relay_mode().relay_map().urls::<Vec<_>>().pop().unwrap();
        let routes = addr
            .with_ip_addr("127.0.0.1:1234".parse().unwrap())
            .with_relay_url(public);
        assert_eq!(link_addr(routes.clone().with_relay_url(own)), Some(routes));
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
    async fn a_search_keeps_running_until_stopped_and_refresh_starts_none() {
        let endpoint = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let mdns = mdns::Mdns::new(Some(mdns::SERVICE));
        mdns.refresh();
        assert!(mdns.current().is_none());

        let started = mdns.changed.notified();
        mdns.set(&endpoint, true).unwrap();
        started.await;
        let kept = Arc::downgrade(&mdns.current().unwrap());
        mdns.set(&endpoint, false).unwrap();
        let refreshed = mdns.changed.notified();
        mdns.refresh();
        timeout(Duration::from_secs(5), refreshed).await.unwrap();
        assert!(kept.upgrade().is_some(), "the same search goes on");

        // Stopped: nothing holds it, so its sockets are closed.
        let mut found = mdns.current().unwrap().watch().await;
        let stopped = mdns.changed.notified();
        mdns.stop();
        timeout(Duration::from_secs(5), stopped).await.unwrap();
        mdns.refresh();
        assert!(mdns.current().is_none() && kept.upgrade().is_none());
        let ended = async { while found.next().await.is_some() {} };
        timeout(Duration::from_secs(5), ended).await.unwrap();
        endpoint.close().await;
    }
}
