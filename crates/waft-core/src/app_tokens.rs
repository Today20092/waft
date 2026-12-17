//! App tokens (ADR 0022): what one app that isn't Waft may do here, over
//! PeerDrop v2 or v1. A token opens one direction and one folder or file.
//! `peerdrop` keeps and checks them; this makes, lists and revokes them.

use std::path::PathBuf;

use peerdrop::link::{Link, Mode};
use peerdrop::state::State;
use peerdrop::token::{Grant, Policy, Token};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::Inner;
use crate::error::{CoreError, Result};
use crate::history::now_ms;
use crate::net;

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

/// The tokens and deliveries kept under `dir`; in memory without one.
pub(crate) fn open(dir: Option<PathBuf>) -> Result<State> {
    #[cfg(not(target_family = "wasm"))]
    if let Some(dir) = dir {
        let files = peerdrop::state::Files::open(dir.join("peerdrop"));
        let state = State::new(files.map_err(CoreError::storage)?);
        // Request links close with the app: the last run's stop working.
        for token in state.tokens().unwrap_or_default() {
            if is_request(&token) {
                let _ = state.revoke(&token.id());
            }
        }
        return Ok(state);
    }
    let _ = dir;
    Ok(State::new(peerdrop::state::Memory::default()))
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
