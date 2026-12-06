//! Drop folders (#158): a folder on this desktop whose new files go to one
//! Contact or My device by themselves, through the Outbox while it is offline.
//! One way: what happens to a file after it is sent doesn't reach the receiver.
//!
//! Its offers name the folder (#159). The receiver asks once ("Sara wants to
//! keep sending you files from Scans"); a yes is kept on the Contact, and
//! later sends from that folder arrive unasked until it is stopped. A no
//! pauses the folder here until its owner tries again.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::contacts::{Contact, ContactId};
use crate::event::{CoreEvent, EventBus};
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{ReceiveSink, TransferId};
use crate::wire::DropTag;
use crate::{CoreError, DeviceKind, Inner, Result};

const KEY: &str = "drop_folders";

/// A folder whose new files are sent to `contact` once they stop changing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DropFolder {
    /// Stable across restarts, so a receiver can tell Drop folders apart (#159).
    pub id: String,
    pub path: String,
    pub contact: ContactId,
    /// The receiver said no: nothing goes until [`crate::Core::resume_drop_folder`].
    #[serde(default)]
    pub declined: bool,
}

impl DropFolder {
    /// How its offers name it: the id and the folder's own name.
    fn tag(&self) -> DropTag {
        let path = std::path::Path::new(&self.path);
        DropTag {
            id: self.id.clone(),
            name: path
                .file_name()
                .map_or_else(|| self.path.clone(), |n| n.to_string_lossy().into_owned()),
        }
    }
}

/// A contact's Drop folder this device said yes to; its sends save into `save_to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedDropFolder {
    /// The sender's id for it, from its offers.
    pub id: String,
    pub name: String,
    pub save_to: ReceiveSink,
}

pub(crate) struct DropFolders {
    storage: Arc<dyn Storage>,
    events: EventBus,
    list: Mutex<Vec<DropFolder>>,
}

impl DropFolders {
    pub(crate) fn load(storage: Arc<dyn Storage>, events: EventBus) -> Self {
        Self {
            list: Mutex::new(load_json(storage.as_ref(), KEY)),
            storage,
            events,
        }
    }

    pub(crate) fn list(&self) -> Vec<DropFolder> {
        lock(&self.list).clone()
    }

    /// Changes the list, saves it and tells the UI; nothing changes if saving fails.
    fn change(&self, f: impl FnOnce(&mut Vec<DropFolder>) -> Result<()>) -> Result<()> {
        let mut list = lock(&self.list);
        let mut next = list.clone();
        f(&mut next)?;
        save_json(self.storage.as_ref(), KEY, &next)?;
        *list = next;
        self.events.emit(CoreEvent::DropFolders(list.clone()));
        Ok(())
    }

    /// How a send from the Drop folder `id` names it; `None` once removed.
    pub(crate) fn tag(&self, id: &str) -> Option<DropTag> {
        lock(&self.list)
            .iter()
            .find(|f| f.id == id)
            .map(DropFolder::tag)
    }

    /// The receiver said no to a send from `id`: pause it.
    pub(crate) fn declined(&self, id: &str) {
        let _ = self.set_declined(id, true);
    }

    pub(crate) fn set_declined(&self, id: &str, declined: bool) -> Result<()> {
        self.change(|list| {
            let folder = list
                .iter_mut()
                .find(|f| f.id == id)
                .ok_or_else(|| CoreError::not_found("drop folder"))?;
            folder.declined = declined;
            Ok(())
        })
    }

    pub(crate) fn remove(&self, id: &str) -> Result<()> {
        self.change(|list| {
            let before = list.len();
            list.retain(|f| f.id != id);
            if list.len() == before {
                return Err(CoreError::not_found("drop folder"));
            }
            Ok(())
        })
    }

    /// A forgotten Contact's Drop folders go with it.
    pub(crate) fn forget_contact(&self, contact: &ContactId) -> Result<()> {
        if lock(&self.list).iter().all(|f| &f.contact != contact) {
            return Ok(());
        }
        self.change(|list| {
            list.retain(|f| &f.contact != contact);
            Ok(())
        })
    }
}

impl Inner {
    /// Watches `path` from now on; files already in it stay unsent.
    pub(crate) fn add_drop_folder(&self, contact: &ContactId, path: String) -> Result<DropFolder> {
        if cfg!(target_family = "wasm") || self.platform.device_kind() != DeviceKind::Computer {
            return Err(CoreError::invalid("only desktops have Drop folders"));
        }
        self.usable_contact(contact)?;
        if !std::path::Path::new(&path).is_dir() {
            return Err(CoreError::invalid("that folder isn't there"));
        }
        let folder = DropFolder {
            id: TransferId::random().0,
            path,
            contact: contact.clone(),
            declined: false,
        };
        self.drop_folders.change(|list| {
            list.push(folder.clone());
            Ok(())
        })?;
        Ok(folder)
    }

    /// Where a send tagged `tag` from `contact` saves unasked, if this device
    /// said yes to that Drop folder.
    pub(crate) fn accepted_drop_folder(
        &self,
        contact: &Contact,
        tag: &DropTag,
    ) -> Option<ReceiveSink> {
        if contact.blocked || tag.id.is_empty() {
            return None;
        }
        let accepted = contact
            .accepted_drop_folders
            .iter()
            .find(|a| a.id == tag.id)?;
        Some(accepted.save_to.clone())
    }

    /// Remembers a yes to `contact`'s Drop folder `tag`, saving into `save_to`.
    pub(crate) fn accept_drop_folder(
        &self,
        contact: &ContactId,
        tag: DropTag,
        save_to: ReceiveSink,
    ) {
        if tag.id.is_empty() {
            return;
        }
        let saved = self.contacts.update(contact, |c| {
            c.accepted_drop_folders.retain(|a| a.id != tag.id);
            c.accepted_drop_folders.push(AcceptedDropFolder {
                id: tag.id,
                name: tag.name,
                save_to,
            });
        });
        if let Err(e) = saved {
            tracing::warn!("couldn't keep a Drop folder's yes: {e}");
        }
    }

    /// Stops accepting `contact`'s Drop folder `id`: its next send asks again.
    pub(crate) fn stop_drop_folder(&self, contact: &ContactId, id: &str) -> Result<()> {
        let known = self
            .contacts
            .get(contact)
            .is_some_and(|c| c.accepted_drop_folders.iter().any(|a| a.id == id));
        if !known {
            return Err(CoreError::not_found("drop folder"));
        }
        self.contacts
            .update(contact, |c| c.accepted_drop_folders.retain(|a| a.id != id))
    }

    /// Sends files settled in `folder`, or queues them while its contact is
    /// offline; either way its offer names the folder.
    #[cfg(not(target_family = "wasm"))]
    async fn send_drop(self: &Arc<Self>, folder: &DropFolder, paths: Vec<String>) -> Result<()> {
        let items = self.describe(paths).await?;
        let contact = &folder.contact;
        if !self.usable_contact(contact)?.online {
            self.outbox
                .enqueue_from(contact.clone(), items, Some(folder.id.clone()))?;
            return Ok(());
        }
        let mut content = self.import(&items).await?;
        content.drop_folder = Some(folder.tag());
        let to = vec![crate::Recipient::Contact {
            id: contact.clone(),
        }];
        self.send_imported(Arc::new(content), items, to, true)?;
        Ok(())
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) use watch::run;

#[cfg(not(target_family = "wasm"))]
mod watch {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Weak;
    use std::time::{Duration, Instant, SystemTime};

    use crate::Inner;

    /// How long a file's size and modified time must hold before it goes.
    const SETTLE: Duration = Duration::from_millis(if cfg!(test) { 800 } else { 3000 });
    const TICK: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 1000 });

    type Stamp = (u64, SystemTime);

    struct Watched {
        /// Each file as it was last sent, or when watching began.
        sent: HashMap<PathBuf, Stamp>,
        /// Files changed since, with when their current stamp was first seen.
        changing: HashMap<PathBuf, (Stamp, Instant)>,
    }

    /// Polls every Drop folder, and sends what settled in one tick as one send.
    // shortcut: polling, not OS file events; fine for a handful of folders,
    // move to a watcher crate if folders hold thousands of files.
    pub(crate) async fn run(inner: Weak<Inner>) {
        let mut watched: HashMap<String, Watched> = HashMap::new();
        loop {
            tokio::time::sleep(TICK).await;
            let Some(inner) = inner.upgrade() else { return };
            let folders = inner.drop_folders.list();
            watched.retain(|id, _| folders.iter().any(|f| &f.id == id));
            // Paused ones keep their state, so files saved meanwhile go on resume.
            for folder in folders.into_iter().filter(|f| !f.declined) {
                // An unreadable folder (a drive unplugged) waits until it is back.
                let Some(files) = scan(Path::new(&folder.path)) else {
                    continue;
                };
                let Some(state) = watched.get_mut(&folder.id) else {
                    // Catching up on files saved while Waft was closed is #160.
                    let changing = HashMap::new();
                    watched.insert(
                        folder.id,
                        Watched {
                            sent: files,
                            changing,
                        },
                    );
                    continue;
                };
                let ready = settled(state, files, Instant::now());
                if ready.is_empty() {
                    continue;
                }
                let inner = inner.clone();
                n0_future::task::spawn(async move {
                    if let Err(e) = inner.send_drop(&folder, ready).await {
                        tracing::warn!("drop folder send: {e}");
                    }
                });
            }
        }
    }

    /// The files whose stamp has held for [`SETTLE`]; they count as sent from now.
    fn settled(state: &mut Watched, files: HashMap<PathBuf, Stamp>, now: Instant) -> Vec<String> {
        state.changing.retain(|path, _| files.contains_key(path));
        let mut ready = Vec::new();
        for (path, stamp) in files {
            if state.sent.get(&path) == Some(&stamp) {
                state.changing.remove(&path);
                continue;
            }
            match state.changing.get(&path) {
                Some((last, since)) if *last == stamp => {
                    if now.duration_since(*since) >= SETTLE {
                        state.changing.remove(&path);
                        ready.push(path.to_string_lossy().into_owned());
                        state.sent.insert(path, stamp);
                    }
                }
                _ => {
                    state.changing.insert(path, (stamp, now));
                }
            }
        }
        ready
    }

    /// The folder's own files (not subfolders), skipping hidden, lock and
    /// part-downloaded ones. `None` when it can't be read.
    fn scan(dir: &Path) -> Option<HashMap<PathBuf, Stamp>> {
        let mut files = HashMap::new();
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let partial = [".crdownload", ".part", ".partial", ".download", ".tmp"]
                .iter()
                .any(|ext| name.to_lowercase().ends_with(ext));
            if name.starts_with('.') || name.starts_with("~$") || partial {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                files.insert(entry.path(), (meta.len(), modified));
            }
        }
        Some(files)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_file_goes_once_its_stamp_holds() {
            let path = PathBuf::from("a.txt");
            let t0 = Instant::now();
            let mut state = Watched {
                sent: HashMap::new(),
                changing: HashMap::new(),
            };
            let stamp = |size| HashMap::from([(path.clone(), (size, SystemTime::UNIX_EPOCH))]);
            assert!(settled(&mut state, stamp(1), t0).is_empty(), "new: wait");
            assert!(
                settled(&mut state, stamp(2), t0 + SETTLE).is_empty(),
                "grew: wait again"
            );
            let ready = settled(&mut state, stamp(2), t0 + SETTLE * 2);
            assert_eq!(ready, vec!["a.txt".to_owned()]);
            assert!(
                settled(&mut state, stamp(2), t0 + SETTLE * 4).is_empty(),
                "sent once"
            );
        }
    }
}
