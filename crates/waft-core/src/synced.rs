//! My devices keep their contacts, rules and photo in step (ADR 0017).
//!
//! Each Person contact is one entry carrying when a person last changed it;
//! a forgotten contact leaves a removal entry. Members swap every entry on
//! connect and the changed one after each change; merging keeps the newer
//! entry, and a removal wins a tie, as the group list does (ADR 0011).

use std::sync::{Arc, Mutex};

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::contacts::{Contact, ContactId, ContactKind};
use crate::history::{now_ms, peer_ms};
use crate::my_devices::SharedDevice;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::settings::SettingsPatch;
use crate::wire::{Profile, Request};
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
}

impl SyncStore {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        let state = load_json(storage.as_ref(), KEY);
        Self {
            storage,
            state: Mutex::new(state),
            merging: Mutex::new(()),
        }
    }

    fn edit(&self, f: impl FnOnce(&mut State)) {
        let mut state = lock(&self.state);
        let mut next = state.clone();
        f(&mut next);
        if next != *state && save_json(self.storage.as_ref(), KEY, &next).is_ok() {
            *state = next;
        }
    }

    fn removed_at(&self, id: &str) -> Option<u64> {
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
                    profile: None,
                    contacts,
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
                    contacts: Vec::new(),
                },
            );
        }
    }

    /// Everything, for a member that just connected.
    pub(crate) fn greet_with_synced(self: &Arc<Self>, to: &ContactId) {
        if let Some(profile) = self.synced_profile() {
            let profile = Some(profile);
            self.send_synced(
                to,
                Synced {
                    profile,
                    contacts: Vec::new(),
                },
            );
        }
        let mut entries: Vec<Entry> = self
            .contacts
            .list()
            .iter()
            .filter(|c| c.kind == ContactKind::Person && !self.group.is_member(&c.id.0))
            .map(Entry::of)
            .collect();
        let removed = lock(&self.synced.state).removed.clone();
        entries.extend(removed.iter().map(|(id, at)| Entry::removal(id, *at)));
        // shortcut: every contact's photo goes on each connect; send hashes
        // first if that grows past a few hundred KB for real people.
        for contacts in batches(entries) {
            self.send_synced(
                to,
                Synced {
                    profile: None,
                    contacts,
                },
            );
        }
    }

    /// Takes what another member sent: the newer entry wins.
    pub(crate) fn on_synced(self: &Arc<Self>, synced: Synced) {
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
        for entry in synced.contacts.into_iter().take(MAX_ENTRIES) {
            if let Some(entry) = clean(entry, &me) {
                self.take_entry(entry);
            }
        }
    }

    fn take_entry(self: &Arc<Self>, e: Entry) {
        let id = ContactId(e.id.clone());
        let existing = self.contacts.get(&id);
        if existing
            .as_ref()
            .is_some_and(|c| c.kind != ContactKind::Person)
            || self.group.is_member(&e.id)
        {
            return;
        }
        let mine = self.entry(&id).map_or((0, false), |m| m.key());
        if e.key() <= mine {
            return;
        }
        if e.removed {
            self.synced.set_removed(&e.id, Some(e.at_ms));
            if existing.is_some() {
                let _ = self.forget_here(&id);
            }
            return;
        }
        self.synced.set_removed(&e.id, None);
        let was_blocked = existing.as_ref().is_some_and(|c| c.blocked);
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
        c.introduced = e.introduced;
        c.changed_ms = e.at_ms;
        if c.blocked {
            c.online = false;
            c.accepted_drop_folders.clear();
        }
        if self.contacts.upsert(c).is_err() {
            return;
        }
        self.nearby.forget(&e.id);
        if e.blocked {
            self.drop_peer(&id);
        } else if was_blocked || self.contacts.get(&id).is_some_and(|c| !c.online) {
            // Met through my other device, or unblocked: dial it now.
            self.contacts.wake.notify_one();
        }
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
