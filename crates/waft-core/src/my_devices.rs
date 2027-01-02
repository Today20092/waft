//! My devices (ADR 0011): a confirmed group of one person's devices, kept in
//! step across every device in it, and shared with that person's contacts.
//!
//! The group is a list of entries, one per device that is or was in it. Each
//! entry carries when it last changed; merging two lists keeps the newer entry
//! for each device, so adds and removals reach every member in any order.
//! Contacts follow the list: a member is a `MyDevice` contact, a removed one a
//! `Person`. Nothing else may make a contact `MyDevice`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::contacts::{Contact, ContactId, ContactKind, Contacts};
use crate::error::{CoreError, Result};
use crate::held::HeldOutcome;
use crate::history::{now_ms, peer_ms};
use crate::platform::{Storage, load_json, lock, save_json};
use crate::{DeviceKind, Inner, net, text};

pub(crate) mod x_waft;
use x_waft::{Reply, Request};

const KEY: &str = "my_devices";
/// Set once this device has left a group: it still shares its (empty) list.
const LEFT: &str = "my_devices_left";
/// More devices than anyone owns; a longer list from a peer is cut here.
pub(crate) const MAX_DEVICES: usize = 64;

/// One device in a contact's My devices, as they shared it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SharedDevice {
    pub id: ContactId,
    pub name: String,
    pub device_kind: DeviceKind,
    /// The device keeps sends for its owner while their other devices are off.
    pub holds: bool,
    /// When the sharing device last heard from it, on the sharer's clock;
    /// the newest wins (see [`person_devices`]).
    #[serde(default)]
    #[specta(skip)]
    pub at_ms: u64,
}

/// A "This is my device" waiting for the other side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum MyDeviceRequest {
    /// Asked here; the other device has to confirm.
    Sent,
    /// The other device asked; confirm or decline here.
    Received,
}

/// One device in the group, or a tombstone for one removed from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: DeviceKind,
    pub member: bool,
    /// When `member` last changed, on the clock of the device that changed it.
    pub at_ms: u64,
}

/// Merges `theirs` into `mine`; true when `mine` changed. The newer entry wins;
/// at the same time a removal wins, so it sticks. If `me` was removed, the list
/// empties: this device has left the group.
// shortcut: device clocks decide which change is newer; a clock hours off can
// lose a change made at nearly the same time. Use version vectors if that shows.
pub(crate) fn merge(mine: &mut Vec<Entry>, theirs: Vec<Entry>, me: &str) -> bool {
    let before = mine.clone();
    for entry in theirs.into_iter().take(MAX_DEVICES) {
        let room = mine.len() < MAX_DEVICES;
        match mine.iter_mut().find(|e| e.id == entry.id) {
            Some(e) if (entry.at_ms, !entry.member) > (e.at_ms, !e.member) => *e = entry,
            Some(_) => {}
            None if room => mine.push(entry),
            None => {}
        }
    }
    // Removed: this device forgets the group, so nothing it later says about
    // the others can be taken for their removal too.
    if mine.iter().any(|e| e.id == me && !e.member) {
        mine.clear();
    }
    *mine != before
}

pub(crate) struct Group {
    storage: Arc<dyn Storage>,
    entries: Mutex<Vec<Entry>>,
    left: std::sync::atomic::AtomicBool,
    /// The latest `SharedDevices` [`Inner::send_to`] sent each device: a
    /// retry of an older list stops, so it can't replace a newer one.
    shared_sends: Mutex<HashMap<String, u64>>,
}

impl Group {
    /// Loads the group. On the first start with groups, a device marked
    /// `MyDevice` the old, one-sided way becomes a request this device sent:
    /// the other side confirms it, or both asked and it is confirmed at once.
    pub(crate) fn load(storage: Arc<dyn Storage>, contacts: &Contacts) -> Self {
        let entries = if matches!(storage.load(KEY), Ok(Some(_))) {
            load_json(storage.as_ref(), KEY)
        } else {
            for c in contacts.list() {
                if c.kind == ContactKind::MyDevice {
                    let _ = contacts.update(&c.id, |c| {
                        c.kind = ContactKind::Person;
                        c.my_device_request = Some(MyDeviceRequest::Sent);
                    });
                }
            }
            let _ = save_json(storage.as_ref(), KEY, &Vec::<Entry>::new());
            Vec::new()
        };
        let left = load_json::<bool>(storage.as_ref(), LEFT).into();
        Self {
            storage,
            entries: Mutex::new(entries),
            left,
            shared_sends: Mutex::default(),
        }
    }

    pub(crate) fn entries(&self) -> Vec<Entry> {
        lock(&self.entries).clone()
    }

    pub(crate) fn is_member(&self, id: &str) -> bool {
        lock(&self.entries).iter().any(|e| e.id == id && e.member)
    }

    /// In a group now or before: contacts hear its list, if only to clear
    /// what it shared before.
    fn shares(&self) -> bool {
        !lock(&self.entries).is_empty() || self.left.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn knows(&self, id: &str) -> bool {
        lock(&self.entries).iter().any(|e| e.id == id)
    }

    /// Merges and persists; the ids whose entry changed.
    fn merge(&self, theirs: Vec<Entry>, me: &str) -> Result<Vec<String>> {
        let mut entries = lock(&self.entries);
        let mut next = entries.clone();
        if !merge(&mut next, theirs, me) {
            return Ok(Vec::new());
        }
        if next.is_empty() {
            save_json(self.storage.as_ref(), LEFT, &true)?;
            self.left.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        save_json(self.storage.as_ref(), KEY, &next)?;
        // Changed or gone (a device that left forgets every entry).
        let gone = entries
            .iter()
            .filter(|e| !next.iter().any(|n| n.id == e.id));
        let changed = next
            .iter()
            .filter(|e| !entries.contains(e))
            .chain(gone)
            .map(|e| e.id.clone())
            .collect();
        *entries = next;
        Ok(changed)
    }

    fn set(&self, contact: &Contact, member: bool, me: &str) -> Result<Vec<String>> {
        // After the entry it replaces, even one stamped a little ahead.
        let last = lock(&self.entries)
            .iter()
            .find(|e| e.id == contact.id.0)
            .map_or(0, |e| e.at_ms.saturating_add(1));
        self.merge(
            vec![Entry {
                id: contact.id.0.clone(),
                name: contact.name.clone(),
                kind: contact.device_kind,
                member,
                at_ms: now_ms().max(last),
            }],
            me,
        )
    }
}

/// A peer's list, kept to valid device keys and clean names.
fn clean_shared(list: Vec<SharedDevice>, skip: &[&str]) -> Vec<SharedDevice> {
    list.into_iter()
        // An id has two spellings; every check here compares the usual one.
        .filter_map(|d| {
            let id = ContactId(net::parse_id(&d.id.0).ok()?.to_string());
            Some(SharedDevice { id, ..d })
        })
        .filter(|d| !skip.contains(&d.id.0.as_str()))
        .take(MAX_DEVICES)
        .map(|d| SharedDevice {
            name: clean_or_device(&d.name),
            // When the sharer last heard from it: never later than now.
            at_ms: d.at_ms.min(now_ms()),
            ..d
        })
        .collect()
}

fn clean_entries(list: Vec<Entry>) -> Vec<Entry> {
    list.into_iter()
        .filter(|e| net::parse_id(&e.id).is_ok())
        .map(|e| Entry {
            name: clean_or_device(&e.name),
            at_ms: peer_ms(e.at_ms),
            ..e
        })
        .collect()
}

fn clean_or_device(name: &str) -> String {
    let name = text::clean_name(name);
    if name.is_empty() {
        "Device".into()
    } else {
        name
    }
}

/// The waits between tries of a My devices request that missed.
pub(crate) const RETRY_WAITS: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::ZERO,
];

/// A contact's other devices, merged from what every device of theirs
/// shared: the one they share with may be off while another relays a
/// change. The newest per device wins, as in [`merge`].
///
/// Only both sides listing each other counts (#347): a contact that just
/// names `to`, or a device I'm paired with whose own list doesn't name
/// `to` back, is not theirs. A device I'm not paired with is taken on the
/// word of `to` or one of its confirmed devices.
pub(crate) fn person_devices(contacts: &[Contact], to: &Contact) -> Vec<SharedDevice> {
    if to.kind != ContactKind::Person {
        return Vec::new();
    }
    let lists = |c: &Contact, id: &ContactId| c.devices.iter().any(|d| &d.id == id);
    let in_group = |c: &Contact| c.id == to.id || (lists(to, &c.id) && lists(c, &to.id));
    let vouched = |id: &ContactId| match contacts.iter().find(|c| &c.id == id) {
        Some(c) if c.kind == ContactKind::Person => lists(c, &to.id),
        _ => true,
    };
    let mut merged: Vec<SharedDevice> = Vec::new();
    for c in contacts {
        if c.kind != ContactKind::Person || !in_group(c) {
            continue;
        }
        for d in &c.devices {
            match merged.iter_mut().find(|m| m.id == d.id) {
                Some(m) if d.at_ms > m.at_ms => *m = d.clone(),
                Some(_) => {}
                None => merged.push(d.clone()),
            }
        }
    }
    merged.retain(|d| d.id != to.id && vouched(&d.id));
    merged
}

/// The person each of `contacts` is a device of, as the smallest id among
/// that person's devices paired here. Two contacts that each list the other
/// are one person (#347), and so are two with such a device between them,
/// while one of them hasn't heard of the other yet. A blocked contact, and
/// each of my own devices, stands alone.
pub(crate) fn people(contacts: &[Contact]) -> Vec<ContactId> {
    let lists = |c: &Contact, id: &ContactId| c.devices.iter().any(|d| &d.id == id);
    let person = |c: &Contact| c.kind == ContactKind::Person && !c.blocked;
    let one =
        |a: &Contact, b: &Contact| person(a) && person(b) && lists(a, &b.id) && lists(b, &a.id);
    let mut keys: Vec<ContactId> = contacts.iter().map(|c| c.id.clone()).collect();
    // The smallest id spreads until everyone joined agrees on it.
    loop {
        let mut changed = false;
        for (i, a) in contacts.iter().enumerate() {
            for (j, b) in contacts.iter().enumerate() {
                if keys[j].0 < keys[i].0 && one(a, b) {
                    keys[i] = keys[j].clone();
                    changed = true;
                }
            }
        }
        if !changed {
            return keys;
        }
    }
}

/// My own devices that hold sends and are online now, those on the same
/// network first: where "Hand to …" and "take sends right away" go.
pub(crate) fn my_holders(contacts: &[Contact]) -> Vec<&Contact> {
    let mut mine: Vec<&Contact> = (contacts.iter())
        .filter(|c| c.kind == ContactKind::MyDevice && c.holds && c.online && !c.blocked)
        .collect();
    mine.sort_by_key(|c| c.route != Some(crate::transfer::Route::Local));
    mine
}

/// The devices of `to`'s person that I'm paired with and haven't blocked,
/// `to` first (#129, #309). Just `to` for my own devices, which are
/// picked on purpose.
pub(crate) fn person_reach(contacts: &[Contact], to: &Contact) -> Vec<ContactId> {
    let mut reach = vec![to.id.clone()];
    if to.kind != ContactKind::Person {
        return reach;
    }
    let paired = |id: &ContactId| {
        (contacts.iter()).any(|c| &c.id == id && !c.blocked && c.kind == ContactKind::Person)
    };
    // A device that holds for its owner takes the send as a holder, not
    // in place of the one it names (ADR 0013).
    for d in person_devices(contacts, to) {
        if !d.holds && paired(&d.id) && !reach.contains(&d.id) {
            reach.push(d.id);
        }
    }
    reach
}

impl Inner {
    /// "This is my device", or confirming the other device's ask. Confirmed at
    /// once if the other device asked already; otherwise it waits for it.
    pub(crate) fn ask_my_device(self: &Arc<Self>, id: &ContactId) -> Result<()> {
        let contact = self.usable_contact(id)?;
        if contact.kind != ContactKind::MyDevice {
            if contact.my_device_request == Some(MyDeviceRequest::Received) {
                self.join(&contact)?;
            } else {
                self.contacts
                    .update(id, |c| c.my_device_request = Some(MyDeviceRequest::Sent))?;
            }
        }
        let inner = self.clone();
        let id = id.clone();
        n0_future::task::spawn(async move { inner.send_ask(&id).await });
        Ok(())
    }

    /// Takes a device out of My devices on every device in the group, or
    /// declines or withdraws a request.
    pub(crate) fn leave_my_device(self: &Arc<Self>, id: &ContactId) -> Result<()> {
        let contact = self
            .contacts
            .get(id)
            .ok_or_else(|| CoreError::not_found("contact"))?;
        if let Some(request) = contact.my_device_request {
            self.contacts.update(id, |c| c.my_device_request = None)?;
            if request == MyDeviceRequest::Received {
                self.send_to(id, Request::MyDeviceDecline);
            }
        }
        if self.group.is_member(&id.0) {
            let changed = self.group.set(&contact, false, &self.node.device_id())?;
            self.group_changed(changed);
        }
        Ok(())
    }

    /// Adds `contact` to the group here, then tells the group.
    fn join(self: &Arc<Self>, contact: &Contact) -> Result<()> {
        let changed = self.group.set(contact, true, &self.node.device_id())?;
        self.group_changed(changed);
        Ok(())
    }

    /// Makes contacts follow the group, then tells every member, every device
    /// whose entry `changed`, and every Person contact online.
    fn group_changed(self: &Arc<Self>, changed: Vec<String>) {
        if changed.is_empty() {
            return;
        }
        // A removal can arrive without the earlier join, leaving the contact unchanged.
        #[cfg(all(not(target_family = "wasm"), any(test, feature = "relay-server")))]
        self.contacts.relay_changed.send_replace(());
        let me = self.node.device_id();
        let mut added = false;
        for entry in self.group.entries().into_iter().filter(|e| e.id != me) {
            let id = ContactId(entry.id.clone());
            if !entry.member {
                continue;
            }
            let new = || {
                added = true;
                Contact::new(id.clone(), &entry.name, entry.kind)
            };
            let _ = self.contacts.update_or_add(&id, new, |c| {
                c.kind = ContactKind::MyDevice;
                c.holder_only = false;
                c.my_device_request = None;
                c.devices.clear();
            });
        }
        for c in self.contacts.list() {
            if c.kind == ContactKind::MyDevice && !self.group.is_member(&c.id.0) {
                let _ = self
                    .contacts
                    .update(&c.id, |c| c.kind = ContactKind::Person);
            }
        }
        // This device was removed: what it holds for the group goes.
        if self.group.entries().is_empty() {
            let removed = Some(HeldOutcome::Removed);
            self.held.end_soon(crate::held::Which::MyDevices, removed);
        }
        // A device removed from the group: what this device holds for it goes.
        for entry in self.group.entries() {
            if !entry.member && changed.contains(&entry.id) {
                let removed = Some(HeldOutcome::Removed);
                self.held
                    .end_soon(crate::held::Which::Device(&entry.id), removed);
                self.outbox.forget_holder(&ContactId(entry.id));
            }
        }
        if added {
            // A device met through the group: dial it now, not on the next tick.
            self.contacts.wake();
        }
        self.follow_faces();
        for entry in self.group.entries() {
            if entry.id != me && (entry.member || changed.contains(&entry.id)) {
                self.send_to(
                    &ContactId(entry.id.clone()),
                    Request::MyDevices(self.group.entries()),
                );
            }
            if entry.id != me && entry.member && changed.contains(&entry.id) {
                // New here, maybe on a live link: swap what we have now.
                self.greet_with_synced(&ContactId(entry.id));
            }
        }
        self.share_with_contacts();
    }

    /// The group as this device shares it with its contacts: itself first.
    fn shared_devices(&self) -> Vec<SharedDevice> {
        let me = SharedDevice {
            id: ContactId(self.node.device_id()),
            name: self.device_name(),
            device_kind: self.platform.device_kind(),
            holds: self.profile().holds_mine,
            at_ms: now_ms(),
        };
        let mine = self
            .contacts
            .list()
            .into_iter()
            .filter(|c| c.kind == ContactKind::MyDevice && self.group.is_member(&c.id.0))
            .map(|c| SharedDevice {
                id: c.id,
                name: if c.own_name.is_empty() {
                    c.name
                } else {
                    c.own_name
                },
                device_kind: c.device_kind,
                // What this device knows of it is as fresh as their last link.
                at_ms: if c.online {
                    now_ms()
                } else {
                    c.last_seen_ms.unwrap_or(0)
                },
                holds: c.holds,
            });
        std::iter::once(me).chain(mine).collect()
    }

    /// [`person_devices`] over my contacts now.
    pub(crate) fn person_devices(&self, to: &Contact) -> Vec<SharedDevice> {
        person_devices(&self.contacts.list(), to)
    }

    /// [`person_reach`] over my contacts now.
    pub(crate) fn person_reach(&self, to: &Contact) -> Vec<ContactId> {
        person_reach(&self.contacts.list(), to)
    }

    pub(crate) fn share_with_contacts(self: &Arc<Self>) {
        for c in self.contacts.list() {
            if c.kind == ContactKind::Person && !c.holder_only && c.online && !c.blocked {
                self.send_to(&c.id, Request::SharedDevices(self.shared_devices()));
            }
        }
    }

    /// What a contact that just came online needs to hear about the group.
    pub(crate) fn greet_with_group(self: &Arc<Self>, contact: &Contact) {
        if self.group.knows(&contact.id.0) {
            self.send_to(&contact.id, Request::MyDevices(self.group.entries()));
        }
        if self.group.is_member(&contact.id.0) {
            // Its version may be new here.
            self.follow_faces();
            self.greet_with_synced(&contact.id);
        }
        match (contact.kind, contact.my_device_request) {
            (ContactKind::Person, Some(MyDeviceRequest::Sent)) => {
                let inner = self.clone();
                let id = contact.id.clone();
                n0_future::task::spawn(async move { inner.send_ask(&id).await });
            }
            // A device never in a group has nothing to share: the receiver
            // drops the sender from the list, leaving it empty (#414). One
            // that left a group still sends, so contacts clear what it shared.
            (ContactKind::Person, _) if !contact.holder_only && self.group.shares() => {
                self.send_to(&contact.id, Request::SharedDevices(self.shared_devices()));
            }
            _ => {}
        }
    }

    /// Sends the ask; a confirmed answer joins the group here. Tried again
    /// a few times while unanswered: the link can close as a crossed dial, or
    /// reach the device before it has saved the pairing (#427).
    async fn send_ask(self: &Arc<Self>, id: &ContactId) {
        let mut confirmed = false;
        for wait in RETRY_WAITS {
            // Still asking, or joined here (a confirm) and the device must hear.
            let asking = |c: &Contact| {
                !c.blocked
                    && (c.kind == ContactKind::MyDevice
                        || c.my_device_request == Some(MyDeviceRequest::Sent))
            };
            if !self.contacts.get(id).is_some_and(|c| asking(&c)) {
                return;
            }
            if let Ok(Reply::MyDeviceAnswer { confirmed: answer }) =
                self.call_contact(id, &Request::MyDeviceAsk).await
            {
                confirmed = answer;
                break;
            }
            n0_future::time::sleep(wait).await;
        }
        if !confirmed {
            return;
        }
        if let Some(contact) = self.contacts.get(id)
            && !self.group.is_member(&id.0)
        {
            let _ = self.join(&contact);
        }
    }

    /// Asks an online contact over its PeerDrop presence link (ADR 0022).
    pub(crate) async fn call_contact(
        self: &Arc<Self>,
        id: &ContactId,
        request: &Request,
    ) -> Result<Reply> {
        let peer = net::parse_id(&id.0)?;
        let Some(presence) = self.contacts.presence(peer) else {
            return Err(CoreError::network("offline"));
        };
        let Some((kind, body)) = x_waft::message(request) else {
            return Ok(Reply::Unsupported);
        };
        if !presence.session().negotiated().has(kind) {
            return Ok(Reply::Unsupported);
        }
        x_waft::call(presence.session(), kind, body).await
    }

    /// Answers an `x-waft-…` message of My devices from `peer`; `None` refuses.
    pub(crate) fn on_x_waft(
        self: &Arc<Self>,
        peer: &str,
        kind: &str,
        body: serde_json::Map<String, serde_json::Value>,
        parts: &Mutex<x_waft::Parts>,
    ) -> Option<serde_json::Map<String, serde_json::Value>> {
        let contact = (self.contacts.get(&ContactId(peer.into()))).filter(|c| !c.blocked)?;
        if kind == x_waft::X_WAFT_PART {
            return lock(parts).add(&body).map(|()| serde_json::Map::new());
        }
        let body = lock(parts).body(body)?;
        x_waft::answer(&self.answer(&contact, x_waft::request(kind, body)?))
    }

    /// Sends in the background; an offline device hears on its next connect.
    /// A miss (a link closing as a crossed dial, or a device that hasn't saved
    /// the pairing yet) is sent again a few times (#395, #403). The others
    /// merge, but a shared list replaces the last: a newer one ends its retries.
    pub(crate) fn send_to(self: &Arc<Self>, id: &ContactId, request: Request) {
        let shared = matches!(request, Request::SharedDevices(_));
        let generation = {
            let mut sends = lock(&self.group.shared_sends);
            let generation = sends.entry(id.0.clone()).or_default();
            *generation += u64::from(shared);
            *generation
        };
        let inner = self.clone();
        let id = id.clone();
        n0_future::task::spawn(async move {
            for (tries, wait) in RETRY_WAITS.into_iter().enumerate() {
                let newer = || lock(&inner.group.shared_sends).get(&id.0) != Some(&generation);
                if tries > 0 && shared && newer() {
                    return;
                }
                match inner.call_contact(&id, &request).await {
                    Ok(Reply::Refused) => log::debug!("a device refused a My devices update"),
                    Ok(_) => return,
                    Err(e) => log::debug!("a device missed a My devices update: {e}"),
                }
                n0_future::time::sleep(wait).await;
            }
        });
    }

    fn answer(self: &Arc<Self>, contact: &Contact, request: Request) -> Reply {
        let id = &contact.id;
        match request {
            Request::MyDeviceAsk => {
                let confirmed = self.group.is_member(&id.0)
                    || (contact.my_device_request == Some(MyDeviceRequest::Sent)
                        && self.join(contact).is_ok());
                if !confirmed {
                    let _ = self.contacts.update(id, |c| {
                        c.my_device_request = Some(MyDeviceRequest::Received);
                    });
                }
                Reply::MyDeviceAnswer { confirmed }
            }
            Request::MyDeviceDecline => {
                let _ = self.contacts.update(id, |c| {
                    if c.my_device_request == Some(MyDeviceRequest::Sent) {
                        c.my_device_request = None;
                    }
                });
                Reply::Done
            }
            // Only a member may change the group; a device it removed hears it
            // here once, while it still counts the sender as a member.
            Request::MyDevices(entries) if self.group.is_member(&id.0) => {
                match self
                    .group
                    .merge(clean_entries(entries), &self.node.device_id())
                {
                    Ok(changed) => {
                        self.group_changed(changed);
                        Reply::Done
                    }
                    Err(_) => Reply::Refused,
                }
            }
            // Contacts, rules and faces (ADR 0017): only from a member.
            Request::Synced(synced) if self.group.is_member(&id.0) => {
                if self.on_synced(id, synced) {
                    Reply::Digested
                } else {
                    Reply::Done
                }
            }
            // ADR 0013: the tap on the other device is the consent, so only a member.
            Request::TurnOnHolding if self.group.is_member(&id.0) => {
                if !self.profile().can_hold {
                    return Reply::failed("it can't hold sends right now");
                }
                match self.settings.turn_on_holding(&contact.name) {
                    Ok(new) => {
                        if new {
                            self.announce_to_contacts();
                            self.share_with_contacts();
                        }
                        Reply::Done
                    }
                    Err(e) => Reply::failed(e.to_string()),
                }
            }
            Request::SharedDevices(list) if contact.kind == ContactKind::Person => {
                let me = self.node.device_id();
                let list = clean_shared(list, &[&id.0, &me]);
                let _ = self.contacts.update(id, |c| c.devices = list);
                // A holder among them may have something for this device.
                if !self.holders_to_meet().is_empty() {
                    self.contacts.redial_now();
                }
                Reply::Done
            }
            _ => Reply::Refused,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, member: bool, at_ms: u64) -> Entry {
        Entry {
            id: id.into(),
            name: id.into(),
            kind: DeviceKind::Computer,
            member,
            at_ms,
        }
    }

    #[test]
    fn the_newer_change_wins_and_a_tie_goes_to_removal() {
        let mut mine = vec![entry("a", true, 5), entry("b", true, 5)];
        let changed = merge(
            &mut mine,
            vec![
                entry("a", false, 4),
                entry("b", false, 5),
                entry("c", true, 1),
            ],
            "me",
        );
        assert!(changed);
        assert_eq!(
            mine,
            vec![
                entry("a", true, 5),
                entry("b", false, 5),
                entry("c", true, 1)
            ]
        );
        assert!(!merge(&mut mine.clone(), mine.clone(), "me"), "idempotent");
    }

    #[test]
    fn a_removed_device_forgets_the_group() {
        let mut mine = vec![entry("me", true, 1), entry("a", true, 2)];
        assert!(merge(&mut mine, vec![entry("me", false, 5)], "me"));
        assert!(mine.is_empty());
    }

    #[test]
    fn an_old_one_sided_label_becomes_an_ask_once() {
        use crate::event::EventBus;
        let storage: Arc<dyn Storage> = Arc::new(crate::platform::MemoryStorage::default());
        let contacts = Contacts::load(storage.clone(), EventBus::new());
        let id = ContactId("a".into());
        let mut old = Contact::new(id.clone(), "A", DeviceKind::Phone);
        old.kind = ContactKind::MyDevice;
        contacts.upsert(old).unwrap();

        Group::load(storage.clone(), &contacts);
        let a = contacts.get(&id).unwrap();
        assert_eq!(a.kind, ContactKind::Person);
        assert_eq!(a.my_device_request, Some(MyDeviceRequest::Sent));

        contacts
            .update(&id, |c| c.my_device_request = None)
            .unwrap();
        Group::load(storage, &contacts);
        assert_eq!(
            contacts.get(&id).unwrap().my_device_request,
            None,
            "only once"
        );
    }

    fn person(id: &str, lists: &[(&str, u64, bool)]) -> Contact {
        let mut c = Contact::new(ContactId(id.into()), id, DeviceKind::Phone);
        c.devices = (lists.iter())
            .map(|(d, at_ms, holds)| SharedDevice {
                id: ContactId((*d).into()),
                name: (*d).into(),
                device_kind: DeviceKind::Phone,
                holds: *holds,
                at_ms: *at_ms,
            })
            .collect();
        c
    }

    fn ids(devices: Vec<SharedDevice>) -> Vec<String> {
        devices.into_iter().map(|d| d.id.0).collect()
    }

    #[test]
    fn contacts_that_list_each_other_are_one_person() {
        let keys = |contacts: &[Contact]| -> Vec<String> {
            people(contacts).into_iter().map(|c| c.0).collect()
        };
        let phone = person("phone", &[("laptop", 1, false)]);
        let laptop = person("laptop", &[("phone", 1, false)]);
        let all = [phone.clone(), laptop.clone(), person("other", &[])];
        assert_eq!(keys(&all), ["laptop", "laptop", "other"]);

        // Mallory claims Sam's laptop; the laptop doesn't list her back.
        let mallory = person("mallory", &[("laptop", 1, false)]);
        let claimed = [mallory, person("laptop", &[])];
        assert_eq!(keys(&claimed), ["mallory", "laptop"]);

        // A new tablet: the phone lists it, the laptop hasn't heard yet.
        let tablet = person("tablet", &[("phone", 1, false)]);
        let both = person("phone", &[("laptop", 1, false), ("tablet", 1, false)]);
        let joining = [tablet, both, laptop.clone()];
        assert_eq!(keys(&joining), ["laptop", "laptop", "laptop"]);

        // A blocked device stands alone, and so does one of my own.
        let mut blocked = laptop.clone();
        blocked.blocked = true;
        assert_eq!(keys(&[phone.clone(), blocked]), ["phone", "laptop"]);
        let mut mine = laptop;
        mine.kind = ContactKind::MyDevice;
        assert_eq!(keys(&[phone, mine]), ["phone", "laptop"]);
    }

    #[test]
    fn my_holders_are_online_and_mine_one_on_this_network_first() {
        use crate::transfer::Route;
        let holder = |id: &str, route| {
            let mut c = person(id, &[]);
            (c.kind, c.holds, c.online) = (ContactKind::MyDevice, true, true);
            c.route = Some(route);
            c
        };
        let mut off = holder("off", Route::Local);
        off.online = false;
        let mut idle = holder("idle", Route::Local);
        idle.holds = false;
        let mut blocked = holder("blocked", Route::Local);
        blocked.blocked = true;
        let mut theirs = holder("theirs", Route::Local);
        theirs.kind = ContactKind::Person;
        let far = holder("far", Route::Relay);
        let near = holder("near", Route::Local);
        let contacts = [off, idle, blocked, theirs, far, near];
        let ids: Vec<&str> = (my_holders(&contacts).iter())
            .map(|c| c.id.0.as_str())
            .collect();
        assert_eq!(ids, ["near", "far"]);
    }

    #[test]
    fn a_persons_devices_count_only_when_both_list_each_other() {
        // Phone and laptop list each other; the tablet I'm not paired with
        // is taken on their word.
        let phone = person("phone", &[("laptop", 1, false), ("tablet", 1, false)]);
        let laptop = person("laptop", &[("phone", 1, false), ("tablet", 2, true)]);
        let contacts = [phone.clone(), laptop.clone()];
        let devices = person_devices(&contacts, &phone);
        assert_eq!(ids(devices.clone()), ["laptop", "tablet"]);
        assert!(devices[1].holds, "the newest word wins");

        // Mallory names the phone, but the phone doesn't name her back.
        let mallory = person("mallory", &[("phone", 9, false), ("evil", 9, false)]);
        let contacts = [phone.clone(), mallory.clone()];
        assert_eq!(ids(person_devices(&contacts, &phone)), ["laptop", "tablet"]);
        // Nor is the phone hers: it doesn't vouch for her.
        assert_eq!(ids(person_devices(&contacts, &mallory)), ["evil"]);

        // The phone names a contact I'm paired with that doesn't name it back.
        let stranger = person("laptop", &[]);
        let contacts = [phone.clone(), stranger];
        assert_eq!(ids(person_devices(&contacts, &phone)), ["tablet"]);
    }

    #[test]
    fn a_send_reaches_the_persons_paired_devices_but_not_its_holder() {
        let phone = person(
            "phone",
            &[
                ("laptop", 1, false),
                ("holder", 1, true),
                ("tablet", 1, false),
            ],
        );
        let laptop = person("laptop", &[("phone", 1, false)]);
        let holder = person("holder", &[("phone", 1, false)]);
        let contacts = vec![phone.clone(), laptop.clone(), holder];
        let reach = |contacts: &[Contact], to: &Contact| -> Vec<String> {
            person_reach(contacts, to)
                .into_iter()
                .map(|c| c.0)
                .collect()
        };
        // The tablet isn't paired here; the holder holds, it isn't reached.
        assert_eq!(reach(&contacts, &phone), ["phone", "laptop"]);
        assert_eq!(reach(&contacts, &laptop), ["laptop", "phone"]);

        // Sent to the holder itself: it counts.
        assert_eq!(reach(&contacts, &contacts[2]), ["holder", "phone"]);

        // A blocked device is not reached.
        let mut blocked = contacts.clone();
        blocked[1].blocked = true;
        assert_eq!(reach(&blocked, &phone), ["phone"]);

        // My own device is picked on purpose: just it.
        let mut mine = phone;
        mine.kind = ContactKind::MyDevice;
        assert_eq!(reach(&contacts, &mine), ["phone"]);
        assert!(person_devices(&contacts, &mine).is_empty());
    }

    /// A device can pair here while the group brings it in as well.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_contact_added_while_the_group_adds_it_keeps_its_changes() {
        let a = crate::tests_network::Device::start("Alpha").await;
        let inner = &a.core.inner;
        let id = ContactId(iroh::SecretKey::generate().public().to_string());
        let member = vec![entry(&id.0, true, 1)];
        let changed = inner.group.merge(member, &inner.node.device_id()).unwrap();
        std::thread::scope(|s| {
            let pairs = s.spawn(|| {
                for round in 0..3000 {
                    let new = Contact::new(id.clone(), "Bravo", DeviceKind::Phone);
                    inner.contacts.add_new(new).unwrap();
                    (inner.contacts)
                        .update(&id, |c| c.app_version = Some("1".into()))
                        .unwrap();
                    std::thread::yield_now();
                    let c = inner.contacts.get(&id).unwrap();
                    assert_eq!(c.app_version.as_deref(), Some("1"), "round {round}");
                    inner.contacts.forget(&id, |_| Ok(())).unwrap();
                }
            });
            while !pairs.is_finished() {
                inner.group_changed(changed.clone());
            }
        });
        inner.group_changed(changed);
        assert_eq!(inner.contacts.get(&id).unwrap().kind, ContactKind::MyDevice);
        a.core.shutdown().await;
    }
}
