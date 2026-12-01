//! Waft's core. The shell (`src-tauri`) and the browser build (`waft-web`) talk
//! only to [`Core`]; everything else here is its interface's vocabulary.
//!
//! Modules: Transfer, Contacts, Nearby, Outbox, History, Settings. Seams:
//! [`Platform`] and [`Storage`], with one adapter per platform.

mod contacts;
mod error;
mod event;
mod history;
mod nearby;
mod net;
mod outbox;
mod platform;
mod settings;
mod transfer;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::sync::broadcast;

pub use contacts::{Contact, ContactId, ContactKind, InviteLink};
pub use error::{CoreError, Result};
pub use event::CoreEvent;
pub use history::HistoryEntry;
pub use nearby::NearbyDevice;
pub use net::CONTROL_ALPN;
pub use outbox::{OutboxEntry, OutboxId, OutboxState};
#[cfg(not(target_family = "wasm"))]
pub use platform::FileStorage;
pub use platform::{MemoryStorage, Notification, Platform, Storage};
pub use settings::{Discoverability, DownloadDir, Settings, SettingsPatch, Theme};
pub use transfer::{
    Direction, ItemSource, ItemSummary, Offer, ReceiveSink, Recipient, RecipientState, Route,
    SendItem, TransferChange, TransferEvent, TransferId, TransferOutcome,
};

/// This device as others see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct MyDevice {
    /// The device key, shown in full when comparing devices.
    pub id: String,
    pub name: String,
}

/// The facade. Create one per process with [`Core::start`].
pub struct Core {
    platform: Arc<dyn Platform>,
    events: event::EventBus,
    node: net::Node,
    settings: settings::SettingsStore,
    history: Arc<history::History>,
    transfers: transfer::Transfers,
    contacts: contacts::Contacts,
    nearby: nearby::Nearby,
    outbox: outbox::Outbox,
}

impl Core {
    /// Loads persisted state and starts the network endpoint.
    pub async fn start(platform: Arc<dyn Platform>, storage: Arc<dyn Storage>) -> Result<Self> {
        let events = event::EventBus::new();
        let history = Arc::new(history::History::load(storage.clone(), events.clone()));
        let node = net::Node::start(platform.as_ref()).await?;
        Ok(Self {
            settings: settings::SettingsStore::load(storage.clone(), events.clone()),
            transfers: transfer::Transfers::new(events.clone(), history.clone()),
            contacts: contacts::Contacts::load(storage.clone(), events.clone()),
            nearby: nearby::Nearby::new(),
            outbox: outbox::Outbox::load(storage, events.clone()),
            history,
            node,
            events,
            platform,
        })
    }

    /// Every [`CoreEvent`] from now on. A subscriber that falls behind skips ahead.
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events.subscribe()
    }

    pub fn my_device(&self) -> MyDevice {
        let name = self.settings.get().device_name;
        MyDevice {
            id: self.node.device_id(),
            name: if name.is_empty() {
                self.platform.default_device_name()
            } else {
                name
            },
        }
    }

    /// Tells the endpoint the network changed. Android must call this from its
    /// connectivity callback; iroh can't see changes there itself.
    pub async fn network_changed(&self) {
        self.node.network_changed().await;
    }

    pub async fn shutdown(&self) {
        self.node.shutdown().await;
    }

    // Transfer

    pub async fn send(&self, items: Vec<SendItem>, to: Recipient) -> Result<TransferId> {
        if let Recipient::Contact { id } = &to {
            self.usable_contact(id)?;
        }
        self.transfers.send(items, to).await
    }

    pub async fn receive(&self, offer: Offer, sink: ReceiveSink) -> Result<TransferId> {
        self.transfers.receive(offer, sink).await
    }

    pub fn cancel_transfer(&self, id: &TransferId) -> Result<()> {
        self.transfers.cancel(id)
    }

    // Contacts

    pub fn contacts(&self) -> Vec<Contact> {
        self.contacts.list()
    }

    pub async fn pair_by_code(&self, code: &str) -> Result<Contact> {
        self.contacts.pair_by_code(code).await
    }

    pub async fn pair_by_link(&self, link: &str) -> Result<Contact> {
        self.contacts.pair_by_link(link).await
    }

    pub async fn create_invite_link(&self) -> Result<InviteLink> {
        self.contacts.create_invite_link().await
    }

    pub fn rename_contact(&self, id: &ContactId, name: &str) -> Result<()> {
        self.contacts.rename(id, name)
    }

    pub fn set_contact_trusted(&self, id: &ContactId, trusted: bool) -> Result<()> {
        self.contacts.set_trusted(id, trusted)
    }

    /// Marks a contact as one of my devices or someone else's.
    pub fn set_contact_kind(&self, id: &ContactId, kind: ContactKind) -> Result<()> {
        self.contacts.set_kind(id, kind)
    }

    pub fn set_contact_blocked(&self, id: &ContactId, blocked: bool) -> Result<()> {
        self.contacts.set_blocked(id, blocked)
    }

    pub fn forget_contact(&self, id: &ContactId) -> Result<()> {
        self.contacts.forget(id)
    }

    // Nearby

    pub fn nearby(&self) -> Vec<NearbyDevice> {
        self.nearby.list()
    }

    pub fn set_discoverability(&self, value: Discoverability) -> Result<Settings> {
        self.settings.patch(SettingsPatch {
            discoverability: Some(value),
            ..SettingsPatch::default()
        })
    }

    pub async fn request_nearby_pair(&self, device_id: &str) -> Result<()> {
        self.nearby.request_pair(device_id).await
    }

    // Outbox

    pub fn outbox(&self) -> Vec<OutboxEntry> {
        self.outbox.list()
    }

    pub fn enqueue(&self, contact: ContactId, items: Vec<SendItem>) -> Result<OutboxEntry> {
        self.usable_contact(&contact)?;
        self.outbox.enqueue(contact, items)
    }

    pub fn cancel_outbox(&self, id: &OutboxId) -> Result<()> {
        self.outbox.cancel(id)
    }

    // History

    pub fn history(&self) -> Vec<HistoryEntry> {
        self.history.list()
    }

    pub fn clear_history(&self) -> Result<()> {
        self.history.clear()
    }

    // Settings

    pub fn settings(&self) -> Settings {
        self.settings.get()
    }

    pub fn patch_settings(&self, patch: SettingsPatch) -> Result<Settings> {
        self.settings.patch(patch)
    }

    fn usable_contact(&self, id: &ContactId) -> Result<Contact> {
        let contact = self.contacts.get(id).ok_or_else(|| CoreError::NotFound {
            what: "contact".into(),
        })?;
        if contact.blocked {
            return Err(CoreError::InvalidInput {
                reason: "this contact is blocked".into(),
            });
        }
        Ok(contact)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct TestPlatform {
        secrets: Mutex<Vec<(String, Vec<u8>)>>,
    }

    impl Platform for TestPlatform {
        fn default_device_name(&self) -> String {
            "Test device".into()
        }

        fn load_secret(&self, name: &str) -> Result<Option<Vec<u8>>> {
            let secrets = self.secrets.lock().unwrap();
            Ok(secrets
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, s)| s.clone()))
        }

        fn store_secret(&self, name: &str, secret: &[u8]) -> Result<()> {
            self.secrets
                .lock()
                .unwrap()
                .push((name.into(), secret.to_vec()));
            Ok(())
        }

        fn notify(&self, _: Notification) {}

        fn keep_alive(&self, _: bool) {}
    }

    #[tokio::test]
    async fn facade_keeps_identity_and_reports_changes() {
        let platform = Arc::new(TestPlatform::default());
        let storage = Arc::new(MemoryStorage::default());
        let core = Core::start(platform.clone(), storage.clone())
            .await
            .unwrap();
        let mut rx = core.subscribe();

        let me = core.my_device();
        assert_eq!(me.name, "Test device");

        core.patch_settings(SettingsPatch {
            device_name: Some("Desk".into()),
            ..SettingsPatch::default()
        })
        .unwrap();
        assert!(
            matches!(rx.recv().await.unwrap(), CoreEvent::Settings(s) if s.device_name == "Desk")
        );
        assert_eq!(core.my_device().name, "Desk");

        let unknown = ContactId("nobody".into());
        assert!(matches!(
            core.enqueue(unknown, vec![]),
            Err(CoreError::NotFound { .. })
        ));
        assert!(matches!(
            core.receive(Offer { ticket: "x".into() }, ReceiveSink::DownloadDir)
                .await,
            Err(CoreError::Unimplemented { .. })
        ));
        core.shutdown().await;

        // Same platform, same key: the device id survives a restart.
        let again = Core::start(platform, storage).await.unwrap();
        assert_eq!(again.my_device().id, me.id);
        assert_eq!(again.settings().device_name, "Desk");
        again.shutdown().await;
    }
}
