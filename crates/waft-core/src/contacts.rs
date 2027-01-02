//! Contacts: paired devices, mine or other people's. The list and its
//! persistence, presence, profiles, rename, block, forget. Pairing
//! (`pairing.rs`) adds to it only through [`Inner::save_paired`].

use std::collections::HashMap;
#[cfg(not(target_family = "wasm"))]
use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use iroh::EndpointId;
use iroh::endpoint::Connection;
use n0_future::time::{Instant, sleep, timeout};
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::Notify;

use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::faces::photo_hash;
use crate::history::now_ms;
use crate::my_devices::{self, MyDeviceRequest, SharedDevice};
use crate::net;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::settings::Discoverability;
use crate::text;
use crate::transfer::Route;
use crate::waft_profile::{FACES_PROTOCOL, PROTOCOL_VERSION, Profile};
use crate::{DeviceKind, Inner};

/// Error message when a peer is reachable but doesn't speak PeerDrop v2.
pub(crate) const OLDER_WAFT: &str =
    "the other device is running an older version of Waft; update Waft on it";

pub(crate) fn is_older_waft(error: &CoreError) -> bool {
    matches!(error, CoreError::InvalidInput { reason } if reason == OLDER_WAFT)
}

const KEY: &str = "contacts";
const PRESENCE_EVERY: Duration = Duration::from_secs(30);
/// The longest wait between dials to a contact that stays unreachable.
const MAX_REDIAL: Duration = Duration::from_secs(600);
/// The most contacts a device keeps, blocked ones included (#348): each is
/// redialled and synced, so the list can't grow without end.
pub(crate) const MAX_CONTACTS: usize = 512;

/// The wait before redialling a contact after `fails` failed dials in a row:
/// [`PRESENCE_EVERY`], doubling up to [`MAX_REDIAL`].
fn redial_after(fails: u32) -> Duration {
    PRESENCE_EVERY
        .saturating_mul(1 << fails.saturating_sub(1).min(5))
        .min(MAX_REDIAL)
}
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
/// The wait before redialling a contact that closed this device's new link as
/// a duplicate: it hadn't yet seen the old link close (#423).
const CROSSED_REDIAL: Duration = Duration::from_secs(1);
/// How long a link lost to a crossed dial waits for the one that replaces it:
/// a call it carried goes again there, and the contact stays online meanwhile.
const RELINK_WAIT: Duration = Duration::from_secs(2);

/// Whether the peer closed `conn` as the losing one of two links.
fn closed_as_duplicate(conn: &Connection) -> bool {
    matches!(
        conn.close_reason(),
        Some(iroh::endpoint::ConnectionError::ApplicationClosed(close))
            if close.reason.as_ref() == b"duplicate"
    )
}
/// mDNS hearing a contact cuts its redial wait short at most this often, so a
/// contact that keeps refusing can't set off a dial storm.
const HEARD_EVERY: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
enum DialFailure {
    /// A network change deferred to this greeting, or its deadline passed.
    Retry,
    Failed,
}

/// Presence's dials: which are out, and who waits after failing.
#[derive(Default)]
struct Redials {
    /// Bumped by a network change: a dial started before it says nothing
    /// about the new network.
    generation: u64,
    /// Peers with a dial out, and the generation it started in.
    dialing: HashMap<EndpointId, u64>,
    /// Per peer: failed dials in a row and when the next one may go out.
    backoff: HashMap<EndpointId, (u32, Instant)>,
    /// When mDNS last cut each peer's wait short.
    heard: HashMap<EndpointId, Instant>,
}

impl Redials {
    /// Starts a dial to `peer` unless it is waiting out a failure or one
    /// started on this network is out; returns that dial's generation.
    fn start(&mut self, peer: EndpointId, now: Instant) -> Option<u64> {
        let waiting = self.backoff.get(&peer).is_some_and(|(_, next)| now < *next);
        if waiting || self.dialing.get(&peer) == Some(&self.generation) {
            return None;
        }
        self.dialing.insert(peer, self.generation);
        Some(self.generation)
    }

    /// Ends a dial and says whether presence should wake again soon.
    fn finish(
        &mut self,
        peer: EndpointId,
        generation: u64,
        result: Result<(), DialFailure>,
        started: Instant,
    ) -> bool {
        if self.dialing.get(&peer) == Some(&generation) {
            self.dialing.remove(&peer);
        }
        let retry = result == Err(DialFailure::Retry);
        if generation != self.generation {
            // A newer dial may have stepped aside for this one. Leave any
            // backoff set by the new network alone.
            return retry;
        }
        if result.is_ok() {
            self.backoff.remove(&peer);
            return false;
        }
        let (fails, next) = self.backoff.entry(peer).or_insert((0, started));
        *fails += 1;
        // Give a stalled greeting one prompt retry, then back off normally.
        if retry && *fails == 1 {
            return true;
        }
        *next = started + redial_after(*fails);
        false
    }

    /// A network change or unblock: everyone may be reachable again.
    fn wake(&mut self) {
        self.generation += 1;
        self.backoff.clear();
    }

    /// mDNS heard `peer`: its wait ends, unless that happened lately.
    fn heard(&mut self, peer: EndpointId, now: Instant) -> bool {
        if self
            .heard
            .get(&peer)
            .is_some_and(|at| now < *at + HEARD_EVERY)
        {
            return false;
        }
        self.heard.insert(peer, now);
        self.backoff.remove(&peer);
        true
    }
}

/// A contact's device key (its iroh endpoint id).
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct ContactId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ContactKind {
    /// Another device of mine.
    MyDevice,
    /// Someone else's device.
    Person,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub id: ContactId,
    pub name: String,
    pub kind: ContactKind,
    /// Blocked contacts can't reach this device; they stay listed so the block sticks.
    pub blocked: bool,
    pub paired_at_ms: u64,
    pub online: bool,
    /// Bluetooth hears it (ADR 0025): a send can reach it with no network.
    #[serde(default)]
    pub over_bluetooth: bool,
    /// When the contact was last connected; `None` if never since pairing.
    #[serde(default)]
    pub last_seen_ms: Option<u64>,
    /// The contact's own profile photo (an image data URL).
    #[serde(default)]
    pub photo: Option<String>,
    /// What sort of device the contact says it is.
    #[serde(default)]
    pub device_kind: DeviceKind,
    /// The name was set here, so the contact's own profile name no longer replaces it.
    #[serde(default)]
    pub renamed: bool,
    /// The name the contact gave itself, kept under a nickname; empty until
    /// its profile arrives (contacts paired before this was stored).
    #[serde(default)]
    pub own_name: String,
    /// Pinned first in Send and in the share sheet.
    #[serde(default)]
    pub favorite: bool,
    /// A "This is my device" waiting for one side to confirm.
    #[serde(default)]
    pub my_device_request: Option<MyDeviceRequest>,
    /// The other devices in a person's My devices, as they shared them.
    #[serde(default)]
    pub devices: Vec<SharedDevice>,
    /// How the live link to the contact travels; `None` while offline.
    #[serde(default)]
    pub route: Option<Route>,
    /// Runs a version that opens sealed and held sends (ADR 0012, ADR 0013).
    #[serde(default)]
    pub seals: bool,
    /// A desktop that holds sends for its owner's devices while they're off.
    #[serde(default)]
    pub holds: bool,
    /// A desktop that holds sends from its contacts, to anyone.
    #[serde(default)]
    pub holds_for_contacts: bool,
    /// With `holds`: takes my sends for an offline device at once, without
    /// first waiting for a wake (ADR 0013). Only an own device's counts.
    #[serde(default)]
    #[specta(skip)]
    pub holds_now: bool,
    /// A desktop that could hold sends, whether it does or not: one of my own
    /// can be told to start (`Core::turn_on_holding`).
    #[serde(default)]
    pub can_hold: bool,
    /// The contact's Drop folders this device said yes to: their sends
    /// arrive unasked (#159). Blocking clears them; forgetting drops them.
    #[serde(default)]
    pub accepted_drop_folders: Vec<crate::drop_folder::AcceptedDropFolder>,
    /// Where this sender's files save, asked or not; `None` is the normal
    /// save folder. An accepted Drop folder's own place still wins.
    #[serde(default)]
    pub save_dir: Option<String>,
    /// The push ID its profile gave, which wakes it when it's closed (ADR 0016).
    #[serde(default)]
    #[specta(skip)]
    pub push_id: Option<String>,
    /// When a person here or on another of my devices last changed what syncs
    /// (ADR 0017): added, nickname or blocked.
    #[serde(default)]
    #[specta(skip)]
    pub changed_ms: u64,
    /// Became a contact because another contact listed it (ADR 0017), not by
    /// pairing: it can't introduce others in turn (#348).
    #[serde(default)]
    #[specta(skip)]
    pub introduced: bool,
    /// Paired only with this holder. A link grants no access to the
    /// owner's other devices, even after the holder restarts.
    #[serde(default)]
    #[specta(skip)]
    pub holder_only: bool,
    /// Signs a receipt for each held send it gets (#321): a held send to it
    /// closes only on that receipt.
    #[serde(default)]
    #[specta(skip)]
    pub receipts: bool,
    /// The Waft protocol level its profile gave; 0 for v0.10.0 and older.
    #[serde(default)]
    pub protocol: u16,
    /// The app version its profile gave; `None` for v0.10.0 and older.
    #[serde(default)]
    pub app_version: Option<String>,
    /// One of My devices: the Waftling recipe behind its photo.
    #[serde(default)]
    pub face: Option<String>,
    /// One of My devices whose face can be changed from here; not before it
    /// connected once with a version that has faces per device (ADR 0017).
    #[serde(default)]
    pub face_synced: bool,
    /// `photo` was picked on another of My devices, and this one doesn't wear
    /// it yet.
    #[serde(default)]
    pub face_waiting: bool,
    /// The photo its last profile said, by hash.
    #[serde(default)]
    #[specta(skip)]
    pub said_photo: Option<String>,
    /// The person this device belongs to: the same on each of their devices
    /// paired here (`my_devices::people`). Its own id when it stands alone.
    #[serde(default)]
    pub person: ContactId,
    /// The person's devices this one isn't paired with, as they shared them
    /// (`my_devices::person_devices`).
    #[serde(default)]
    pub others: Vec<SharedDevice>,
    /// The contacts a send to this one may go to, itself first
    /// (`my_devices::person_reach`).
    #[serde(default)]
    pub reach: Vec<ContactId>,
    /// "Hand to …" gives waiting sends to this one: the first of
    /// `my_devices::my_holders`. One contact at most.
    #[serde(default)]
    pub hand_to: bool,
}

/// Says on each contact what the core counts for it (`person`, `others`,
/// `reach`, `hand_to`), so no screen works it out again.
fn derive(list: &mut [Contact]) {
    let people = my_devices::people(list);
    let hand_to = my_devices::my_holders(list).first().map(|c| c.id.clone());
    let paired = |id: &ContactId| list.iter().any(|c| &c.id == id);
    let facts: Vec<_> = (list.iter())
        .map(|c| {
            let mut others = my_devices::person_devices(list, c);
            others.retain(|d| !paired(&d.id));
            (others, my_devices::person_reach(list, c))
        })
        .collect();
    for ((c, person), (others, reach)) in list.iter_mut().zip(people).zip(facts) {
        c.hand_to = hand_to.as_ref() == Some(&c.id);
        (c.person, c.others, c.reach) = (person, others, reach);
    }
}

/// What a holder or sender can take, by its protocol level or, for v0.10.0
/// and older (level 0), by the flags its profile set.
impl Contact {
    /// Keeps a copy unoffered beside a direct offer, and hears `HoldRelease`
    /// (ADR 0013). v0.10.0 holders that take sends right away do; v0.9 ones
    /// would offer it at once, prompting twice.
    pub(crate) fn supports_standby(&self) -> bool {
        self.protocol >= 1 || self.holds_now
    }

    /// Takes a holder's copy of a held send, and hears of it (#322).
    pub(crate) fn supports_holder_relay(&self) -> bool {
        self.protocol >= 1
    }

    /// Signs a receipt for each held send it gets (#321).
    pub(crate) fn supports_receipts(&self) -> bool {
        self.receipts
    }

    /// Marks a change a person made (ADR 0017): later than any before it,
    /// so two changes in one millisecond still order.
    pub(crate) fn touch(&mut self) {
        self.changed_ms = now_ms().max(self.changed_ms + 1);
    }

    /// A Person contact nobody has seen online yet.
    pub(crate) fn new(id: ContactId, name: &str, device_kind: DeviceKind) -> Self {
        let name = valid_name(name).unwrap_or_else(|_| "Device".into());
        Self {
            person: id.clone(),
            others: Vec::new(),
            reach: vec![id.clone()],
            hand_to: false,
            id,
            own_name: name.clone(),
            name,
            kind: ContactKind::Person,
            blocked: false,
            paired_at_ms: now_ms(),
            online: false,
            over_bluetooth: false,
            last_seen_ms: None,
            photo: None,
            device_kind,
            renamed: false,
            favorite: false,
            my_device_request: None,
            devices: Vec::new(),
            route: None,
            seals: false,
            holds: false,
            holds_for_contacts: false,
            holds_now: false,
            can_hold: false,
            accepted_drop_folders: Vec::new(),
            save_dir: None,
            push_id: None,
            changed_ms: 0,
            introduced: false,
            holder_only: false,
            receipts: false,
            protocol: 0,
            app_version: None,
            face: None,
            face_synced: false,
            face_waiting: false,
            said_photo: None,
        }
    }
}

struct PendingHello {
    conn: Connection,
    deferred: bool,
}

#[derive(Default)]
struct Links {
    active: HashMap<EndpointId, (Presence, bool)>,
    /// PeerDrop finishes outstanding offers when we drop a timed-out session.
    /// A new outgoing Hello would close it on the peer before they finish.
    draining: HashMap<EndpointId, Connection>,
    /// One outgoing Hello per peer, even across network changes. The peer
    /// may already be sending on that session before its reply reaches us.
    pending_hellos: HashMap<EndpointId, PendingHello>,
}

impl Links {
    fn draining(&self, peer: EndpointId) -> bool {
        self.draining
            .get(&peer)
            .is_some_and(|conn| conn.close_reason().is_none())
    }

    fn live(&self, peer: EndpointId) -> bool {
        self.active
            .get(&peer)
            .is_some_and(|(p, _)| p.conn().close_reason().is_none())
    }

    // A closed Hello can be waiting for its task to resume and clean up.
    fn pending_hello(&self, peer: EndpointId) -> Option<&Connection> {
        self.pending_hellos
            .get(&peer)
            .map(|hello| &hello.conn)
            .filter(|conn| conn.close_reason().is_none())
    }
}

pub(crate) struct Contacts {
    storage: Arc<dyn Storage>,
    events: EventBus,
    #[cfg(all(not(target_family = "wasm"), any(test, feature = "relay-server")))]
    pub(crate) relay_changed: tokio::sync::watch::Sender<()>,
    list: Mutex<Vec<Contact>>,
    /// The live presence link to each online contact, each with whether it
    /// is the one both sides keep (see `connected`).
    links: Mutex<Links>,
    /// Wakes presence to dial contacts now (start-up, network change).
    wake: Arc<Notify>,
    /// Wakes presence to redial a contact whose link just closed, keeping the
    /// others' backoff.
    redial: Arc<Notify>,
    redials: Mutex<Redials>,
}

impl Contacts {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        let mut list: Vec<Contact> = load_json(storage.as_ref(), KEY);
        // Presence is live state; nobody is online until the network says so.
        for contact in &mut list {
            contact.online = false;
            contact.over_bluetooth = false;
            contact.route = None;
        }
        derive(&mut list);
        Self {
            storage,
            events,
            #[cfg(all(not(target_family = "wasm"), any(test, feature = "relay-server")))]
            relay_changed: tokio::sync::watch::Sender::new(()),
            list: Mutex::new(list),
            links: Mutex::default(),
            wake: Arc::new(Notify::new()),
            redial: Arc::new(Notify::new()),
            redials: Mutex::default(),
        }
    }

    /// Dials every contact without a link now, whatever their backoff, and
    /// lets no dial already out on the old network add one.
    pub(crate) fn wake(&self) {
        lock(&self.redials).wake();
        self.wake.notify_one();
    }

    /// mDNS heard `peer` on the LAN: dials it now, rate-limited.
    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no mDNS in browsers")
    )]
    pub(crate) fn heard_nearby(&self, peer: EndpointId) {
        if lock(&self.redials).heard(peer, Instant::now()) {
            self.redial.notify_one();
        }
    }

    /// Whether presence waits before dialling `peer` again.
    #[cfg(test)]
    pub(crate) fn backed_off(&self, peer: EndpointId) -> bool {
        lock(&self.redials)
            .backoff
            .get(&peer)
            .is_some_and(|(_, next)| Instant::now() < *next)
    }

    pub(crate) fn list(&self) -> Vec<Contact> {
        lock(&self.list).clone()
    }

    pub(crate) fn get(&self, id: &ContactId) -> Option<Contact> {
        lock(&self.list).iter().find(|c| &c.id == id).cloned()
    }

    fn by_peer(&self, peer: EndpointId) -> Option<Contact> {
        self.get(&ContactId(peer.to_string()))
    }

    /// Checked on every incoming stream, so it clones nothing (a contact
    /// carries a photo of up to 256 KB).
    pub(crate) fn is_blocked(&self, peer: EndpointId) -> bool {
        let id = peer.to_string();
        lock(&self.list).iter().any(|c| c.blocked && c.id.0 == id)
    }

    /// The device keys of everyone who isn't blocked.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn peers(&self) -> Vec<EndpointId> {
        self.peers_that(|_| true)
    }

    /// The device keys of everyone `keep` names who isn't blocked.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn peers_that(&self, keep: impl Fn(&Contact) -> bool) -> Vec<EndpointId> {
        (lock(&self.list).iter())
            .filter(|c| !c.blocked && keep(c))
            .filter_map(|c| net::parse_id(&c.id.0).ok())
            .collect()
    }

    /// Bluetooth hears the contacts in `ids` and no others.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn set_over_bluetooth(&self, ids: &HashSet<String>) {
        // Asked every few seconds; a change copies every contact's photo.
        let right = |c: &Contact| c.over_bluetooth == ids.contains(&c.id.0);
        if lock(&self.list).iter().all(right) {
            return;
        }
        let _ = self.change(|list| {
            for c in list {
                c.over_bluetooth = ids.contains(&c.id.0);
            }
            Ok(())
        });
    }

    pub(crate) fn rename(&self, id: &ContactId, name: &str) -> Result<()> {
        let name = valid_name(name)?;
        self.update(id, |c| {
            c.name = name;
            c.renamed = true;
            c.touch();
        })
    }

    /// Drops the nickname: the contact is called by its own name again and
    /// follows its own renames.
    pub(crate) fn clear_nickname(&self, id: &ContactId) -> Result<()> {
        self.update(id, |c| {
            c.renamed = false;
            c.touch();
            if !c.own_name.is_empty() {
                c.name = c.own_name.clone();
            }
        })
    }

    pub(crate) fn set_save_dir(&self, id: &ContactId, dir: Option<String>) -> Result<()> {
        if dir.as_ref().is_some_and(|d| d.trim().is_empty()) {
            return Err(CoreError::invalid("save folder is empty"));
        }
        self.update(id, |c| c.save_dir = dir)
    }

    pub(crate) fn set_favorite(&self, id: &ContactId, favorite: bool) -> Result<()> {
        self.update(id, |c| c.favorite = favorite)
    }

    /// Blocks or unblocks. The caller drops live connections (see `Inner::drop_peer`).
    pub(crate) fn set_blocked(&self, id: &ContactId, blocked: bool) -> Result<()> {
        self.update(id, |c| {
            c.blocked = blocked;
            c.touch();
            if blocked {
                c.online = false;
                c.accepted_drop_folders.clear();
            }
        })
    }

    /// Takes `id` off the list. `unpair` runs first and under the list's lock:
    /// if it or the save fails, the contact stays listed, so no device is gone
    /// from the list but still let in.
    pub(crate) fn forget(
        &self,
        id: &ContactId,
        unpair: impl FnOnce(&Contact) -> Result<()>,
    ) -> Result<()> {
        self.change(|list| {
            let at = (list.iter().position(|c| &c.id == id))
                .ok_or_else(|| CoreError::not_found("contact"))?;
            unpair(&list[at])?;
            list.remove(at);
            Ok(())
        })
    }

    /// Puts a contact there for a test. Waft itself uses the calls below, which
    /// can't write back a copy that is out of date.
    #[cfg(test)]
    pub(crate) fn upsert(&self, contact: Contact) -> Result<()> {
        match self.merge(|_| (Vec::new(), vec![contact]))?.len() {
            0 => Err(too_many()),
            _ => Ok(()),
        }
    }

    /// Adds `contact` unless there is one already: both sides can call at once.
    pub(crate) fn add_new(&self, contact: Contact) -> Result<()> {
        self.change(|list| {
            if list.iter().any(|c| c.id == contact.id) {
                return Ok(());
            }
            if list.len() >= MAX_CONTACTS {
                return Err(CoreError::invalid("too many contacts"));
            }
            list.push(contact);
            Ok(())
        })
    }

    /// Forgets and saves the contacts that `plan` picks, in one write and one
    /// event; the ones it saved, in order. `plan` sees the list as it is, and no
    /// change comes in before its own is made, so don't call contacts from it.
    /// A new contact past [`MAX_CONTACTS`] is left out.
    pub(crate) fn merge(
        &self,
        plan: impl FnOnce(&[Contact]) -> (Vec<ContactId>, Vec<Contact>),
    ) -> Result<Vec<ContactId>> {
        let mut taken = Vec::new();
        self.change(|list| {
            let (forget, save) = plan(list);
            list.retain(|c| !forget.contains(&c.id));
            for contact in save {
                let id = contact.id.clone();
                let full = list.len() >= MAX_CONTACTS;
                match list.iter_mut().find(|c| c.id == contact.id) {
                    Some(existing) => *existing = contact,
                    None if full => continue,
                    None => list.push(contact),
                }
                taken.push(id);
            }
            Ok(())
        })?;
        Ok(taken)
    }

    /// Edits the contact `id`, or `new` if there is none, in one step: a change
    /// that comes in meanwhile, such as an ask to join My devices, isn't lost.
    pub(crate) fn update_or_add(
        &self,
        id: &ContactId,
        new: impl FnOnce() -> Contact,
        edit: impl FnOnce(&mut Contact),
    ) -> Result<()> {
        self.change(|list| {
            let at = match list.iter().position(|c| &c.id == id) {
                Some(at) => at,
                None if list.len() >= MAX_CONTACTS => return Err(too_many()),
                None => {
                    list.push(new());
                    list.len() - 1
                }
            };
            edit(&mut list[at]);
            Ok(())
        })
    }

    /// The live presence link to `peer`, if it is online.
    pub(crate) fn link(&self, peer: EndpointId) -> Option<Connection> {
        self.presence(peer).map(|p| p.conn().clone())
    }

    pub(crate) fn presence(&self, peer: EndpointId) -> Option<Presence> {
        lock(&self.links)
            .active
            .get(&peer)
            .map(|(p, _)| p)
            .filter(|p| p.conn().close_reason().is_none())
            .cloned()
    }

    /// Marks a contact online on `conn` and takes in its profile. When both
    /// devices dial at once there are two links; both sides keep the one the
    /// lower device id dialed (`preferred`) and close the other.
    fn connected(
        &self,
        peer: EndpointId,
        presence: Presence,
        profile: Profile,
        preferred: bool,
    ) -> Linked {
        if self.by_peer(peer).is_none_or(|c| c.blocked) {
            return Linked::Lost;
        }
        let linked = {
            let mut links = lock(&self.links);
            let conn = presence.conn();
            if conn.close_reason().is_some() {
                return Linked::Lost;
            }
            // The lower device's incoming Hello still wins a crossed dial.
            if !preferred
                && links
                    .pending_hello(peer)
                    .is_some_and(|pending| pending.stable_id() != conn.stable_id())
            {
                conn.close(0u32.into(), b"duplicate");
                return Linked::Lost;
            }
            let old = links.active.get(&peer).map(|(old, old_preferred)| OldLink {
                same: old.conn().stable_id() == conn.stable_id(),
                live: old.conn().close_reason().is_none(),
                duplicate: closed_as_duplicate(old.conn()),
                preferred: *old_preferred,
            });
            let linked = link_outcome(old, preferred);
            match linked {
                Linked::Same => {}
                Linked::Lost => conn.close(0u32.into(), b"duplicate"),
                Linked::Replaced | Linked::Online => {
                    if let Some((old, _)) = links.active.insert(peer, (presence, preferred))
                        && old.conn().close_reason().is_none()
                    {
                        old.conn().close(0u32.into(), b"duplicate");
                    }
                }
            }
            linked
        };
        // No `last_seen_ms` here: it shows only while offline, and leaving it
        // spares a disk write on every connect (see `change`).
        let _ = self.update(&ContactId(peer.to_string()), |c| {
            c.online = true;
            take_profile(c, profile);
        });
        linked
    }

    /// Marks a contact offline when its current link closes.
    fn disconnected(&self, peer: EndpointId, conn: &Connection) {
        {
            let mut links = lock(&self.links);
            match links.active.get(&peer) {
                Some((current, _)) if current.conn().stable_id() == conn.stable_id() => {
                    links.active.remove(&peer);
                }
                _ => return,
            }
        }
        let _ = self.update(&ContactId(peer.to_string()), |c| {
            c.online = false;
            c.route = None;
            c.last_seen_ms = Some(now_ms());
        });
        // A dropped link (a blip, the peer restarting) comes back now, not on the next tick.
        self.redial.notify_one();
    }

    /// As after many failed dials to `id`: the next is an hour away.
    #[cfg(test)]
    pub(crate) fn stop_looking_for(&self, id: &ContactId) {
        let next = Instant::now() + Duration::from_secs(3600);
        let peer = net::parse_id(&id.0).unwrap();
        lock(&self.redials).backoff.insert(peer, (9, next));
    }

    /// Someone is sending to `ids`: dials them now, not when the wait after
    /// their last failed dial ends (up to [`MAX_REDIAL`]).
    pub(crate) fn look_for(&self, ids: &[ContactId]) {
        let mut redials = lock(&self.redials);
        for peer in ids.iter().filter_map(|id| net::parse_id(&id.0).ok()) {
            redials.backoff.remove(&peer);
        }
        drop(redials);
        self.redial.notify_one();
    }

    /// Presence looks now for whoever isn't waiting out a failure.
    pub(crate) fn redial_now(&self) {
        self.redial.notify_one();
    }

    /// Give a crossed dial or failed greeting time to finish before
    /// waking presence for another attempt.
    fn redial_soon(&self) {
        let redial = self.redial.clone();
        n0_future::task::spawn(async move {
            sleep(CROSSED_REDIAL).await;
            redial.notify_one();
        });
    }

    /// Every live presence link, one per online contact.
    pub(crate) fn live_links(&self) -> Vec<Presence> {
        lock(&self.links)
            .active
            .values()
            .map(|(p, _)| p.clone())
            .filter(|p| p.conn().close_reason().is_none())
            .collect()
    }

    /// Closes the live connection to `peer` (block, forget).
    pub(crate) fn drop_link(&self, peer: EndpointId) {
        if let Some((presence, _)) = lock(&self.links).active.remove(&peer) {
            presence.conn().close(0u32.into(), b"blocked");
        }
    }

    pub(crate) fn update(&self, id: &ContactId, edit: impl FnOnce(&mut Contact)) -> Result<()> {
        self.change(|list| {
            let contact = list
                .iter_mut()
                .find(|c| &c.id == id)
                .ok_or_else(|| CoreError::not_found("contact"))?;
            edit(contact);
            Ok(())
        })
    }

    /// Applies `edit` to a copy, persists it, then swaps it in and announces it.
    /// A change only to presence (`online`, `over_bluetooth`, `route`) isn't
    /// written: `load` clears it anyway.
    fn change(&self, edit: impl FnOnce(&mut Vec<Contact>) -> Result<()>) -> Result<()> {
        let mut list = lock(&self.list);
        let mut next = list.clone();
        edit(&mut next)?;
        derive(&mut next);
        if next == *list {
            return Ok(());
        }
        if !same_on_disk(&list, &mut next) {
            save_json(self.storage.as_ref(), KEY, &next)?;
        }
        *list = next.clone();
        drop(list);
        #[cfg(all(not(target_family = "wasm"), any(test, feature = "relay-server")))]
        self.relay_changed.send_replace(());
        self.events.emit(CoreEvent::Contacts(next));
        Ok(())
    }
}

/// Whether `new` differs from `old` only in presence, and in who takes
/// hand-offs, which follows it: neither is saved.
fn same_on_disk(old: &[Contact], new: &mut [Contact]) -> bool {
    old.len() == new.len()
        && old.iter().zip(new.iter_mut()).all(|(o, n)| {
            let online = std::mem::replace(&mut n.online, o.online);
            let heard = std::mem::replace(&mut n.over_bluetooth, o.over_bluetooth);
            let route = std::mem::replace(&mut n.route, o.route);
            let hand_to = std::mem::replace(&mut n.hand_to, o.hand_to);
            let same = o == n;
            (n.online, n.over_bluetooth, n.route, n.hand_to) = (online, heard, route, hand_to);
            same
        })
}

/// Takes in what a contact's `profile` says of it.
fn take_profile(c: &mut Contact, profile: Profile) {
    c.said_photo = photo_hash(profile.photo.as_deref());
    // Back on an older version, it only wears what it says.
    c.face_synced &= profile.protocol >= FACES_PROTOCOL;
    if c.face_synced {
        // The faces say what it wears; its profile, whether it does yet.
        c.face_waiting = c.said_photo != photo_hash(c.photo.as_deref());
    } else {
        c.photo = profile.photo;
        c.face = None;
        c.face_waiting = false;
    }
    c.device_kind = profile.kind;
    c.seals = profile.seals;
    c.holds = profile.holds_mine;
    c.holds_for_contacts = profile.holds_contacts;
    c.holds_now = profile.holds_now;
    c.can_hold = profile.can_hold;
    c.push_id = profile.push;
    c.receipts = profile.receipts;
    c.protocol = profile.protocol;
    c.app_version = profile.app_version;
    if let Ok(name) = valid_name(&profile.name) {
        if !c.renamed {
            c.name = name.clone();
        }
        c.own_name = name;
    }
}

/// A contact's presence link: a PeerDrop v2 session where `x-waft-profile`
/// keeps it online and carries its profile.
#[derive(Clone)]
pub(crate) struct Presence(Connection, peerdrop::v2::Persistent);

#[cfg(test)]
tokio::task_local! {
    static HOLD_REPLY: ();
}

impl Presence {
    pub(crate) fn conn(&self) -> &Connection {
        &self.0
    }

    pub(crate) fn session(&self) -> &peerdrop::v2::Persistent {
        &self.1
    }

    /// Says `profile` on this link and returns the peer's answer: its
    /// profile, or `None` if it refused.
    async fn hello(&self, profile: &Profile) -> Result<Option<Profile>> {
        let body = crate::waft_profile::body(Some(profile));
        let answer = self.1.extension(crate::waft_profile::X_WAFT_PROFILE, body);
        let answer = answer.await.map_err(CoreError::network)?;
        #[cfg(test)]
        if HOLD_REPLY.try_with(|_| ()).is_ok() {
            std::future::pending::<()>().await;
        }
        Ok(answer.and_then(crate::waft_profile::profile))
    }
}

/// The link a contact had when a new one came.
#[derive(Clone, Copy)]
struct OldLink {
    /// It is the new one: a new Hello on the live link.
    same: bool,
    live: bool,
    /// The peer closed it as the losing one of a crossed dial.
    duplicate: bool,
    preferred: bool,
}

/// What a new link does to a contact's presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Linked {
    /// A new Hello on the live link (a changed name or photo): kept as is.
    Same,
    /// The new link loses to the live one and closes.
    Lost,
    /// It replaces a link of the same online stretch (a crossed dial, a
    /// reconnect from the same side): no greeting, the first one stands.
    Replaced,
    /// The contact came online: greet it.
    Online,
}

/// What a new link (`preferred` if the lower device id dialed it) does beside
/// `old`, the link kept so far.
fn link_outcome(old: Option<OldLink>, preferred: bool) -> Linked {
    match old {
        Some(old) if old.same => Linked::Same,
        // A newer link of the same kind (a reconnect from the same side)
        // replaces the old one; only the other side's simultaneous dial, not
        // preferred where the old one is, loses.
        Some(old) if old.live && preferred >= old.preferred => Linked::Replaced,
        Some(old) if old.live => Linked::Lost,
        // Lost to this very link on the peer's side: still the same stretch.
        Some(old) if old.duplicate => Linked::Replaced,
        _ => Linked::Online,
    }
}

fn too_many() -> CoreError {
    CoreError::invalid(format!(
        "Waft keeps at most {MAX_CONTACTS} contacts. Forget one to add another."
    ))
}

/// A name with something visible in it, after [`text::clean_name`].
fn valid_name(name: &str) -> Result<String> {
    let name = text::clean_name(name);
    if name.is_empty() {
        return Err(CoreError::invalid(format!(
            "a name needs 1 to {} visible characters",
            text::MAX_NAME_CHARS
        )));
    }
    Ok(name)
}

impl Inner {
    /// Adds or updates `peer` as a Contact paired now: unblocked, and named
    /// `name` (as its pairing said it) unless renamed here. Its profile, face
    /// and live link follow on the link presence opens, which tells my other
    /// devices about it.
    pub(crate) fn save_paired(
        self: &Arc<Self>,
        peer: EndpointId,
        name: &str,
        kind: DeviceKind,
    ) -> Result<ContactId> {
        let id = ContactId(peer.to_string());
        let holder_only = self.platform.headless();
        // A headless holder asks to join My devices before the link is kept,
        // so the greeting on whichever link wins carries the ask (#427).
        let asks = self.platform.headless_invite() == crate::HeadlessInvite::Owner;
        let new = || {
            let mut new = Contact::new(id.clone(), name, kind);
            new.holder_only = holder_only;
            new
        };
        // In one step: a device paired again over a live link can ask to join
        // My devices while this runs, and it asks only once (#892).
        self.contacts.update_or_add(&id, new, |contact| {
            contact.blocked = false;
            contact.introduced = false;
            contact.paired_at_ms = now_ms();
            contact.touch();
            if let Ok(name) = valid_name(name) {
                contact.own_name = name.clone();
                if !contact.renamed {
                    contact.name = name;
                }
            }
            if asks && contact.kind == ContactKind::Person && contact.my_device_request.is_none() {
                contact.my_device_request = Some(MyDeviceRequest::Sent);
            }
            // A sync that forgot the old contact may have unpaired it just now.
            self.import_paired_contact(contact);
        })?;
        // On both sides of the pairing: a Contact is no longer a stranger in Nearby.
        self.nearby.forget(&id.0);
        Ok(id)
    }

    /// Records that a known Contact was heard on an older protocol so the UI
    /// prompts the owner to update Waft on that device.
    pub(crate) fn mark_older_contact(&self, peer: EndpointId) {
        let id = ContactId(peer.to_string());
        if self.contacts.get(&id).is_some_and(|c| !c.blocked) {
            let _ = self.contacts.update(&id, |c| {
                if c.last_seen_ms.is_none() {
                    c.last_seen_ms = Some(now_ms());
                }
                if c.protocol >= PROTOCOL_VERSION {
                    c.protocol = PROTOCOL_VERSION - 1;
                }
            });
        }
    }

    /// Holds `presence` as `peer`'s presence link until it closes.
    fn keep_link(
        self: &Arc<Self>,
        peer: EndpointId,
        presence: Presence,
        profile: Profile,
        dialed: bool,
        sent: Option<Profile>,
    ) {
        let conn = presence.conn().clone();
        let lower_dialed = dialed == (self.node.endpoint.id().as_bytes() < peer.as_bytes());
        let before = (self.contacts.by_peer(peer)).map(|c| (c.holds, c.own_name));
        // Paired over PeerDrop, which tells only a name: its profile comes now.
        let unheard = (self.contacts.by_peer(peer)).is_some_and(|c| c.protocol == 0);
        let linked = self
            .contacts
            .connected(peer, presence.clone(), profile, lower_dialed);
        // After the profile, so my other devices get what it said (#438).
        if unheard && (self.contacts.by_peer(peer)).is_some_and(|c| c.protocol != 0) {
            self.sync_contact(&ContactId(peer.to_string()));
        }
        // My device switched holding on or off, or was renamed: contacts
        // choose holders from the list this device shares (decision 6), and
        // name it from there, so they must hear the change.
        if let Some(c) = self.contacts.by_peer(peer)
            && c.kind == ContactKind::MyDevice
            && self.group.is_member(&c.id.0)
            && before.is_some_and(|b| b != (c.holds, c.own_name))
        {
            self.share_with_contacts();
        }
        if matches!(linked, Linked::Same | Linked::Lost) {
            return;
        }
        if let Some(sent) = sent {
            self.resend_if_changed(presence, sent);
        }
        let inner = Arc::downgrade(self);
        // Once per online stretch: a crossed dial's second link would greet twice.
        if linked == Linked::Online
            && let Some(contact) = self.contacts.by_peer(peer)
        {
            self.greet_with_group(&contact);
        }
        let endpoint = self.node.endpoint.clone();
        let (watched, routed) = (conn.clone(), inner.clone());
        n0_future::task::spawn(async move {
            net::watch_route(&watched, &endpoint, |route| {
                let Some(inner) = routed.upgrade() else {
                    return;
                };
                // Only the link presence keeps speaks for the contact.
                if inner
                    .contacts
                    .link(peer)
                    .is_some_and(|l| l.stable_id() == watched.stable_id())
                {
                    let _ = inner
                        .contacts
                        .update(&ContactId(peer.to_string()), |c| c.route = Some(route));
                }
            })
            .await;
        });
        n0_future::task::spawn(async move {
            conn.closed().await;
            // Lost to a crossed dial: the link that won is on its way, so the
            // contact stays online until it comes or `RELINK_WAIT` ends.
            if closed_as_duplicate(&conn) {
                // Its redial may still count as out right now: once more soon.
                if let Some(inner) = inner.upgrade() {
                    inner.contacts.redial_soon();
                }
                sleep(RELINK_WAIT).await;
            }
            if let Some(inner) = inner.upgrade() {
                inner.contacts.disconnected(peer, &conn);
            }
        });
    }

    /// Who `peer` is, and the profile it is told in answer to `Hello` (`said`
    /// is its profile) or `Probe` (`None`): a Contact gets the full one, with
    /// the push ID and photo; a stranger the rest, only while this device is visible to
    /// everyone; a blocked contact nothing.
    fn answer_hello(
        self: &Arc<Self>,
        peer: EndpointId,
        said: Option<&Profile>,
    ) -> (Option<Contact>, Option<Profile>) {
        let contact = self
            .contacts
            .by_peer(peer)
            .or_else(|| self.introduced(peer, said?));
        let visible = self.settings.get().discoverability == Discoverability::Everyone;
        let answer = match &contact {
            Some(c) if !c.blocked => Some(self.contact_profile()),
            None if visible => Some(Profile {
                photo: None,
                ..self.profile()
            }),
            _ => None,
        };
        (contact, answer)
    }

    /// Answers `x-waft-profile` from `conn`'s peer: `Hello` (presence for
    /// contacts) or `Probe` (a Nearby look-up, carrying no profile). `session`
    /// is the one it came on, where this device accepted it.
    pub(crate) fn on_waft_profile(
        self: &Arc<Self>,
        conn: &Connection,
        session: Option<peerdrop::v2::Persistent>,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Option<serde_json::Map<String, serde_json::Value>> {
        let peer = conn.remote_id();
        // Only the session opened for this handover can carry its offer.
        // An ordinary probe from the same device can race the Wi-Fi join.
        #[cfg(not(target_family = "wasm"))]
        if let Some(id) = body.get("peerLink") {
            return self
                .peer_links
                .arrived(conn, session?, id.as_str()?)
                .then(serde_json::Map::new);
        }
        let said = crate::waft_profile::profile(body);
        let (contact, sent) = self.answer_hello(peer, said.as_ref());
        let sent = sent?;
        match (contact, said) {
            (Some(_), Some(profile)) => {
                // A new profile on a link kept already, or a new link.
                let kept = (self.contacts.presence(peer))
                    .filter(|p| p.conn().stable_id() == conn.stable_id());
                let presence = kept.or_else(|| Some(Presence(conn.clone(), session?)));
                if let Some(presence) = presence {
                    self.keep_link(peer, presence, profile, false, Some(sent.clone()));
                }
            }
            #[cfg(not(target_family = "wasm"))]
            (None, None) => self.look_back(heard_from(conn)),
            _ => {}
        }
        Some(crate::waft_profile::body(Some(&sent)))
    }

    /// A stranger at `back` asked who this device is, so it heard this one on
    /// the network and is nearby too: look it up in turn. Some networks pass
    /// multicast one way only (a PC's never reached a phone), and pairing from
    /// Nearby needs each device to list the other.
    // shortcut: a device listed this way leaves Nearby only when mDNS expires
    // it or the app restarts; track last-seen if that shows.
    #[cfg(not(target_family = "wasm"))]
    fn look_back(self: &Arc<Self>, back: iroh::EndpointAddr) {
        let id = back.id.to_string();
        if self.nearby.waft_addr(back.id).is_some() || !self.nearby.start_lookup(&id) {
            return;
        }
        let inner = self.clone();
        n0_future::task::spawn(async move {
            inner.clone().look_up(back).await;
            inner.nearby.end_lookup(&id);
        });
    }

    /// Tells every contact online now this device's new name or photo; the
    /// others get it when they next connect.
    pub(crate) fn announce_to_contacts(self: &Arc<Self>) {
        let links = self.contacts.live_links();
        log::debug!("telling {} online contacts the new profile", links.len());
        for presence in links {
            self.tell_profile(presence, None);
        }
    }

    /// A setting changed after our profile went out on `presence` but before
    /// the link was kept, so `announce_to_contacts` couldn't see it: say it again.
    fn resend_if_changed(self: &Arc<Self>, presence: Presence, sent: Profile) {
        self.tell_profile(presence, Some(sent));
    }

    /// Sends this device's profile on `presence` (unless it is still `sent`),
    /// then again while it changed meanwhile: two quick changes go as two
    /// Hellos that can arrive out of order, and the last one must be current.
    fn tell_profile(self: &Arc<Self>, presence: Presence, mut sent: Option<Profile>) {
        let inner = self.clone();
        n0_future::task::spawn(async move {
            // A few rounds settle any burst of changes; a later change starts its own.
            for _ in 0..3 {
                let now = inner.contact_profile();
                if sent.as_ref() == Some(&now) {
                    return;
                }
                if let Err(e) = presence.hello(&now).await {
                    log::debug!("a contact missed the new profile: {e}");
                    return;
                }
                sent = Some(now);
            }
        });
    }

    async fn run_dial(self: &Arc<Self>, peer: EndpointId, generation: u64, started: Instant) {
        let result = self.dial(peer).await;
        let retry = lock(&self.contacts.redials).finish(peer, generation, result, started);
        if retry && !lock(&self.contacts.links).draining(peer) {
            self.contacts.redial_soon();
        }
    }

    /// One deadline covers connecting, opening the PeerDrop session, opening
    /// and writing the Hello stream, and waiting for the peer's reply.
    async fn dial(self: &Arc<Self>, peer: EndpointId) -> Result<(), DialFailure> {
        let mut deadline = std::pin::pin!(sleep(DIAL_TIMEOUT));
        let opened = tokio::select! {
            biased;
            () = &mut deadline => return Err(DialFailure::Retry),
            opened = self.waft_session(peer.into(), true) => opened,
        };
        let (conn, session) = match opened {
            Ok(Some(pair)) => pair,
            Err(e) if is_older_waft(&e) => {
                self.mark_older_contact(peer);
                return Err(DialFailure::Failed);
            }
            _ => return Err(DialFailure::Failed),
        };

        // Blocked or forgotten since the dial began: it hears nothing of this device.
        let known = (self.contacts.by_peer(peer))
            .map_or_else(|| self.holders_to_meet().contains(&peer), |c| !c.blocked);
        if !known {
            conn.close(0u32.into(), b"blocked");
            return Err(DialFailure::Failed);
        }

        // A transfer may already use the link that got through first.
        {
            let mut links = lock(&self.contacts.links);
            if links.live(peer) || links.draining(peer) {
                return Ok(());
            }
            if let Some(hello) = links.pending_hellos.get_mut(&peer)
                && hello.conn.close_reason().is_none()
            {
                hello.deferred = true;
                return Ok(());
            }
            links.pending_hellos.insert(
                peer,
                PendingHello {
                    conn: conn.clone(),
                    deferred: false,
                },
            );
        }

        let presence = Presence(conn.clone(), session);
        let sent = self.contact_profile();
        // The peer can already be sending on this session when we wake.
        // Take a ready reply even if the deadline has passed too.
        let reply = tokio::select! {
            biased;
            reply = presence.hello(&sent) => Some(reply),
            () = &mut deadline => None,
        };
        let timed_out = reply.is_none();
        let duplicate = closed_as_duplicate(&conn);
        if !duplicate && let Some(Ok(Some(profile))) = reply {
            // A contact from here on, as when it calls; not one forgotten
            // while this greeting was on its way.
            if self.holders_to_meet().contains(&peer) {
                self.introduced(peer, &profile);
            }
            self.keep_link(peer, presence, profile, true, Some(sent));
        }

        let mut links = lock(&self.contacts.links);
        // A redial may already have taken this closed greeting's place.
        let Some(hello) = links
            .pending_hellos
            .get(&peer)
            .filter(|hello| hello.conn.stable_id() == conn.stable_id())
        else {
            return Ok(());
        };
        let retry = timed_out || hello.deferred;
        links.pending_hellos.remove(&peer);
        if links.live(peer) {
            return Ok(());
        }
        if timed_out && conn.close_reason().is_none() {
            links.draining.insert(peer, conn.clone());
            self.redial_after_close(peer, conn);
        }
        // The peer hadn't seen the old link close. Don't count a duplicate
        // as a failed dial or make it wait out a backoff (#423).
        if duplicate {
            self.contacts.redial_soon();
            return Ok(());
        }
        Err(if retry {
            DialFailure::Retry
        } else {
            DialFailure::Failed
        })
    }

    pub(crate) fn holders_to_meet(&self) -> Vec<EndpointId> {
        holders_to_meet(
            &self.contacts.list(),
            &self.node.device_id(),
            &self.synced.removed(),
        )
    }

    /// Dropping the session lets PeerDrop finish its transfers. A reverse
    /// dial can still get through while we wait for the last one.
    fn redial_after_close(self: &Arc<Self>, peer: EndpointId, conn: Connection) {
        let inner = Arc::downgrade(self);
        n0_future::task::spawn(async move {
            conn.closed().await;
            let Some(inner) = inner.upgrade() else { return };
            let mut links = lock(&inner.contacts.links);
            if links
                .draining
                .get(&peer)
                .is_some_and(|old| old.stable_id() == conn.stable_id())
            {
                links.draining.remove(&peer);
                inner.contacts.redial_soon();
            }
        });
    }

    /// A PeerDrop v2 session with `addr` on which both sides list
    /// `x-waft-profile`. `None`: `addr` takes none, so it is no Waft device
    /// of this version. `named`: this side's `hello` names this device, as
    /// for a Contact; a Nearby look-up doesn't, as `Probe` didn't.
    pub(crate) async fn waft_session(
        self: &Arc<Self>,
        addr: iroh::EndpointAddr,
        named: bool,
    ) -> Result<Option<(Connection, peerdrop::v2::Persistent)>> {
        self.peer_session(addr, named, Some(crate::waft_profile::X_WAFT_PROFILE))
            .await
    }

    /// An open experiment such as x-hold does not require a Waft profile.
    pub(crate) async fn peer_session(
        self: &Arc<Self>,
        addr: iroh::EndpointAddr,
        named: bool,
        required: Option<&str>,
    ) -> Result<Option<(Connection, peerdrop::v2::Persistent)>> {
        use peerdrop::v2;
        let options =
            iroh::endpoint::ConnectOptions::new().with_transport_config(net::peerdrop_transport());
        let connecting = async {
            let endpoint = &self.node.endpoint;
            let connecting = endpoint
                .connect_with_opts(addr, v2::ALPN, options)
                .await
                .map_err(|_| CoreError::network("offline"))?;
            connecting.await.map_err(|err| {
                if net::is_alpn_mismatch(&err) {
                    CoreError::invalid(OLDER_WAFT)
                } else {
                    CoreError::network("offline")
                }
            })
        };
        let conn = timeout(DIAL_TIMEOUT, connecting)
            .await
            .map_err(|_| CoreError::network("offline"))??;
        let us = named.then(|| crate::transfer::peerdrop_profile(self));
        let me = self.node.device_id();
        let experiments = crate::transfer::WAFT_EXPERIMENTS;
        let opened = v2::Session::open_with(conn.clone(), me, us.as_ref(), &experiments);
        let session = opened.await.map_err(CoreError::network)?;
        if required.is_some_and(|kind| !session.negotiated().has(kind)) {
            session.close();
            return Ok(None);
        }
        let host = crate::transfer::peerdrop_host(self.clone(), conn.clone());
        let session = session.keep(host).map_err(CoreError::network)?;
        Ok(Some((conn, session)))
    }

    /// Blocking or forgetting: cut every live connection and cancel transfers.
    pub(crate) fn drop_peer(&self, id: &ContactId) {
        let Ok(peer) = net::parse_id(&id.0) else {
            return;
        };
        self.contacts.drop_link(peer);
        self.transfers.cancel_with(peer);
        self.outbox.forget_unsure(id);
        self.outbox.forget_holder(id);
        #[cfg(not(target_family = "wasm"))]
        {
            self.nearby.forget(&id.0);
            // A new hint, or they would go on recognising this device by it.
            self.show_over_bluetooth();
        }
    }
}

/// Where `conn`'s peer is, to dial it back: it may be in no address lookup.
#[cfg(not(target_family = "wasm"))]
fn heard_from(conn: &Connection) -> iroh::EndpointAddr {
    let paths = conn.paths();
    iroh::EndpointAddr::from_parts(
        conn.remote_id(),
        paths.iter().map(|p| p.remote_addr().clone()),
    )
}

/// How long this device's addresses must hold still before a change counts:
/// a switch drops one interface and brings up another within moments.
#[cfg(not(target_family = "wasm"))]
const ADDRESSES_SETTLE: Duration = Duration::from_millis(500);

/// Wakes presence when this device's own IP addresses change (another Wi-Fi,
/// a cable, a VPN). iroh notices that by itself on desktop, but contacts that
/// failed on the old network would wait out their backoff. Phones also call
/// [`crate::Core::network_changed`]; waking twice costs nothing.
#[cfg(not(target_family = "wasm"))]
pub(crate) async fn run_address_watch(inner: Weak<Inner>) {
    use n0_future::StreamExt;
    let Some(mut addrs) = inner
        .upgrade()
        .map(|i| iroh::Watcher::stream(i.node.endpoint.watch_addr()))
    else {
        return;
    };
    let (mut last, mut last_lan) = (None, None);
    while addrs.next().await.is_some() {
        sleep(ADDRESSES_SETTLE).await;
        let Some(this) = inner.upgrade() else { return };
        if this.node.endpoint.is_closed() {
            return;
        }
        let mut now = net::own_ips(&this.node.endpoint);
        now.sort_unstable();
        now.dedup();
        // mDNS joins the networks there are when it starts. A public address
        // iroh learns later is not one.
        // shortcut: a network with public addresses only isn't noticed; list
        // the interfaces themselves if one matters.
        let lan: Vec<_> = (now.iter().copied())
            .filter(|ip| ip.is_ipv4() && net::is_local(*ip))
            .collect();
        if last_lan
            .replace(lan.clone())
            .is_some_and(|before| before != lan)
        {
            this.node.mdns.refresh(&this.node.endpoint);
            // Starts PeerDrop's afresh, and forgets who was near on the old network.
            loop {
                let value = this.settings.get().discoverability;
                if let Err(e) = this.apply_discoverability(value) {
                    log::warn!("Nearby didn't start again on the new network: {e}");
                }
                // Hidden meanwhile: that wins.
                if this.settings.get().discoverability == value {
                    break;
                }
            }
            this.localsend.announce_now();
        }
        if last
            .replace(now.clone())
            .is_some_and(|before| before != now)
        {
            log::debug!("this device's addresses changed: dialling contacts now");
            this.contacts.wake();
        }
    }
}

/// The devices that hold for a contact and that this one hasn't met. A holder
/// waits up to `MAX_REDIAL` before it looks for someone who was away, so a
/// device coming back calls it instead (#682). Not `me`, nor one `removed` here.
fn holders_to_meet(contacts: &[Contact], me: &str, removed: &[(String, u64)]) -> Vec<EndpointId> {
    let mut meet = Vec::new();
    let vouching =
        (contacts.iter()).filter(|c| c.kind == ContactKind::Person && !c.blocked && !c.introduced);
    for d in vouching.flat_map(|c| &c.devices).filter(|d| d.holds) {
        let Ok(peer) = net::parse_id(&d.id.0) else {
            continue;
        };
        // The usual spelling: a list saved before may hold the other one.
        let id = peer.to_string();
        let known = id == me
            || contacts.iter().any(|c| c.id.0 == id)
            || removed.iter().any(|(gone, _)| *gone == id);
        if !known && !meet.contains(&peer) {
            meet.push(peer);
        }
    }
    meet
}

/// Keeps a PeerDrop session to every contact that is reachable, so presence
/// and sends use a warm route.
pub(crate) async fn run_presence(inner: Weak<Inner>) {
    let Some((wake, redial)) = inner
        .upgrade()
        .map(|i| (i.contacts.wake.clone(), i.contacts.redial.clone()))
    else {
        return;
    };
    loop {
        {
            let Some(this) = inner.upgrade() else { return };
            if this.node.endpoint.is_closed() {
                return;
            }
            // Waits count from this tick, so the first retry rides the next one.
            let started = Instant::now();
            let contacts = this.contacts.list();
            let meet = this.holders_to_meet();
            let known =
                (contacts.iter()).filter_map(|c| Some((net::parse_id(&c.id.0).ok()?, c.blocked)));
            let peers: Vec<_> = known.chain(meet.into_iter().map(|p| (p, false))).collect();
            // One that is gone leaves its wait behind only until it ends, so a
            // contact can't cut waits short by changing its list back and forth.
            lock(&this.contacts.redials)
                .backoff
                .retain(|peer, (_, next)| *next > started || peers.iter().any(|(p, _)| p == peer));
            for (peer, blocked) in peers {
                if this.contacts.link(peer).is_some() {
                    lock(&this.contacts.redials).backoff.remove(&peer);
                    continue;
                }
                if blocked || lock(&this.contacts.links).draining(peer) {
                    continue;
                }
                let Some(generation) = lock(&this.contacts.redials).start(peer, Instant::now())
                else {
                    continue;
                };
                let this = this.clone();
                n0_future::task::spawn(async move {
                    this.run_dial(peer, generation, started).await;
                });
            }
        }
        tokio::select! {
            () = sleep(PRESENCE_EVERY) => {}
            // `Contacts::wake` already cleared the backoff.
            () = wake.notified() => {}
            () = redial.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;
    use crate::tests_network::Device;

    fn some_peer() -> EndpointId {
        iroh::SecretKey::generate().public()
    }

    #[test]
    fn only_an_unmet_holder_of_a_trusted_contact_is_called() {
        let [me, sara, desk, phone] = [(); 4].map(|()| some_peer().to_string());
        let shared = |id: &String, holds| SharedDevice {
            id: ContactId(id.clone()),
            name: "Desk".into(),
            device_kind: DeviceKind::Computer,
            holds,
            at_ms: 1,
        };
        let mut c = contact(&sara);
        c.devices = vec![
            shared(&desk, true),
            shared(&phone, false),
            shared(&me, true),
        ];
        let meet = |c: &Contact, removed: &[(String, u64)]| {
            holders_to_meet(std::slice::from_ref(c), &me, removed)
        };
        assert_eq!(meet(&c, &[]), [net::parse_id(&desk).unwrap()]);
        assert!(meet(&c, &[(desk.clone(), 1)]).is_empty(), "forgotten here");
        // The same id spelled the other way is still the same device.
        let mut other = c.clone();
        let bytes = *net::parse_id(&desk).unwrap().as_bytes();
        other.devices[0].id.0 = data_encoding::BASE32_NOPAD.encode(&bytes).to_lowercase();
        assert_ne!(other.devices[0].id.0, desk);
        assert_eq!(meet(&other, &[]), [net::parse_id(&desk).unwrap()]);
        assert!(meet(&other, &[(desk.clone(), 1)]).is_empty());
        assert!(holders_to_meet(&[other, contact(&desk)], &me, &[]).is_empty());
        let met = [c.clone(), contact(&desk)];
        assert!(holders_to_meet(&met, &me, &[]).is_empty());
        for edit in [
            |c: &mut Contact| c.blocked = true,
            |c: &mut Contact| c.introduced = true,
            |c: &mut Contact| c.kind = ContactKind::MyDevice,
        ] {
            let mut c = c.clone();
            edit(&mut c);
            assert!(meet(&c, &[]).is_empty());
        }
    }

    const OLD: OldLink = OldLink {
        same: false,
        live: true,
        duplicate: false,
        preferred: true,
    };

    /// A dial started while the contact was offline may get its session
    /// after the other side's Hello. A send can already be using that link.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_dial_keeps_the_link_already_in_use() {
        use crate::tests_network::pair;

        let mut a = Device::start("Alpha").await;
        let b = Device::start("Bravo").await;
        pair(&mut a, &b).await;
        let (left, right) = (&a.core.inner, &b.core.inner);
        let (lower, higher) =
            if left.node.endpoint.id().as_bytes() < right.node.endpoint.id().as_bytes() {
                (left, right)
            } else {
                (right, left)
            };
        let peer = higher.node.endpoint.id();
        let active = lower.contacts.link(peer).unwrap();
        lower.dial(peer).await.unwrap();
        assert_eq!(
            lower.contacts.link(peer).unwrap().stable_id(),
            active.stable_id()
        );
        assert!(active.close_reason().is_none());
        a.core.shutdown().await;
        b.core.shutdown().await;
    }

    /// Let the test start the first dial on each side. Only a network
    /// change lets the presence loop dial again.
    async fn manual_dials(limit_streams: bool) -> (Device, Device) {
        let mut a = Device::start("Alpha").await;
        let mut b = Device::start("Bravo").await;
        if a.core.inner.node.endpoint.id().as_bytes() > b.core.inner.node.endpoint.id().as_bytes() {
            std::mem::swap(&mut a, &mut b);
        }
        if limit_streams {
            // PeerDrop's control stream takes the only slot. Hello can't
            // open its extension stream, but a dial in reverse can.
            let hook: net::EndpointHook = Arc::new(|builder, _| {
                let config = iroh::endpoint::QuicTransportConfig::builder()
                    .max_concurrent_bidi_streams(1u32.into())
                    .build();
                builder.transport_config(config)
            });
            b.core.shutdown().await;
            b = net::ENDPOINT_HOOK.scope(hook, b.restart()).await;
        }
        for (side, other) in [(&a, &b), (&b, &a)] {
            let contacts = &side.core.inner.contacts;
            let peer = other.core.inner.node.endpoint.id();
            lock(&contacts.redials).start(peer, Instant::now()).unwrap();
            contacts.upsert(contact(&peer.to_string())).unwrap();
        }
        (a, b)
    }

    /// Stop polling just after the outgoing greeting claims its connection.
    async fn pause_at_hello(
        mut dial: std::pin::Pin<&mut impl Future>,
        lower: &Inner,
        peer: EndpointId,
    ) -> Connection {
        std::future::poll_fn(|cx| {
            assert!(dial.as_mut().poll(cx).is_pending());
            lock(&lower.contacts.links)
                .pending_hello(peer)
                .cloned()
                .map_or(std::task::Poll::Pending, std::task::Poll::Ready)
        })
        .await
    }

    #[tokio::test]
    async fn a_deferred_dial_reconnects_when_the_first_hello_closes() {
        let (a, b) = manual_dials(false).await;
        let (lower, higher) = (&a.core.inner, &b.core.inner);
        let peer = higher.node.endpoint.id();
        let generation = lock(&lower.contacts.redials).dialing[&peer];
        let mut first = std::pin::pin!(lower.run_dial(peer, generation, Instant::now()));
        let conn = pause_at_hello(first.as_mut(), lower, peer).await;

        // Let the normal presence loop finish its fresh dial while the
        // first task is paused. It must still own the live reservation.
        lower.contacts.wake();
        a.until(|_| !lock(&lower.contacts.redials).dialing.contains_key(&peer))
            .await;
        assert!(lower.contacts.link(peer).is_none());
        assert!(conn.close_reason().is_none());
        conn.close(0u32.into(), b"network changed");
        first.await;
        timeout(
            Duration::from_secs(5),
            a.until(|_| lower.contacts.link(peer).is_some()),
        )
        .await
        .expect("the deferred dial should run before the next presence tick");
        assert!(higher.contacts.link(lower.node.endpoint.id()).is_some());
        a.core.shutdown().await;
        b.core.shutdown().await;
    }

    #[tokio::test]
    async fn a_stalled_hello_releases_the_link_for_a_reverse_dial() {
        let (a, b) = manual_dials(true).await;
        let (lower, higher) = (&a.core.inner, &b.core.inner);
        let peer = higher.node.endpoint.id();
        let mut first = std::pin::pin!(lower.dial(peer));
        pause_at_hello(first.as_mut(), lower, peer).await;

        tokio::time::pause();
        tokio::time::advance(DIAL_TIMEOUT + Duration::from_millis(1)).await;
        tokio::time::resume();
        let result = timeout(Duration::from_secs(2), first)
            .await
            .expect("the whole greeting must have a deadline");
        assert_eq!(result, Err(DialFailure::Retry));
        assert!(
            !lock(&lower.contacts.links)
                .pending_hellos
                .contains_key(&peer)
        );
        higher.dial(lower.node.endpoint.id()).await.unwrap();
        assert!(lower.contacts.link(peer).is_some());
        assert!(higher.contacts.link(lower.node.endpoint.id()).is_some());
        a.core.shutdown().await;
        b.core.shutdown().await;
    }

    /// Stop polling a dial as soon as it reserves its Hello. The session
    /// can close while the task is still waiting to run again.
    #[tokio::test]
    async fn a_closed_hello_does_not_block_a_redial_or_lose_its_replacement() {
        use std::task::Poll;

        let (a, b) = manual_dials(false).await;
        let (lower, higher) = (&a.core.inner, &b.core.inner);
        let peer = higher.node.endpoint.id();
        let pending = || {
            lock(&lower.contacts.links)
                .pending_hellos
                .get(&peer)
                .map(|hello| hello.conn.clone())
        };
        let mut old = std::pin::pin!(lower.dial(peer));
        let closed = pause_at_hello(old.as_mut(), lower, peer).await;
        closed.close(0u32.into(), b"network changed");
        closed.closed().await;

        lower.contacts.wake();
        lock(&lower.contacts.redials)
            .start(peer, Instant::now())
            .unwrap();
        let mut fresh = std::pin::pin!(lower.dial(peer));
        let replacement = std::future::poll_fn(|cx| {
            if fresh.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            match pending() {
                Some(conn) if conn.stable_id() != closed.stable_id() => Poll::Ready(Some(conn)),
                _ => Poll::Pending,
            }
        })
        .await;

        // A crossing greeting arrives before the old task cleans up.
        let (conn, session) = lower
            .waft_session(peer.into(), true)
            .await
            .unwrap()
            .unwrap();
        lower.contacts.connected(
            peer,
            Presence(conn, session),
            higher.contact_profile(),
            false,
        );
        let _ = old.await;
        if let Some(replacement) = replacement {
            assert_eq!(pending().unwrap().stable_id(), replacement.stable_id());
            fresh.await.unwrap();
        }
        assert!(
            lower.contacts.link(peer).is_some(),
            "both fresh greetings lost"
        );
        assert!(pending().is_none());
        a.core.shutdown().await;
        b.core.shutdown().await;
    }

    #[tokio::test]
    async fn an_offer_survives_the_greeting_deadline() {
        offer_during_hello(Reply::Ready).await;
    }

    #[tokio::test]
    async fn an_offer_survives_a_late_greeting_reply() {
        offer_during_hello(Reply::Late).await;
    }

    /// A change of network can start a second dial before the first reply (#527).
    #[tokio::test]
    async fn a_second_dial_from_the_higher_device_keeps_an_offer_alive() {
        offer_during_hello(Reply::AfterRedial).await;
    }

    enum Reply {
        Ready,
        Late,
        AfterRedial,
    }

    async fn offer_during_hello(reply: Reply) {
        use crate::transfer::{Recipient, TransferOutcome};
        use std::task::Poll;

        let (mut sender, mut receiver) = manual_dials(false).await;
        let higher = receiver.core.inner.clone();
        let peer = sender.core.inner.node.endpoint.id();
        let me = higher.node.endpoint.id();

        // The sender can offer a file as soon as it gets the first Hello.
        // Hold the receiver at the reply until the offer arrives.
        let generation = lock(&higher.contacts.redials).dialing[&peer];
        let mut first = std::pin::pin!(higher.run_dial(peer, generation, Instant::now()));
        std::future::poll_fn(|cx| {
            if sender.core.inner.contacts.link(me).is_some() {
                return Poll::Ready(());
            }
            assert!(first.as_mut().poll(cx).is_pending());
            Poll::Pending
        })
        .await;
        let sent = sender
            .core
            .send(
                vec![sender.file("late.txt", b"late")],
                vec![Recipient::Contact { id: receiver.id() }],
            )
            .await
            .unwrap();
        let offer = receiver.offered().await;
        if !matches!(reply, Reply::AfterRedial) {
            tokio::time::pause();
            tokio::time::advance(DIAL_TIMEOUT + Duration::from_millis(1)).await;
            tokio::time::resume();
        }
        let redial = async {
            higher.contacts.wake();
            let generation = lock(&higher.contacts.redials)
                .start(peer, Instant::now())
                .unwrap();
            higher.run_dial(peer, generation, Instant::now()).await;
            assert!(higher.contacts.link(peer).is_none());
        };
        match reply {
            Reply::Ready => {
                first.as_mut().await;
                assert!(higher.contacts.link(peer).is_some());
            }
            Reply::Late => {
                HOLD_REPLY.scope((), first.as_mut()).await;
                redial.await;
            }
            Reply::AfterRedial => redial.await,
        }
        receiver.core.respond_to_offer(&offer.id, true).unwrap();
        if matches!(reply, Reply::AfterRedial) {
            first.await;
        }
        assert_eq!(
            receiver.finished(&offer.id).await,
            TransferOutcome::Completed
        );
        assert_eq!(
            sender.finished(&sent.transfer.unwrap()).await,
            TransferOutcome::Completed
        );
        receiver
            .until(|_| higher.contacts.link(peer).is_some())
            .await;
        sender.core.shutdown().await;
        receiver.core.shutdown().await;
    }

    /// Of two live links to one contact, both sides keep the one the lower
    /// device id dialed; a newer link of the same kind replaces the old one.
    #[test]
    fn a_crossed_dial_keeps_the_preferred_link() {
        let plain = OldLink {
            preferred: false,
            ..OLD
        };
        assert_eq!(link_outcome(Some(OLD), false), Linked::Lost, "crossed dial");
        assert_eq!(link_outcome(Some(OLD), true), Linked::Replaced, "reconnect");
        assert_eq!(
            link_outcome(Some(plain), true),
            Linked::Replaced,
            "preferred"
        );
        assert_eq!(
            link_outcome(Some(plain), false),
            Linked::Replaced,
            "reconnect"
        );
        let same = OldLink { same: true, ..OLD };
        assert_eq!(link_outcome(Some(same), true), Linked::Same);
    }

    /// Only a contact coming online is greeted: a link replacing one of the
    /// same online stretch, even one the peer already closed as the loser of
    /// a crossed dial, is not (#515).
    #[test]
    fn a_contact_is_greeted_once_per_online_stretch() {
        let greets = |old, preferred| link_outcome(old, preferred) == Linked::Online;
        assert!(greets(None, false));
        let ended = OldLink { live: false, ..OLD };
        assert!(
            greets(Some(ended), false),
            "a link that dropped: back online"
        );
        let lost = OldLink {
            live: false,
            duplicate: true,
            ..OLD
        };
        assert!(!greets(Some(lost), false));
        assert!(!greets(Some(OLD), true), "replaces a live link");
        assert!(!greets(Some(OLD), false), "loses to a live link");
    }

    #[test]
    fn a_stalled_dial_gets_one_prompt_retry_before_backoff() {
        let (mut r, peer, now) = (Redials::default(), some_peer(), Instant::now());
        let first = r.start(peer, now).unwrap();
        assert!(r.finish(peer, first, Err(DialFailure::Retry), now));
        let next = now + CROSSED_REDIAL;
        let second = r.start(peer, next).unwrap();
        assert!(!r.finish(peer, second, Err(DialFailure::Retry), next));
        assert!(r.start(peer, next + CROSSED_REDIAL).is_none());
    }

    /// A dial still out on the old network when it changes can't make the
    /// contact wait out a backoff, and doesn't hold up a fresh dial.
    #[test]
    fn a_dial_from_before_a_network_change_leaves_no_backoff() {
        let (mut r, peer, now) = (Redials::default(), some_peer(), Instant::now());
        let stale = r.start(peer, now).unwrap();
        assert_eq!(r.start(peer, now), None, "one dial at a time per network");
        r.wake();
        let fresh = r.start(peer, now).expect("the new network dials at once");
        r.finish(peer, stale, Err(DialFailure::Failed), now);
        assert!(
            !r.backoff.contains_key(&peer),
            "the stale failure is ignored"
        );
        assert_eq!(r.start(peer, now), None, "the fresh dial is still out");
        r.finish(peer, fresh, Err(DialFailure::Failed), now);
        assert!(r.start(peer, now).is_none(), "a fresh failure waits");
    }

    /// mDNS hearing a contact ends its wait, but at most every `HEARD_EVERY`,
    /// so one that keeps refusing is dialled no more often than that.
    #[test]
    fn mdns_cuts_a_wait_short_at_most_every_few_seconds() {
        let (mut r, peer, now) = (Redials::default(), some_peer(), Instant::now());
        let dial = r.start(peer, now).unwrap();
        r.finish(peer, dial, Err(DialFailure::Failed), now);
        assert!(r.start(peer, now).is_none());
        assert!(r.heard(peer, now));
        let dial = r.start(peer, now).expect("heard: dials now");
        r.finish(peer, dial, Err(DialFailure::Failed), now);
        let soon = now + HEARD_EVERY / 2;
        assert!(!r.heard(peer, soon), "heard again too soon");
        assert!(r.start(peer, soon).is_none(), "still waits");
        assert!(r.heard(peer, now + HEARD_EVERY));
    }

    #[test]
    fn unreachable_contacts_are_redialled_less_and_less_often() {
        let waits: Vec<u64> = (1..=8).map(|f| redial_after(f).as_secs()).collect();
        assert_eq!(waits, [30, 60, 120, 240, 480, 600, 600, 600]);
        assert_eq!(redial_after(u32::MAX), MAX_REDIAL);
    }

    fn contact(id: &str) -> Contact {
        Contact {
            id: ContactId(id.into()),
            name: format!("Device {id}"),
            kind: ContactKind::Person,
            blocked: false,
            paired_at_ms: 1,
            online: true,
            over_bluetooth: false,
            last_seen_ms: None,
            photo: None,
            device_kind: DeviceKind::default(),
            renamed: false,
            own_name: format!("Device {id}"),
            favorite: false,
            my_device_request: None,
            devices: Vec::new(),
            route: None,
            seals: false,
            holds: false,
            holds_for_contacts: false,
            holds_now: false,
            can_hold: false,
            accepted_drop_folders: Vec::new(),
            save_dir: None,
            push_id: None,
            changed_ms: 0,
            introduced: false,
            holder_only: false,
            receipts: false,
            protocol: 0,
            app_version: None,
            face: None,
            face_synced: false,
            face_waiting: false,
            said_photo: None,
            person: ContactId(id.into()),
            others: Vec::new(),
            reach: vec![ContactId(id.into())],
            hand_to: false,
        }
    }

    /// What the screens read of a person and of my holder, in place of
    /// working it out from the list.
    #[test]
    fn each_contact_says_its_person_its_reach_and_who_takes_hand_offs() {
        let shared = |id: &str, holds| SharedDevice {
            id: ContactId(id.into()),
            name: id.into(),
            device_kind: DeviceKind::default(),
            holds,
            at_ms: 1,
        };
        let mut phone = contact("phone");
        phone.devices = vec![shared("desk", true), shared("watch", false)];
        let mut desk = contact("desk");
        (desk.holds, desk.devices) = (true, vec![shared("phone", false)]);
        let mut mine = contact("mine");
        (mine.kind, mine.holds) = (ContactKind::MyDevice, true);
        let mut list = vec![phone, desk, mine, contact("other")];
        derive(&mut list);
        let ids = |ids: &[ContactId]| -> Vec<String> { ids.iter().map(|c| c.0.clone()).collect() };
        let people: Vec<ContactId> = list.iter().map(|c| c.person.clone()).collect();
        assert_eq!(ids(&people), ["desk", "desk", "mine", "other"]);
        // The desk only holds for them: a send to the phone reaches one device.
        assert_eq!(ids(&list[0].reach), ["phone"]);
        assert_eq!(ids(&list[1].reach), ["desk", "phone"]);
        // Only a device I'm not paired with is one of their others.
        let others: Vec<ContactId> = list[0].others.iter().map(|d| d.id.clone()).collect();
        assert_eq!(ids(&others), ["watch"]);
        assert_eq!(list[1].others, list[0].others);
        let hand_to: Vec<bool> = list.iter().map(|c| c.hand_to).collect();
        assert_eq!(hand_to, [false, false, true, false]);
    }

    #[test]
    fn a_new_contact_past_the_cap_is_refused_with_why() {
        let (c, _) = contacts();
        for i in 1..MAX_CONTACTS {
            c.upsert(contact(&i.to_string())).unwrap();
        }
        let err = c.upsert(contact("one too many")).unwrap_err();
        assert!(err.to_string().contains("at most 512 contacts"), "{err}");
        assert!(c.get(&ContactId("one too many".into())).is_none());
        // Changing one already kept still works at the cap.
        c.upsert(contact("a")).unwrap();
    }

    fn contacts() -> (Contacts, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        let c = Contacts::load(storage.clone(), EventBus::new());
        c.upsert(contact("a")).unwrap();
        (c, storage)
    }

    #[test]
    fn presence_changes_stay_off_disk_and_a_batch_is_one_write() {
        let (c, storage) = contacts();
        let a = ContactId("a".into());
        let saved = || storage.load(KEY).unwrap();
        let before = saved();
        let events = c.events.subscribe();
        c.update(&a, |c| {
            c.online = true;
            c.route = Some(crate::Route::Relay);
        })
        .unwrap();
        c.update(&a, |c| c.route = Some(crate::Route::Direct))
            .unwrap();
        assert_eq!(saved(), before, "presence isn't written");
        assert!(c.get(&a).unwrap().online, "but is kept and announced");
        assert_eq!(events.len(), 2);

        c.rename(&a, "Mum").unwrap();
        assert_ne!(saved(), before, "a real change still saves");

        let mut events = c.events.subscribe();
        let batch = vec![contact("b"), contact("c")];
        let taken = c.merge(|_| (Vec::new(), batch)).unwrap();
        assert_eq!(taken.len(), 2);
        assert_eq!(events.len(), 1, "one event for the batch");
        assert!(matches!(events.try_recv(), Ok(CoreEvent::Contacts(l)) if l.len() == 3));
    }

    #[test]
    fn a_contact_trusted_before_contacts_always_ask_still_loads() {
        let mut old = serde_json::to_value(contact("a")).unwrap();
        old["trusted"] = serde_json::Value::Bool(true);
        let loaded: Contact = serde_json::from_value(old).unwrap();
        assert_eq!(loaded, contact("a"));
    }

    #[test]
    fn a_contact_saved_before_save_folders_loads_without_one() {
        let mut old = serde_json::to_value(contact("a")).unwrap();
        old.as_object_mut().unwrap().remove("saveDir").unwrap();
        let loaded: Contact = serde_json::from_value(old).unwrap();
        assert_eq!(loaded.save_dir, None);
    }

    #[test]
    fn rename_trims_and_persists_offline() {
        let (c, storage) = contacts();
        c.rename(&ContactId("a".into()), "  Mum's phone ").unwrap();
        let reloaded = Contacts::load(storage, EventBus::new());
        let a = reloaded.get(&ContactId("a".into())).unwrap();
        assert_eq!(a.name, "Mum's phone");
        assert!(a.renamed);
        assert!(!a.online, "presence is not persisted");
    }

    #[test]
    fn clearing_a_nickname_goes_back_to_their_own_name() {
        let (c, storage) = contacts();
        let id = ContactId("a".into());
        c.rename(&id, "Mum").unwrap();
        c.clear_nickname(&id).unwrap();
        let a = Contacts::load(storage, EventBus::new()).get(&id).unwrap();
        assert_eq!(a.name, "Device a");
        assert!(!a.renamed, "their own renames apply again");
    }

    #[test]
    fn rename_rejects_blank_names_and_unknown_ids() {
        let (c, _) = contacts();
        assert!(c.rename(&ContactId("a".into()), "  ").is_err());
        assert!(matches!(
            c.rename(&ContactId("zz".into()), "x"),
            Err(CoreError::NotFound { .. })
        ));
    }

    #[test]
    fn blocking_takes_a_contact_offline() {
        let (c, _) = contacts();
        let id = ContactId("a".into());
        c.set_blocked(&id, true).unwrap();
        let a = c.get(&id).unwrap();
        assert!(a.blocked && !a.online);
    }

    #[test]
    fn favorite_persists() {
        let (c, storage) = contacts();
        let id = ContactId("a".into());
        c.set_favorite(&id, true).unwrap();
        let reloaded = Contacts::load(storage, EventBus::new());
        assert!(reloaded.get(&id).unwrap().favorite);
    }

    #[test]
    fn forget_removes_once() {
        let (c, _) = contacts();
        let id = ContactId("a".into());
        c.forget(&id, |_| Ok(())).unwrap();
        assert!(c.list().is_empty());
        assert!(c.forget(&id, |_| Ok(())).is_err());
    }
}
