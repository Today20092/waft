//! LocalSend v2 (<https://github.com/localsend/protocol>): how Waft reaches
//! LocalSend devices, next to iroh for Waft devices (ADR 0005). Nearby uses its
//! discovery; Transfer uses its upload API as one of its ways to move bytes.
//! Nothing here crosses the bridge.
//!
//! Our own code, written from the protocol spec and checked against how the
//! LocalSend app (Apache-2.0) behaves; nothing is copied from it. Desktop and
//! Android only: browsers can't listen on a port or join a multicast group.

mod client;
mod discovery;
#[cfg(test)]
mod loopback;
mod server;
mod tls;

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Mutex, Weak};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::Inner;
use crate::error::Result;
use crate::platform::{Storage, lock};

pub(crate) use client::{OutFile, Step};

/// The protocol's default port, for HTTPS (TCP) and multicast (UDP).
const PORT: u16 = 53317;
const API: &str = "/api/localsend/v2";
/// What Waft calls itself in `deviceModel`. Waft devices answer over mDNS and
/// iroh, so Nearby skips them here rather than list them twice.
pub(crate) const WAFT_MODEL: &str = "Waft";

/// A device's self-description: announcements, `/register`, `/prepare-upload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Info {
    pub alias: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub device_model: Option<String>,
    #[serde(default)]
    pub device_type: Option<String>,
    /// In HTTPS mode, the uppercase hex SHA-256 of the device's certificate.
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub download: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announce: Option<bool>,
}

/// Where a LocalSend device listens, and who it must prove to be. Always
/// HTTPS: Nearby doesn't list HTTP-only devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Peer {
    pub addr: SocketAddr,
    /// Checked against its certificate during the TLS handshake.
    pub fingerprint: String,
}

impl Peer {
    pub(crate) fn of(info: &Info, ip: IpAddr) -> Self {
        Self {
            addr: SocketAddr::new(ip, info.port.unwrap_or(PORT)),
            fingerprint: info.fingerprint.clone(),
        }
    }
}

pub(crate) struct LocalSend {
    identity: tls::Identity,
    /// Whether the listener and announcer run: Discoverability `everyone`.
    enabled: watch::Sender<bool>,
    /// The TCP port the server listens on; 0 while off.
    port: AtomicU16,
    /// The one upload session LocalSend allows at a time.
    session: Mutex<Option<server::Session>>,
}

impl LocalSend {
    /// Loads this device's LocalSend certificate, creating it the first time.
    pub(crate) fn load(storage: &dyn Storage) -> Result<Self> {
        Ok(Self {
            identity: tls::Identity::load(storage)?,
            enabled: watch::Sender::new(false),
            port: AtomicU16::new(0),
            session: Mutex::new(None),
        })
    }

    /// Starts or stops the listener and announcer (they start in [`run`]).
    pub(crate) fn set_enabled(&self, on: bool) {
        self.enabled.send_if_modified(|current| {
            let changed = *current != on;
            *current = on;
            changed
        });
        if !on {
            lock(&self.session).take();
        }
    }

    /// The port the listener is on, while it runs.
    pub(crate) fn port(&self) -> Option<u16> {
        Some(self.port.load(Ordering::SeqCst)).filter(|p| *p != 0)
    }
}

impl Inner {
    /// What this device tells LocalSend devices about itself.
    pub(crate) fn localsend_info(&self, announce: Option<bool>) -> Info {
        Info {
            alias: self.device_name(),
            version: "2.1".into(),
            device_model: Some(WAFT_MODEL.into()),
            device_type: Some(
                if cfg!(target_os = "android") {
                    "mobile"
                } else {
                    "desktop"
                }
                .into(),
            ),
            fingerprint: self.localsend.identity.fingerprint.clone(),
            port: Some(self.localsend.port().unwrap_or(PORT)),
            protocol: Some("https".into()),
            download: false,
            announce,
        }
    }
}

/// Runs the LocalSend listener and announcer whenever they're enabled, until
/// the core goes away.
pub(crate) async fn run(inner: Weak<Inner>) {
    let Some(this) = inner.upgrade() else { return };
    let mut enabled = this.localsend.enabled.subscribe();
    drop(this);
    loop {
        if enabled.wait_for(|on| *on).await.is_err() {
            return;
        }
        let Some(this) = inner.upgrade() else { return };
        let started = match (
            server::bind().await,
            this.localsend.identity.server_config(),
        ) {
            (Ok(listener), Ok(tls)) => Some((listener, tls)),
            _ => None,
        };
        let Some((listener, tls)) = started else {
            // Can't listen here (no network permission): try again on the next switch.
            drop(this);
            if enabled.wait_for(|on| !*on).await.is_err() {
                return;
            }
            continue;
        };
        let port = listener.local_addr().map_or(0, |a| a.port());
        this.localsend.port.store(port, Ordering::SeqCst);
        drop(this);
        tokio::select! {
            () = server::serve(listener, tls, inner.clone()) => {}
            () = discovery::run(inner.clone()) => {}
            r = enabled.wait_for(|on| !*on) => if r.is_err() { return },
        }
        let Some(this) = inner.upgrade() else { return };
        this.localsend.port.store(0, Ordering::SeqCst);
        lock(&this.localsend.session).take();
    }
}

/// Whether `ip` is on this device's networks (private, link-local or
/// loopback): LocalSend is for the local network only.
pub(crate) fn is_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// Percent-encodes a query value (RFC 3986 unreserved characters pass).
fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Reads `a=b&c=d`, decoding percent escapes; malformed pairs are dropped.
pub(crate) fn query(raw: Option<&str>) -> Vec<(String, String)> {
    raw.unwrap_or("")
        .split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            Some((percent_decode(k)?, percent_decode(v)?))
        })
        .collect()
}

/// Decodes percent escapes; `None` when one is malformed or the result isn't UTF-8.
pub(crate) fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_round_trip() {
        let token = "a b/c%d";
        let raw = format!("sessionId=s1&token={}", encode(token));
        let parsed = query(Some(&raw));
        assert_eq!(parsed[0], ("sessionId".into(), "s1".into()));
        assert_eq!(parsed[1], ("token".into(), token.into()));
        assert!(query(Some("x=%zz")).is_empty());
    }

    #[test]
    fn only_local_addresses_count() {
        for ip in [
            "192.168.1.5",
            "10.0.0.1",
            "169.254.1.1",
            "127.0.0.1",
            "fe80::1",
            "fd00::1",
        ] {
            assert!(is_local(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "100.71.29.14", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!is_local(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn announcements_parse_with_missing_optional_fields() {
        let raw = br#"{"alias":"Nice Orange","version":"2.0","deviceModel":null,
            "deviceType":"mobile","fingerprint":"AB","port":53317,"protocol":"https",
            "download":true,"announce":true}"#;
        let info: Info = serde_json::from_slice(raw).unwrap();
        assert_eq!(info.announce, Some(true));
        let peer = Peer::of(&info, "192.168.1.5".parse().unwrap());
        assert_eq!(peer.addr, "192.168.1.5:53317".parse().unwrap());
        // The legacy `/register` answer has no port or protocol.
        let answer: Info = serde_json::from_slice(br#"{"alias":"B","fingerprint":"x"}"#).unwrap();
        assert_eq!(Peer::of(&answer, peer.addr.ip()).addr.port(), PORT);
    }
}
