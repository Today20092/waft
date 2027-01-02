//! My devices keep their contacts and rules in step (ADR 0017), and carry each
//! other's faces (see `faces`).
//!
//! Each Person contact is one entry carrying when a person last changed it;
//! a forgotten contact leaves a removal entry. Members swap a digest of their
//! entries on connect and then the entries the other lacks, and the changed
//! one after each change; merging keeps the newer entry, and a removal wins a
//! tie, as the group list does (ADR 0011).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use iroh::EndpointId;
use iroh_blobs::Hash;
use serde::{Deserialize, Serialize};

use crate::contacts::{Contact, ContactId, ContactKind};
use crate::faces::{FacesDigest, Look, Shared};
use crate::history::{now_ms, peer_ms};
use crate::my_devices::x_waft::{Reply, Request};
use crate::my_devices::{self, SharedDevice};
use crate::net::own_relays::OwnRelays;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::waft_profile::{Profile, valid_push_id};
use crate::{DeviceKind, Inner, Result, net, text};

const KEY: &str = "synced";
/// Removal entries kept; the oldest go first.
const MAX_REMOVED: usize = 1024;
/// Entries taken from one message; more than anyone keeps.
const MAX_ENTRIES: usize = 1024;
/// A full sync is split into messages under this, below the 384 KB limit.
const BATCH_BYTES: usize = 300 * 1024;
/// Newer than any photo a member could have.
const NO_GROUP_PHOTO: u64 = u64::MAX;

/// What one device tells the others in its group.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Synced {
    /// Fingerprints of refused attempts and when to forget them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declines: Vec<(Hash, u64)>,
    /// Saved on a member. This is never a signed delivery receipt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saves: Vec<(Hash, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_face: Option<Shared>,
    /// What some of the group's devices wear, by device id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faces: Vec<(String, Look)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<Entry>,
    /// The person's own relays (#323). Older versions skip it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relays: Option<OwnRelays>,
    /// What the sender has, sent on connect in place of everything (#414).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<Box<Digest>>,
}

/// Each entry's version and each face's, without the photos. A member that
/// reads it answers [`Reply::Digested`] and sends back only what is newer; an
/// older one answers `Done`, so it gets everything as before.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Digest {
    /// One fixed-size digest even for a busy device. Older peers omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declines: Option<Hash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saves: Option<Hash>,
    /// When the one photo of the whole group last changed, which versions from
    /// before faces per device need. This one takes no such photo, so it says
    /// [`NO_GROUP_PHOTO`] and they send none.
    pub profile_ms: u64,
    /// `None` from those versions: they can't read faces, so they get none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faces: Option<FacesDigest>,
    /// When the relay list last changed; `None` from a version without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relays_ms: Option<u64>,
    /// Id, `at_ms` and `removed` of every entry.
    pub contacts: Vec<(String, u64, bool)>,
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
    /// Forgotten contacts: id and when.
    removed: Vec<(String, u64)>,
}

pub(crate) struct SyncStore {
    storage: Arc<dyn Storage>,
    state: Mutex<State>,
    /// Held while merging or forgetting, so neither lands halfway in another.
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

    pub(crate) fn removed(&self) -> Vec<(String, u64)> {
        lock(&self.state).removed.clone()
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
        push_id: e.push_id.filter(|p| valid_push_id(p)),
        ..e
    })
}

/// What sync reads of this device: a snapshot taken once per change.
#[derive(Debug, Default)]
pub(crate) struct View {
    pub contacts: Vec<Contact>,
    pub group: Vec<my_devices::Entry>,
    /// Removal entries: id and when.
    pub removed: Vec<(String, u64)>,
}

/// What merging a member's [`Synced`] asks this device to do.
#[derive(Debug, Default)]
pub(crate) struct SyncEffects {
    /// Whether it carried a digest, which only a newer member sends.
    pub digested: bool,
    /// Sent back: what is newer here than its digest.
    pub reply: Vec<Synced>,
    /// Removal entries to set (`Some`) or clear (`None`).
    pub removed: Vec<(String, Option<u64>)>,
    /// Contacts a newer removal forgets here.
    pub forget: Vec<ContactId>,
    /// Contacts to save.
    pub upsert: Vec<Contact>,
    /// Of those, blocked now: their link drops.
    pub drop: Vec<ContactId>,
    /// Of those, offline or just unblocked: dial them now.
    pub wake: Vec<ContactId>,
}

impl View {
    fn contact(&self, id: &str) -> Option<&Contact> {
        self.contacts.iter().find(|c| c.id.0 == id)
    }

    fn is_member(&self, id: &str) -> bool {
        self.group.iter().any(|e| e.id == id && e.member)
    }

    /// Contacts that sync: Person contacts outside the group.
    fn synced(&self, c: &Contact) -> bool {
        c.kind == ContactKind::Person && !c.holder_only && !self.is_member(&c.id.0)
    }

    /// Every entry: the Person contacts outside the group and the removals.
    fn entries(&self) -> Vec<Entry> {
        let contacts = (self.contacts.iter()).filter(|c| self.synced(c));
        let removed = (self.removed.iter()).map(|(id, at)| Entry::removal(id, *at));
        contacts.map(Entry::of).chain(removed).collect()
    }

    pub(crate) fn entry(&self, id: &str) -> Option<Entry> {
        match self.contact(id).filter(|c| self.synced(c)) {
            Some(c) => Some(Entry::of(c)),
            None => (self.removed.iter())
                .find(|(r, _)| r == id)
                .map(|(_, at)| Entry::removal(id, *at)),
        }
    }

    /// What a member that just connected hears first (#414).
    pub(crate) fn digest(&self) -> Digest {
        Digest {
            declines: None,
            saves: None,
            profile_ms: NO_GROUP_PHOTO,
            faces: None,
            relays_ms: None,
            contacts: (self.entries().into_iter())
                .map(|e| (e.id, e.at_ms, e.removed))
                .collect(),
        }
    }

    /// The entries newer than in `theirs`, in messages under the size limit;
    /// without a digest, everything.
    pub(crate) fn newer(&self, theirs: Option<&Digest>) -> Vec<Synced> {
        let has: HashMap<&str, (u64, bool)> = (theirs.map(|d| d.contacts.iter()))
            .into_iter()
            .flatten()
            .map(|(id, at, removed)| (id.as_str(), (peer_ms(*at), *removed)))
            .collect();
        let newer = |e: &Entry| theirs.is_none() || has.get(e.id.as_str()) < Some(&e.key());
        let entries = self.entries().into_iter().filter(newer).collect();
        (batches(entries).into_iter())
            .map(|contacts| Synced {
                contacts,
                ..Synced::default()
            })
            .collect()
    }

    /// What follows a member's answer to my digest: a member from before
    /// digests answers `Done`, so it gets everything.
    pub(crate) fn answered(&self, reply: &Reply) -> Vec<Synced> {
        match reply {
            Reply::Done => self.newer(None),
            _ => Vec::new(),
        }
    }

    /// Merges what one of my other devices sent; `me` is this device's id.
    /// The newer entry wins, and at the same time a removal.
    pub(crate) fn merge(&self, synced: Synced, me: &str) -> SyncEffects {
        let mut fx = SyncEffects {
            digested: synced.digest.is_some(),
            reply: (synced.digest.as_ref()).map_or_else(Vec::new, |d| self.newer(Some(d))),
            ..SyncEffects::default()
        };
        // The newest entry per contact, so one write takes them all.
        let mut latest: HashMap<String, Entry> = HashMap::new();
        for e in synced.contacts.into_iter().take(MAX_ENTRIES) {
            if let Some(e) = clean(e, me)
                && latest.get(&e.id).is_none_or(|l| e.key() > l.key())
            {
                latest.insert(e.id.clone(), e);
            }
        }
        for e in latest.into_values() {
            self.take(e, &mut fx);
        }
        fx
    }

    /// Plans one entry newer than mine: a removal forgets the contact, any
    /// other change saves it.
    fn take(&self, e: Entry, fx: &mut SyncEffects) {
        let id = ContactId(e.id.clone());
        let existing = self.contact(&e.id);
        if existing.is_some_and(|c| c.kind != ContactKind::Person || c.holder_only)
            || self.is_member(&e.id)
        {
            return;
        }
        let mine = self.entry(&e.id).map_or((0, false), |m| m.key());
        if e.key() <= mine {
            return;
        }
        if e.removed {
            fx.removed.push((e.id, Some(e.at_ms)));
            if existing.is_some() {
                fx.forget.push(id);
            }
            return;
        }
        // One of my devices that left and was forgotten here: my other
        // devices keep it as a person, but it doesn't come back here.
        if existing.is_none() && self.group.iter().any(|g| g.id == e.id) {
            return;
        }
        if self.removed.iter().any(|(r, _)| *r == e.id) {
            fx.removed.push((e.id.clone(), None));
        }
        let was_blocked = existing.is_some_and(|c| c.blocked);
        // Paired here directly: it may introduce others, whatever was synced.
        let introduced = e.introduced && existing.is_none_or(|c| c.introduced);
        let mut c = existing.cloned().unwrap_or_else(|| {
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
            fx.drop.push(id);
        } else if was_blocked || !c.online {
            // Met through my other device, or unblocked: dial it now.
            fx.wake.push(id);
        }
        fx.upsert.push(c);
    }
}

/// A stranger saying hello that one of my Person contacts lists among its
/// own devices (ADR 0017): that person's, so the contact to add. Only a
/// contact paired with, here or on my other devices, can introduce (#348).
pub(crate) fn introduce(
    contacts: &[Contact],
    peer: &ContactId,
    name: &str,
    kind: DeviceKind,
) -> Option<Contact> {
    let listed = contacts.iter().any(|c| {
        c.kind == ContactKind::Person
            && !c.blocked
            && !c.introduced
            && !c.holder_only
            && c.devices.iter().any(|d| &d.id == peer)
    });
    listed.then(|| {
        let mut contact = Contact::new(peer.clone(), name, kind);
        contact.introduced = true;
        contact.touch();
        contact
    })
}

// HeldReceives returns the live entries in fingerprint order.
fn answer_digest(answers: &[(Hash, u64)]) -> Hash {
    let mut bytes = Vec::with_capacity(40 * answers.len());
    for (key, until) in answers {
        bytes.extend_from_slice(key.as_bytes());
        bytes.extend_from_slice(&until.to_le_bytes());
    }
    Hash::new(bytes)
}

impl Inner {
    /// Give online members a chance to save the decline before the sender
    /// withdraws their questions. A missing device catches up on reconnect.
    pub(crate) async fn sync_decline(
        self: &Arc<Self>,
        sender: &str,
        attempt: &str,
    ) -> crate::Result<()> {
        let answer = self.held_receives.remember_decline(sender, attempt)?;
        self.sync_answer(Synced {
            declines: vec![answer],
            ..Synced::default()
        })
        .await;
        Ok(())
    }

    pub(crate) async fn sync_save(self: &Arc<Self>, answer: (Hash, u64)) {
        self.sync_answer(Synced {
            saves: vec![answer],
            ..Synced::default()
        })
        .await;
    }

    async fn sync_answer(self: &Arc<Self>, answer: Synced) {
        let members = self.members();
        let request = Request::Synced(answer);
        let tell = members.iter().map(|to| self.call_contact(to, &request));
        let _ =
            n0_future::time::timeout(std::time::Duration::from_secs(1), n0_future::join_all(tell))
                .await;
    }

    fn sync_view(&self) -> View {
        View {
            contacts: self.contacts.list(),
            group: self.group.entries(),
            removed: self.synced.removed(),
        }
    }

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

    fn send_synced(self: &Arc<Self>, to: &ContactId, synced: Synced) {
        self.send_to(to, Request::Synced(synced));
    }

    fn send_relays(self: &Arc<Self>, to: &ContactId) {
        let relays = Some(self.settings.own_relays());
        self.send_synced(
            to,
            Synced {
                relays,
                ..Synced::default()
            },
        );
    }

    /// Tells my other devices that a person changed the relays here.
    pub(crate) fn sync_relays(self: &Arc<Self>) {
        for to in self.members() {
            self.send_relays(&to);
        }
    }

    /// Tells my other devices that a person changed this contact here.
    pub(crate) fn sync_contact(self: &Arc<Self>, id: &ContactId) {
        // Just this contact: a View of every contact copies all their photos.
        let view = View {
            contacts: self.contacts.get(id).into_iter().collect(),
            group: self.group.entries(),
            removed: self.synced.removed(),
        };
        let Some(entry) = view.entry(&id.0) else {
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
    pub(crate) fn forget_synced(self: &Arc<Self>, id: &ContactId) -> Result<()> {
        {
            // No sync comes in between: it would see neither the contact nor
            // its removal, and bring the contact back.
            let _merging = lock(&self.synced.merging);
            let mut at = 0;
            self.contacts.forget(id, |c| {
                // Read before the list is free: a pairing after this is newer.
                at = now_ms().max(Entry::of(c).at_ms.saturating_add(1));
                self.unpair(id)
            })?;
            self.synced.set_removed(&id.0, Some(at));
        }
        let rest = self.forgotten(id);
        self.sync_contact(id);
        rest
    }

    /// For a member that just connected or joined: a digest of what I have.
    /// It sends back what is newer there, and I send what is newer here when
    /// its own digest comes. Tried again while it refuses: it may not count
    /// me in yet.
    pub(crate) fn greet_with_synced(self: &Arc<Self>, to: &ContactId) {
        let (inner, to) = (self.clone(), to.clone());
        n0_future::task::spawn(async move {
            for wait in my_devices::RETRY_WAITS {
                let request = Request::Synced(Synced {
                    digest: Some(Box::new(Digest {
                        declines: Some(answer_digest(&inner.held_receives.declines())),
                        saves: Some(answer_digest(&inner.held_receives.saves())),
                        faces: Some(inner.faces_digest()),
                        relays_ms: Some(inner.settings.own_relays().at_ms),
                        ..inner.sync_view().digest()
                    })),
                    ..Synced::default()
                });
                match inner.call_contact(&to, &request).await {
                    Ok(Reply::Refused) => log::debug!("a device refused a My devices digest"),
                    Ok(reply) => {
                        for synced in inner.sync_view().answered(&reply) {
                            inner.send_synced(&to, synced);
                        }
                        return;
                    }
                    Err(e) => log::debug!("a device missed a My devices digest: {e}"),
                }
                n0_future::time::sleep(wait).await;
            }
        });
    }

    fn send_answers(
        self: &Arc<Self>,
        to: &ContactId,
        theirs: Hash,
        answers: Vec<(Hash, u64)>,
        field: fn(&mut Synced) -> &mut Vec<(Hash, u64)>,
    ) {
        if answer_digest(&answers) != theirs {
            for batch in answers.chunks(MAX_ENTRIES) {
                let mut message = Synced::default();
                field(&mut message).extend_from_slice(batch);
                self.send_synced(to, message);
            }
        }
    }

    /// Takes what member `from` sent. Whether it was a digest.
    pub(crate) fn on_synced(self: &Arc<Self>, from: &ContactId, mut synced: Synced) -> bool {
        if let Err(e) = self
            .held_receives
            .merge_answers(&synced.declines, &synced.saves)
        {
            log::warn!("could not persist synced answers: {e}");
        }
        if let Some(digest) = &synced.digest {
            if let Some(theirs) = digest.declines {
                self.send_answers(from, theirs, self.held_receives.declines(), |s| {
                    &mut s.declines
                });
            }
            if let Some(theirs) = digest.saves {
                self.send_answers(from, theirs, self.held_receives.saves(), |s| &mut s.saves);
            }
            if digest
                .relays_ms
                .is_some_and(|theirs| theirs < self.settings.own_relays().at_ms)
            {
                self.send_relays(from);
            }
        }
        if let Some(relays) = &synced.relays
            && let Err(e) = self.settings.take_relays(relays)
        {
            log::warn!("could not save the relays another device sent: {e}");
        }
        self.on_faces(from, &mut synced);
        let _merging = lock(&self.synced.merging);
        let mut fx = SyncEffects::default();
        // Planned and saved in one step: a change that comes in meanwhile, such
        // as an ask to join My devices or a new pairing, isn't lost.
        let saved = self.contacts.merge(|contacts| {
            let view = View {
                contacts: contacts.to_vec(),
                group: self.group.entries(),
                removed: self.synced.removed(),
            };
            fx = view.merge(synced, &self.node.device_id());
            // Here, so a new pairing's record is never the one that goes, and
            // before the save, so a failed one leaves nobody unlisted but let in.
            // A contact that can't be unpaired stays, with no removal entry, so
            // the next sync tries again.
            let removed = &mut fx.removed;
            fx.forget.retain(|id| {
                let unpaired = self.unpair(id).is_ok();
                if !unpaired {
                    removed.retain(|(r, _)| r != &id.0);
                }
                unpaired
            });
            (fx.forget.clone(), std::mem::take(&mut fx.upsert))
        });
        for synced in fx.reply {
            self.send_synced(from, synced);
        }
        let Ok(ids) = saved else {
            return fx.digested;
        };
        for (id, at) in &fx.removed {
            self.synced.set_removed(id, *at);
        }
        for id in &fx.forget {
            let _ = self.forgotten(id);
        }
        for id in ids {
            self.nearby.forget(&id.0);
            if fx.drop.contains(&id) {
                self.drop_peer(&id);
            } else if fx.wake.contains(&id) {
                self.contacts.wake();
            }
        }
        fx.digested
    }

    /// A stranger saying hello that one of my contacts introduces: added.
    pub(crate) fn introduced(
        self: &Arc<Self>,
        peer: EndpointId,
        profile: &Profile,
    ) -> Option<Contact> {
        let id = ContactId(peer.to_string());
        let contact = introduce(&self.contacts.list(), &id, &profile.name, profile.kind)?;
        self.contacts.add_new(contact).ok()?;
        self.nearby.forget(&id.0);
        self.sync_contact(&id);
        self.contacts.get(&id)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::MyDeviceRequest;

    fn key() -> String {
        iroh::SecretKey::generate().public().to_string()
    }

    fn person(id: &str, name: &str) -> Contact {
        let mut c = Contact::new(ContactId(id.into()), name, DeviceKind::Phone);
        c.changed_ms = 100;
        c
    }

    /// An entry for `c` at `at_ms`.
    fn entry(c: &Contact, at_ms: u64) -> Entry {
        Entry {
            at_ms,
            ..Entry::of(c)
        }
    }

    fn device(id: &str) -> SharedDevice {
        SharedDevice {
            id: ContactId(id.into()),
            name: "Phone".into(),
            device_kind: DeviceKind::Phone,
            holds: false,
            at_ms: 1,
        }
    }

    fn member(id: &str, member: bool) -> my_devices::Entry {
        my_devices::Entry {
            id: id.into(),
            name: "Laptop".into(),
            kind: DeviceKind::Computer,
            member,
            at_ms: 1,
        }
    }

    fn contacts(entries: Vec<Entry>) -> Synced {
        Synced {
            contacts: entries,
            ..Synced::default()
        }
    }

    fn sent(messages: &[Synced]) -> Vec<(String, bool)> {
        (messages.iter().flat_map(|s| &s.contacts))
            .map(|e| (e.id.clone(), e.removed))
            .collect()
    }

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
        let id = key();
        let mut e = Entry::removal(&id, u64::MAX);
        e.devices = vec![SharedDevice {
            at_ms: u64::MAX,
            ..device(&key())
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

    #[test]
    fn the_digest_lists_person_contacts_and_removals_but_not_my_devices() {
        let (sara, gone, laptop) = (key(), key(), key());
        let mut mine = person(&laptop, "Laptop");
        mine.kind = ContactKind::MyDevice;
        let view = View {
            contacts: vec![person(&sara, "Sara"), mine],
            group: vec![member(&laptop, true)],
            removed: vec![(gone.clone(), 7)],
        };
        let digest = view.digest();
        assert_eq!(digest.contacts, [(sara, 100, false), (gone, 7, true)]);
    }

    #[test]
    fn a_holder_invite_cannot_add_contacts_to_the_owners_group() {
        let id = key();
        let other = key();
        let mut friend = person(&id, "Friend");
        friend.holder_only = true;
        friend.devices.push(device(&other));
        let view = View {
            contacts: vec![friend],
            ..View::default()
        };
        assert!(view.digest().contacts.is_empty());
        assert!(view.entry(&id).is_none());
        assert!(
            introduce(
                &view.contacts,
                &ContactId(other),
                "Other",
                DeviceKind::Computer
            )
            .is_none()
        );
        let newer = entry(&person(&id, "Friend"), 200);
        assert!(view.merge(contacts(vec![newer]), "me").upsert.is_empty());
    }

    #[test]
    fn a_digest_gets_back_only_what_is_newer_here() {
        let (same, changed, unknown, gone) = (key(), key(), key(), key());
        let view = View {
            contacts: vec![
                person(&same, "Same"),
                person(&changed, "Changed"),
                person(&unknown, "New"),
            ],
            removed: vec![(gone.clone(), 50)],
            ..View::default()
        };
        let theirs = Digest {
            contacts: vec![
                (same.clone(), 100, false),
                (changed.clone(), 99, false),
                // A removal at the same time beats the contact here.
                (gone.clone(), 50, true),
            ],
            ..Digest::default()
        };
        let out = view.newer(Some(&theirs));
        assert_eq!(sent(&out), [(changed, false), (unknown, false)]);

        // Nothing changed: nothing goes.
        assert!(View::default().newer(Some(&Digest::default())).is_empty());
    }

    #[test]
    fn a_member_from_before_digests_gets_everything() {
        let (sara, gone) = (key(), key());
        let view = View {
            contacts: vec![person(&sara, "Sara")],
            removed: vec![(gone.clone(), 1)],
            ..View::default()
        };
        // It answers my digest `Done`, not `Digested`.
        let out = view.answered(&Reply::Done);
        assert_eq!(sent(&out), [(sara.clone(), false), (gone, true)]);
        assert!(view.answered(&Reply::Digested).is_empty());
        // And it sends no digest, so it hears nothing back but merges.
        let fx = view.merge(contacts(vec![entry(&person(&key(), "Ann"), 200)]), "me");
        assert!(!fx.digested && fx.reply.is_empty());
        assert_eq!(fx.upsert.len(), 1);
    }

    #[test]
    fn a_digest_from_a_member_is_answered_with_what_is_newer() {
        let sara = key();
        let view = View {
            contacts: vec![person(&sara, "Sara")],
            ..View::default()
        };
        let digest = Synced {
            digest: Some(Box::default()),
            ..Synced::default()
        };
        let fx = view.merge(digest, "me");
        assert!(fx.digested);
        assert_eq!(sent(&fx.reply), [(sara, false)]);
    }

    #[test]
    fn the_newer_entry_wins_and_renames_follow_it() {
        let sara = key();
        let here = person(&sara, "Sara");
        let view = View {
            contacts: vec![here.clone()],
            ..View::default()
        };
        let mut renamed = entry(&here, 101);
        renamed.name = "Sis".into();
        renamed.renamed = true;
        let mut older = renamed.clone();
        older.at_ms = 100;

        assert!(view.merge(contacts(vec![older]), "me").upsert.is_empty());
        let fx = view.merge(contacts(vec![renamed.clone()]), "me");
        let c = &fx.upsert[0];
        assert_eq!(
            (c.name.as_str(), c.renamed, c.changed_ms),
            ("Sis", true, 101)
        );
        assert_eq!(fx.wake, std::slice::from_ref(&here.id), "offline: dial it");

        // A rename cleared on the other side goes back to its own name.
        let mut cleared = renamed;
        cleared.at_ms = 102;
        cleared.renamed = false;
        let fx = view.merge(contacts(vec![cleared]), "me");
        assert_eq!(
            (fx.upsert[0].name.as_str(), fx.upsert[0].renamed),
            ("Sara", false)
        );
    }

    #[test]
    fn the_newest_of_several_entries_for_one_contact_is_taken() {
        let sara = key();
        let c = person(&sara, "Sara");
        let fx = View::default().merge(
            contacts(vec![entry(&c, 5), Entry::removal(&sara, 6), entry(&c, 4)]),
            "me",
        );
        assert!(fx.upsert.is_empty());
        assert_eq!(fx.removed, [(sara, Some(6))]);
    }

    #[test]
    fn a_removal_forgets_and_a_later_pairing_brings_it_back() {
        let sara = key();
        let here = person(&sara, "Sara");
        let view = View {
            contacts: vec![here.clone()],
            ..View::default()
        };
        // Same time as the contact's change: the removal wins.
        let fx = view.merge(contacts(vec![Entry::removal(&sara, 100)]), "me");
        assert_eq!(fx.removed, [(sara.clone(), Some(100))]);
        assert_eq!(fx.forget, std::slice::from_ref(&here.id));
        assert!(fx.upsert.is_empty());

        // Forgotten here: an older change of the contact stays out ...
        let gone = View {
            removed: vec![(sara.clone(), 100)],
            ..View::default()
        };
        let fx = gone.merge(contacts(vec![entry(&here, 99)]), "me");
        assert!(fx.upsert.is_empty() && fx.removed.is_empty());
        // ... and an older removal changes nothing.
        let fx = gone.merge(contacts(vec![Entry::removal(&sara, 90)]), "me");
        assert!(fx.removed.is_empty() && fx.forget.is_empty());

        // Paired again after: it comes back and its removal entry goes.
        let fx = gone.merge(contacts(vec![entry(&here, 101)]), "me");
        assert_eq!(fx.removed, [(sara, None)]);
        assert_eq!(fx.upsert.len(), 1);

        // A removal for a contact never seen here: kept, nothing forgotten.
        let other = key();
        let fx = View::default().merge(contacts(vec![Entry::removal(&other, 1)]), "me");
        assert_eq!(fx.removed, [(other, Some(1))]);
        assert!(fx.forget.is_empty());
    }

    #[test]
    fn a_device_that_left_my_group_does_not_come_back_as_a_person() {
        let (left, laptop) = (key(), key());
        let view = View {
            group: vec![member(&left, false), member(&laptop, true)],
            ..View::default()
        };
        let fx = view.merge(
            contacts(vec![
                entry(&person(&left, "Old phone"), 500),
                entry(&person(&laptop, "Laptop"), 500),
            ]),
            "me",
        );
        assert!(fx.upsert.is_empty(), "{fx:?}");

        // Still listed here as a person: it updates as any other.
        let view = View {
            contacts: vec![person(&left, "Old phone")],
            ..view
        };
        let fx = view.merge(contacts(vec![entry(&person(&left, "Old"), 500)]), "me");
        assert_eq!(fx.upsert.len(), 1);
    }

    #[test]
    fn my_devices_and_my_own_id_never_sync() {
        let laptop = key();
        let mut mine = person(&laptop, "Laptop");
        mine.kind = ContactKind::MyDevice;
        let view = View {
            contacts: vec![mine],
            ..View::default()
        };
        let me = key();
        let fx = view.merge(
            contacts(vec![
                entry(&person(&laptop, "Laptop"), 500),
                entry(&person(&me, "Me"), 500),
                Entry::removal("not a key", 500),
            ]),
            &me,
        );
        assert!(fx.upsert.is_empty() && fx.removed.is_empty() && fx.forget.is_empty());
    }

    #[test]
    fn what_a_contact_told_my_other_device_stands_in_until_we_meet() {
        let sara = key();
        let mut told = entry(&person(&sara, "Sara"), 200);
        told.seals = true;
        told.holds_for_contacts = true;
        told.push_id = Some("push-id-of-sara-0001".into());
        told.devices = vec![device(&key())];
        let fx = View::default().merge(contacts(vec![told.clone()]), "me");
        let c = &fx.upsert[0];
        assert!(c.seals && c.holds_for_contacts && c.push_id.is_some());
        assert_eq!(c.devices, told.devices, "a new contact takes its devices");

        // Met here: its own hello wins.
        let mut met = person(&sara, "Sara");
        met.app_version = Some("1.0.0".into());
        let view = View {
            contacts: vec![met],
            ..View::default()
        };
        let c = &view.merge(contacts(vec![told]), "me").upsert[0];
        assert!(!c.seals && !c.holds_for_contacts && c.push_id.is_none());
        assert!(c.devices.is_empty(), "the contact's own list stays");
    }

    #[test]
    fn blocking_drops_the_link_and_unblocking_dials() {
        let sara = key();
        let mut here = person(&sara, "Sara");
        here.online = true;
        let view = View {
            contacts: vec![here.clone()],
            ..View::default()
        };
        let mut blocked = entry(&here, 200);
        blocked.blocked = true;
        let fx = view.merge(contacts(vec![blocked.clone()]), "me");
        assert!(fx.upsert[0].blocked && !fx.upsert[0].online);
        assert_eq!((fx.drop.len(), fx.wake.len()), (1, 0));

        // Online and unchanged in block: no dial needed.
        let fx = view.merge(contacts(vec![entry(&here, 200)]), "me");
        assert!(fx.drop.is_empty() && fx.wake.is_empty());

        // Unblocked on my other device: dial it.
        let mut was = here;
        was.blocked = true;
        was.online = false;
        let view = View {
            contacts: vec![was.clone()],
            ..View::default()
        };
        let fx = view.merge(contacts(vec![entry(&person(&sara, "Sara"), 300)]), "me");
        assert!(!fx.upsert[0].blocked);
        assert_eq!(fx.wake, [was.id]);
    }

    #[test]
    fn only_a_contact_paired_with_can_introduce_and_it_stays_so() {
        let (sara, phone) = (key(), key());
        let mut paired = person(&sara, "Sara");
        paired.devices = vec![device(&phone)];
        let hello = ("Sara's phone", DeviceKind::Phone);
        let peer = ContactId(phone.clone());
        let c = introduce(std::slice::from_ref(&paired), &peer, hello.0, hello.1).unwrap();
        assert!(c.introduced && c.kind == ContactKind::Person && c.changed_ms > 0);

        // Not transitive: an introduced contact introduces nobody.
        let mut met = paired.clone();
        met.introduced = true;
        assert!(introduce(&[met.clone()], &peer, hello.0, hello.1).is_none());
        // Nor a blocked one, nor one that doesn't list it.
        let mut blocked = paired.clone();
        blocked.blocked = true;
        assert!(introduce(&[blocked], &peer, hello.0, hello.1).is_none());
        assert!(introduce(&[person(&sara, "Sara")], &peer, hello.0, hello.1).is_none());

        // Synced as introduced: stays so, unless paired with here directly.
        let mut e = entry(&met, 200);
        e.introduced = true;
        let fx = View::default().merge(contacts(vec![e.clone()]), "me");
        assert!(fx.upsert[0].introduced);
        let view = View {
            contacts: vec![paired],
            ..View::default()
        };
        assert!(!view.merge(contacts(vec![e]), "me").upsert[0].introduced);
    }

    /// Before faces per device, the whole group had one photo: what such a
    /// member says still reads, and its photo is left out.
    #[test]
    fn a_member_from_before_faces_keeps_its_photo_to_itself() {
        let sara = key();
        let said = serde_json::json!({
            "profile": { "photo": null, "face": "f", "at_ms": 10 },
            "contacts": [entry(&person(&sara, "Sara"), 200)],
            "digest": { "profile_ms": 10, "contacts": [] },
        });
        let synced: Synced = serde_json::from_value(said).unwrap();
        assert!(synced.faces.is_empty() && synced.shared_face.is_none());
        assert!(synced.digest.as_ref().is_some_and(|d| d.faces.is_none()));
        assert_eq!(View::default().merge(synced, "me").upsert.len(), 1);
        // It sends the photo only when its own is newer than this.
        assert!(peer_ms(View::default().digest().profile_ms) > now_ms());
    }

    /// What one of my other devices says about one contact, as it arrives.
    fn says(id: &ContactId, at_ms: u64, removed: bool) -> Synced {
        let entry = serde_json::json!({ "id": id, "at_ms": at_ms, "removed": removed });
        contacts(vec![serde_json::from_value(entry).unwrap()])
    }

    /// Something else can change a contact while a sync of it is taken in,
    /// such as its ask to join My devices, which it sends once.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ask_to_join_that_crosses_a_sync_is_kept() {
        let a = crate::tests_network::Device::start("Alpha").await;
        let inner = &a.core.inner;
        let (me, id) = (ContactId(key()), ContactId(key()));
        inner.contacts.upsert(person(&id.0, "Sam")).unwrap();
        std::thread::scope(|s| {
            let asks = s.spawn(|| {
                for round in 0..3000 {
                    let (before, now) = match round % 2 {
                        0 => (None, Some(MyDeviceRequest::Received)),
                        _ => (Some(MyDeviceRequest::Received), None),
                    };
                    let mut kept = None;
                    (inner.contacts)
                        .update(&id, |c| {
                            kept = std::mem::replace(&mut c.my_device_request, now);
                        })
                        .unwrap();
                    assert_eq!(kept, before, "round {round}");
                }
            });
            for at_ms in 101.. {
                if asks.is_finished() {
                    break;
                }
                inner.on_synced(&me, says(&id, at_ms, false));
            }
        });
        a.core.shutdown().await;
    }

    /// Or my other devices would think it is gone here, and not say so again.
    #[tokio::test]
    async fn a_removal_that_could_not_be_saved_leaves_no_entry() {
        let storage = Arc::new(crate::platform::MemoryStorage::default());
        let platform = Arc::new(crate::platform::test_double::PlainPlatform::default());
        let core = crate::Core::start(platform, storage.clone()).await.unwrap();
        let inner = &core.inner;
        let (me, id) = (ContactId(key()), ContactId(key()));
        inner.contacts.upsert(person(&id.0, "Sam")).unwrap();
        *lock(&storage.fail_saves) = Some(("contacts", 1));
        inner.on_synced(&me, says(&id, 101, true));
        assert!(inner.contacts.get(&id).is_some());
        assert!(inner.synced.removed().is_empty());
        inner.on_synced(&me, says(&id, 101, true));
        assert!(inner.contacts.get(&id).is_none(), "taken the next time");
        core.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pairing_that_crosses_an_older_removal_is_kept() {
        let a = crate::tests_network::Device::start("Alpha").await;
        let inner = &a.core.inner;
        let me = ContactId(key());
        let peer = iroh::SecretKey::generate().public();
        let id = ContactId(peer.to_string());
        for round in 0..1000 {
            inner.synced.set_removed(&id.0, None);
            inner.contacts.upsert(person(&id.0, "Sam")).unwrap();
            let pairing = inner.contacts.get(&id).unwrap();
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|s| {
                s.spawn(|| {
                    start.wait();
                    // PeerDrop keeps the pairing first.
                    inner.import_paired_contact(&pairing);
                    (inner.save_paired(peer, "Sam", DeviceKind::Phone)).unwrap();
                });
                start.wait();
                inner.on_synced(&me, says(&id, 101, true));
            });
            assert!(inner.contacts.get(&id).is_some(), "round {round}");
            let paired = inner.app_state.paired(&id.0).unwrap();
            assert!(paired.is_some(), "PeerDrop trusts it, round {round}");
        }
        a.core.shutdown().await;
    }

    /// A sync that still has the contact must not bring back what the person
    /// forgets at that moment.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_contact_forgotten_while_a_sync_carries_it_stays_forgotten() {
        let a = crate::tests_network::Device::start("Alpha").await;
        let inner = &a.core.inner;
        let (me, id) = (ContactId(key()), ContactId(key()));
        for round in 0..300 {
            inner.synced.set_removed(&id.0, None);
            inner.contacts.upsert(person(&id.0, "Sam")).unwrap();
            inner.import_paired_contact(&inner.contacts.get(&id).unwrap());
            std::thread::scope(|s| {
                let forget = s.spawn(|| a.core.forget_contact(&id).unwrap());
                while !forget.is_finished() {
                    inner.on_synced(&me, says(&id, 101, false));
                }
            });
            assert_eq!(inner.contacts.get(&id), None, "round {round}");
            assert_eq!(inner.app_state.paired(&id.0).unwrap(), None);
        }
        a.core.shutdown().await;
    }

    /// Still listed but refused is safe; gone from the list but let in is not.
    #[tokio::test]
    async fn a_forget_that_could_not_be_saved_leaves_the_contact_listed_but_refused() {
        let storage = Arc::new(crate::platform::MemoryStorage::default());
        let platform = Arc::new(crate::platform::test_double::PlainPlatform::default());
        let core = crate::Core::start(platform, storage.clone()).await.unwrap();
        let inner = &core.inner;
        let id = ContactId(key());
        inner.contacts.upsert(person(&id.0, "Sam")).unwrap();
        inner.import_paired_contact(&inner.contacts.get(&id).unwrap());
        assert!(inner.app_state.paired(&id.0).unwrap().is_some());
        *lock(&storage.fail_saves) = Some(("contacts", 1));
        assert!(core.forget_contact(&id).is_err());
        assert!(inner.contacts.get(&id).is_some());
        assert!(inner.app_state.paired(&id.0).unwrap().is_none());
        assert!(inner.synced.removed().is_empty());
        core.forget_contact(&id).unwrap();
        assert!(inner.contacts.get(&id).is_none());
        assert_eq!(inner.synced.removed().len(), 1);
        core.shutdown().await;
    }

    /// Makes PeerDrop's record of `id` unusable, so unpairing fails. Writing
    /// back what this returns ends that.
    fn break_record(a: &crate::tests_network::Device, id: &ContactId) -> (PathBuf, String) {
        let path = a
            .data_dir()
            .join("peerdrop")
            .join(format!("paired-{}.json", id.0));
        let good = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, "broken").unwrap();
        (path, good)
    }

    fn paired_person(a: &crate::tests_network::Device) -> ContactId {
        let id = ContactId(key());
        let inner = &a.core.inner;
        inner.contacts.upsert(person(&id.0, "Sam")).unwrap();
        inner.import_paired_contact(&inner.contacts.get(&id).unwrap());
        id
    }

    /// Or the device would be gone from the list and still be let in.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_contact_that_cannot_be_unpaired_is_not_forgotten() {
        let a = crate::tests_network::Device::start("Alpha").await;
        let inner = &a.core.inner;
        let id = paired_person(&a);
        let (path, good) = break_record(&a, &id);
        let error = a.core.forget_contact(&id).unwrap_err().to_string();
        assert!(error.contains("still in your contacts"), "{error}");
        assert!(inner.contacts.get(&id).is_some());
        assert!(inner.synced.removed().is_empty());

        std::fs::write(path, good).unwrap();
        a.core.forget_contact(&id).unwrap();
        assert!(inner.contacts.get(&id).is_none());
        assert_eq!(inner.app_state.paired(&id.0).unwrap(), None);
        assert_eq!(inner.synced.removed().len(), 1);
        a.core.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_forgets_the_others_when_one_contact_cannot_be_unpaired() {
        let a = crate::tests_network::Device::start("Alpha").await;
        let inner = &a.core.inner;
        let (me, stuck, other) = (ContactId(key()), paired_person(&a), paired_person(&a));
        let removals = || {
            let mut both = says(&stuck, 101, true);
            both.contacts.extend(says(&other, 101, true).contacts);
            both
        };
        let (path, good) = break_record(&a, &stuck);
        inner.on_synced(&me, removals());
        assert!(inner.contacts.get(&stuck).is_some());
        assert!(inner.contacts.get(&other).is_none());
        assert_eq!(inner.app_state.paired(&other.0).unwrap(), None);
        assert_eq!(inner.synced.removed(), [(other.0.clone(), 101)]);

        std::fs::write(path, good).unwrap();
        inner.on_synced(&me, removals());
        assert!(inner.contacts.get(&stuck).is_none(), "taken the next time");
        assert_eq!(inner.app_state.paired(&stuck.0).unwrap(), None);
        assert_eq!(inner.synced.removed().len(), 2);
        a.core.shutdown().await;
    }
}
