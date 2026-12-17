//! `x-waft-profile`: the Waft profile over PeerDrop v2 (ADR 0022), a Waft-only
//! extension sent after PeerDrop's `hello` on a session where both sides list
//! it. With a `profile` it is `Hello`, a Contact's presence; without, it is
//! `Probe`, a Nearby look-up. The answer carries this device's profile, or
//! there is none: the device hides.

use serde_json::{Map, Value};

use crate::wire::Profile;

/// The extension's `type`, listed in this device's `hello`.
pub(crate) const X_WAFT_PROFILE: &str = "x-waft-profile";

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
    use crate::DeviceKind;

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
            protocol: crate::wire::PROTOCOL_VERSION,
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
}
