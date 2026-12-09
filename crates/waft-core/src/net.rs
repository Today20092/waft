//! The device's one long-lived iroh endpoint, its blob store, the guest list
//! that guards the store, and the protocol names it speaks.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, QuicTransportConfig, presets};
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, TransportAddr};
use iroh_blobs::Hash;
use iroh_blobs::api::Store;
use iroh_blobs::protocol::ERR_PERMISSION;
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
/// Tests sweep often, so an offer that waits for its answer meets a sweep.
const GC_INTERVAL: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(5 * 60)
};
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
    /// What peers fetch from: sends, held sends. Lives in the held-sends folder.
    pub(crate) store: Store,
    /// What this device downloads for itself, then moves out. Never served.
    /// The same store as `store` when there is only one (memory, missing folder).
    pub(crate) inbox: Store,
    /// `inbox` is `store`.
    pub(crate) one_store: bool,
    /// The chosen held-sends folder isn't there: holding pauses (issue #178).
    pub(crate) held_missing: bool,
    /// Where `store` lives on disk; `None` in memory.
    pub(crate) store_dir: Option<std::path::PathBuf>,
    pub(crate) guests: Arc<Guests>,
    #[cfg(not(target_family = "wasm"))]
    pub(crate) mdns: Arc<mdns::Mdns>,
    router: Mutex<Option<Router>>,
    /// Keeps the stores' actors (and their runtimes, for file stores) alive.
    _stores: Vec<Box<dyn std::any::Any + Send + Sync>>,
}

/// The serving store's folder inside a chosen held-sends folder.
pub(crate) const HELD_STORE: &str = "waft-blobs";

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
        let gc = Some(GcConfig {
            interval: GC_INTERVAL,
            add_protected: None,
        });
        let data = platform.data_dir();
        let (inbox, keep_inbox) =
            open_store(data.as_ref().map(|d| d.join("inbox")), gc.clone()).await?;
        // A chosen folder that isn't there (an unplugged drive) is never
        // recreated: its held sends come back with it.
        let (store_dir, held_missing) = match (held_dir, &data) {
            (Some(dir), Some(_)) if std::path::Path::new(dir).is_dir() => {
                (Some(std::path::Path::new(dir).join(HELD_STORE)), false)
            }
            (Some(_), Some(_)) => (None, true),
            (_, data) => (data.as_ref().map(|d| d.join("blobs")), false),
        };
        let mut stores = vec![keep_inbox];
        let (store, one_store) = match &store_dir {
            Some(dir) => {
                let (store, keep) = open_store(Some(dir.clone()), gc).await?;
                stores.push(keep);
                (store, false)
            }
            None => (inbox.clone(), true),
        };
        Ok(Self {
            #[cfg(not(target_family = "wasm"))]
            mdns: mdns::Mdns::attach(&endpoint)?,
            endpoint,
            store,
            inbox,
            one_store,
            held_missing,
            store_dir,
            guests: Arc::new(Guests::default()),
            router: Mutex::new(None),
            _stores: stores,
        })
    }

    /// Starts accepting connections: `control` for `waft/control/1`, the blob
    /// store (behind the guest list) for iroh-blobs.
    pub(crate) fn serve(&self, control: impl iroh::protocol::ProtocolHandler) {
        let blobs = Guarded {
            blobs: iroh_blobs::BlobsProtocol::new(&self.store, Some(self.guests.clone().sender())),
            guests: self.guests.clone(),
        };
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
        // Close the stores now, not when the last task lets go of them: a
        // restart opens the same databases again at once.
        let _ = self.store.shutdown().await;
        if !self.one_store {
            let _ = self.inbox.shutdown().await;
        }
    }
}

/// A file store in `dir`, or one in memory without a `dir`.
#[cfg(not(target_family = "wasm"))]
pub(crate) async fn open_store(
    dir: Option<std::path::PathBuf>,
    gc: Option<GcConfig>,
) -> Result<(Store, Box<dyn std::any::Any + Send + Sync>)> {
    use iroh_blobs::store::{fs, mem};
    if let Some(dir) = dir {
        let dir = std::path::absolute(dir).map_err(CoreError::storage)?;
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
pub(crate) async fn open_store(
    _: Option<std::path::PathBuf>,
    gc: Option<GcConfig>,
) -> Result<(Store, Box<dyn std::any::Any + Send + Sync>)> {
    use iroh_blobs::store::mem;
    let store = mem::MemStore::new_with_opts(mem::Options { gc_config: gc });
    Ok(((*store).clone(), Box::new(store)))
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
    handles: HashMap<u64, Connection>,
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
    guests: Arc<Guests>,
}

impl iroh::protocol::ProtocolHandler for Guarded {
    async fn accept(
        &self,
        conn: Connection,
    ) -> std::result::Result<(), iroh::protocol::AcceptError> {
        let id = conn.stable_id() as u64;
        lock(&self.guests.inner).handles.insert(id, conn.clone());
        let res = self.blobs.accept(conn).await;
        lock(&self.guests.inner).handles.remove(&id);
        res
    }

    async fn shutdown(&self) {
        self.blobs.shutdown().await;
    }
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
        pub(super) fn attach(endpoint: &Endpoint) -> Result<Arc<Self>> {
            let mdns = Arc::new(Self::default());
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
                .service_name(SERVICE)
                .advertise(advertise)
                .build(endpoint.id())
                .map_err(CoreError::network)?;
            *self.current.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(next));
            *advertising = Some(advertise);
            self.swapped.notify_waiters();
            Ok(true)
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
}
