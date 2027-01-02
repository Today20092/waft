//! App tokens (ADR 0022): what one app that isn't Waft may do here, over
//! PeerDrop v2 or v1. A token opens one direction and one folder or file.
//! `peerdrop` keeps and checks them; this makes, lists and revokes them.

#[cfg(not(target_family = "wasm"))]
use std::collections::HashMap;
#[cfg(not(target_family = "wasm"))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(not(target_family = "wasm"))]
use std::sync::{Arc, Mutex};

use peerdrop::link::{Link, Mode};
use peerdrop::state::State;
#[cfg(not(target_family = "wasm"))]
use peerdrop::state::{Files, StateError, Storage};
use peerdrop::token::{Grant, Policy, Token};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::Inner;
use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::net;
#[cfg(not(target_family = "wasm"))]
use crate::platform::lock;

/// What a token lets its app do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AppAccess {
    /// Send files into `folder`; `None` is the Download folder.
    Send { folder: Option<String> },
    /// Fetch what is at `path`, as it is then.
    Fetch { path: String },
}

impl From<&Grant> for AppAccess {
    fn from(grant: &Grant) -> Self {
        match grant {
            Grant::Push(folder) => Self::Send {
                folder: Some(folder.clone()).filter(|f| !f.is_empty()),
            },
            Grant::Pull(path) => Self::Fetch { path: path.clone() },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NewAppToken {
    /// Which app it is for, in the owner's words.
    pub label: String,
    pub access: AppAccess,
    /// Asks before each delivery. Only for sending: a fetch never asks.
    pub ask: bool,
    pub expires_at_ms: Option<u64>,
    /// How many deliveries it is good for.
    pub max_uses: Option<u32>,
}

/// A token, without its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppToken {
    pub id: String,
    pub label: String,
    pub access: AppAccess,
    pub ask: bool,
    pub created_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub max_uses: Option<u32>,
    /// How many of `max_uses` are gone; without a limit nobody counts.
    pub uses: u32,
}

/// A new token, and the link that holds its secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AppTokenLink {
    pub token: AppToken,
    pub link: String,
    /// Same credential for apps that only understand v1 links.
    #[serde(rename = "legacyLink")]
    pub legacy_link: String,
}

// The link must not reach a log.
impl std::fmt::Debug for AppTokenLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppTokenLink")
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

/// Batches `will-*` intent appends into one write and `sync_data` per commit
/// batch, before any file in that batch is renamed into place.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct IntentBatcher {
    backing: Option<(PathBuf, Arc<Files>)>,
    /// Keys currently inside a batch commit scope, with lines awaiting flush.
    pending: Mutex<HashMap<String, Vec<String>>>,
    /// Serializes disk I/O so flushed batches and `load`/`save`/`remove` stay ordered.
    io_lock: Mutex<()>,
}

#[cfg(not(target_family = "wasm"))]
impl IntentBatcher {
    fn backed(dir: PathBuf, files: Arc<Files>) -> Self {
        Self {
            backing: Some((dir, files)),
            pending: Mutex::default(),
            io_lock: Mutex::default(),
        }
    }

    pub(crate) fn noop() -> Self {
        Self {
            backing: None,
            pending: Mutex::default(),
            io_lock: Mutex::default(),
        }
    }

    /// Starts buffering `append` calls for `key` until the returned guard is
    /// flushed. Dropping the guard without flushing discards buffered lines.
    pub(crate) fn begin(self: &Arc<Self>, key: String) -> IntentBatchGuard {
        let active = self.backing.is_some();
        if active {
            lock(&self.pending).entry(key.clone()).or_default();
        }
        IntentBatchGuard {
            batcher: self.clone(),
            key,
            active,
        }
    }

    /// Ends the batch for `key` and flushes all buffered lines durably to disk.
    fn finish_batch(&self, key: &str) -> peerdrop::state::Result<()> {
        let _io = lock(&self.io_lock);
        let lines = lock(&self.pending).remove(key).unwrap_or_default();
        self.write_lines_locked(key, &lines)
    }

    /// Flushes any buffered lines for `key` while keeping `io_lock` held.
    fn flush_key_locked(&self, key: &str) -> peerdrop::state::Result<()> {
        let lines = {
            let mut pending = lock(&self.pending);
            pending.get_mut(key).map(std::mem::take).unwrap_or_default()
        };
        self.write_lines_locked(key, &lines)
    }

    fn flush_prefix_locked(&self, prefix: &str) -> peerdrop::state::Result<()> {
        let drained: Vec<(String, Vec<String>)> = {
            let mut pending = lock(&self.pending);
            pending
                .iter_mut()
                .filter(|(k, v)| k.starts_with(prefix) && !v.is_empty())
                .map(|(k, v)| (k.clone(), std::mem::take(v)))
                .collect()
        };
        for (key, lines) in drained {
            self.write_lines_locked(&key, &lines)?;
        }
        Ok(())
    }

    fn write_lines_locked(&self, key: &str, lines: &[String]) -> peerdrop::state::Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let Some((dir, files)) = &self.backing else {
            return Ok(());
        };
        let joined = lines.join("\n");
        let path = state_path(dir, key)?;
        match std::fs::OpenOptions::new().append(true).open(&path) {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(format!("\n{joined}").as_bytes())
                    .and_then(|()| file.sync_data())
                    .map_err(StateError::new)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => files.save(key, &joined),
            Err(e) => Err(StateError::new(e)),
        }
    }
}

/// Keeps `key` buffering appends until [`Self::flush`] writes and syncs them.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct IntentBatchGuard {
    batcher: Arc<IntentBatcher>,
    key: String,
    active: bool,
}

#[cfg(not(target_family = "wasm"))]
impl IntentBatchGuard {
    pub(crate) fn flush(mut self) -> peerdrop::state::Result<()> {
        self.active = false;
        self.batcher.finish_batch(&self.key)
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for IntentBatchGuard {
    fn drop(&mut self) {
        if self.active {
            lock(&self.batcher.pending).remove(&self.key);
        }
    }
}

#[cfg(not(target_family = "wasm"))]
fn state_path(dir: &Path, key: &str) -> peerdrop::state::Result<PathBuf> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    if key.is_empty() || !key.bytes().all(plain) {
        return Err(StateError(format!("bad key {key:?}")));
    }
    Ok(dir.join(format!("{key}.json")))
}

/// Wraps `peerdrop::state::Files` so batch commits can coalesce intent lines
/// into one durable append before renaming any file in the batch.
#[cfg(not(target_family = "wasm"))]
struct WaftStateStorage {
    files: Arc<Files>,
    batcher: Arc<IntentBatcher>,
}

#[cfg(not(target_family = "wasm"))]
impl Storage for WaftStateStorage {
    fn load(&self, key: &str) -> peerdrop::state::Result<Option<String>> {
        let _io = lock(&self.batcher.io_lock);
        self.batcher.flush_key_locked(key)?;
        self.files.load(key)
    }

    fn save(&self, key: &str, value: &str) -> peerdrop::state::Result<()> {
        let _io = lock(&self.batcher.io_lock);
        self.batcher.flush_key_locked(key)?;
        self.files.save(key, value)
    }

    fn append(&self, key: &str, line: &str) -> peerdrop::state::Result<()> {
        {
            let mut pending = lock(&self.batcher.pending);
            if let Some(lines) = pending.get_mut(key) {
                lines.push(line.to_owned());
                return Ok(());
            }
        }
        let _io = lock(&self.batcher.io_lock);
        self.files.append(key, line)
    }

    fn remove(&self, key: &str) -> peerdrop::state::Result<()> {
        let _io = lock(&self.batcher.io_lock);
        lock(&self.batcher.pending).remove(key);
        self.files.remove(key)
    }

    fn list(&self, prefix: &str) -> peerdrop::state::Result<Vec<String>> {
        let _io = lock(&self.batcher.io_lock);
        self.batcher.flush_prefix_locked(prefix)?;
        self.files.list(prefix)
    }

    fn exclusive(&self) -> peerdrop::state::Result<Box<dyn std::any::Any>> {
        self.files.exclusive()
    }
}

/// The tokens and deliveries kept under `dir`; in memory without one.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn open_with_batcher(dir: Option<PathBuf>) -> Result<(State, Arc<IntentBatcher>)> {
    if let Some(dir) = dir {
        let peerdrop_dir = dir.join("peerdrop");
        let files = Arc::new(Files::open(&peerdrop_dir).map_err(CoreError::storage)?);
        let batcher = Arc::new(IntentBatcher::backed(peerdrop_dir, files.clone()));
        let state = State::new(WaftStateStorage {
            files,
            batcher: batcher.clone(),
        });
        // Request links close with the app: the last run's stop working.
        for token in state.tokens().unwrap_or_default() {
            if is_request(&token) {
                let _ = state.revoke(&token.id());
            }
        }
        return Ok((state, batcher));
    }
    Ok((
        State::new(peerdrop::state::Memory::default()),
        Arc::new(IntentBatcher::noop()),
    ))
}

/// The tokens and deliveries kept under `dir`; in memory without one.
#[cfg(any(test, target_family = "wasm"))]
pub(crate) fn open(dir: Option<PathBuf>) -> Result<State> {
    #[cfg(not(target_family = "wasm"))]
    {
        Ok(open_with_batcher(dir)?.0)
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = dir;
        Ok(State::new(peerdrop::state::Memory::default()))
    }
}

/// A request link's token (#140, #644): its holder sends into the Download
/// folder, unasked, until `expires_ms`.
pub(crate) fn request_token(expires_ms: u64) -> Token {
    let mut token = Token::new(Grant::Push(String::new()), Policy::AutoAccept);
    token.expires_ms = Some(expires_ms);
    token
}

/// Whether `token` is a request link's: only an app's token has a label.
pub(crate) fn is_request(token: &Token) -> bool {
    token.label.is_none()
}

impl Inner {
    pub(crate) async fn create_app_token(&self, new: NewAppToken) -> Result<AppTokenLink> {
        if cfg!(target_family = "wasm") {
            // TODO(waft): a page can't be reached once it is closed, and keeps no state for this.
            return Err(CoreError::unimplemented("app tokens in the browser"));
        }
        let label = crate::text::clean_name(&new.label);
        if label.is_empty() {
            return Err(CoreError::invalid("say which app this is for"));
        }
        if new.expires_at_ms.is_some_and(|at| at <= now_ms()) {
            return Err(CoreError::invalid("that time has passed"));
        }
        if new.max_uses == Some(0) {
            return Err(CoreError::invalid("it must be good for one use or more"));
        }
        let (grant, mode) = match new.access {
            AppAccess::Send { folder } => (Grant::Push(folder.unwrap_or_default()), Mode::Push),
            AppAccess::Fetch { .. } if new.ask => {
                return Err(CoreError::invalid("fetching can't ask first"));
            }
            AppAccess::Fetch { path } => {
                self.describe(vec![path.clone()]).await?;
                (Grant::Pull(path), Mode::Pull)
            }
        };
        let policy = if new.ask {
            Policy::Ask
        } else {
            Policy::AutoAccept
        };
        net::wait_for_relay(&self.node.endpoint).await;
        let addr = net::dialable_addr(&self.node.endpoint).await?;
        let mut token = Token::new(grant, policy);
        token.label = Some(label);
        token.expires_ms = new.expires_at_ms;
        token.max_uses = new.max_uses;
        self.app_state.issue(&token).map_err(CoreError::storage)?;
        let mut link = Link::new(self.node.device_id(), mode);
        link.relays = addr.relay_urls().map(ToString::to_string).collect();
        link.addrs = addr.ip_addrs().copied().collect();
        link.token = Some(token.secret.clone());
        Ok(AppTokenLink {
            // A v2 link: an app that reads it speaks v2, and the token works
            // in both versions.
            link: peerdrop::v2::link::expose(&link),
            legacy_link: link.expose(),
            token: self.app_token(token),
        })
    }

    pub(crate) fn app_tokens(&self) -> Result<Vec<AppToken>> {
        let tokens = self.app_state.tokens().map_err(CoreError::storage)?;
        let apps = tokens.into_iter().filter(|t| !is_request(t));
        Ok(apps.map(|t| self.app_token(t)).collect())
    }

    pub(crate) fn revoke_app_token(&self, id: &str) -> Result<()> {
        // Gone already is what was asked for.
        self.app_state
            .revoke(id)
            .map(drop)
            .map_err(CoreError::storage)
    }

    fn app_token(&self, token: Token) -> AppToken {
        let id = token.id();
        AppToken {
            uses: self.app_state.uses(&id).unwrap_or(0) as u32,
            id,
            label: token.label.unwrap_or_default(),
            access: AppAccess::from(&token.grant),
            ask: token.policy == Policy::Ask,
            created_at_ms: token.created_ms,
            expires_at_ms: token.expires_ms,
            max_uses: token.max_uses,
        }
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Without it two Waft processes could undo each other's pairings.
    #[test]
    fn the_wrapped_store_still_locks_out_other_processes() {
        let dir = tempfile::tempdir().unwrap();
        let files = Arc::new(Files::open(dir.path()).unwrap());
        let batcher = Arc::new(IntentBatcher::backed(dir.path().into(), files.clone()));
        let storage = WaftStateStorage { files, batcher };
        let other = Files::open(dir.path())
            .unwrap()
            .wait_at_most(std::time::Duration::ZERO);

        let held = storage.exclusive().unwrap();
        assert!(other.exclusive().is_err_and(|e| e.is_locked()));
        drop(held);
        assert!(other.exclusive().is_ok());
    }

    #[test]
    fn intent_batcher_coalesces_flushes_and_preserves_consistency() {
        let dir = tempfile::tempdir().unwrap();
        let peerdrop_dir = dir.path().join("peerdrop");
        let files = Arc::new(Files::open(&peerdrop_dir).unwrap());
        let batcher = Arc::new(IntentBatcher::backed(peerdrop_dir, files.clone()));
        let storage = WaftStateStorage {
            files: files.clone(),
            batcher: batcher.clone(),
        };
        let key = "will-got-0123456789abcdef0123456789abcdef";

        // Batch 1: buffered in memory until flush, then created durably on disk.
        let guard = batcher.begin(key.to_owned());
        storage.append(key, "line1").unwrap();
        storage.append(key, "line2").unwrap();
        assert_eq!(files.load(key).unwrap(), None);
        guard.flush().unwrap();
        assert_eq!(files.load(key).unwrap().as_deref(), Some("line1\nline2"));

        // Batch 2: appends to existing file in one write + sync_data.
        let guard = batcher.begin(key.to_owned());
        storage.append(key, "line3").unwrap();
        storage.append(key, "line4").unwrap();
        // `load` through WaftStateStorage flushes pending lines first.
        assert_eq!(
            storage.load(key).unwrap().as_deref(),
            Some("line1\nline2\nline3\nline4")
        );
        storage.append(key, "line5").unwrap();
        guard.flush().unwrap();
        assert_eq!(
            files.load(key).unwrap().as_deref(),
            Some("line1\nline2\nline3\nline4\nline5")
        );

        // Dropped guard without flush discards buffered lines and exits batch mode.
        {
            let _guard = batcher.begin(key.to_owned());
            storage.append(key, "discarded").unwrap();
        }
        storage.append(key, "direct").unwrap();
        assert_eq!(
            files.load(key).unwrap().as_deref(),
            Some("line1\nline2\nline3\nline4\nline5\ndirect")
        );

        storage.remove(key).unwrap();
        assert_eq!(files.load(key).unwrap(), None);
    }
}
