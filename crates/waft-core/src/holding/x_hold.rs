//! Holders over PeerDrop v2 (ADR 0022): the open experiment `x-hold`
//! (`docs/protocol/x-hold.md`). What a sender, a holder and a recipient tell
//! each other of a held send once it is held (a cancel, a release, the other
//! holders of a send kept twice, and how it ended with the recipient's
//! receipt) travels as `x-hold-…` messages on the session two devices keep.

use iroh::EndpointId;
use serde_json::{Map, Value, json};

use crate::error::{CoreError, Result};
use crate::held::{HeldOutcome, Receipt};
use crate::{Inner, net};

pub(crate) const X_HOLD: &str = "x-hold";
/// From a send's sender to its holder: drop it.
pub(crate) const X_HOLD_CANCEL: &str = "x-hold-cancel";
/// From a send's sender to its holder: a copy kept beside a direct offer may
/// be offered from now on.
pub(crate) const X_HOLD_RELEASE: &str = "x-hold-release";
/// Between a send's sender and its holders: the other holders keeping it.
pub(crate) const X_HOLD_COPIES: &str = "x-hold-copies";
/// From a holder, or the recipient, to the sender: how the send ended.
pub(crate) const X_HOLD_ENDED: &str = "x-hold-ended";
/// What a Waft device lists in its `hello` for holding.
pub(crate) const KINDS: [&str; 5] = [
    X_HOLD,
    X_HOLD_CANCEL,
    X_HOLD_RELEASE,
    X_HOLD_COPIES,
    X_HOLD_ENDED,
];

/// Holding control messages exchanged over `x-hold-…`.
#[derive(Debug)]
pub(crate) enum HoldRequest {
    Cancel {
        root: String,
        for_device: String,
    },
    Release {
        root: String,
        for_device: String,
    },
    Copies {
        root: String,
        for_device: String,
        copies: Vec<String>,
    },
    Ended {
        root: String,
        for_device: String,
        outcome: HeldOutcome,
        receipt: Option<Receipt>,
        outdated: bool,
    },
}

/// Replies to [`HoldRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoldReply {
    Done,
    Refused,
    Unsupported,
}

fn outcome_name(outcome: HeldOutcome, outdated: bool) -> &'static str {
    match outcome {
        _ if outdated => "outdated",
        HeldOutcome::Delivered => "delivered",
        // With `no_answer` beside it, which an older Waft doesn't read.
        HeldOutcome::Declined | HeldOutcome::NoAnswer => "declined",
        HeldOutcome::Expired => "expired",
        HeldOutcome::Removed => "removed",
        HeldOutcome::Outdated => "outdated",
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

/// The message carrying `request`.
pub(crate) fn message(request: &HoldRequest) -> Option<(&'static str, Map<String, Value>)> {
    let (kind, body) = match request {
        HoldRequest::Cancel { root, for_device } => {
            (X_HOLD_CANCEL, json!({ "id": root, "for": for_device }))
        }
        HoldRequest::Release { root, for_device } => {
            (X_HOLD_RELEASE, json!({ "id": root, "for": for_device }))
        }
        HoldRequest::Copies {
            root,
            for_device,
            copies,
        } => (
            X_HOLD_COPIES,
            json!({ "id": root, "for": for_device, "copies": copies }),
        ),
        HoldRequest::Ended {
            root,
            for_device,
            outcome,
            receipt,
            outdated,
        } => {
            let mut body = json!({
                "id": root,
                "for": for_device,
                "outcome": outcome_name(*outcome, *outdated),
            });
            if *outcome == HeldOutcome::NoAnswer {
                body["no_answer"] = json!(true);
            }
            if let Some(r) = receipt {
                body["receipt"] = json!({ "by": r.by.to_string(), "sig": hex(&r.sig) });
            }
            (X_HOLD_ENDED, body)
        }
    };
    Some((kind, body.as_object()?.clone()))
}

/// The request a message carries; `None` for one that doesn't read as one.
pub(crate) fn request(kind: &str, body: &Map<String, Value>) -> Option<HoldRequest> {
    let text = |key: &str| body.get(key)?.as_str().map(str::to_owned);
    let (root, for_device) = (text("id")?, text("for")?);
    Some(match kind {
        X_HOLD_CANCEL => HoldRequest::Cancel { root, for_device },
        X_HOLD_RELEASE => HoldRequest::Release { root, for_device },
        X_HOLD_COPIES => HoldRequest::Copies {
            root,
            for_device,
            copies: serde_json::from_value(body.get("copies")?.clone()).ok()?,
        },
        X_HOLD_ENDED => {
            let (outcome, outdated) = match text("outcome")?.as_str() {
                "delivered" => (HeldOutcome::Delivered, false),
                "declined" if body.get("no_answer") == Some(&json!(true)) => {
                    (HeldOutcome::NoAnswer, false)
                }
                "declined" => (HeldOutcome::Declined, false),
                "expired" => (HeldOutcome::Expired, false),
                "removed" => (HeldOutcome::Removed, false),
                "outdated" => (HeldOutcome::Declined, true),
                _ => return None,
            };
            // A receipt that doesn't read is no receipt: the sender then
            // settles as it does for a holder that passes none on.
            let receipt = body.get("receipt").and_then(|r| {
                Some(Receipt {
                    by: net::parse_id(r.get("by")?.as_str()?).ok()?,
                    sig: unhex(r.get("sig")?.as_str()?)?,
                })
            });
            HoldRequest::Ended {
                root,
                for_device,
                outcome,
                receipt,
                outdated,
            }
        }
        _ => return None,
    })
}

/// The answer saying `reply`: `Done` is taken, any other refuses.
pub(crate) fn answer(reply: HoldReply) -> Option<Map<String, Value>> {
    matches!(reply, HoldReply::Done).then(Map::new)
}

impl Inner {
    /// Control messages may also need a new session, e.g. when an unpaired
    /// desktop tells the sender the recipient got its files.
    pub(crate) async fn call_hold(
        self: &std::sync::Arc<Self>,
        peer: EndpointId,
        request: &HoldRequest,
    ) -> Result<HoldReply> {
        let Some((kind, body)) = message(request) else {
            return Ok(HoldReply::Unsupported);
        };
        self.on_hold_link(peer, |_, session| {
            let body = body.clone();
            async move {
                if !session.negotiated().has(kind) {
                    return Ok(HoldReply::Unsupported);
                }
                let answer = session
                    .extension(kind, body)
                    .await
                    .map_err(CoreError::network)?;
                Ok(if answer.is_some() {
                    HoldReply::Done
                } else {
                    HoldReply::Refused
                })
            }
        })
        .await
    }

    /// Answers an `x-hold-…` message from `peer`; `None` refuses.
    pub(crate) async fn on_x_hold(
        &self,
        peer: &str,
        kind: &str,
        body: Map<String, Value>,
    ) -> Option<Map<String, Value>> {
        let request = request(kind, &body)?;
        answer(self.on_hold_request(peer, request).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trip(asked: &HoldRequest) -> HoldRequest {
        let (kind, body) = message(asked).expect("a holding request");
        request(kind, &body).expect("reads back")
    }

    #[test]
    fn every_request_survives_the_trip() {
        let (root, for_device) = ("r".to_owned(), "d".to_owned());
        let cancel = HoldRequest::Cancel {
            root: root.clone(),
            for_device: for_device.clone(),
        };
        assert!(matches!(trip(&cancel), HoldRequest::Cancel { root: r, .. } if r == "r"));
        let release = HoldRequest::Release {
            root: root.clone(),
            for_device: for_device.clone(),
        };
        assert!(matches!(trip(&release), HoldRequest::Release { for_device: d, .. } if d == "d"));
        let copies = HoldRequest::Copies {
            root: root.clone(),
            for_device: for_device.clone(),
            copies: vec!["c".into()],
        };
        assert!(matches!(trip(&copies), HoldRequest::Copies { copies, .. } if copies == ["c"]));
        assert!(request(X_HOLD_CANCEL, &Map::new()).is_none());
        assert!(
            request(
                "x-hold-other",
                json!({"id": "r", "for": "d"}).as_object().unwrap()
            )
            .is_none()
        );
    }

    #[test]
    fn an_end_carries_its_outcome_and_its_receipt() {
        let me = iroh::SecretKey::generate();
        let receipt = Receipt::sign(&me, "r", "d");
        for (outcome, outdated) in [
            (HeldOutcome::Delivered, false),
            (HeldOutcome::Declined, false),
            (HeldOutcome::Declined, true),
            (HeldOutcome::NoAnswer, false),
            (HeldOutcome::Expired, false),
            (HeldOutcome::Removed, false),
        ] {
            let ended = HoldRequest::Ended {
                root: "r".into(),
                for_device: "d".into(),
                outcome,
                receipt: Some(receipt.clone()),
                outdated,
            };
            let HoldRequest::Ended {
                outcome: o,
                outdated: old,
                receipt: back,
                ..
            } = trip(&ended)
            else {
                panic!("not an end");
            };
            assert_eq!((o, old), (outcome, outdated));
            assert!(back.unwrap().checks_out("r", "d"));
        }
        let (_, mut body) = message(&HoldRequest::Ended {
            root: "r".into(),
            for_device: "d".into(),
            outcome: HeldOutcome::Delivered,
            receipt: Some(receipt),
            outdated: false,
        })
        .unwrap();
        body["receipt"]["sig"] = json!("zz");
        let Some(HoldRequest::Ended { receipt, .. }) = request(X_HOLD_ENDED, &body) else {
            panic!("an end without its receipt still reads");
        };
        assert!(receipt.is_none(), "a receipt that doesn't read is none");
        body["outcome"] = json!("lost");
        assert!(request(X_HOLD_ENDED, &body).is_none());
    }

    #[test]
    fn only_done_is_taken() {
        assert_eq!(answer(HoldReply::Done), Some(Map::new()));
        assert_eq!(answer(HoldReply::Refused), None);
        assert_eq!(answer(HoldReply::Unsupported), None);
    }
}
