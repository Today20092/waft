//! `x-waft-profile`: the Waft profile over PeerDrop v2 (ADR 0022), a Waft-only
//! extension sent after PeerDrop's `hello` on a session where both sides list
//! it. With a `profile` it is `Hello`, a Contact's presence; without, it is
//! `Probe`, a Nearby look-up. The answer carries this device's profile, or
//! there is none: the device hides.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{DeviceKind, text};

/// The extension's `type`, listed in this device's `hello`.
pub(crate) const X_WAFT_PROFILE: &str = "x-waft-profile";

/// This build's Waft protocol level, raised when a peer must know a newer
/// feature is there before using it. 0 is v0.10.0 and older, 1 adds signed
/// receipts (#321) and holder-to-holder copies (#322), 2 a face per device
/// ([`FACES_PROTOCOL`]), 3 delivery checks (#589), 4 PeerDrop v2 (ADR 0022).
pub(crate) const PROTOCOL_VERSION: u16 = 4;

/// From this level a member of My devices keeps each device's own face (ADR
/// 0017); one below it can't take a face picked on another device.
pub(crate) const FACES_PROTOCOL: u16 = 2;

/// Room for a profile photo (256 KB as a data URL) and its JSON framing.
pub(crate) const MAX_MESSAGE: usize = 384 * 1024;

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
    /// `x-waft-turn-on-holding` from its owner's devices. Older ones send none.
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_hold: bool,
    /// The push ID that wakes this device when it's closed (ADR 0016). Only
    /// Contacts get it: `Inner::profile` leaves it out, `contact_profile` adds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<String>,
    /// Signs a [`crate::held::Receipt`] for each held send it gets (#321): its
    /// sender then closes a held send only on that receipt. Older peers send none.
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

/// A message or answer carrying `profile`, or the bare `Probe` for `None`.
pub(crate) fn body(profile: Option<&Profile>) -> Map<String, Value> {
    let mut body = Map::new();
    if let Some(value) = profile.and_then(|p| serde_json::to_value(p).ok()) {
        body.insert("profile".into(), value);
    }
    body
}

/// The profile a message or answer carries; `None` for a `Probe`, or one that
/// doesn't read as a profile.
pub(crate) fn profile(mut body: Map<String, Value>) -> Option<Profile> {
    serde_json::from_value(body.remove("profile")?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_survives_the_trip_and_a_probe_carries_none() {
        let sent = Profile {
            name: "Alpha".into(),
            kind: DeviceKind::Phone,
            photo: None,
            seals: true,
            holds_mine: false,
            holds_contacts: false,
            holds_now: false,
            can_hold: false,
            push: Some("push-id-0123456789".into()),
            receipts: true,
            protocol: PROTOCOL_VERSION,
            app_version: Some("1.0.0".into()),
        };
        let encoded = body(Some(&sent));
        assert_eq!(encoded["profile"]["push"], "push-id-0123456789");
        assert_eq!(profile(encoded), Some(sent.clone()));
        let without_push = Profile { push: None, ..sent };
        assert!(
            body(Some(&without_push))["profile"].get("push").is_none(),
            "absent push ID is omitted from the wire profile"
        );
        assert_eq!(profile(body(None)), None);
        let mut odd = Map::new();
        odd.insert("profile".into(), Value::String("not a profile".into()));
        assert_eq!(profile(odd), None, "read as a probe");
    }

    #[test]
    fn hostile_profiles_are_cleaned() {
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
}
