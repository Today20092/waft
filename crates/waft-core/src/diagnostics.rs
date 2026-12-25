//! Diagnostics: what a feedback report may attach, derived from History on
//! demand. Holds only error kinds and connection methods: never names, paths,
//! device keys or addresses.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::history::HistoryEntry;
use crate::nearby;
use crate::transfer::{Recipient, Route, TransferOutcome};

const MAX_ERRORS: usize = 10;
const MAX_METHODS: usize = 5;

/// How a transfer connected, in the words a report uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Method {
    Direct,
    Relay,
    LocalSend,
    Wormhole,
}

impl Method {
    pub(crate) fn of(entry: &HistoryEntry) -> Self {
        if entry.recipients.contains(&Recipient::Wormhole) {
            return Self::Wormhole;
        }
        let localsend = entry.recipients.iter().any(
            |r| matches!(r, Recipient::Nearby { device_id } if nearby::is_localsend(device_id)),
        );
        if localsend {
            Self::LocalSend
        } else if entry.route == Some(Route::Relay) {
            Self::Relay
        } else {
            Self::Direct
        }
    }
}

/// One failed transfer: the error's kind (the `CoreError` tag, never its
/// reason text) and how it connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RecentError {
    pub kind: String,
    pub method: Method,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    /// The latest History write failed. The next change retries it.
    pub history_not_saved: bool,
    /// The last failed transfers, newest first.
    pub recent_errors: Vec<RecentError>,
    /// How the last transfers connected, newest first.
    pub recent_methods: Vec<Method>,
}

/// Derives diagnostics from History's entries (newest first).
pub(crate) fn derive(entries: &[HistoryEntry]) -> Diagnostics {
    let recent_errors = entries
        .iter()
        .filter_map(|e| match &e.outcome {
            TransferOutcome::Failed { error } => Some(RecentError {
                kind: error_kind(error),
                method: Method::of(e),
            }),
            _ => None,
        })
        .take(MAX_ERRORS)
        .collect();
    let recent_methods = entries.iter().take(MAX_METHODS).map(Method::of).collect();
    Diagnostics {
        history_not_saved: false,
        recent_errors,
        recent_methods,
    }
}

/// The error's serde `kind` tag, so it always matches what the UI switches on.
fn error_kind(error: &crate::CoreError) -> String {
    serde_json::to_value(error)
        .ok()
        .and_then(|v| v.get("kind")?.as_str().map(str::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CoreError;
    use crate::contacts::ContactId;
    use crate::transfer::{Direction, TransferId};

    fn entry(recipient: Recipient, route: Option<Route>, outcome: TransferOutcome) -> HistoryEntry {
        HistoryEntry {
            id: TransferId("t".into()),
            direction: Direction::Send,
            items: Vec::new(),
            recipients: vec![recipient],
            route,
            outcome,
            started_at_ms: 0,
            finished_at_ms: 0,
            sources: Vec::new(),
            saved_to: None,
            peer_name: None,
            missed: Vec::new(),
            send_again_to: Vec::new(),
            next: Default::default(),
            stands_for: Vec::new(),
            unverified: false,
            held_root: None,
            already_here: false,
            needs_attention: false,
            retries: Default::default(),
            results: Default::default(),
            queued: Vec::new(),
            delivery: None,
        }
    }

    fn contact() -> Recipient {
        Recipient::Contact {
            id: ContactId("c".into()),
        }
    }

    fn failed(reason: &str) -> TransferOutcome {
        TransferOutcome::Failed {
            error: CoreError::Network {
                reason: reason.into(),
            },
        }
    }

    #[test]
    fn method_follows_recipient_then_route() {
        let ok = || TransferOutcome::Completed;
        assert_eq!(
            Method::of(&entry(Recipient::Wormhole, Some(Route::Relay), ok())),
            Method::Wormhole
        );
        let localsend = Recipient::Nearby {
            device_id: "localsend:abc".into(),
        };
        assert_eq!(
            Method::of(&entry(localsend, Some(Route::Relay), ok())),
            Method::LocalSend
        );
        let waft_nearby = Recipient::Nearby {
            device_id: "abc".into(),
        };
        assert_eq!(
            Method::of(&entry(waft_nearby, Some(Route::Local), ok())),
            Method::Direct
        );
        assert_eq!(
            Method::of(&entry(contact(), Some(Route::Relay), ok())),
            Method::Relay
        );
        assert_eq!(
            Method::of(&entry(contact(), Some(Route::Direct), ok())),
            Method::Direct
        );
        assert_eq!(Method::of(&entry(contact(), None, ok())), Method::Direct);
    }

    #[test]
    fn derives_error_kinds_without_reasons_and_caps_both_lists() {
        let mut entries = vec![entry(
            contact(),
            Some(Route::Relay),
            failed("C:/Users/me/secret.txt 10.0.0.2"),
        )];
        entries.extend((0..12).map(|_| entry(contact(), Some(Route::Direct), failed("x"))));
        entries.push(entry(contact(), None, TransferOutcome::Completed));

        let d = derive(&entries);
        assert_eq!(d.recent_errors.len(), MAX_ERRORS);
        assert_eq!(
            d.recent_errors[0],
            RecentError {
                kind: "network".into(),
                method: Method::Relay
            }
        );
        assert_eq!(d.recent_methods.len(), MAX_METHODS);
        assert_eq!(d.recent_methods[0], Method::Relay);
        let json = serde_json::to_string(&d).unwrap();
        assert!(!json.contains("secret"), "no reason text: {json}");
        assert!(json.contains("\"recentMethods\":[\"relay\""), "{json}");
    }

    #[test]
    fn completed_transfers_add_no_errors() {
        let d = derive(&[entry(Recipient::Wormhole, None, TransferOutcome::Cancelled)]);
        assert!(d.recent_errors.is_empty());
        assert_eq!(d.recent_methods, vec![Method::Wormhole]);
        assert_eq!(
            serde_json::to_string(&Method::LocalSend).unwrap(),
            "\"localSend\""
        );
    }
}
