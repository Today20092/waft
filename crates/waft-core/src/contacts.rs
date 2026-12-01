//! Contacts: paired devices, mine or other people's. List, pair, invite, trust,
//! rename, forget, block.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::error::{CoreError, Result};
use crate::event::{CoreEvent, EventBus};
use crate::platform::{Storage, load_json, lock, save_json};

const KEY: &str = "contacts";
const MAX_NAME_CHARS: usize = 64;

/// A contact's device key (its iroh endpoint id).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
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
    /// Trusted contacts can send without a prompt.
    pub trusted: bool,
    /// Blocked contacts can't reach this device; they stay listed so the block sticks.
    pub blocked: bool,
    pub paired_at_ms: u64,
    pub online: bool,
}

/// A link that lets someone pair with this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InviteLink {
    pub url: String,
    pub expires_at_ms: u64,
}

pub(crate) struct Contacts {
    storage: Arc<dyn Storage>,
    events: EventBus,
    list: Mutex<Vec<Contact>>,
}

impl Contacts {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        let mut list: Vec<Contact> = load_json(storage.as_ref(), KEY);
        // Presence is live state; nobody is online until the network says so.
        for contact in &mut list {
            contact.online = false;
        }
        Self {
            storage,
            events,
            list: Mutex::new(list),
        }
    }

    pub(crate) fn list(&self) -> Vec<Contact> {
        lock(&self.list).clone()
    }

    pub(crate) fn get(&self, id: &ContactId) -> Option<Contact> {
        lock(&self.list).iter().find(|c| &c.id == id).cloned()
    }

    pub(crate) fn rename(&self, id: &ContactId, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(CoreError::invalid(format!(
                "a name needs 1 to {MAX_NAME_CHARS} characters"
            )));
        }
        self.update(id, |c| c.name = name.to_owned())
    }

    pub(crate) fn set_trusted(&self, id: &ContactId, trusted: bool) -> Result<()> {
        self.update(id, |c| c.trusted = trusted)
    }

    pub(crate) fn set_kind(&self, id: &ContactId, kind: ContactKind) -> Result<()> {
        self.update(id, |c| c.kind = kind)
    }

    pub(crate) fn set_blocked(&self, id: &ContactId, blocked: bool) -> Result<()> {
        // TODO(waft): drop live connections from a contact when it is blocked.
        self.update(id, |c| {
            c.blocked = blocked;
            if blocked {
                c.trusted = false;
            }
        })
    }

    pub(crate) fn forget(&self, id: &ContactId) -> Result<()> {
        self.change(|list| {
            let before = list.len();
            list.retain(|c| &c.id != id);
            if list.len() == before {
                Err(CoreError::not_found("contact"))
            } else {
                Ok(())
            }
        })
    }

    pub(crate) async fn pair_by_code(&self, code: &str) -> Result<Contact> {
        if code.trim().is_empty() {
            return Err(CoreError::invalid("the pairing code is empty"));
        }
        // TODO(waft): the pairing handshake on `waft/control/1`: both sides show the
        // same short verification code, then each stores the other as a Contact.
        Err(CoreError::unimplemented("pairing by code"))
    }

    pub(crate) async fn pair_by_link(&self, link: &str) -> Result<Contact> {
        if !link.trim().starts_with("waft://pair") && !link.contains("/pair#") {
            return Err(CoreError::invalid("this isn't a Waft invite link"));
        }
        // TODO(waft): parse endpoint id + one-time secret from the link and run the handshake.
        Err(CoreError::unimplemented("pairing by link"))
    }

    pub(crate) async fn create_invite_link(&self) -> Result<InviteLink> {
        // TODO(waft): mint a one-time secret, remember it until it expires, and encode
        // it with this device's endpoint id as `waft://pair#…` plus an https fallback.
        Err(CoreError::unimplemented("invite links"))
    }

    /// Adds or replaces a contact. Used by pairing once it exists, and by tests.
    #[cfg_attr(not(test), expect(dead_code, reason = "pairing will call this"))]
    pub(crate) fn upsert(&self, contact: Contact) -> Result<()> {
        self.change(|list| {
            match list.iter_mut().find(|c| c.id == contact.id) {
                Some(existing) => *existing = contact,
                None => list.push(contact),
            }
            Ok(())
        })
    }

    fn update(&self, id: &ContactId, edit: impl FnOnce(&mut Contact)) -> Result<()> {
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
    fn change(&self, edit: impl FnOnce(&mut Vec<Contact>) -> Result<()>) -> Result<()> {
        let mut list = lock(&self.list);
        let mut next = list.clone();
        edit(&mut next)?;
        save_json(self.storage.as_ref(), KEY, &next)?;
        *list = next.clone();
        drop(list);
        self.events.emit(CoreEvent::Contacts(next));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    fn contact(id: &str) -> Contact {
        Contact {
            id: ContactId(id.into()),
            name: format!("Device {id}"),
            kind: ContactKind::Person,
            trusted: true,
            blocked: false,
            paired_at_ms: 1,
            online: true,
        }
    }

    fn contacts() -> (Contacts, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        let c = Contacts::load(storage.clone(), EventBus::new());
        c.upsert(contact("a")).unwrap();
        (c, storage)
    }

    #[test]
    fn rename_trims_and_persists_offline() {
        let (c, storage) = contacts();
        c.rename(&ContactId("a".into()), "  Mum's phone ").unwrap();
        let reloaded = Contacts::load(storage, EventBus::new());
        let a = reloaded.get(&ContactId("a".into())).unwrap();
        assert_eq!(a.name, "Mum's phone");
        assert!(!a.online, "presence is not persisted");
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
    fn blocking_revokes_trust() {
        let (c, _) = contacts();
        let id = ContactId("a".into());
        c.set_blocked(&id, true).unwrap();
        let a = c.get(&id).unwrap();
        assert!(a.blocked && !a.trusted);
    }

    #[test]
    fn set_kind_marks_my_device() {
        let (c, _) = contacts();
        let id = ContactId("a".into());
        c.set_kind(&id, ContactKind::MyDevice).unwrap();
        assert_eq!(c.get(&id).unwrap().kind, ContactKind::MyDevice);
    }

    #[test]
    fn forget_removes_once() {
        let (c, _) = contacts();
        let id = ContactId("a".into());
        c.forget(&id).unwrap();
        assert!(c.list().is_empty());
        assert!(c.forget(&id).is_err());
    }

    #[tokio::test]
    async fn pair_by_link_rejects_foreign_links() {
        let (c, _) = contacts();
        let err = c.pair_by_link("https://example.com").await.unwrap_err();
        assert!(matches!(err, CoreError::InvalidInput { .. }));
    }
}
