//! LocalSend v2 (<https://github.com/localsend/protocol>): how Waft reaches
//! LocalSend devices, next to iroh for Waft devices (ADR 0009). Nearby uses its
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
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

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

impl Info {
    /// Whether the fingerprint is a SHA-256 in hex. Anything else (empty, or
    /// megabytes long) is refused: it becomes a Nearby id.
    pub(crate) fn has_fingerprint(&self) -> bool {
        self.fingerprint.len() == 64 && self.fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

impl Peer {
    pub(crate) fn of(info: &Info, ip: IpAddr) -> Self {
        Self {
            addr: SocketAddr::new(ip, info.port.unwrap_or(PORT)),
            fingerprint: info.fingerprint.clone(),
        }
    }
}

/// An announcement is repeated a few times in case the answer to one fails.
const REPEATS: usize = 3;

/// What happened lately: it counts for `window`. One address gets only so much
/// of it; all together, past `in_all`, get one more each `window / in_all`, so
/// the list holds about twice that at most.
struct Lately {
    window: Duration,
    per_ip: usize,
    in_all: usize,
    entries: Vec<(IpAddr, String, Instant)>,
}

impl Lately {
    const fn new(window: Duration, per_ip: usize, in_all: usize) -> Self {
        Self {
            window,
            per_ip,
            in_all,
            entries: Vec::new(),
        }
    }

    /// Whether there is no room for more from `ip`.
    fn full(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.entries
            .retain(|(.., at)| now.duration_since(*at) < self.window);
        let here = self.entries.iter().filter(|(from, ..)| *from == ip);
        let spacing = self.window / self.in_all as u32;
        let just_now = |(.., at): &(IpAddr, String, Instant)| now.duration_since(*at) < spacing;
        here.count() >= self.per_ip
            || self.entries.len() >= self.in_all && self.entries.last().is_some_and(just_now)
    }

    /// Counts `what` from `ip`; false when there's no room, or when it isn't
    /// empty and counted [`REPEATS`] times already.
    fn add(&mut self, ip: IpAddr, what: &str, now: Instant) -> bool {
        let full = self.full(ip, now);
        let known = |(from, key, _): &(IpAddr, String, Instant)| *from == ip && key == what;
        if full || !what.is_empty() && self.entries.iter().filter(|e| known(e)).count() >= REPEATS {
            return false;
        }
        self.entries.push((ip, what.to_owned(), now));
        true
    }

    fn forget(&mut self, ip: IpAddr) {
        self.entries.retain(|(from, ..)| *from != ip);
    }
}

pub(crate) struct LocalSend {
    /// Offers that ended without a yes. Past the limit, an address's next
    /// offer waits out the window.
    unaccepted: Mutex<Lately>,
    /// Devices listed lately on their word alone.
    heard: Mutex<Lately>,
    /// Devices listed lately that proved who they are. Counted apart, so that
    /// made-up ones can't crowd them out.
    proven: Mutex<Lately>,
    identity: tls::Identity,
    /// Whether the listener and announcer run: Discoverability `everyone`.
    enabled: watch::Sender<bool>,
    /// The TCP port the server listens on; 0 while off.
    port: AtomicU16,
    /// The one upload session LocalSend allows at a time.
    session: Mutex<Option<server::Session>>,
    /// Asks discovery to announce now, not at its next tick.
    announce_now: Arc<Notify>,
}

impl LocalSend {
    /// Loads this device's LocalSend certificate, creating it the first time.
    pub(crate) fn load(
        storage: &dyn Storage,
        secrets: &dyn crate::platform::Platform,
    ) -> Result<Self> {
        Ok(Self {
            unaccepted: Mutex::new(Lately::new(Duration::from_secs(60), 5, 20)),
            heard: Mutex::new(Lately::new(Duration::from_secs(5), 4 * REPEATS, 256)),
            proven: Mutex::new(Lately::new(Duration::from_secs(5), 4 * REPEATS, 256)),
            identity: tls::Identity::load(storage, secrets)?,
            enabled: watch::Sender::new(false),
            port: AtomicU16::new(0),
            session: Mutex::new(None),
            announce_now: Arc::default(),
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

    /// Announces this device again at once: the network changed, so devices
    /// on the new one haven't heard of it.
    pub(crate) fn announce_now(&self) {
        self.announce_now.notify_one();
    }

    /// Whether to take notice of a sighting: not the same device over and over
    /// within a moment, nor many from one address.
    fn news(&self, fingerprint: &str, addr: SocketAddr, proven: bool) -> bool {
        let what = format!("{fingerprint}@{}", addr.port());
        let lately = if proven { &self.proven } else { &self.heard };
        lock(lately).add(addr.ip(), &what, Instant::now())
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
                if cfg!(any(target_os = "android", target_os = "ios")) {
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
            Some((
                crate::text::percent_decode(k)?,
                crate::text::percent_decode(v)?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_happened_lately_is_bounded_and_runs_out() {
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        let now = Instant::now();
        let window = Duration::from_secs(6);
        let mut lately = Lately::new(window, 4, 6);
        for _ in 0..REPEATS {
            assert!(lately.add(ip(1), "a@1", now));
        }
        assert!(!lately.add(ip(1), "a@1", now), "counted enough");
        assert!(lately.add(ip(1), "a@2", now), "another port");
        assert!(lately.full(ip(1), now) && !lately.full(ip(2), now));
        assert!(lately.add(ip(2), "", now) && lately.add(ip(2), "", now));
        // Full in all: one more at a time, spaced out.
        assert!(lately.full(ip(3), now));
        let later = now + window / 6;
        assert!(lately.add(ip(3), "", later));
        assert!(lately.full(ip(4), later));
        lately.forget(ip(1));
        assert!(!lately.full(ip(1), later));
        assert!(!lately.full(ip(1), now + window + window));
    }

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
