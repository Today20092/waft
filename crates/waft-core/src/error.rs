use serde::{Deserialize, Serialize};
use specta::Type;

/// Every error the core reports to a shell or the UI.
///
/// Serialized as `{ "kind": "...", ...fields }` so the UI can switch on `kind`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CoreError {
    /// The thing the caller named does not exist (a contact, transfer or outbox entry).
    #[error("{what} not found")]
    NotFound { what: String },
    /// The caller passed something the core rejects; `reason` is safe to show.
    #[error("invalid input: {reason}")]
    InvalidInput { reason: String },
    /// The feature is designed but not built yet.
    #[error("{feature} is not implemented yet")]
    Unimplemented { feature: String },
    /// Reading or writing the core's persisted state failed.
    #[error("storage failed: {reason}")]
    Storage { reason: String },
    /// The network endpoint failed.
    #[error("network failed: {reason}")]
    Network { reason: String },
    /// A platform adapter (secrets, files, notifications) failed.
    #[error("platform failed: {reason}")]
    Platform { reason: String },
    /// Pairing is only for Waft devices; this Nearby device runs LocalSend.
    #[error("this device can't be paired")]
    NotPairable,
    /// The receiving device wants a PIN before it takes files.
    #[error("the device asks for a PIN")]
    PinRequired,
    /// The receiving device is busy with another transfer; try again later.
    #[error("the device is busy with another transfer")]
    Busy,
    /// The Wormhole code is wrong: the key exchange failed (a typo, or someone
    /// else's code). A code works once, so the sender needs a new one.
    #[error("the Wormhole code is wrong")]
    WrongCode,
    /// Every file of a send to send again was moved or deleted: pick them again.
    #[error("the files were moved or deleted")]
    FilesGone,
    /// What a send to try again would send is no longer what it was (#593):
    /// pick the files again.
    #[error("the files changed since they were sent")]
    FilesChanged,
    /// The request link a send used no longer works (#140): it expired, or
    /// its maker closed Waft. They need to make a new one.
    #[error("the link no longer works")]
    LinkExpired,
    /// Everything was sent, but the receiver's last reply never came: it may
    /// have saved the files or not.
    #[error("the delivery wasn't confirmed")]
    Unconfirmed,
    /// The other device asked, and nobody there said yes or no in time (#773).
    #[error("nobody answered yet")]
    NoAnswer,
    /// Cancelled after some of the items were saved: the rest weren't.
    #[error("the transfer was cancelled")]
    Cancelled,
}

impl CoreError {
    pub(crate) fn not_found(what: impl Into<String>) -> Self {
        Self::NotFound { what: what.into() }
    }

    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidInput {
            reason: reason.into(),
        }
    }

    pub(crate) fn unimplemented(feature: impl Into<String>) -> Self {
        Self::Unimplemented {
            feature: feature.into(),
        }
    }

    pub(crate) fn storage(reason: impl ToString) -> Self {
        Self::Storage {
            reason: reason.to_string(),
        }
    }

    pub(crate) fn network(reason: impl ToString) -> Self {
        Self::Network {
            reason: reason.to_string(),
        }
    }

    pub(crate) fn platform(reason: impl ToString) -> Self {
        Self::Platform {
            reason: reason.to_string(),
        }
    }
}

pub type Result<T, E = CoreError> = std::result::Result<T, E>;
