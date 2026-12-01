//! The device's one long-lived iroh endpoint, its blob store, the guest list
//! that guards the store, and the protocol names it speaks.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointId, RelayMode, SecretKey, TransportAddr};
use iroh_blobs::Hash;
use iroh_blobs::api::Store;
use iroh_blobs::provider::events::{
    AbortReason, ConnectMode, EventMask, EventSender, ObserveMode, ProviderMessage, RequestMode,
    ThrottleMode,
};
use iroh_blobs::store::GcConfig;
use n0_future::StreamExt;
use n0_future::time::Instant;

use crate::error::{CoreError, Result};
use crate::platform::{Platform, lock};
use crate::transfer::Route;

/// Pairing, presence and send offers between Waft devices.
pub const CONTROL_ALPN: &[u8] = b"waft/control/1";

const DEVICE_KEY: &str = "device-key";
/// How long an invited recipient may start fetching after being invited.
const GUEST_TTL: Duration = Duration::from_secs(60 * 60);
const GC_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// How long a send waits for a relay before using direct addresses only.
pub(crate) const RELAY_WAIT: Duration = Duration::from_secs(4);

pub(crate) struct Node {
    pub(crate) endpoint: Endpoint,
    pub(crate) store: Store,
    pub(crate) guests: Arc<Guests>,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) mdns: Arc<mdns::Mdns>,
    router: Mutex<Option<Router>>,
    /// Keeps the store's actor (and its runtime, for the file store) alive.
    _store: Box<dyn std::any::Any + Send + Sync>,
}

impl Node {
    pub(crate) async fn start(platform: &dyn Platform) -> Result<Self> {
        let secret = device_key(platform)?;
        // presets::N0 already holds the one pkarr publisher; don't add another.
        // Presence holds one control connection per contact; keep it from idling out.
        let endpoint = Endpoint::builder(presets::N0)
            .relay_mode(relay_mode())
            .secret_key(secret)
            .transport_config(transport())
            .bind()
            .await
            .map_err(CoreError::network)?;
        let gc = Some(GcConfig {
            interval: GC_INTERVAL,
            add_protected: None,
        });
        let (store, keep) = open_store(platform, gc).await?;
        Ok(Self {
            #[cfg(not(target_family = "wasm"))]
            mdns: mdns::Mdns::attach(&endpoint)?,
            endpoint,
            store,
            guests: Arc::new(Guests::default()),
            router: Mutex::new(None),
            _store: keep,
        })
    }

    /// Starts accepting connections: `control` for `waft/control/1`, the blob
    /// store (behind the guest list) for iroh-blobs.
    pub(crate) fn serve(&self, control: impl iroh::protocol::ProtocolHandler) {
        let blobs = iroh_blobs::BlobsProtocol::new(&self.store, Some(self.guests.clone().sender()));
        let router = Router::builder(self.endpoint.clone())
            .accept(CONTROL_ALPN, control)
            .accept(iroh_blobs::ALPN, blobs)
            .spawn();
        *lock(&self.router) = Some(router);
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
    }
}

#[cfg(not(target_family = "wasm"))]
async fn open_store(
    platform: &dyn Platform,
    gc: Option<GcConfig>,
) -> Result<(Store, Box<dyn std::any::Any + Send + Sync>)> {
    use iroh_blobs::store::{fs, mem};
    if let Some(dir) = platform.data_dir() {
        let dir = std::path::absolute(dir.join("blobs")).map_err(CoreError::storage)?;
        std::fs::create_dir_all(&dir).map_err(CoreError::storage)?;
        let mut options = fs::options::Options::new(&dir);
        options.gc = gc;
        let store = fs::FsStore::load_with_opts(dir.join("blobs.db"), options)
            .await
            .map_err(CoreError::storage)?;
        return Ok(((*store).clone(), Box::new(store)));
    }
    let store = mem::MemStore::new_with_opts(mem::Options { gc_config: gc });
    Ok(((*store).clone(), Box::new(store)))
}

#[cfg(target_family = "wasm")]
async fn open_store(
    _: &dyn Platform,
    gc: Option<GcConfig>,
) -> Result<(Store, Box<dyn std::any::Any + Send + Sync>)> {
    use iroh_blobs::store::mem;
    let store = mem::MemStore::new_with_opts(mem::Options { gc_config: gc });
    Ok(((*store).clone(), Box::new(store)))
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

/// QUIC settings for every Waft endpoint. Flow-control windows stay at the
/// defaults: on loopback (512 MiB, one stream, release) default 121-134 MB/s,
/// 4/16, 8/32 and 16/64 MiB stream/connection windows 123-143 MB/s, all noise,
/// since loopback is CPU-bound. Re-measure on a real high-RTT link before tuning.
pub(crate) fn transport() -> QuicTransportConfig {
    let builder = QuicTransportConfig::builder()
        // Requests are short and offers few; a peer can't open streams without end.
        .max_concurrent_bidi_streams(32u32.into());
    match mobile_keep_alive() {
        // Presence holds one control connection per contact; keep it from idling out.
        None => builder.keep_alive_interval(Duration::from_secs(10)),
        Some((ping, idle)) => builder
            .keep_alive_interval(ping)
            .default_path_keep_alive_interval(ping)
            .max_idle_timeout(Some(idle.try_into().expect("idle timeout fits")))
            .default_path_max_idle_timeout(idle),
    }
    .build()
}

/// Android's (keep-alive, idle timeout). iroh pings every path each 5 s, which
/// keeps the radio awake on mobile data; Android pings each 20 s (under common
/// 30 s NAT mapping timeouts) and so shows a vanished contact offline after
/// 45 s instead of 30 s. Desktop keeps iroh's defaults (fast path failover).
// shortcut: keyed on the OS, not the route; a connection's keep-alive is fixed once it opens.
fn mobile_keep_alive() -> Option<(Duration, Duration)> {
    cfg!(target_os = "android").then_some((Duration::from_secs(20), Duration::from_secs(45)))
}

#[cfg(test)]
#[test]
fn android_ping_fires_well_inside_the_idle_timeout() {
    let (ping, idle) = (Duration::from_secs(20), Duration::from_secs(45));
    assert_eq!(
        cfg!(target_os = "android").then_some((ping, idle)),
        mobile_keep_alive()
    );
    assert!(ping * 2 <= idle, "one lost ping must not drop the link");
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
/// direct path to a private, link-local or unique-local address, or to a global
/// IPv6 address in one of our own /64 prefixes (the same LAN). A public IPv4
/// address equal to ours proves nothing: carrier and campus NATs share one
/// among strangers.
pub(crate) fn route_of(addr: &TransportAddr, ours: &[IpAddr]) -> Route {
    let TransportAddr::Ip(addr) = addr else {
        return Route::Relay;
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

fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_local(IpAddr::V4(v4)),
            None => {
                let first = v6.segments()[0];
                v6.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
            }
        },
    }
}

/// Calls `on_route` with the connection's selected route now and whenever it
/// changes. Returns when the connection closes.
pub(crate) async fn watch_route(
    conn: &Connection,
    ours: &[IpAddr],
    mut on_route: impl FnMut(Route),
) {
    let mut events = conn.path_events();
    if let Some(path) = conn.paths().iter().find(|p| p.is_selected()) {
        on_route(route_of(path.remote_addr(), ours));
    }
    while let Some(event) = events.next().await {
        if let iroh::endpoint::PathEvent::Selected { remote_addr, .. } = event {
            on_route(route_of(&remote_addr, ours));
        }
    }
}

/// Who may fetch what from the device's blob store: an invite per (transfer
/// root, guest). Checked when a connection opens, on every request, and on
/// every chunk, so a revoked guest is cut off mid-transfer.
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
    }

    /// Drops `guest` from every invite (block, forget).
    pub(crate) fn revoke_everywhere(&self, guest: EndpointId) {
        lock(&self.inner)
            .invites
            .retain(|(_, invited), _| *invited != guest);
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
            ProviderMessage::Throttle(msg) => {
                let hash = state.requests.get(&(msg.connection_id, msg.request_id));
                hash.copied()
                    .is_some_and(|hash| state.admits(msg.connection_id, hash))
            }
            _ => false,
        };
        Some(if allowed {
            Ok(())
        } else {
            Err(AbortReason::Permission)
        })
    }

    /// An [`EventSender`] that asks this guest list about every connection,
    /// request and chunk. Pattern from iroh-blobs' `examples/limit.rs` (MIT/Apache-2.0).
    fn sender(self: Arc<Self>) -> EventSender {
        let mask = EventMask {
            connected: ConnectMode::Intercept,
            get: RequestMode::Intercept,
            get_many: RequestMode::Disabled,
            push: RequestMode::Disabled,
            // Refused in `check`: it would tell anyone which blobs this device has.
            observe: ObserveMode::Intercept,
            throttle: ThrottleMode::Intercept,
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
                        m.tx.send(v).await.ok();
                    }
                    (ProviderMessage::Throttle(m), Some(v)) => {
                        m.tx.send(v).await.ok();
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
        current: RwLock<Option<Arc<MdnsAddressLookup>>>,
        /// A token that changes with this device's name and photo, carried in
        /// mDNS only (never published to DNS), so Nearby peers look it up again.
        version: RwLock<Option<UserData>>,
        /// Fires when `current` is replaced, so subscribers resubscribe.
        pub(crate) swapped: Notify,
    }

    impl Mdns {
        pub(super) fn attach(endpoint: &Endpoint) -> Result<Arc<Self>> {
            let mdns = Arc::new(Self::default());
            endpoint
                .address_lookup()
                .map_err(CoreError::network)?
                .add(mdns.clone());
            Ok(mdns)
        }

        /// Starts (or restarts) mDNS; `advertise: false` listens and resolves only.
        pub(crate) fn set(&self, endpoint: &Endpoint, advertise: bool) -> Result<()> {
            let next = MdnsAddressLookup::builder()
                .service_name(SERVICE)
                .advertise(advertise)
                .build(endpoint.id())
                .map_err(CoreError::network)?;
            *self.current.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(next));
            if advertise {
                self.republish(endpoint);
            }
            self.swapped.notify_waiters();
            Ok(())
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
}

#[cfg(all(test, not(target_family = "wasm")))]
mod bench {
    use super::*;

    const ALPN: &[u8] = b"waft/bench";
    const TOTAL: usize = 512 * 1024 * 1024;

    /// MB/s for `TOTAL` bytes over one stream between two endpoints on loopback.
    async fn throughput(config: QuicTransportConfig) -> f64 {
        let bind = |c: QuicTransportConfig| async move {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .alpns(vec![ALPN.to_vec()])
                .transport_config(c)
                .bind()
                .await
                .unwrap()
        };
        let (a, b) = (bind(config.clone()).await, bind(config).await);
        let addr = b.addr();
        let server = tokio::spawn(async move {
            let conn = b.accept().await.unwrap().await.unwrap();
            let mut recv = conn.accept_uni().await.unwrap();
            let mut n = 0;
            let mut buf = vec![0u8; 1 << 20];
            while let Some(read) = recv.read(&mut buf).await.unwrap() {
                n += read;
            }
            conn.close(0u32.into(), b"done");
            (n, b)
        });
        let conn = a.connect(addr, ALPN).await.unwrap();
        let start = Instant::now();
        let mut send = conn.open_uni().await.unwrap();
        let chunk = vec![7u8; 1 << 20];
        for _ in 0..TOTAL / chunk.len() {
            send.write_all(&chunk).await.unwrap();
        }
        send.finish().unwrap();
        let (n, _b) = server.await.unwrap();
        let secs = start.elapsed().as_secs_f64();
        assert_eq!(n, TOTAL);
        TOTAL as f64 / 1e6 / secs
    }

    /// `cargo test -p waft-core --release bench_ -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "benchmark"]
    async fn bench_local_throughput() {
        for _ in 0..3 {
            println!(
                "default: {:.0} MB/s",
                throughput(QuicTransportConfig::default()).await
            );
            println!("waft:    {:.0} MB/s", throughput(transport()).await);
        }
    }
}
