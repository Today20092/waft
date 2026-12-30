//! Peer link (ADR 0025): two phones with no network in common find each other
//! over Bluetooth, and the sending one hosts a Wi-Fi network for the transfer.
//!
//! [`PeerLink`] is the seam: the phone's radios, with no decisions in them.
//! This module makes the decisions: who is asked and answered, what crosses
//! Bluetooth (`handover`), and when the Wi-Fi comes up and goes down. Over it,
//! offers and files go through iroh as on any network.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use iroh::endpoint::Connection;
use iroh::{EndpointAddr, EndpointId, SecretKey, TransportAddr};
use n0_future::time::{Instant, timeout};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedMutexGuard, mpsc, oneshot};

use crate::error::{CoreError, Result};
use crate::net;
use crate::platform::{BoxFuture, lock, random_bytes};
use crate::settings::Discoverability;
use crate::{ContactId, Inner, NearbyApp, NearbyDevice, TransferId};

mod handover;
#[cfg(test)]
mod loopback;
#[cfg(test)]
pub(crate) mod memory;

use handover::{Answer, Card, Handover, Intent, Opening, Responder};

/// A phone's Bluetooth and Wi-Fi, as a Peer link uses them. The adapter only
/// moves messages and switches radios; ADR 0025 has the Bluetooth format.
/// Nothing here may block.
pub trait PeerLink: Send + Sync {
    /// Called once, before anything else: where to report what is heard.
    fn start(&self, events: mpsc::Sender<PeerLinkEvent>);

    /// `Some`: show this device over Bluetooth, carrying this hint, and look
    /// for others. `None`: do neither, and take no new calls; those under way
    /// go on.
    fn set_visible(&self, hint: Option<[u8; 8]>);

    /// Sends `request` to a device a `Seen` named, and returns its one answer.
    /// Dropping the future hangs up.
    fn call(&self, peer: String, request: Vec<u8>) -> BoxFuture<Result<Vec<u8>>>;

    /// Starts a Wi-Fi network without internet on this device.
    fn host(&self) -> BoxFuture<Result<HostedWifi>>;

    /// Stops that network, or a start still under way. Harmless when none is.
    fn stop_hosting(&self);

    /// Joins `wifi`, and routes the app's sockets over it. The system may ask
    /// its person first. Only proceed when the advertised host is its gateway.
    fn join(&self, wifi: WifiNetwork, gateway: Ipv4Addr) -> BoxFuture<Result<()>>;

    /// Leaves the joined network, or a join still under way, so the device
    /// goes back to the one it had. Harmless when there is none.
    fn leave(&self);
}

/// What the radios heard.
pub enum PeerLinkEvent {
    /// A Waft device is advertising. `peer` is what [`PeerLink::call`] takes;
    /// it may change while the device stays the same. Report a device again
    /// every few seconds while it is heard.
    Seen { peer: String, hint: Option<[u8; 8]> },
    /// Another device called this one. Dropping `answer` hangs up, and it is
    /// closed when the caller does.
    Called {
        peer: String,
        request: Vec<u8>,
        answer: oneshot::Sender<Vec<u8>>,
    },
}

/// How to join a hosted Wi-Fi network. No `Debug`: the password stays out of
/// logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WifiNetwork {
    pub ssid: String,
    /// `None` for an open network.
    pub password: Option<String>,
    pub wpa3_only: bool,
}

/// A network this device hosts, and its own address there.
#[derive(Deserialize)]
pub struct HostedWifi {
    #[serde(flatten)]
    pub wifi: WifiNetwork,
    pub address: Ipv4Addr,
}

/// How long a quiet device stays listed.
pub(crate) const FORGET_AFTER: Duration = Duration::from_secs(30);
/// How long a device that wasn't listed (it refused, didn't answer, or is a
/// Contact) is left alone.
const ASK_AGAIN: Duration = Duration::from_secs(30);
/// How long this device keeps one hint. A phone changes its Bluetooth address
/// about as often, and an old hint would show that it is the same one.
const HINT_FOR: Duration = Duration::from_secs(15 * 60);
const MAX_REMEMBERED: usize = 256;
/// Devices asked at once: Bluetooth is slow.
const MAX_PROBES: usize = 2;
/// How long a call takes when nobody has to be asked.
const CALL_WAIT: Duration = Duration::from_secs(15);
const HOST_WAIT: Duration = Duration::from_secs(30);
/// How long a join may take, its person's answer included.
const JOIN_WAIT: Duration = Duration::from_secs(90);
/// How long the two take to connect once both are on the network.
const DIAL_WAIT: Duration = Duration::from_secs(30);
/// How long after a Contact refused, or didn't answer, a send to it may still
/// ask again: until it is heard with a new hint and says who it is.
const HINT_WAIT: Duration = Duration::from_secs(10);
/// How long an opened session waits for its handover.
const SESSION_WAIT: Duration = Duration::from_secs(30);
const MAX_SESSIONS: usize = 8;
/// How long the host keeps its network up after closing the connection, so
/// the close reaches the other device and it leaves at once.
const LINGER: Duration = Duration::from_millis(500);
/// How long a joined device stays with no transfer running.
const IDLE: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 60 });

/// This device's side of every Peer link.
pub(crate) struct PeerLinks {
    link: Option<Arc<dyn PeerLink>>,
    in_view: AtomicBool,
    /// Held by the one Wi-Fi link there can be at a time, hosted or joined.
    wifi: Arc<tokio::sync::Mutex<()>>,
    /// The device a hosted network is for.
    guest: Mutex<Option<Guest>>,
    /// The phone we are joining, from the request until the route is gone.
    joined: Mutex<Option<Host>>,
    sessions: Mutex<HashMap<[u8; 32], (Instant, Responder)>>,
    /// The hint this device shows now.
    hint: Mutex<Option<Hint>>,
    /// Devices asked lately, and when.
    asked: Mutex<HashMap<Sighting, Instant>>,
    /// Places to ask in.
    probes: Arc<tokio::sync::Semaphore>,
}

struct Hint {
    bytes: [u8; 8],
    since: Instant,
    /// The fresh keys Contacts used under it: each message counts once, so a
    /// recorded one can't find this device again.
    used: HashSet<[u8; 32]>,
}

struct Host {
    peer: EndpointId,
    conn: Option<Connection>,
}

struct Guest {
    peer: EndpointId,
    transfer: TransferId,
    /// Told once it dials in, on `conn`.
    arrived: Option<oneshot::Sender<()>>,
    handover: String,
    conn: Option<(Connection, peerdrop::v2::Persistent)>,
}

/// One device as Bluetooth shows it. Anyone can copy both parts, so they only
/// say whether to ask again, never who it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Sighting {
    pub(crate) peer: String,
    pub(crate) hint: Option<[u8; 8]>,
}

impl PeerLinks {
    pub(crate) fn new(link: Option<Arc<dyn PeerLink>>) -> Self {
        Self {
            link,
            in_view: AtomicBool::new(false),
            wifi: Arc::default(),
            guest: Mutex::default(),
            joined: Mutex::default(),
            sessions: Mutex::default(),
            hint: Mutex::default(),
            asked: Mutex::default(),
            probes: Arc::new(tokio::sync::Semaphore::new(MAX_PROBES)),
        }
    }

    /// Starts the radios' reports; `None` without radios.
    pub(crate) fn start(&self) -> Option<mpsc::Receiver<PeerLinkEvent>> {
        let (tx, rx) = mpsc::channel(32);
        self.link.as_ref()?.start(tx);
        Some(rx)
    }

    /// Shows this device with a new hint, so those who know it ask again, or
    /// hides it.
    pub(crate) fn set_visible(&self, visible: bool) {
        let hint = visible.then(random_bytes);
        *lock(&self.hint) = hint.map(|bytes| Hint {
            bytes,
            since: Instant::now(),
            used: HashSet::new(),
        });
        if let Some(link) = &self.link {
            link.set_visible(hint);
        }
        lock(&self.asked).clear();
    }

    fn hint_is_old(&self, now: Instant) -> bool {
        let hint = lock(&self.hint);
        (hint.as_ref()).is_some_and(|h| now.duration_since(h.since) >= HINT_FOR)
    }

    /// Whether one of `contacts` sent `open` to this device, just now.
    fn contact_asks(&self, open: &[u8], me: &SecretKey, contacts: &[EndpointId]) -> bool {
        let Some(hint) = lock(&self.hint).as_ref().map(|h| h.bytes) else {
            return false;
        };
        let Some((_, key)) = handover::contact_in(open, me, contacts, &hint) else {
            return false;
        };
        let mut shown = lock(&self.hint);
        // Only Contacts' messages get this far, so they are few.
        (shown.as_mut())
            .is_some_and(|h| h.bytes == hint && h.used.len() < MAX_REMEMBERED && h.used.insert(key))
    }

    /// Ends any link at once: the app is closing.
    pub(crate) fn shutdown(&self) {
        if let Some(link) = &self.link {
            link.set_visible(None);
            link.stop_hosting();
            link.leave();
        }
    }

    /// `conn` came in: perhaps from the device this one hosts for.
    pub(crate) fn arrived(
        &self,
        conn: &Connection,
        session: peerdrop::v2::Persistent,
        handover: &str,
    ) -> bool {
        if let Some(guest) = lock(&self.guest).as_mut()
            && guest.peer == conn.remote_id()
            && guest.handover == handover
            && let Some(arrived) = guest.arrived.take()
        {
            guest.conn = Some((conn.clone(), session));
            return arrived.send(()).is_ok();
        }
        false
    }

    /// mDNS and presence can see the other phone on a temporary network.
    /// A second send cannot borrow it because the first tears it down.
    pub(crate) fn temporary_with(&self, peer: EndpointId) -> bool {
        lock(&self.guest).as_ref().is_some_and(|g| g.peer == peer) || self.joining(peer)
    }

    fn joining(&self, peer: EndpointId) -> bool {
        lock(&self.joined).as_ref().is_some_and(|h| h.peer == peer)
    }

    /// Only the send that brought up Wi-Fi can use it. A retry, a fork
    /// to another device or a receipt must not take its presence route either.
    pub(crate) fn connection(
        &self,
        peer: EndpointId,
        transfer: Option<&TransferId>,
    ) -> Result<Option<(Connection, peerdrop::v2::Persistent)>> {
        let busy = || CoreError::network("the nearby device is busy; try again");
        let guest = lock(&self.guest);
        if let Some(g) = guest.as_ref().filter(|g| g.peer == peer) {
            if Some(&g.transfer) != transfer {
                return Err(busy());
            }
            return g.conn.clone().map(Some).ok_or_else(busy);
        }
        if self.joining(peer) {
            return Err(busy());
        }
        Ok(None)
    }

    /// iroh can move onto a VPN before PeerDrop samples the local path.
    /// A handover proves proximity only on the exact session we opened for it.
    pub(crate) fn joined_on(&self, conn: &Connection) -> bool {
        lock(&self.joined)
            .as_ref()
            .and_then(|host| host.conn.as_ref())
            .is_some_and(|joined| joined.stable_id() == conn.stable_id())
    }

    /// Whether to ask the device behind `seen` now; if so it counts as asked.
    fn should_ask(&self, seen: &Sighting, now: Instant) -> bool {
        let mut asked = lock(&self.asked);
        asked.retain(|_, at| now.duration_since(*at) < ASK_AGAIN);
        if asked.contains_key(seen) {
            return false;
        }
        if asked.len() >= MAX_REMEMBERED {
            // shortcut: forget everyone rather than the oldest, as Nearby does;
            // only after 256 devices in half a minute.
            asked.clear();
        }
        asked.insert(seen.clone(), now);
        true
    }

    fn keep_session(&self, id: [u8; 32], session: Responder, now: Instant) {
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, (at, _)| now.duration_since(*at) < SESSION_WAIT);
        if sessions.len() >= MAX_SESSIONS {
            let oldest = sessions.iter().min_by_key(|(_, (at, _))| *at);
            if let Some(oldest) = oldest.map(|(id, _)| *id) {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(id, (now, session));
    }

    /// The session a handover names. Gone once taken, so a replay finds none.
    fn take_session(&self, message: &[u8], now: Instant) -> Option<Responder> {
        let id = handover::session_of(message)?;
        let (at, session) = lock(&self.sessions).remove(&id)?;
        (now.duration_since(at) < SESSION_WAIT).then_some(session)
    }
}

/// Follows what the radios report until the core or the radios go.
pub(crate) async fn run(inner: Weak<Inner>, mut events: mpsc::Receiver<PeerLinkEvent>) {
    let mut tick = n0_future::time::interval(FORGET_AFTER / 6);
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            _ = tick.tick() => {
                let Some(this) = inner.upgrade() else { return };
                let now = Instant::now();
                this.nearby.forget_quiet_bluetooth(now);
                this.show_contacts_heard();
                if this.peer_links.hint_is_old(now) {
                    this.show_over_bluetooth();
                }
                continue;
            }
        };
        let (Some(this), Some(event)) = (inner.upgrade(), event) else {
            return;
        };
        match event {
            PeerLinkEvent::Seen { peer, hint } => this.seen(Sighting { peer, hint }),
            PeerLinkEvent::Called {
                peer,
                request,
                answer,
            } => {
                n0_future::task::spawn(this.called(peer, request, answer));
            }
        }
    }
}

/// A Contact may have opened a separate presence connection on this
/// temporary network. Leaving it up would send the next file down a dead
/// path until it timed out. Keep connections using another route.
fn end_presence(inner: &Inner, transfer: &Connection) {
    let Some(presence) = inner.contacts.link(transfer.remote_id()) else {
        return;
    };
    let paths = transfer.paths();
    if presence.paths().iter().any(|p| {
        p.is_selected()
            && matches!(p.remote_addr(), TransportAddr::Ip(addr) if net::is_local(addr.ip()))
            && paths.iter().any(|q| q.remote_addr() == p.remote_addr())
    }) {
        presence.close(0u32.into(), b"temporary network ended");
    }
}

/// A network this device hosts for one send. Dropping it ends the link.
pub(crate) struct Hosting {
    inner: Arc<Inner>,
    link: Arc<dyn PeerLink>,
    wifi: Option<OwnedMutexGuard<()>>,
}

impl Drop for Hosting {
    fn drop(&mut self) {
        let (inner, link, wifi) = (self.inner.clone(), self.link.clone(), self.wifi.take());
        // Without a runtime the app is closing, and nothing can wait.
        if tokio::runtime::Handle::try_current().is_err() {
            lock(&inner.peer_links.guest).take();
            return link.stop_hosting();
        }
        let conn = lock(&inner.peer_links.guest)
            .as_mut()
            .and_then(|g| g.conn.take());
        n0_future::task::spawn(async move {
            if let Some((conn, _)) = &conn {
                conn.close(0u32.into(), b"done");
                n0_future::time::sleep(LINGER).await;
            }
            link.stop_hosting();
            // Closing presence wakes an immediate redial. Do so only once
            // the other phone has had time to leave the network.
            if let Some((conn, _)) = conn {
                end_presence(&inner, &conn);
            }
            // mDNS found it on that network, and is slow to notice the end.
            let guest = lock(&inner.peer_links.guest).take();
            if let Some(guest) = guest {
                inner.nearby.left_network(&guest.peer.to_string());
            }
            inner.node.network_changed().await;
            drop(wifi);
        });
    }
}

/// A network this device joined, or is joining. Dropping it leaves it.
struct Joining {
    inner: Arc<Inner>,
    host: EndpointId,
    link: Arc<dyn PeerLink>,
    wifi: Option<OwnedMutexGuard<()>>,
}

impl Drop for Joining {
    fn drop(&mut self) {
        self.link.leave();
        self.inner.nearby.left_network(&self.host.to_string());
        let (inner, wifi) = (self.inner.clone(), self.wifi.take());
        if tokio::runtime::Handle::try_current().is_err() {
            lock(&inner.peer_links.joined).take();
            return;
        }
        n0_future::task::spawn(async move {
            inner.node.network_changed().await;
            // Keep the temporary route marked while Android releases the
            // request. A reply must wait instead of taking the old presence.
            let joined = lock(&inner.peer_links.joined)
                .as_ref()
                .and_then(|host| host.conn.clone());
            if let Some(conn) = joined {
                n0_future::time::sleep(LINGER / 2).await;
                end_presence(&inner, &conn);
            }
            lock(&inner.peer_links.joined).take();
            drop(wifi);
        });
    }
}

fn no_answer() -> CoreError {
    CoreError::network("the nearby device didn't answer over Bluetooth")
}

async fn call(
    link: &Arc<dyn PeerLink>,
    peer: &str,
    request: Vec<u8>,
    wait: Duration,
) -> Result<Vec<u8>> {
    let answer = timeout(wait, link.call(peer.to_owned(), request))
        .await
        .map_err(|_| no_answer())??;
    if answer.len() > handover::MAX_MESSAGE {
        return Err(no_answer());
    }
    Ok(answer)
}

impl Inner {
    /// Whether strangers may see this device over Bluetooth.
    fn open_to_all(&self) -> bool {
        let settings = self.settings.get();
        settings.bluetooth_nearby && settings.discoverability == Discoverability::Everyone
    }

    pub(crate) fn bluetooth_view(&self, visible: bool) {
        if self.peer_links.in_view.swap(visible, Ordering::Relaxed) != visible {
            self.show_over_bluetooth();
        }
    }

    /// Whether anyone may: its Contacts, at least.
    fn open_to_contacts(&self) -> bool {
        let settings = self.settings.get();
        settings.bluetooth_nearby && settings.discoverability != Discoverability::Off
    }

    /// Tells the radios whether to show this device, with a new hint: only
    /// while someone may see it and Waft is on screen. The hint says nothing
    /// about whose device it is.
    pub(crate) fn show_over_bluetooth(&self) {
        let in_view = self.peer_links.in_view.load(Ordering::Relaxed);
        self.peer_links
            .set_visible(in_view && self.open_to_contacts());
        self.show_contacts_heard();
    }

    /// Marks the Contacts that Bluetooth hears now.
    pub(crate) fn show_contacts_heard(&self) {
        self.contacts
            .set_over_bluetooth(&self.nearby.contacts_heard());
    }

    /// Asks the device showing `hint` who it is, in a way that tells this
    /// device's Contacts, and nobody else, who asks.
    fn opening(&self, intent: Intent, hint: Option<[u8; 8]>) -> Opening {
        let me = self.node.endpoint.secret_key();
        Opening::new(intent).marked(me, &self.contacts.peers(), hint)
    }

    /// Bluetooth heard a device: refreshes a listed one, asks any other.
    fn seen(self: &Arc<Self>, seen: Sighting) {
        let now = Instant::now();
        if !self.open_to_contacts() || self.nearby.heard_bluetooth(&seen, now) {
            return;
        }
        // Busy asking others: it is asked when it is heard again.
        let Ok(place) = self.peer_links.probes.clone().try_acquire_owned() else {
            return;
        };
        if !self.peer_links.should_ask(&seen, now) {
            return;
        }
        let this = self.clone();
        n0_future::task::spawn(async move {
            let _place = place;
            if let Err(e) = this.probe(seen).await {
                log::debug!("a device heard over Bluetooth isn't listed: {e}");
            }
        });
    }

    /// Asks a device who it is, and lists it if it says.
    async fn probe(&self, seen: Sighting) -> Result<()> {
        let Some(link) = &self.peer_links.link else {
            return Ok(());
        };
        let opening = self.opening(Intent::Probe, seen.hint);
        let answer = call(link, &seen.peer, opening.message(), CALL_WAIT).await?;
        if let Some((device, card)) = opening.opened(&answer)? {
            self.list_bluetooth(device.peer, card, seen);
        }
        Ok(())
    }

    /// Lists a device that proved its key, or marks the Contact it is, unless
    /// this one hides from it by now.
    fn list_bluetooth(&self, peer: EndpointId, card: Card, seen: Sighting) {
        let id = peer.to_string();
        if peer == self.node.endpoint.id() {
            return;
        }
        if let Some(contact) = self.contacts.get(&ContactId(id.clone())) {
            if !contact.blocked && self.open_to_contacts() {
                self.nearby.saw_contact(id, seen, Instant::now());
                self.show_contacts_heard();
            }
            return;
        }
        if !self.open_to_all() {
            return;
        }
        let device = NearbyDevice {
            id,
            name: card.name,
            photo: None,
            device_kind: card.kind,
            app: NearbyApp::Waft,
            app_name: None,
            over_bluetooth: true,
        };
        self.nearby.saw_bluetooth(device, seen, Instant::now());
    }

    /// Brings up Wi-Fi for a send to the device `device_id`, which only
    /// Bluetooth reaches. The send goes over it until the link is dropped.
    pub(crate) async fn host_for(
        self: &Arc<Self>,
        device_id: &str,
        transfer: &TransferId,
    ) -> Result<Hosting> {
        let link = self.peer_links.link.as_ref().ok_or_else(no_answer)?;
        let expected = net::parse_id(device_id)?;
        // Another send may be using the radios; this one is next.
        let wifi = self.peer_links.wifi.clone().lock_owned().await;
        // Made first, so that a cancel while the network starts stops it.
        let hosting = Hosting {
            inner: self.clone(),
            link: link.clone(),
            wifi: Some(wifi),
        };
        let hosted = timeout(HOST_WAIT, link.host())
            .await
            .map_err(|_| CoreError::network("this device's Wi-Fi network didn't start"))??;
        self.node.network_changed().await;
        let addr = self.addr_at(hosted.address).await?;

        let refused = || CoreError::network("the nearby device doesn't take files from others now");
        let mut until = None;
        // Looked up again: its Bluetooth address may have changed meanwhile.
        let mut seen = self
            .nearby
            .bluetooth_sighting(device_id)
            .ok_or_else(no_answer)?;
        let mut session = loop {
            let opening = self.opening(Intent::Handover, seen.hint);
            let asked = call(link, &seen.peer, opening.message(), CALL_WAIT).await;
            let error = match asked.and_then(|answer| opening.opened(&answer)) {
                Ok(Some((session, _))) => break session,
                Ok(None) => refused(),
                Err(e) => e,
            };
            // A hidden Contact knows this device only by the hint it shows now.
            // That changes whenever Waft comes on its screen, and its address
            // may change too, so nothing answers at the old one.
            if self.contacts.get(&ContactId(device_id.into())).is_none() {
                return Err(error);
            }
            let until = *until.get_or_insert_with(|| Instant::now() + HINT_WAIT);
            seen = loop {
                if Instant::now() >= until {
                    return Err(error);
                }
                match self.nearby.bluetooth_sighting(device_id) {
                    Some(now) if now != seen => break now,
                    _ => n0_future::time::sleep(HINT_WAIT / 100).await,
                }
            };
        };
        if session.peer != expected {
            return Err(CoreError::network("another device answered over Bluetooth"));
        }
        let message = session.hand_over(
            self.node.endpoint.secret_key(),
            &Handover {
                wifi: hosted.wifi,
                addr,
                name: self.device_name(),
                kind: self.platform.device_kind(),
            },
        )?;
        let (tx, mut arrived) = oneshot::channel();
        *lock(&self.peer_links.guest) = Some(Guest {
            peer: expected,
            transfer: transfer.clone(),
            handover: data_encoding::HEXLOWER
                .encode(&handover::session_of(&message).ok_or_else(no_answer)?),
            arrived: Some(tx),
            conn: None,
        });
        // Its answer can be lost while its radios switch. Its connection
        // proves its key, so that settles it too.
        let answer = tokio::select! {
            biased;
            result = &mut arrived => return result.map(|()| hosting).map_err(|_| no_answer()),
            answer = call(link, &seen.peer, message, JOIN_WAIT + CALL_WAIT) => answer?,
        };
        match session.answer(&answer)?.ok_or_else(refused)? {
            Answer::Joined => {}
            Answer::Busy => {
                return Err(CoreError::network("the nearby device is busy; try again"));
            }
            Answer::NotJoined | Answer::Unknown => {
                return Err(CoreError::network(
                    "the nearby device didn't join this device's Wi-Fi network",
                ));
            }
        }
        match timeout(DIAL_WAIT, arrived).await {
            Ok(Ok(())) => Ok(hosting),
            _ => Err(CoreError::network(
                "the nearby device joined this device's Wi-Fi network, but couldn't connect",
            )),
        }
    }

    /// The radio can report success before iroh has bound the new interface.
    /// Tell the other phone only the address it can reach over this network.
    async fn addr_at(&self, ip: Ipv4Addr) -> Result<EndpointAddr> {
        use n0_future::StreamExt;

        let endpoint = &self.node.endpoint;
        let wait = async {
            let mut addresses = iroh::Watcher::stream(endpoint.watch_addr());
            while let Some(addr) = addresses.next().await {
                if let Some(socket) = addr
                    .ip_addrs()
                    .find(|a| a.ip() == IpAddr::V4(ip) && a.port() != 0)
                {
                    return Some(EndpointAddr::new(endpoint.id()).with_ip_addr(*socket));
                }
            }
            None
        };
        // Offline, the previous network report can still be waiting for
        // internet when the hotspot comes up. Give the update a full turn.
        timeout(HOST_WAIT, wait)
            .await
            .ok()
            .flatten()
            .ok_or_else(|| CoreError::network("the Wi-Fi network has no usable address yet"))
    }

    /// Another device called over Bluetooth.
    async fn called(
        self: Arc<Self>,
        peer: String,
        request: Vec<u8>,
        mut answer: oneshot::Sender<Vec<u8>>,
    ) {
        let refuse = |answer: oneshot::Sender<_>| {
            let _ = answer.send(handover::REFUSAL.to_vec());
        };
        if !self.peer_links.in_view.load(Ordering::Relaxed)
            || !self.open_to_contacts()
            || request.len() > handover::MAX_MESSAGE
        {
            return refuse(answer);
        }
        let me = self.node.endpoint.secret_key();
        if handover::is_open(&request) {
            let known = || (self.peer_links).contact_asks(&request, me, &self.contacts.peers());
            if !self.open_to_all() && !known() {
                return refuse(answer);
            }
            // As on the LAN, only a Contact gets a picture (ADR 0017).
            let card = Card {
                name: self.device_name(),
                kind: self.platform.device_kind(),
            };
            let Ok((message, session)) = Responder::open(me, &request, card) else {
                return refuse(answer);
            };
            if let Some((id, session)) = session {
                self.peer_links.keep_session(id, session, Instant::now());
            }
            let _ = answer.send(message);
            return;
        }
        let taken = (self.peer_links.take_session(&request, Instant::now()))
            .and_then(|session| session.accept(me.public(), &request).ok());
        let Some((from, handover, answering)) = taken else {
            return refuse(answer);
        };
        let contact = self.contacts.peers().contains(&from);
        if !contact && !self.open_to_all() {
            return refuse(answer);
        }
        let addr = on_hosted_network(handover.addr);
        let Some(gateway) = host_gateway(&addr) else {
            return refuse(answer);
        };
        if addr.id != from || self.contacts.is_blocked(from) {
            return refuse(answer);
        }
        let say = |answer: oneshot::Sender<_>, what| {
            if let Ok(message) = answering.answer(what) {
                let _ = answer.send(message);
            }
        };
        // A reply can reach the previous host while it is still letting
        // the close reach us. Give it that grace period, never a whole send.
        let wifi = timeout(LINGER, self.peer_links.wifi.clone().lock_owned()).await;
        let (Some(link), Ok(wifi)) = (&self.peer_links.link, wifi) else {
            return say(answer, Answer::Busy);
        };
        // Android can route to the host before join() finishes.
        *lock(&self.peer_links.joined) = Some(Host {
            peer: from,
            conn: None,
        });
        let joining = Joining {
            inner: self.clone(),
            host: from,
            link: link.clone(),
            wifi: Some(wifi),
        };
        let joined = tokio::select! {
            joined = timeout(JOIN_WAIT, link.join(handover.wifi, gateway)) => matches!(joined, Ok(Ok(()))),
            // The sender gave up.
            () = answer.closed() => return,
        };
        if !joined {
            drop(joining);
            return say(answer, Answer::NotJoined);
        }
        self.node.network_changed().await;
        say(answer, Answer::Joined);
        // Only a Contact's or a listed device's offer is asked about.
        if !(self.nearby).keep_bluetooth(&from.to_string(), Instant::now()) && !contact {
            let card = Card {
                name: handover::clean_name(&handover.name),
                kind: handover.kind,
            };
            self.list_bluetooth(from, card, Sighting { peer, hint: None });
        }
        let dial = async {
            let (conn, session) = self.waft_session(addr, false).await.ok()??;
            *lock(&self.peer_links.joined) = Some(Host {
                peer: from,
                conn: Some(conn.clone()),
            });
            let id = handover::session_of(&request)?;
            let mut body = serde_json::Map::new();
            body.insert(
                "peerLink".into(),
                data_encoding::HEXLOWER.encode(&id).into(),
            );
            session
                .extension(crate::waft_profile::X_WAFT_PROFILE, body)
                .await
                .ok()??;
            Some((conn, session))
        };
        let Ok(Some((conn, _session))) = timeout(DIAL_WAIT, dial).await else {
            log::warn!("joined a nearby device's Wi-Fi network, but couldn't connect to it");
            return;
        };
        tokio::select! {
            _ = conn.closed() => {}
            () = self.idle_with(from) => conn.close(0u32.into(), b"idle"),
        }
    }

    /// Waits until no transfer with `peer` has run for [`IDLE`].
    async fn idle_with(&self, peer: EndpointId) {
        let peer = peer.to_string();
        let mut since = Instant::now();
        while since.elapsed() < IDLE {
            n0_future::time::sleep(IDLE / 12).await;
            if self.transfers.runs_with(&peer) {
                since = Instant::now();
            }
        }
    }
}

/// `addr` with only what a hosted network can have: a stranger's handover
/// can't make this device dial the internet or a relay.
fn on_hosted_network(mut addr: EndpointAddr) -> EndpointAddr {
    addr.addrs.retain(|a| {
        let TransportAddr::Ip(std::net::SocketAddr::V4(socket)) = a else {
            return false;
        };
        let ip = socket.ip();
        // Only the in-memory radios host on loopback.
        socket.port() != 0 && (ip.is_private() || (cfg!(test) && ip.is_loopback()))
    });
    addr
}

/// A handover names exactly one host. Android verifies this address again
/// against the network's actual gateway before the first dial.
fn host_gateway(addr: &EndpointAddr) -> Option<Ipv4Addr> {
    if addr.addrs.len() != 1 {
        return None;
    }
    let IpAddr::V4(ip) = addr.ip_addrs().next()?.ip() else {
        return None;
    };
    Some(ip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn session() -> ([u8; 32], Responder) {
        let card = Card {
            name: "Bravo".into(),
            kind: crate::DeviceKind::Phone,
        };
        let open = Opening::new(Intent::Handover).message();
        let (_, session) = Responder::open(&SecretKey::generate(), &open, card).unwrap();
        session.unwrap()
    }

    fn naming(id: &[u8; 32]) -> Vec<u8> {
        [[1, 3].as_slice(), id].concat()
    }

    #[test]
    fn a_session_takes_one_handover_in_time_and_they_are_few() {
        let links = PeerLinks::new(None);
        let now = Instant::now();
        let (id, one) = session();
        links.keep_session(id, one, now);
        assert!(links.take_session(&naming(&id), now).is_some());
        assert!(links.take_session(&naming(&id), now).is_none(), "a replay");

        let (id, late) = session();
        links.keep_session(id, late, now);
        let later = now + SESSION_WAIT;
        assert!(links.take_session(&naming(&id), later).is_none());

        for i in 0..MAX_SESSIONS as u64 * 2 {
            let (id, one) = session();
            links.keep_session(id, one, now + Duration::from_millis(i));
        }
        assert_eq!(lock(&links.sessions).len(), MAX_SESSIONS);
    }

    #[test]
    fn a_hint_is_changed_in_time() {
        let links = PeerLinks::new(None);
        let now = Instant::now();
        assert!(!links.hint_is_old(now + HINT_FOR), "hidden");
        links.set_visible(true);
        assert!(!links.hint_is_old(now));
        assert!(links.hint_is_old(Instant::now() + HINT_FOR));
    }

    #[test]
    fn a_device_that_was_asked_is_left_alone_for_a_while() {
        let links = PeerLinks::new(None);
        let now = Instant::now();
        let seen = |peer: &str, hint| Sighting {
            peer: peer.into(),
            hint,
        };
        assert!(links.should_ask(&seen("a", None), now));
        assert!(!links.should_ask(&seen("a", None), now));
        assert!(
            links.should_ask(&seen("a", Some([1; 8])), now),
            "it changed"
        );
        assert!(links.should_ask(&seen("a", None), now + ASK_AGAIN));
        for i in 0..MAX_REMEMBERED * 2 {
            links.should_ask(&seen(&i.to_string(), None), now);
        }
        assert!(lock(&links.asked).len() <= MAX_REMEMBERED);
    }

    #[test]
    fn a_handover_only_leads_to_the_hosted_network() {
        let id = SecretKey::generate().public();
        let hosted = TransportAddr::Ip("192.168.49.1:1".parse().unwrap());
        let addr = EndpointAddr::from_parts(
            id,
            [
                TransportAddr::Ip("8.8.8.8:1".parse().unwrap()),
                TransportAddr::Ip("169.254.0.1:1".parse().unwrap()),
                TransportAddr::Ip("192.168.49.1:0".parse().unwrap()),
                TransportAddr::Ip("[::1]:1".parse().unwrap()),
                TransportAddr::Relay("https://r.example".parse().unwrap()),
                hosted.clone(),
            ],
        );
        let mut addr = on_hosted_network(addr);
        assert_eq!(host_gateway(&addr), Some(Ipv4Addr::new(192, 168, 49, 1)));
        assert!(addr.addrs.contains(&hosted));
        addr.addrs
            .insert(TransportAddr::Ip("192.168.49.2:1".parse().unwrap()));
        assert_eq!(host_gateway(&addr), None);
    }
}
