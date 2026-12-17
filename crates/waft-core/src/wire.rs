//! The `waft/control/1` wire format: one request per bi-stream; each message is a
//! big-endian `u32` length, then that many bytes of JSON.

use iroh::EndpointAddr;
use iroh::endpoint::{RecvStream, SendStream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use std::time::Duration;

use crate::DeviceKind;
use crate::error::{CoreError, Result};
use crate::text;
use crate::transfer::{ItemEnd, ItemSummary, TransferId};

/// Room for a profile photo (256 KB as a data URL) and its JSON framing.
pub(crate) const MAX_MESSAGE: usize = 384 * 1024;
/// How long a peer may take to start a message nobody has to think about.
pub(crate) const START_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(30)
};
/// How long the rest of a message may take once its length has arrived.
const BODY_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(30)
};
/// A message body is read in steps of this, so a claimed length costs nothing
/// until the bytes really arrive.
const READ_STEP: usize = 16 * 1024;

/// This build's `waft/control/1` level, raised when a peer must know a newer
/// feature is there before using it. 0 is v0.10.0 and older, which send none:
/// their features read from the profile's flags instead. 1 adds signed
/// receipts (#321) and holder-to-holder copies (#322), 2 a face per device
/// ([`FACES_PROTOCOL`]), 3 the answer to "did it arrive?" ([`DELIVERY_PROTOCOL`]).
pub(crate) const PROTOCOL_VERSION: u16 = 3;
/// From this level a member of My devices keeps each device's own face (ADR
/// 0017); one below it can't take a face picked on another device.
pub(crate) const FACES_PROTOCOL: u16 = 2;
/// From this level a receiver answers [`Request::Delivery`] (#589).
pub(crate) const DELIVERY_PROTOCOL: u16 = 3;

/// What a device tells others about itself. Cleaned when received: the name
/// loses hidden characters and length, a photo that isn't a small PNG, JPEG or
/// WebP data URL is dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "UncheckedProfile")]
pub(crate) struct Profile {
    pub name: String,
    pub kind: DeviceKind,
    pub photo: Option<String>,
    /// Opens sealed sends and takes held ones (ADR 0012, ADR 0013). Older
    /// peers send none, so nothing is ever sealed for them.
    #[serde(default, skip_serializing_if = "is_false")]
    pub seals: bool,
    /// A desktop that holds sends for its owner's devices (ADR 0013).
    #[serde(default, skip_serializing_if = "is_false")]
    pub holds_mine: bool,
    /// A desktop that holds sends from its contacts, to anyone (ADR 0013).
    #[serde(default, skip_serializing_if = "is_false")]
    pub holds_contacts: bool,
    /// With `holds_mine`: its owner's devices hand it a send for an offline
    /// device at once, without first waiting for a wake (ADR 0013).
    #[serde(default, skip_serializing_if = "is_false")]
    pub holds_now: bool,
    /// A desktop that could hold sends, holding or not, and takes
    /// [`Request::TurnOnHolding`] from its owner's devices. Older ones send none.
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_hold: bool,
    /// The push ID that wakes this device when it's closed (ADR 0016). Only
    /// Contacts get it: `Inner::profile` leaves it out, `contact_profile` adds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<String>,
    /// Signs a [`Receipt`] for each held send it gets (#321): its sender then
    /// closes a held send only on that receipt. Older peers send none.
    #[serde(default, skip_serializing_if = "is_false")]
    pub receipts: bool,
    /// The sender's [`PROTOCOL_VERSION`]; older peers send none (0).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub protocol: u16,
    /// The sender's app version, such as "0.11.0"; older peers send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !b
}

#[derive(Deserialize)]
struct UncheckedProfile {
    name: String,
    #[serde(default)]
    kind: DeviceKind,
    photo: Option<String>,
    #[serde(default)]
    seals: bool,
    #[serde(default)]
    holds_mine: bool,
    #[serde(default)]
    holds_contacts: bool,
    #[serde(default)]
    holds_now: bool,
    #[serde(default)]
    can_hold: bool,
    #[serde(default)]
    push: Option<String>,
    #[serde(default)]
    receipts: bool,
    #[serde(default)]
    protocol: u16,
    #[serde(default)]
    app_version: Option<String>,
}

impl From<UncheckedProfile> for Profile {
    fn from(raw: UncheckedProfile) -> Self {
        let name = text::clean_name(&raw.name);
        Self {
            name: if name.is_empty() {
                "Device".into()
            } else {
                name
            },
            kind: raw.kind,
            photo: raw.photo.filter(|p| text::valid_photo(p)),
            seals: raw.seals,
            holds_mine: raw.holds_mine,
            holds_contacts: raw.holds_contacts,
            holds_now: raw.holds_now,
            can_hold: raw.can_hold,
            push: raw.push.filter(|p| valid_push_id(p)),
            receipts: raw.receipts,
            protocol: raw.protocol,
            app_version: raw.app_version.filter(|v| valid_version(v)),
        }
    }
}

/// A version as releases name them ("0.11.0-rc.1"): short, and only the
/// characters semver uses.
fn valid_version(v: &str) -> bool {
    (1..=32).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
}

/// A push ID as phones make them: 16 to 64 URL-safe base64 characters, as
/// api.usewaft.app accepts.
pub(crate) fn valid_push_id(id: &str) -> bool {
    (16..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Request {
    /// Presence and profile exchange, sent to Contacts only. Answered with
    /// [`Reply::Hello`] or [`Reply::Refused`].
    Hello(Profile),
    /// A Nearby look-up: asks for a profile without sending one. Answered like
    /// `Hello`.
    Probe,
    /// Start pairing (ADR 0005), naming the invite (`None` from Nearby) and
    /// committing to the joiner's PAKE message by its hash. Answered with
    /// `PairHello` (the host's message); the joiner sends `Reveal` (its message
    /// and proof of the shared key), the host `Confirm` (its proof and
    /// profile), the joiner `Hello` (its profile), then both send `Paired` with
    /// their answer. A profile goes only to a side that has proven the key.
    Pair {
        invite: Option<InviteHint>,
        commit: [u8; 32],
    },
    /// Asked of a short-code rendezvous endpoint: where is the device behind this code?
    Locate,
    /// Files waiting to be fetched over iroh-blobs. Answered with `Accepted` or
    /// `Refused`, then `Progress`… and `Done` or `Failed`.
    Offer(OfferMsg),
    /// "How did this direct send end at your side?", asked when its last reply
    /// was lost (#589). Answered with that reply, `Done` or `Failed`, or with
    /// `Unrecorded`. Only the device that sent it hears anything.
    Delivery {
        /// [`OfferMsg::delivery`], or its `transfer` when it had none.
        id: String,
        root: String,
    },
    /// "This is my device" (ADR 0011). Answered with `MyDeviceAnswer`:
    /// confirmed when the receiver asked too, or already counts the sender in.
    MyDeviceAsk,
    /// The receiver's ask was declined. Answered with `Done`.
    MyDeviceDecline,
    /// The sender's My devices list, tombstones included, for a member to
    /// merge. Answered with `Done` or `Refused`.
    MyDevices(Vec<crate::my_devices::Entry>),
    /// The sender's My devices as it shows them to a Person contact.
    /// Answered with `Done` or `Refused`.
    SharedDevices(Vec<crate::my_devices::SharedDevice>),
    /// Contacts, rules and faces from another member of My devices (ADR
    /// 0017), to merge. Answered with `Done` or `Refused`.
    Synced(crate::synced::Synced),
    /// "Hold this sealed send for a device that is off" (ADR 0013), asked of a
    /// desktop. Answered with `Refused` (no consent), `Failed` (full), or
    /// `Accepted`; the holder then pulls the ciphertext and answers `Done` or
    /// `Failed`.
    Hold(HoldMsg),
    /// "Hold sends for our devices from now on" (ADR 0013), from another of My
    /// devices to a desktop whose profile says `can_hold`. Answered with
    /// `Done`, `Refused` (not a member) or `Failed` (it can't hold now).
    TurnOnHolding,
    /// The sender cancelled a send held here. Answered with `Done`.
    HoldCancel { root: String, for_device: String },
    /// The sender's direct offer ended without the send: a standby copy held
    /// here is offered from now on. Answered with `Done`.
    HoldRelease { root: String, for_device: String },
    /// From the sender to each holder of a send kept twice (decision 7): the
    /// other holders, who may then tell it the send ended. Answered with `Done`.
    HoldCopies {
        root: String,
        for_device: String,
        copies: Vec<String>,
    },
    /// From a holder to the sender: how a held send ended. Answered with `Done`.
    /// Also from the recipient to the sender, with its receipt (#321).
    HeldEnded {
        root: String,
        for_device: String,
        outcome: HeldOutcome,
        /// The recipient's signed receipt, which a holder only passes on.
        /// Older holders and recipients send none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receipt: Option<Receipt>,
        /// With `Declined`: the recipient refused a header sealed before
        /// headers named their recipients (#377), not the person. Older
        /// senders read only `Declined`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        outdated: bool,
    },
}

/// A recipient's signed word that it has a held send (#321): its device key
/// signs the send's root and the device it was for. The sender closes a held
/// send only on one that checks out, whoever passes it on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Receipt {
    /// The device that has it: the one it was for, or another of the
    /// recipient's that collected it (decision 8).
    pub by: iroh::EndpointId,
    pub sig: Vec<u8>,
}

const RECEIPT: &[u8] = b"waft/receipt/1\0";

fn receipt_bytes(root: &str, for_device: &str) -> Vec<u8> {
    [RECEIPT, root.as_bytes(), b"\0", for_device.as_bytes()].concat()
}

impl Receipt {
    pub(crate) fn sign(me: &iroh::SecretKey, root: &str, for_device: &str) -> Self {
        let sig = me.sign(&receipt_bytes(root, for_device));
        Self {
            by: me.public(),
            sig: sig.to_bytes().to_vec(),
        }
    }

    /// Whether `by` signed this for `root` and `for_device`.
    pub(crate) fn checks_out(&self, root: &str, for_device: &str) -> bool {
        let Ok(sig) = <[u8; iroh::Signature::LENGTH]>::try_from(self.sig.as_slice()) else {
            return false;
        };
        let sig = iroh::Signature::from_bytes(&sig);
        self.by
            .verify(&receipt_bytes(root, for_device), &sig)
            .is_ok()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct HoldMsg {
    /// The ciphertext collection's root.
    pub root: String,
    pub for_device: String,
    /// The ciphertext's size; checked against what the holder pulls.
    pub size: u64,
    pub sealed: Box<crate::seal::Sealed>,
    /// The sender's addresses, to pull from.
    pub addr: EndpointAddr,
    /// The recipient's other devices, which may collect it instead (decision 8).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
    /// The recipient's push ID, so the holder can wake it too; given only to
    /// the recipient's or the sender's own holders (ADR 0013, "wake first,
    /// then hold").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<String>,
    /// A copy kept beside a direct offer still waiting for its answer (ADR
    /// 0013, "take sends right away"): offered only once the sender is offline
    /// or releases it. Older holders ignore it and offer at once.
    #[serde(default, skip_serializing_if = "is_false")]
    pub standby: bool,
    /// The sender reads `Progress` before `Done`; older ones don't, so they
    /// get none.
    #[serde(default, skip_serializing_if = "is_false")]
    pub progress: bool,
}

/// How a held send ended, as its holder tells the sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum HeldOutcome {
    Delivered,
    Declined,
    Expired,
    /// The holder dropped it, or removed the sender or recipient.
    Removed,
    /// The recipient can't open its header: sealed by a Waft from before
    /// #377. Never on the wire: `HeldEnded` says `Declined` and `outdated`.
    Outdated,
}

impl HeldOutcome {
    /// It ended for every holder of the send, not only this one (decision 9).
    pub(crate) fn is_last(self) -> bool {
        matches!(self, Self::Delivered | Self::Declined | Self::Outdated)
    }
}

/// The public first characters of an invite's short code or link token: enough
/// to find the invite, while the whole of it stays the PAKE's password.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum InviteHint {
    Code(String),
    Link(String),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct OfferMsg {
    pub transfer: TransferId,
    pub items: Vec<ItemSummary>,
    /// The collection's root hash.
    pub root: String,
    /// The sender's addresses, for when the warm route fails.
    pub addr: EndpointAddr,
    /// Who is sending, for a receiver that doesn't know them: sent only to a
    /// Nearby stranger (a contact has it already). Cleaned on arrival, and
    /// never taken as proof of who the sender is.
    #[serde(default)]
    pub profile: Option<Profile>,
    /// A sealed send's header (ADR 0012): the collection is then ciphertext
    /// under opaque names. Left out of plain offers, so older peers see none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<Box<crate::seal::Sealed>>,
    /// Offered by a holder for the sealed send's sender (ADR 0013): `items`
    /// is empty (a holder can't read them) and the consent rules are the
    /// sender's, from the header's signature.
    #[serde(default, skip_serializing_if = "is_false")]
    pub held: bool,
    /// A held send offered to another of its recipient's devices: the device
    /// it was for (decision 8), named in the "take it here instead?" prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_device: Option<String>,
    /// Sent from one of the sender's Drop folders (#159). Older peers ignore
    /// it and ask as for any send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_folder: Option<DropTag>,
    /// The token of the receiver's request link it was sent with (#140): a
    /// stranger's send it asked for. Older peers ignore it and refuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// Offered on each of a person's devices at once (#309): the person's no
    /// comes back `Declined`, so a busy device's refusal isn't taken as it.
    /// Older peers ignore it and refuse either way.
    #[serde(default, skip_serializing_if = "is_false")]
    pub person: bool,
    /// A holder that reads a [`Reply::Receipt`] before `Done` (#321). Older
    /// holders leave it out, so they never get one.
    #[serde(default, skip_serializing_if = "is_false")]
    pub receipt: bool,
    /// The delivery this is another attempt at, named by the first one's id
    /// (#589): a receiver that has it answers `Done` and asks nothing. `None`
    /// on a first attempt, which `transfer` names. Older peers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
}

/// Which Drop folder a send comes from: its stable id and its name, shown in
/// "Sara wants to keep sending you files from Scans". Cleaned when received.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "UncheckedDropTag")]
pub(crate) struct DropTag {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct UncheckedDropTag {
    id: String,
    name: String,
}

impl From<UncheckedDropTag> for DropTag {
    fn from(raw: UncheckedDropTag) -> Self {
        let name = text::clean_name(&raw.name);
        Self {
            id: raw
                .id
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(64)
                .collect(),
            name: if name.is_empty() {
                "Drop folder".into()
            } else {
                name
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum Reply {
    Hello(Profile),
    Refused,
    /// The person said no to an offer from a Drop folder; sent only to an
    /// offer that named one, so older senders never see it (#159).
    Declined,
    PairHello {
        pake: Vec<u8>,
    },
    Reveal {
        pake: Vec<u8>,
        proof: [u8; 32],
    },
    Confirm {
        proof: [u8; 32],
        profile: Profile,
    },
    Paired {
        accepted: bool,
    },
    Located(EndpointAddr),
    Accepted,
    Progress {
        done: u64,
    },
    Done,
    Failed {
        reason: String,
        /// A receiver that saved some of the items says how each ended.
        /// Older senders ignore it and read the whole as failed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        items: Vec<ItemEnd>,
    },
    MyDeviceAnswer {
        confirmed: bool,
    },
    /// To [`Request::Delivery`]: no end is kept for it, or it is still `saving`.
    Unrecorded {
        saving: bool,
    },
    /// The request link an offer named no longer works (#140). Sent only to
    /// an offer that named one, so older senders never see it.
    LinkExpired,
    /// The recipient's receipt for a held send, just before its `Done`; sent
    /// only to a holder whose offer set `receipt`.
    Receipt(Receipt),
    /// A member read the digest a synced greeting carried and sends back what
    /// is newer; sent only to a greeting with one, so older members never see
    /// it (#414).
    Digested,
    /// A request this version doesn't know, from a newer peer: the stream
    /// ends, the connection stays. Older peers read it as not understood.
    Unsupported,
}

/// Control messages written in this process, for `pnpm bench counts`: its test
/// runs alone in its process, so no other test adds to the count.
#[cfg(test)]
pub(crate) static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Reply {
    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        Self::Failed {
            reason: reason.into(),
            items: Vec::new(),
        }
    }
}

pub(crate) async fn write<T: Serialize>(send: &mut SendStream, msg: &T) -> Result<()> {
    #[cfg(test)]
    WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Length and body in one buffer: one write, one QUIC frame for small messages.
    let mut buf = vec![0u8; 4];
    serde_json::to_writer(&mut buf, msg).map_err(CoreError::network)?;
    let len = u32::try_from(buf.len() - 4).map_err(CoreError::network)?;
    buf[..4].copy_from_slice(&len.to_be_bytes());
    send.write_all(&buf).await.map_err(closed)
}

/// Reads one message that is due soon: the peer has [`START_WAIT`] to begin it.
pub(crate) async fn read<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<T> {
    read_within(recv, START_WAIT).await
}

/// Reads one message, waiting up to `wait` for it to start (long when a person
/// has to answer first); once started it must be small and arrive promptly.
/// A peer controls what its errors say (a parse error quotes the message, a
/// close carries its reason), so none of their words appear in ours.
pub(crate) async fn read_within<T: DeserializeOwned>(
    recv: &mut RecvStream,
    wait: Duration,
) -> Result<T> {
    parse(&read_body(recv, wait).await?)
}

/// Reads a message's JSON as `T`.
pub(crate) fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|_| CoreError::network("control message not understood"))
}

/// [`read_within`] before parsing: the message's bytes.
pub(crate) async fn read_body(recv: &mut RecvStream, wait: Duration) -> Result<Vec<u8>> {
    let slow = |_| CoreError::network("control message too slow");
    let mut len = [0u8; 4];
    n0_future::time::timeout(wait, recv.read_exact(&mut len))
        .await
        .map_err(slow)?
        .map_err(closed)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(CoreError::network("control message too large"));
    }
    n0_future::time::timeout(BODY_TIMEOUT, async {
        let mut body = Vec::new();
        while body.len() < len {
            let start = body.len();
            body.resize((start + READ_STEP).min(len), 0);
            recv.read_exact(&mut body[start..]).await.map_err(closed)?;
        }
        Ok::<_, CoreError>(body)
    })
    .await
    .map_err(slow)?
}

/// Why a stream or connection to a peer failed, in our own words.
pub(crate) fn closed<T>(_: T) -> CoreError {
    CoreError::network("the device closed the connection")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{CONTROL_ALPN, relay_mode};

    /// What `read` makes of `bytes` arriving on a fresh stream.
    async fn read_raw(bytes: Vec<u8>) -> Result<Request> {
        let endpoint = || {
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .relay_mode(relay_mode())
                .alpns(vec![CONTROL_ALPN.to_vec()])
                .bind()
        };
        let (a, b) = (endpoint().await.unwrap(), endpoint().await.unwrap());
        let b_addr = b.addr();
        let server = tokio::spawn(async move {
            let conn = b.accept().await.unwrap().await.unwrap();
            let (_send, mut recv) = conn.accept_bi().await.unwrap();
            let result = read::<Request>(&mut recv).await;
            (result, b)
        });
        let conn = a.connect(b_addr, CONTROL_ALPN).await.unwrap();
        let (mut send, _recv) = conn.open_bi().await.unwrap();
        send.write_all(&bytes).await.unwrap();
        let (result, _b) = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("dropped in time")
            .unwrap();
        result
    }

    #[tokio::test]
    async fn oversized_and_stalled_messages_are_dropped() {
        let huge = (10u32 << 20).to_be_bytes().to_vec();
        let err = read_raw(huge).await.unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");

        // A stream that opens and never finishes a length prefix.
        let err = read_raw(vec![0]).await.unwrap_err();
        assert!(err.to_string().contains("too slow"), "{err}");

        let mut stalled = 100u32.to_be_bytes().to_vec();
        stalled.extend_from_slice(br#"{"Hello""#);
        let err = read_raw(stalled).await.unwrap_err();
        assert!(err.to_string().contains("too slow"), "{err}");

        let mut ok = Vec::new();
        let body = br#"{"Hello":{"name":"A","photo":null}}"#;
        ok.extend_from_slice(&(body.len() as u32).to_be_bytes());
        ok.extend_from_slice(body);
        assert!(matches!(read_raw(ok).await.unwrap(), Request::Hello(_)));
    }

    #[test]
    fn hostile_profiles_are_cleaned() {
        // JSON escapes: a right-to-left override, a NUL and a zero-width space.
        let p: Profile =
            serde_json::from_str(r#"{"name":"\u202Egnp.exe\u0000","photo":"javascript:alert(1)"}"#)
                .unwrap();
        assert_eq!(p.name, "gnp.exe");
        assert_eq!(p.photo, None);
        let p: Profile = serde_json::from_str(r#"{"name":"\u200b","photo":null}"#).unwrap();
        assert_eq!(p.name, "Device");
    }

    #[test]
    fn a_push_id_is_kept_only_when_it_looks_like_one() {
        let read = |push: &str| {
            let json = serde_json::json!({ "name": "x", "photo": null, "push": push });
            serde_json::from_value::<Profile>(json).unwrap().push
        };
        let id = "AbCd-_0123456789xyz";
        assert_eq!(read(id).as_deref(), Some(id));
        assert_eq!(read("short"), None);
        assert_eq!(read("has spaces in it, quite long"), None);
        assert_eq!(read(&"a".repeat(65)), None);
    }

    #[test]
    fn a_profile_kind_round_trips_and_an_unknown_one_is_a_computer() {
        use crate::DeviceKind::*;
        for kind in [Phone, Tablet, Computer, Browser] {
            let sent = serde_json::to_string(&Profile {
                name: "x".into(),
                kind,
                photo: None,
                seals: false,
                holds_mine: false,
                holds_contacts: false,
                holds_now: false,
                can_hold: false,
                push: None,
                receipts: false,
                protocol: 0,
                app_version: None,
            })
            .unwrap();
            assert_eq!(serde_json::from_str::<Profile>(&sent).unwrap().kind, kind);
        }
        let kind = |json| serde_json::from_str::<Profile>(json).unwrap().kind;
        assert_eq!(kind(r#"{"name":"x","kind":"phone"}"#), Phone);
        assert_eq!(
            kind(r#"{"name":"x"}"#),
            Computer,
            "an older peer sends none"
        );
        assert_eq!(kind(r#"{"name":"x","kind":"toaster"}"#), Computer);
    }

    /// v0.10.0 profiles carry neither field and read as level 0; ours send
    /// them only when set, and a version that isn't one is dropped.
    #[test]
    fn a_profile_names_its_protocol_and_version_only_when_set() {
        let p: Profile = serde_json::from_str(r#"{"name":"x","seals":true}"#).unwrap();
        assert_eq!((p.protocol, p.app_version.as_deref()), (0, None));
        let sent = serde_json::to_string(&p).unwrap();
        assert!(
            !sent.contains("protocol") && !sent.contains("app_version"),
            "{sent}"
        );

        let newer = Profile {
            protocol: PROTOCOL_VERSION,
            app_version: Some("0.11.0-rc.1".into()),
            ..p
        };
        let back: Profile = serde_json::from_str(&serde_json::to_string(&newer).unwrap()).unwrap();
        assert_eq!(back, newer);
        let version = |v: &str| {
            let json = serde_json::json!({ "name": "x", "app_version": v });
            serde_json::from_value::<Profile>(json).unwrap().app_version
        };
        assert_eq!(version("1.2.3+build.4").as_deref(), Some("1.2.3+build.4"));
        assert_eq!(version("1.0 <script>"), None);
        assert_eq!(version(&"1".repeat(33)), None);
    }

    #[test]
    fn a_drop_folder_offer_is_an_ordinary_offer_to_an_older_peer_and_its_tag_is_cleaned() {
        let offer = OfferMsg {
            transfer: TransferId("t".into()),
            items: vec![],
            root: "r".into(),
            addr: EndpointAddr::new(iroh::SecretKey::generate().public()),
            profile: None,
            sealed: None,
            held: false,
            for_device: None,
            drop_folder: Some(DropTag {
                id: "abc".into(),
                name: "Scans".into(),
            }),
            request: None,
            person: true,
            receipt: false,
            delivery: None,
        };
        let sent = serde_json::to_string(&offer).unwrap();
        // OfferMsg as it was before #159.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Older {
            transfer: TransferId,
            items: Vec<ItemSummary>,
            root: String,
            addr: EndpointAddr,
            #[serde(default)]
            profile: Option<Profile>,
        }
        assert_eq!(serde_json::from_str::<Older>(&sent).unwrap().root, "r");
        assert!(
            !serde_json::to_string(&OfferMsg {
                drop_folder: None,
                person: false,
                ..offer
            })
            .unwrap()
            .contains("drop_folder")
        );

        let rtl = char::from_u32(0x202E).unwrap();
        let name = format!("{rtl}Scans{}", char::from(0));
        let tag: DropTag =
            serde_json::from_value(serde_json::json!({"id": "a/b..c", "name": name})).unwrap();
        assert_eq!(
            tag,
            DropTag {
                id: "abc".into(),
                name: "Scans".into()
            }
        );
    }

    /// A receipt checks out only for its own send, device and signer, and a
    /// held end with none reads as it did before #321, both ways.
    #[test]
    fn a_receipt_checks_out_only_for_what_it_signed_and_older_peers_skip_it() {
        let phone = iroh::SecretKey::generate();
        let receipt = Receipt::sign(&phone, "root", "phone");
        assert!(receipt.checks_out("root", "phone"));
        assert!(!receipt.checks_out("other", "phone"));
        assert!(!receipt.checks_out("root", "laptop"));
        let forged = Receipt {
            by: iroh::SecretKey::generate().public(),
            ..receipt.clone()
        };
        assert!(!forged.checks_out("root", "phone"));
        let cut = Receipt {
            sig: receipt.sig[1..].to_vec(),
            ..receipt.clone()
        };
        assert!(!cut.checks_out("root", "phone"));

        let older = r#"{"HeldEnded":{"root":"r","for_device":"d","outcome":"Delivered"}}"#;
        let read: Request = serde_json::from_str(older).unwrap();
        assert!(matches!(read, Request::HeldEnded { receipt: None, .. }));
        let none = Request::HeldEnded {
            root: "r".into(),
            for_device: "d".into(),
            outcome: HeldOutcome::Delivered,
            receipt: None,
            outdated: false,
        };
        assert_eq!(serde_json::to_string(&none).unwrap(), older);
        let signed = Request::HeldEnded {
            root: "r".into(),
            for_device: "d".into(),
            outcome: HeldOutcome::Delivered,
            receipt: Some(receipt.clone()),
            outdated: false,
        };
        let sent = serde_json::to_string(&signed).unwrap();
        let Request::HeldEnded { receipt: back, .. } = serde_json::from_str(&sent).unwrap() else {
            unreachable!()
        };
        assert_eq!(back, Some(receipt));
    }
}
