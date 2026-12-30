//! My devices over PeerDrop v2 (ADR 0022): Waft-only extensions, `x-waft-…`,
//! on a Contact's session. Each carries one of the requests that My devices
//! (ADR 0011), synced contacts and faces (ADR 0017), and remote holding
//! activation (ADR 0013) exchange. A message bigger than PeerDrop's control
//! limit (a contact's photo) goes ahead in `x-waft-part` pieces, and then
//! names them.

use std::sync::atomic::{AtomicU64, Ordering};

use peerdrop::v2::Persistent;
use serde_json::{Map, Value, json};

use super::{Entry, SharedDevice};
use crate::error::{CoreError, Result};
use crate::synced::Synced;
use crate::waft_profile::MAX_MESSAGE;

/// "This is my device": answered with whether the receiver confirmed.
pub(crate) const X_WAFT_ASK: &str = "x-waft-my-device-ask";
/// The receiver's ask was declined.
pub(crate) const X_WAFT_DECLINE: &str = "x-waft-my-device-decline";
/// The sender's list of the group, tombstones included, for a member to merge.
pub(crate) const X_WAFT_MY_DEVICES: &str = "x-waft-my-devices";
/// The sender's group as it shows it to a person contact.
pub(crate) const X_WAFT_SHARED: &str = "x-waft-shared-devices";
/// Contacts, rules and faces from another member, to merge.
pub(crate) const X_WAFT_SYNCED: &str = "x-waft-synced";
/// "Hold sends for our devices from now on" (ADR 0013), from another of My devices.
pub(crate) const X_WAFT_TURN_ON_HOLDING: &str = "x-waft-turn-on-holding";
/// A piece of a message too big for one: `id` names the message, `data` is
/// the next piece of its JSON text.
pub(crate) const X_WAFT_PART: &str = "x-waft-part";
/// What a Waft device lists in its `hello` for My devices.
pub(crate) const KINDS: [&str; 7] = [
    X_WAFT_ASK,
    X_WAFT_DECLINE,
    X_WAFT_MY_DEVICES,
    X_WAFT_SHARED,
    X_WAFT_SYNCED,
    X_WAFT_TURN_ON_HOLDING,
    X_WAFT_PART,
];

/// Requests exchanged between Contacts for My devices and synced state.
#[derive(Debug)]
pub(crate) enum Request {
    MyDeviceAsk,
    MyDeviceDecline,
    MyDevices(Vec<Entry>),
    SharedDevices(Vec<SharedDevice>),
    Synced(Synced),
    TurnOnHolding,
}

/// Replies to [`Request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reply {
    Done,
    Refused,
    Failed(String),
    MyDeviceAnswer { confirmed: bool },
    Digested,
    Unsupported,
}

impl Reply {
    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        Self::Failed(reason.into())
    }
}

/// The most JSON text one message carries whole: under PeerDrop's 64 KiB
/// control limit with its `type`.
const WHOLE: usize = 60 * 1024;
/// The JSON text in one part. Escaped as a string it grows at most sixfold
/// (`\u0000`), which still fits the control limit.
const PIECE: usize = 10 * 1024;
/// The messages one connection keeps pieces of at once.
const KEPT: usize = 8;

/// The message carrying `request`.
pub(crate) fn message(request: &Request) -> Option<(&'static str, Map<String, Value>)> {
    let (kind, body) = match request {
        Request::MyDeviceAsk => (X_WAFT_ASK, json!({})),
        Request::MyDeviceDecline => (X_WAFT_DECLINE, json!({})),
        Request::MyDevices(entries) => (X_WAFT_MY_DEVICES, json!({ "devices": entries })),
        Request::SharedDevices(list) => (X_WAFT_SHARED, json!({ "devices": list })),
        Request::Synced(synced) => (X_WAFT_SYNCED, serde_json::to_value(synced).ok()?),
        Request::TurnOnHolding => (X_WAFT_TURN_ON_HOLDING, json!({})),
    };
    Some((kind, body.as_object()?.clone()))
}

/// The request a message carries; `None` for one that doesn't read as one.
pub(crate) fn request(kind: &str, mut body: Map<String, Value>) -> Option<Request> {
    let devices = |body: &mut Map<String, Value>| body.remove("devices");
    Some(match kind {
        X_WAFT_ASK => Request::MyDeviceAsk,
        X_WAFT_DECLINE => Request::MyDeviceDecline,
        X_WAFT_MY_DEVICES => {
            Request::MyDevices(serde_json::from_value::<Vec<Entry>>(devices(&mut body)?).ok()?)
        }
        X_WAFT_SHARED => Request::SharedDevices(
            serde_json::from_value::<Vec<SharedDevice>>(devices(&mut body)?).ok()?,
        ),
        X_WAFT_SYNCED => Request::Synced(serde_json::from_value::<Synced>(body.into()).ok()?),
        X_WAFT_TURN_ON_HOLDING => Request::TurnOnHolding,
        _ => return None,
    })
}

/// The answer saying `reply`; `None`, no answer, refuses.
pub(crate) fn answer(reply: &Reply) -> Option<Map<String, Value>> {
    let body = match reply {
        Reply::Refused | Reply::Unsupported => return None,
        Reply::Failed(reason) => json!({ "failed": reason }),
        Reply::MyDeviceAnswer { confirmed } => json!({ "confirmed": confirmed }),
        Reply::Digested => json!({ "digested": true }),
        Reply::Done => json!({}),
    };
    body.as_object().cloned()
}

/// The reply an answer to a `kind` message says.
pub(crate) fn reply(kind: &str, answer: Option<Map<String, Value>>) -> Reply {
    let Some(answer) = answer else {
        return Reply::Refused;
    };
    if let Some(reason) = answer.get("failed").and_then(Value::as_str) {
        return Reply::Failed(reason.to_owned());
    }
    let yes = |key: &str| answer.get(key).and_then(Value::as_bool) == Some(true);
    match kind {
        X_WAFT_ASK => Reply::MyDeviceAnswer {
            confirmed: yes("confirmed"),
        },
        _ if yes("digested") => Reply::Digested,
        _ => Reply::Done,
    }
}

/// Sends `body` as a `kind` message on `session`, in pieces where it is too
/// big for one, and reads the answer.
pub(crate) async fn call(
    session: &Persistent,
    kind: &str,
    body: Map<String, Value>,
) -> Result<Reply> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let text = serde_json::to_string(&body).map_err(|e| CoreError::invalid(e.to_string()))?;
    let body = if text.len() <= WHOLE {
        body
    } else {
        let id = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
        for data in pieces(&text) {
            let part = json!({ "id": id, "data": data });
            let part = part.as_object().cloned().unwrap_or_default();
            let taken = session.extension(X_WAFT_PART, part).await;
            if taken.map_err(CoreError::network)?.is_none() {
                return Ok(Reply::Refused);
            }
        }
        json!({ "parts": id })
            .as_object()
            .cloned()
            .unwrap_or_default()
    };
    let answer = session.extension(kind, body).await;
    Ok(reply(kind, answer.map_err(CoreError::network)?))
}

/// `text` in pieces of at most [`PIECE`] bytes, each whole characters.
pub(crate) fn pieces(mut text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    while !text.is_empty() {
        let mut end = PIECE.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let (piece, rest) = text.split_at(end);
        out.push(piece);
        text = rest;
    }
    out
}

/// The pieces one connection has of messages still to come, oldest first.
#[derive(Default)]
pub(crate) struct Parts(Vec<(String, String)>);

impl Parts {
    /// Takes an `x-waft-part`; `None` refuses one that doesn't read, or that
    /// would make its message longer than [`MAX_MESSAGE`].
    pub(crate) fn add(&mut self, body: &Map<String, Value>) -> Option<()> {
        let id = body.get("id")?.as_str()?;
        let data = body.get("data")?.as_str()?;
        let at = match self.0.iter().position(|(kept, _)| kept == id) {
            Some(at) => at,
            None => {
                if self.0.len() >= KEPT {
                    self.0.remove(0);
                }
                self.0.push((id.to_owned(), String::new()));
                self.0.len() - 1
            }
        };
        let text = &mut self.0[at].1;
        if text.len() + data.len() > MAX_MESSAGE {
            self.0.remove(at);
            return None;
        }
        text.push_str(data);
        Some(())
    }

    /// The body of a message: its own, or the one its pieces make up where it
    /// names them. `None` for pieces never sent, or that don't read.
    pub(crate) fn body(&mut self, mut body: Map<String, Value>) -> Option<Map<String, Value>> {
        let Some(id) = body.remove("parts") else {
            return Some(body);
        };
        let at = self
            .0
            .iter()
            .position(|(kept, _)| Some(kept.as_str()) == id.as_str())?;
        serde_json::from_str(&self.0.remove(at).1).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synced::Digest;
    use crate::{ContactId, DeviceKind};

    fn trip(request: &Request) -> Request {
        let (kind, body) = message(request).expect("a My devices request");
        request_of(kind, body)
    }

    fn request_of(kind: &str, body: Map<String, Value>) -> Request {
        request(kind, body).expect("reads back")
    }

    #[test]
    fn every_request_survives_the_trip() {
        assert!(matches!(trip(&Request::MyDeviceAsk), Request::MyDeviceAsk));
        assert!(matches!(
            trip(&Request::MyDeviceDecline),
            Request::MyDeviceDecline
        ));
        assert!(matches!(
            trip(&Request::TurnOnHolding),
            Request::TurnOnHolding
        ));
        let entry = Entry {
            id: "a".into(),
            name: "Alpha".into(),
            kind: DeviceKind::Phone,
            member: true,
            at_ms: 5,
        };
        let Request::MyDevices(entries) = trip(&Request::MyDevices(vec![entry.clone()])) else {
            panic!("not the list");
        };
        assert_eq!(entries, vec![entry]);
        let shared = SharedDevice {
            id: ContactId("b".into()),
            name: "Bravo".into(),
            device_kind: DeviceKind::Computer,
            holds: true,
            at_ms: 7,
        };
        let Request::SharedDevices(list) = trip(&Request::SharedDevices(vec![shared.clone()]))
        else {
            panic!("not the shared list");
        };
        assert_eq!(list, vec![shared]);
        let synced = Synced {
            digest: Some(Box::new(Digest {
                declines: None,
                saves: None,
                profile_ms: 3,
                faces: None,
                relays_ms: None,
                contacts: vec![("c".into(), 9, true)],
            })),
            ..Synced::default()
        };
        let Request::Synced(back) = trip(&Request::Synced(synced)) else {
            panic!("not synced");
        };
        assert_eq!(back.digest.unwrap().contacts, vec![("c".into(), 9, true)]);
        assert!(request(X_WAFT_MY_DEVICES, Map::new()).is_none());
        assert!(request("x-waft-other", Map::new()).is_none());
    }

    #[test]
    fn each_reply_reads_back_and_no_answer_is_a_refusal() {
        let back = |kind, reply: Reply| super::reply(kind, answer(&reply));
        assert_eq!(
            back(X_WAFT_ASK, Reply::MyDeviceAnswer { confirmed: true }),
            Reply::MyDeviceAnswer { confirmed: true }
        );
        assert_eq!(
            back(X_WAFT_ASK, Reply::MyDeviceAnswer { confirmed: false }),
            Reply::MyDeviceAnswer { confirmed: false }
        );
        assert_eq!(back(X_WAFT_SYNCED, Reply::Digested), Reply::Digested);
        assert_eq!(back(X_WAFT_SYNCED, Reply::Done), Reply::Done);
        assert_eq!(back(X_WAFT_DECLINE, Reply::Refused), Reply::Refused);
        assert_eq!(
            back(X_WAFT_TURN_ON_HOLDING, Reply::failed("cannot hold")),
            Reply::Failed("cannot hold".into())
        );
    }

    #[test]
    fn a_message_too_big_for_one_comes_back_whole_from_its_pieces() {
        // Multibyte words, so pieces end on character boundaries.
        let name = "é\"".repeat(WHOLE);
        let body = json!({ "name": name }).as_object().cloned().unwrap();
        let text = serde_json::to_string(&body).unwrap();
        let mut parts = Parts::default();
        for data in pieces(&text) {
            let escaped = serde_json::to_string(&json!({ "id": "1", "data": data })).unwrap();
            assert!(escaped.len() < 64 * 1024, "{}", escaped.len());
            parts
                .add(json!({ "id": "1", "data": data }).as_object().unwrap())
                .unwrap();
        }
        let named = json!({ "parts": "1" }).as_object().cloned().unwrap();
        assert_eq!(parts.body(named.clone()), Some(body));
        assert_eq!(parts.body(named), None, "taken once");
        let own = json!({ "devices": [] }).as_object().cloned().unwrap();
        assert_eq!(parts.body(own.clone()), Some(own));
    }

    #[test]
    fn pieces_are_capped_per_message_and_per_connection() {
        let mut parts = Parts::default();
        let big = "a".repeat(MAX_MESSAGE);
        let part = |id: &str, data: &str| json!({ "id": id, "data": data });
        assert!(parts.add(part("1", &big).as_object().unwrap()).is_some());
        assert!(parts.add(part("1", "b").as_object().unwrap()).is_none());
        let named = |id: &str| json!({ "parts": id }).as_object().cloned().unwrap();
        assert_eq!(parts.body(named("1")), None, "dropped with its last piece");
        for id in 0..=KEPT {
            parts.add(part(&id.to_string(), "{}").as_object().unwrap());
        }
        assert_eq!(parts.body(named("0")), None, "the oldest made room");
        assert_eq!(parts.body(named("1")), Some(Map::new()));
    }
}
