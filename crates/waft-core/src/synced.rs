//! My devices keep their contacts, rules and photo in step (ADR 0017).
//!
//! Each Person contact is one entry carrying when a person last changed it;
//! a forgotten contact leaves a removal entry. Members swap a digest of their
//! entries on connect and then the entries the other lacks, and the changed
//! one after each change; merging keeps the newer entry, and a removal wins a
//! tie, as the group list does (ADR 0011).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::contacts::{Contact, ContactId, ContactKind};
use crate::history::{now_ms, peer_ms};
use crate::my_devices::SharedDevice;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::settings::SettingsPatch;
use crate::wire::{Profile, Reply, Request};
use crate::{DeviceKind, Inner, net, text};

const KEY: &str = "synced";
/// Removal entries kept; the oldest go first.
const MAX_REMOVED: usize = 1024;
/// Entries taken from one message; more than anyone keeps.
const MAX_ENTRIES: usize = 1024;
/// A full sync is split into messages under this, below the 384 KB limit.
const BATCH_BYTES: usize = 300 * 1024;

/// What one device tells the others in its group.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Synced {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<SyncedProfile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<Entry>,
    /// What the sender has, sent on connect in place of everything (#414).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<Digest>,
}

/// Each entry's version and the photo's, without the photos. A member that
/// reads it answers [`Reply::Digested`] and sends back only what is newer; an
/// older one answers `Done`, so it gets everything as before.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Digest {
    pub profile_ms: u64,
    /// Id, `at_ms` and `removed` of every entry.
    pub contacts: Vec<(String, u64, bool)>,
}

/// My photo and the Waftling recipe behind it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SyncedProfile {
    pub photo: Option<String>,
    pub face: Option<String>,
    pub at_ms: u64,
}

/// One Person contact, or a removal entry for a forgotten one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub id: String,
    pub at_ms: u64,
    #[serde(default)]
    pub removed: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub renamed: bool,
    #[serde(default)]
    pub blocked: bool,
    /// What the contact says of itself: used only to fill in a contact the
    /// receiver doesn't have yet. After that it comes from the contact.
    #[serde(default)]
    pub own_name: String,
    #[serde(default)]
    pub kind: DeviceKind,
    #[serde(default)]
    pub photo: Option<String>,
    #[serde(default)]
    pub devices: Vec<SharedDevice>,
    /// See [`Contact::introduced`]: it stays so on my other devices.
    #[serde(default)]
    pub introduced: bool,
    /// What its `Hello` said, so a device that hasn't met it yet can hold
    /// and wake sends for it (#438); its own `Hello` wins once it connects.
    #[serde(default)]
    pub seals: bool,
    #[serde(default)]
    pub receipts: bool,
    #[serde(default)]
    pub holds_for_contacts: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_id: Option<String>,
}

impl Entry {
    fn of(c: &Contact) -> Self {
        Self {
            id: c.id.0.clone(),
            // Contacts from before syncing count from when they were paired.
            at_ms: if c.changed_ms == 0 {
                c.paired_at_ms
            } else {
                c.changed_ms
            },
            removed: false,
            name: c.name.clone(),
            renamed: c.renamed,
            blocked: c.blocked,
            own_name: c.own_name.clone(),
            kind: c.device_kind,
            photo: c.photo.clone(),
            devices: c.devices.clone(),
            introduced: c.introduced,
            seals: c.seals,
            receipts: c.receipts,
            holds_for_contacts: c.holds_for_contacts,
            push_id: c.push_id.clone(),
        }
    }

    fn removal(id: &str, at_ms: u64) -> Self {
        Self {
            id: id.into(),
            at_ms,
            removed: true,
            name: String::new(),
            renamed: false,
            blocked: false,
            own_name: String::new(),
            kind: DeviceKind::default(),
            photo: None,
            devices: Vec::new(),
            introduced: false,
            seals: false,
            receipts: false,
            holds_for_contacts: false,
            push_id: None,
        }
    }

    /// Orders changes: the newer wins, and at the same time a removal.
    fn key(&self) -> (u64, bool) {
        (self.at_ms, self.removed)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// When my photo last changed here or on another of my devices; 0 never.
    profile_ms: u64,
    /// Forgotten contacts: id and when.
    removed: Vec<(String, u64)>,
}

pub(crate) struct SyncStore {
    storage: Arc<dyn Storage>,
    state: Mutex<State>,
    /// Held while merging, so two members' entries can't interleave.
    merging: Mutex<()>,
    /// Digests, and photos plus entries, this device was sent.
    #[cfg(test)]
    pub(crate) heard: Mutex<(usize, usize)>,
}

/// With this key stored, a test device acts as a member from before digests.
pub(crate) const BEFORE_DIGESTS: &str = "test-synced-before-digests";

impl SyncStore {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        let state = load_json(storage.as_ref(), KEY);
        Self {
            storage,
            state: Mutex::new(state),
            merging: Mutex::new(()),
            #[cfg(test)]
            heard: Mutex::new((0, 0)),
        }
    }

    fn before_digests(&self) -> bool {
        cfg!(test) && matches!(self.storage.load(BEFORE_DIGESTS), Ok(Some(_)))
    }

    fn edit(&self, f: impl FnOnce(&mut State)) {
        let mut state = lock(&self.state);
        let mut next = state.clone();
        f(&mut next);
        if next != *state && save_json(self.storage.as_ref(), KEY, &next).is_ok() {
            *state = next;
        }
    }

    pub(crate) fn removed_at(&self, id: &str) -> Option<u64> {
        lock(&self.state)
            .removed
            .iter()
            .find(|(r, _)| r == id)
            .map(|(_, at)| *at)
    }

    fn set_removed(&self, id: &str, at_ms: Option<u64>) {
        self.edit(|s| {
            s.removed.retain(|(r, _)| r != id);
            if let Some(at) = at_ms {
                s.removed.push((id.into(), at));
                s.removed.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
                s.removed.truncate(MAX_REMOVED);
            }
        });
    }

    fn profile_ms(&self) -> u64 {
        lock(&self.state).profile_ms
    }

    fn set_profile_ms(&self, at_ms: u64) {
        self.edit(|s| s.profile_ms = at_ms);
    }
}

/// Splits entries into messages that each fit under [`BATCH_BYTES`].
fn batches(entries: Vec<Entry>) -> Vec<Vec<Entry>> {
    let mut out: Vec<Vec<Entry>> = Vec::new();
    let mut size = 0;
    for e in entries {
        let len = serde_json::to_vec(&e).map_or(0, |b| b.len());
        if out.is_empty() || size + len > BATCH_BYTES {
            out.push(Vec::new());
            size = 0;
        }
        size += len;
        out.last_mut().expect("pushed above").push(e);
    }
    out
}

/// A peer's entry, kept to a valid key and clean words.
fn clean(e: Entry, me: &str) -> Option<Entry> {
    if net::parse_id(&e.id).is_err() || e.id == me {
        return None;
    }
    let name = text::clean_name(&e.name);
    let own_name = text::clean_name(&e.own_name);
    let devices = e
        .devices
        .into_iter()
        .filter(|d| net::parse_id(&d.id.0).is_ok() && d.id.0 != e.id && d.id.0 != me)
        .take(64)
        .map(|d| SharedDevice {
            name: text::clean_name(&d.name),
            at_ms: d.at_ms.min(now_ms()),
            ..d
        })
        .collect();
    Some(Entry {
        at_ms: peer_ms(e.at_ms),
        name,
        own_name,
        photo: e.photo.filter(|p| text::valid_photo(p)),
        devices,
        push_id: e.push_id.filter(|p| crate::wire::valid_push_id(p)),
        ..e
    })
}

impl Inner {
    /// The other members of My devices.
    fn members(&self) -> Vec<ContactId> {
        let me = self.node.device_id();
        self.group
            .entries()
            .into_iter()
            .filter(|e| e.member && e.id != me)
            .map(|e| ContactId(e.id))
            .collect()
    }

    /// Contacts that sync: Person contacts outside the group.
    fn synced_contact(&self, id: &ContactId) -> Option<Contact> {
        self.contacts
            .get(id)
            .filter(|c| c.kind == ContactKind::Person && !self.group.is_member(&id.0))
    }

    fn entry(&self, id: &ContactId) -> Option<Entry> {
        match self.synced_contact(id) {
            Some(c) => Some(Entry::of(&c)),
            None => self
                .synced
                .removed_at(&id.0)
                .map(|at| Entry::removal(&id.0, at)),
        }
    }

    fn send_synced(self: &Arc<Self>, to: &ContactId, synced: Synced) {
        self.send_to(to, Request::Synced(synced));
    }

    /// Tells my other devices that a person changed this contact here.
    pub(crate) fn sync_contact(self: &Arc<Self>, id: &ContactId) {
        let Some(entry) = self.entry(id) else {
            return;
        };
        for to in self.members() {
            let contacts = vec![entry.clone()];
            self.send_synced(
                &to,
                Synced {
                    contacts,
                    ..Synced::default()
                },
            );
        }
    }

    /// Forgets a contact here and leaves a removal entry for my other devices.
    /// `last_ms` is when the contact last changed, so the removal comes after.
    pub(crate) fn sync_forgotten(self: &Arc<Self>, id: &ContactId, last_ms: u64) {
        let at = now_ms().max(last_ms.saturating_add(1));
        self.synced.set_removed(&id.0, Some(at));
        self.sync_contact(id);
    }

    fn synced_profile(&self) -> Option<SyncedProfile> {
        let at_ms = self.synced.profile_ms();
        let settings = self.settings.get();
        (at_ms > 0).then_some(SyncedProfile {
            photo: settings.photo,
            face: settings.face,
            at_ms,
        })
    }

    /// My photo changed here: tell my other devices.
    pub(crate) fn sync_profile(self: &Arc<Self>) {
        self.synced
            .set_profile_ms(now_ms().max(self.synced.profile_ms() + 1));
        for to in self.members() {
            let profile = self.synced_profile();
            self.send_synced(
                &to,
                Synced {
                    profile,
                    ..Synced::default()
                },
            );
        }
    }

    /// Every entry: the Person contacts outside the group and the removals.
    fn all_entries(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = self
            .contacts
            .list()
            .iter()
            .filter(|c| c.kind == ContactKind::Person && !self.group.is_member(&c.id.0))
            .map(Entry::of)
            .collect();
        let removed = lock(&self.synced.state).removed.clone();
        entries.extend(removed.iter().map(|(id, at)| Entry::removal(id, *at)));
        entries
    }

    /// For a member that just connected: a digest of what I have. It sends
    /// back what is newer there, and I send what is newer here when its own
    /// digest comes; an older member gets everything.
    pub(crate) fn greet_with_synced(self: &Arc<Self>, to: &ContactId) {
        if self.synced.before_digests() {
            return self.send_newer(to, None);
        }
        let digest = Digest {
            profile_ms: self.synced.profile_ms(),
            contacts: (self.all_entries().into_iter())
                .map(|e| (e.id, e.at_ms, e.removed))
                .collect(),
        };
        let request = Request::Synced(Synced {
            digest: Some(digest),
            ..Synced::default()
        });
        let (inner, to) = (self.clone(), to.clone());
        n0_future::task::spawn(async move {
            match inner.call_contact(&to, &request).await {
                Ok(Reply::Digested) => {}
                Ok(Reply::Done) => inner.send_newer(&to, None),
                Ok(_) => {}
                Err(e) => log::debug!("a device missed a My devices digest: {e}"),
            }
        });
    }

    /// Sends `to` my photo and the entries newer than in `theirs`; without a
    /// digest, everything.
    fn send_newer(self: &Arc<Self>, to: &ContactId, theirs: Option<&Digest>) {
        let has: HashMap<&str, (u64, bool)> = theirs
            .map(|d| d.contacts.iter())
            .into_iter()
            .flatten()
            .map(|(id, at, removed)| (id.as_str(), (peer_ms(*at), *removed)))
            .collect();
        let newer = |key: (u64, bool), id: &str| theirs.is_none() || has.get(id) < Some(&key);
        if let Some(profile) = self.synced_profile()
            && (theirs.is_none_or(|d| profile.at_ms > peer_ms(d.profile_ms)))
        {
            let profile = Some(profile);
            self.send_synced(
                to,
                Synced {
                    profile,
                    ..Synced::default()
                },
            );
        }
        let entries: Vec<Entry> = (self.all_entries().into_iter())
            .filter(|e| newer(e.key(), &e.id))
            .collect();
        for contacts in batches(entries) {
            self.send_synced(
                to,
                Synced {
                    contacts,
                    ..Synced::default()
                },
            );
        }
    }

    /// Takes what member `from` sent: the newer entry wins. Whether it was a
    /// digest, which only a newer member sends.
    pub(crate) fn on_synced(self: &Arc<Self>, from: &ContactId, mut synced: Synced) -> bool {
        if self.synced.before_digests() {
            synced.digest = None;
        }
        #[cfg(test)]
        {
            let mut heard = lock(&self.synced.heard);
            heard.0 += usize::from(synced.digest.is_some());
            heard.1 += usize::from(synced.profile.is_some()) + synced.contacts.len();
        }
        let digested = synced.digest.is_some();
        if let Some(digest) = &synced.digest {
            self.send_newer(from, Some(digest));
        }
        if let Some(p) = synced.profile.map(|p| SyncedProfile {
            at_ms: peer_ms(p.at_ms),
            ..p
        }) && p.at_ms > self.synced.profile_ms()
        {
            let patch = SettingsPatch {
                photo: Some(p.photo.unwrap_or_default()),
                face: Some(p.face.unwrap_or_default()),
                ..SettingsPatch::default()
            };
            if self.settings.patch(patch, self.held.max()).is_ok() {
                self.synced.set_profile_ms(p.at_ms);
                self.announce_to_contacts();
                #[cfg(not(target_family = "wasm"))]
                self.announce_profile();
            }
        }
        let me = self.node.device_id();
        let _merging = lock(&self.synced.merging);
        // The newest entry per contact, so one write takes them all.
        let mut latest: HashMap<String, Entry> = HashMap::new();
        for e in synced.contacts.into_iter().take(MAX_ENTRIES) {
            if let Some(e) = clean(e, &me)
                && latest.get(&e.id).is_none_or(|l| e.key() > l.key())
            {
                latest.insert(e.id.clone(), e);
            }
        }
        let taken: Vec<(Contact, bool)> = latest
            .into_values()
            .filter_map(|e| self.take_entry(e))
            .collect();
        let was_blocked: HashMap<ContactId, bool> =
            taken.iter().map(|(c, b)| (c.id.clone(), *b)).collect();
        let contacts: Vec<Contact> = taken.into_iter().map(|(c, _)| c).collect();
        let Ok(ids) = self.contacts.upsert_all(contacts) else {
            return digested;
        };
        for id in ids {
            self.nearby.forget(&id.0);
            let Some(c) = self.contacts.get(&id) else {
                continue;
            };
            if c.blocked {
                self.drop_peer(&id);
            } else if was_blocked.get(&id) == Some(&true) || !c.online {
                // Met through my other device, or unblocked: dial it now.
                self.contacts.wake();
            }
        }
        digested
    }

    /// The contact to save for a newer entry, and whether it was blocked
    /// here; a removal is applied at once.
    fn take_entry(self: &Arc<Self>, e: Entry) -> Option<(Contact, bool)> {
        let id = ContactId(e.id.clone());
        let existing = self.contacts.get(&id);
        if existing
            .as_ref()
            .is_some_and(|c| c.kind != ContactKind::Person)
            || self.group.is_member(&e.id)
        {
            return None;
        }
        let mine = self.entry(&id).map_or((0, false), |m| m.key());
        if e.key() <= mine {
            return None;
        }
        if e.removed {
            self.synced.set_removed(&e.id, Some(e.at_ms));
            if existing.is_some() {
                let _ = self.forget_here(&id);
            }
            return None;
        }
        // One of my devices that left and was forgotten here: my other
        // devices keep it as a person, but it doesn't come back here.
        if existing.is_none() && self.group.knows(&e.id) {
            return None;
        }
        self.synced.set_removed(&e.id, None);
        let was_blocked = existing.as_ref().is_some_and(|c| c.blocked);
        // Paired here directly: it may introduce others, whatever was synced.
        let introduced = e.introduced && existing.as_ref().is_none_or(|c| c.introduced);
        let mut c = existing.unwrap_or_else(|| {
            let mut c = Contact::new(id.clone(), &e.own_name, e.kind);
            c.photo = e.photo.clone();
            c.devices = e.devices.clone();
            c
        });
        c.renamed = e.renamed && !e.name.is_empty();
        if c.renamed {
            c.name = e.name.clone();
        } else if !c.own_name.is_empty() {
            c.name = c.own_name.clone();
        }
        c.blocked = e.blocked;
        c.introduced = introduced;
        c.changed_ms = e.at_ms;
        // Not met here yet: what it told my other device stands in.
        // `last_seen_ms` comes only from a clean disconnect; `app_version`
        // from every hello since #461, so a link cut off still counts as met.
        if !c.online && c.last_seen_ms.is_none() && c.app_version.is_none() {
            c.seals = e.seals;
            c.receipts = e.receipts;
            c.holds_for_contacts = e.holds_for_contacts;
            c.push_id = e.push_id;
        }
        if c.blocked {
            c.online = false;
            c.accepted_drop_folders.clear();
        }
        Some((c, was_blocked))
    }

    /// A stranger saying hello that one of my Person contacts lists among its
    /// own devices (ADR 0017): that person's, so it becomes a contact. Only a
    /// contact paired with, here or on my other devices, can introduce (#348).
    pub(crate) fn introduced(
        self: &Arc<Self>,
        peer: EndpointId,
        profile: &Profile,
    ) -> Option<Contact> {
        let id = ContactId(peer.to_string());
        let listed = self.contacts.list().iter().any(|c| {
            c.kind == ContactKind::Person
                && !c.blocked
                && !c.introduced
                && c.devices.iter().any(|d| d.id == id)
        });
        if !listed {
            return None;
        }
        let mut contact = Contact::new(id.clone(), &profile.name, profile.kind);
        contact.introduced = true;
        contact.touch();
        self.contacts.upsert(contact).ok()?;
        self.nearby.forget(&id.0);
        self.sync_contact(&id);
        self.contacts.get(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_sync_splits_under_the_message_limit() {
        let photo = format!("data:image/png;base64,{}", "A".repeat(200 * 1024));
        let mut e = Entry::removal("a", 1);
        e.photo = Some(photo);
        let parts = batches(vec![e.clone(), e.clone(), Entry::removal("b", 1)]);
        assert_eq!(parts.iter().map(Vec::len).collect::<Vec<_>>(), [1, 2]);
        assert!(batches(Vec::new()).is_empty());
    }

    #[test]
    fn a_far_future_stamp_from_a_peer_is_capped() {
        let id = iroh::SecretKey::generate().public().to_string();
        let mut e = Entry::removal(&id, u64::MAX);
        e.devices = vec![SharedDevice {
            id: ContactId(iroh::SecretKey::generate().public().to_string()),
            name: "Phone".into(),
            device_kind: DeviceKind::Phone,
            holds: true,
            at_ms: u64::MAX,
        }];
        let e = clean(e, "me").unwrap();
        let soon = now_ms() + 2 * 60 * 60 * 1000;
        assert!(e.at_ms < soon && e.devices[0].at_ms <= now_ms(), "{e:?}");
    }

    #[test]
    fn a_removal_wins_a_tie_and_the_newer_change_wins() {
        let mut keep = Entry::removal("a", 5);
        keep.removed = false;
        assert!(Entry::removal("a", 5).key() > keep.key());
        assert!(keep.key() > Entry::removal("a", 4).key());
    }
}
