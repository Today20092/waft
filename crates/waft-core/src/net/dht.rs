//! n0's DNS address lookup, with the BitTorrent Mainline DHT as its fallback
//! while n0's server can't be reached (issue #312).
//!
//! iroh asks every lookup service at once, so this one service does both, in
//! order: DNS first, the DHT only when DNS finds nothing. It publishes to n0's
//! server as `presets::N0` does, and to the DHT only while that fails. The
//! DHT's socket is open only while it is in use: while publishing to DNS
//! fails, or during a lookup DNS couldn't answer. Both records carry the
//! device ID and relay URL only, never IP addresses.
//!
//! Built on `n0-mainline` directly rather than `iroh-mainline-address-lookup`:
//! that crate's publish task holds its own DHT, so the socket never closes
//! once it has published. The record conversions follow that crate
//! (n0-computer/iroh-address-lookups, MIT OR Apache-2.0).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use iroh::address_lookup::{
    AddrFilter, AddressLookup, AddressLookupBuilder, AddressLookupBuilderError, DEFAULT_PKARR_TTL,
    DEFAULT_REPUBLISH_INTERVAL, DnsAddressLookup, EndpointData, Error, Item,
    N0_DNS_PKARR_RELAY_PROD, PkarrRelayClient, PkarrResolver,
};
use iroh::endpoint_info::EndpointInfo;
use iroh::{Endpoint, EndpointId, SecretKey};
use iroh_dns::pkarr::{SignedPacket, Timestamp};
use n0_future::StreamExt;
use n0_future::boxed::BoxStream;
use n0_future::task::AbortOnDropHandle;
use n0_mainline::{Dht, DhtBuilder, MutableItem};
use tokio::sync::watch;

use crate::platform::lock;

/// How often a record on the DHT is put again while DNS stays down; DHT
/// nodes drop records after about two hours.
const DHT_REPUBLISH: Duration = Duration::from_secs(60 * 60);
/// How soon a failed DHT put is tried again.
const DHT_RETRY: Duration = Duration::from_secs(30);

/// The lookup service's settings; becomes a [`Fallback`] on the endpoint.
#[derive(Debug)]
pub(crate) struct Lookup {
    /// The pkarr relay, n0's DNS server's HTTP side.
    pkarr: String,
    /// Also resolve through plain DNS queries to n0's server.
    dns: bool,
    dht: DhtBuilder,
}

impl Lookup {
    /// n0's server, and the public Mainline DHT. Tests use [`TestNet`].
    #[cfg_attr(test, allow(dead_code))]
    pub(crate) fn n0() -> Self {
        Self {
            pkarr: N0_DNS_PKARR_RELAY_PROD.into(),
            dns: true,
            dht: DhtBuilder::default(),
        }
    }

    fn build(self, endpoint: &Endpoint) -> Result<Fallback, AddressLookupBuilderError> {
        let pkarr = self.pkarr.parse().expect("valid pkarr url");
        let mut dns: Vec<Box<dyn AddressLookup>> = vec![Box::new(
            PkarrResolver::builder(pkarr).into_address_lookup(endpoint)?,
        )];
        if self.dns {
            dns.push(Box::new(
                DnsAddressLookup::n0_dns().into_address_lookup(endpoint)?,
            ));
        }
        // shortcut: ignores an HTTPS proxy from the environment (iroh's own
        // publisher honours it; its constructor for that is private). Waft sets none.
        let client = PkarrRelayClient::new(
            self.pkarr.parse().expect("valid pkarr url"),
            endpoint.tls_config().clone(),
            endpoint.dns_resolver()?.clone(),
        );
        let shared = Arc::new(Shared {
            builder: self.dht,
            dht: Mutex::new(Weak::new()),
        });
        let (data, rx) = watch::channel(None);
        let publisher = tokio::spawn(publish(
            client,
            endpoint.secret_key().clone(),
            rx,
            shared.clone(),
        ));
        Ok(Fallback {
            dns,
            shared,
            data,
            _publisher: AbortOnDropHandle::new(publisher),
        })
    }
}

impl AddressLookupBuilder for Lookup {
    fn into_address_lookup(
        self,
        endpoint: &Endpoint,
    ) -> Result<impl AddressLookup, AddressLookupBuilderError> {
        self.build(endpoint)
    }
}

#[derive(Debug)]
pub(crate) struct Fallback {
    /// n0's server over HTTP (pkarr) and, outside tests, plain DNS.
    dns: Vec<Box<dyn AddressLookup>>,
    shared: Arc<Shared>,
    /// What to publish; the publisher task watches it.
    data: watch::Sender<Option<EndpointData>>,
    _publisher: AbortOnDropHandle<()>,
}

/// The DHT, while something uses it: the last [`Arc`] closes its socket.
#[derive(Debug)]
struct Shared {
    builder: DhtBuilder,
    dht: Mutex<Weak<Dht>>,
}

impl Shared {
    /// The open DHT, or a new one.
    fn dht(&self) -> std::io::Result<Arc<Dht>> {
        let mut slot = lock(&self.dht);
        if let Some(dht) = slot.upgrade() {
            return Ok(dht);
        }
        let dht = Arc::new(self.builder.build()?);
        *slot = Arc::downgrade(&dht);
        Ok(dht)
    }

    async fn resolve(&self, id: EndpointId) -> Option<Result<Item, Error>> {
        let dht = match self.dht() {
            Ok(dht) => dht,
            Err(err) => return Some(Err(Error::from_err_any("mainline", err))),
        };
        let item = dht
            .get_mutable_most_recent(id.as_bytes(), None)
            .await
            .ok()
            .flatten()?;
        let packet = SignedPacket::from_parts_unchecked(
            item.key(),
            item.signature(),
            Timestamp::from_micros(item.seq() as u64),
            item.value(),
        )
        .ok()?;
        let info = EndpointInfo::from_pkarr_signed_packet(&packet).ok()?;
        if info.endpoint_id != id {
            return None;
        }
        #[cfg(test)]
        FOUND.fetch_add(1, Ordering::Relaxed);
        Some(Ok(Item::new(info, "mainline", None)))
    }

    #[cfg(test)]
    fn open(&self) -> bool {
        lock(&self.dht).strong_count() > 0
    }
}

impl AddressLookup for Fallback {
    fn publish(&self, data: &EndpointData) {
        self.data.send_if_modified(|current| {
            let changed = current.as_ref() != Some(data);
            if changed {
                *current = Some(data.clone());
            }
            changed
        });
    }

    fn resolve(&self, id: EndpointId) -> Option<BoxStream<Result<Item, Error>>> {
        let found = Arc::new(AtomicBool::new(false));
        let seen = found.clone();
        let dns = self
            .dns
            .iter()
            .filter_map(|d| d.resolve(id))
            .reduce(|a, b| Box::pin(a.or(b)))
            .unwrap_or_else(|| Box::pin(n0_future::stream::empty()))
            .inspect(move |item| {
                if item.is_ok() {
                    seen.store(true, Ordering::Relaxed);
                }
            });
        let shared = self.shared.clone();
        let dht = n0_future::stream::once_future(async move {
            if found.load(Ordering::Relaxed) {
                return None;
            }
            shared.resolve(id).await
        })
        .filter_map(|item| item);
        Some(Box::pin(dns.chain(dht)))
    }
}

/// Publishes this device's record to n0's server, and to the DHT while that fails.
async fn publish(
    client: PkarrRelayClient,
    secret: SecretKey,
    mut data: watch::Receiver<Option<EndpointData>>,
    shared: Arc<Shared>,
) {
    let mut failures = 0u64;
    // The record on the DHT and the task that keeps it there (with the DHT open).
    let mut on_dht: Option<(EndpointData, AbortOnDropHandle<()>)> = None;
    loop {
        let current = data.borrow_and_update().clone();
        let mut wait = Duration::MAX;
        if let Some(current) = current {
            // Explicit, though it is the default of both iroh's publisher and the DHT crate.
            let current = current.apply_filter(&AddrFilter::relay_only()).into_owned();
            let info = EndpointInfo::from_parts(secret.public(), current.clone());
            match info.to_pkarr_signed_packet(&secret, DEFAULT_PKARR_TTL) {
                Err(err) => tracing::warn!("can't sign the address record: {err:#}"),
                Ok(packet) => match client.publish(&packet).await {
                    Ok(()) => {
                        failures = 0;
                        on_dht = None;
                        wait = DEFAULT_REPUBLISH_INTERVAL;
                    }
                    Err(err) => {
                        failures += 1;
                        wait = Duration::from_secs(failures.min(60));
                        tracing::debug!("publishing to n0's DNS failed: {err:#}");
                        let stale = on_dht.as_ref().is_none_or(|(on, _)| *on != current);
                        if current.has_addrs() && stale {
                            match shared.dht() {
                                Ok(dht) => {
                                    let put = tokio::spawn(put_on_dht(dht, item_of(&packet)));
                                    on_dht = Some((current, AbortOnDropHandle::new(put)));
                                }
                                Err(err) => tracing::warn!("can't open the DHT: {err:#}"),
                            }
                        }
                    }
                },
            }
        }
        tokio::select! {
            changed = data.changed() => if changed.is_err() { break },
            () = tokio::time::sleep(wait) => {}
        }
    }
}

async fn put_on_dht(dht: Arc<Dht>, item: MutableItem) {
    let _ = dht.bootstrapped().await;
    loop {
        let wait = match dht.put_mutable(item.clone(), None).await {
            Ok(_) => DHT_REPUBLISH,
            Err(err) => {
                tracing::debug!("publishing to the DHT failed: {err}");
                DHT_RETRY
            }
        };
        tokio::time::sleep(wait).await;
    }
}

fn item_of(packet: &SignedPacket) -> MutableItem {
    MutableItem::new_signed_unchecked(
        *packet.public_key().as_bytes(),
        packet.signature().to_bytes(),
        packet.encoded_packet(),
        packet.timestamp().as_micros() as i64,
        None,
    )
}

/// Records found on the DHT, in this test process.
#[cfg(test)]
pub(crate) static FOUND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
tokio::task_local! {
    /// Set around a test Core's start: its endpoint uses this local DHT and
    /// relay, and finds n0's DNS down.
    pub(crate) static TEST_NET: TestNet;
}

/// A local Mainline DHT, relay, and n0 DNS server (taken down), for tests.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestNet {
    pub(crate) relay: iroh::RelayMap,
    bootstrap: Vec<String>,
    pkarr: String,
    pub(crate) dns: FakeDns,
    _keep: Arc<Vec<Box<dyn std::any::Any + Send + Sync>>>,
}

#[cfg(test)]
impl TestNet {
    pub(crate) async fn start() -> Self {
        let testnet = n0_mainline::Testnet::new(5).await.expect("testnet");
        let (relay, _, server) = iroh::test_utils::run_relay_server().await.expect("relay");
        let (dns, pkarr) = FakeDns::start().await;
        dns.set_down(true);
        Self {
            relay,
            bootstrap: testnet.bootstrap.clone(),
            pkarr,
            dns,
            _keep: Arc::new(vec![Box::new(testnet), Box::new(server)]),
        }
    }

    /// The record `id` has on the DHT, read by a fresh DHT node.
    pub(crate) async fn on_dht(&self, id: EndpointId) -> Option<EndpointInfo> {
        let mut dht = DhtBuilder::default();
        let dht = dht.bootstrap(&self.bootstrap).build().unwrap();
        let item = dht
            .get_mutable_most_recent(id.as_bytes(), None)
            .await
            .ok()??;
        let packet = SignedPacket::from_parts_unchecked(
            item.key(),
            item.signature(),
            Timestamp::from_micros(item.seq() as u64),
            item.value(),
        )
        .ok()?;
        EndpointInfo::from_pkarr_signed_packet(&packet).ok()
    }

    pub(crate) fn lookup(&self) -> Lookup {
        let mut dht = DhtBuilder::default();
        dht.bootstrap(&self.bootstrap);
        Lookup {
            pkarr: self.pkarr.clone(),
            dns: false,
            dht,
        }
    }
}

/// n0's DNS server's HTTP side (a pkarr relay) in memory, which can be taken down.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct FakeDns(Arc<Mutex<DnsState>>);

#[cfg(test)]
#[derive(Default)]
struct DnsState {
    down: bool,
    records: std::collections::HashMap<String, Vec<u8>>,
}

#[cfg(test)]
impl FakeDns {
    async fn start() -> (Self, String) {
        let dns = Self::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/pkarr", listener.local_addr().unwrap());
        let state = dns.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let state = state.clone();
                let serve = hyper::service::service_fn(move |req| state.clone().serve(req));
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), serve),
                );
            }
        });
        (dns, url)
    }

    async fn serve(
        self,
        req: hyper::Request<hyper::body::Incoming>,
    ) -> std::result::Result<hyper::Response<http_body_util::Full<hyper::body::Bytes>>, hyper::Error>
    {
        use http_body_util::BodyExt;
        let path = req.uri().path().to_owned();
        let put = req.method() == hyper::Method::PUT;
        let body = req.into_body().collect().await?.to_bytes();
        let mut state = lock(&self.0);
        let (status, out) = match (state.down, put) {
            (true, _) => (503, Vec::new()),
            (false, true) => {
                state.records.insert(path, body.to_vec());
                (200, Vec::new())
            }
            (false, false) => match state.records.get(&path) {
                Some(record) => (200, record.clone()),
                None => (404, Vec::new()),
            },
        };
        Ok(hyper::Response::builder()
            .status(status)
            .body(http_body_util::Full::new(out.into()))
            .expect("valid response"))
    }

    pub(crate) fn set_down(&self, down: bool) {
        lock(&self.0).down = down;
    }

    fn records(&self) -> usize {
        lock(&self.0).records.len()
    }
}

#[cfg(test)]
mod tests {
    use iroh::TransportAddr;

    use super::*;

    async fn until(mut check: impl AsyncFnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while !check().await {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("in time");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_dht_stands_in_only_while_dns_is_down() {
        let net = TestNet::start().await;
        net.dns.set_down(false);
        let endpoint = Endpoint::builder(iroh::endpoint::presets::Minimal)
            .bind()
            .await
            .unwrap();
        let id = endpoint.id();
        let me = net.lookup().build(&endpoint).unwrap();
        let contact = net.lookup().build(&endpoint).unwrap();
        let relay: iroh::RelayUrl = "https://relay.example".parse().unwrap();
        let record = |port: u16| {
            EndpointData::new(vec![
                TransportAddr::Relay(relay.clone()),
                TransportAddr::Ip(([203, 0, 113, 7], port).into()),
            ])
        };

        // DNS works: the record goes there, is found there, and no DHT opens.
        me.publish(&record(1));
        until(async || net.dns.records() == 1).await;
        let found = contact.resolve(id).unwrap().next().await.unwrap().unwrap();
        assert_eq!(found.provenance(), "pkarr");
        assert!(!me.shared.open() && !contact.shared.open(), "no DHT socket");
        assert!(net.on_dht(id).await.is_none(), "nothing sent to the DHT");

        // DNS down for both: the record goes to the DHT, relay URL only, and
        // the contact finds it there.
        net.dns.set_down(true);
        me.publish(&record(2));
        until(async || me.shared.open()).await;
        let mut published = None;
        until(async || {
            published = net.on_dht(id).await;
            published.is_some()
        })
        .await;
        let addrs: Vec<_> = published.unwrap().data.addrs().cloned().collect();
        assert_eq!(addrs, vec![TransportAddr::Relay(relay.clone())]);
        let found = contact.resolve(id).unwrap();
        let found: Vec<_> = found.filter_map(|item| item.ok()).collect().await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].provenance(), "mainline");
        assert!(!contact.shared.open(), "a lookup's DHT closes after it");

        // DNS back: publishing returns there and the DHT's socket closes.
        let port = me.shared.dht().unwrap().info().await.unwrap().local_addr();
        net.dns.set_down(false);
        until(async || !me.shared.open()).await;
        until(async || std::net::UdpSocket::bind(port).is_ok()).await;
    }
}
