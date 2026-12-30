//! The person's own relays (#323, ADR 0028). They stand in for n0's while those
//! can't be reached, and only then: a relay may refuse whoever its owner doesn't
//! know, and a device whose home is such a relay is out of reach for contacts,
//! new pairings and request links, which all come in through the home relay.
//!
//! No link names one: whoever opens it may be a stranger to a private relay, and
//! it would say whose server that is. Link shares have an endpoint of their own on
//! n0's relays (`ephemeral_endpoint`); the rest go through `net::dialable_addr`.

use std::sync::{Arc, Weak};
use std::time::Duration;

use iroh::{Endpoint, RelayUrl};
use n0_future::StreamExt;
use n0_future::time::timeout;
use serde::{Deserialize, Serialize};

use crate::Inner;
use crate::error::{CoreError, Result};

/// More than anyone runs; each one is probed while they stand in.
pub(crate) const MAX: usize = 8;

/// How long n0's relays are out of reach before the person's own join in: past
/// one round of iroh's probes (5 s) and a change of network.
const AWAY: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(10)
};

/// How often to try n0's relays while the person's own stand in.
const TRY_AGAIN: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(5 * 60)
};

/// The list as My devices carry it.
// shortcut: the newest list wins whole, so of two changes made on two devices
// that were apart one is lost; keep a time per relay if people run into it.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OwnRelays {
    pub at_ms: u64,
    pub urls: Vec<String>,
}

/// `url` in the one form it is kept in. PeerDrop's rule for a relay's address:
/// `https`, a host name (its certificate needs one), and no path.
fn clean(url: &str) -> Option<String> {
    let url = url.trim().parse::<RelayUrl>().ok()?.to_string();
    peerdrop::v2::relays::relay_url(&url).then_some(url)
}

/// What a person entered, each relay once.
pub(crate) fn check(urls: &[String]) -> Result<Vec<String>> {
    let mut checked: Vec<String> = Vec::new();
    for url in urls {
        let url = clean(url).ok_or_else(|| {
            CoreError::invalid(
                "That isn't a relay's address. Use https:// and a name, like https://relay.example.org",
            )
        })?;
        if !checked.contains(&url) {
            checked.push(url);
        }
    }
    if checked.len() > MAX {
        return Err(CoreError::invalid(format!("Waft takes up to {MAX} relays")));
    }
    Ok(checked)
}

/// Another device's list, without what this version wouldn't take.
pub(crate) fn from_peer(urls: &[String]) -> Vec<String> {
    let urls: Vec<_> = urls.iter().filter_map(|url| clean(url)).take(MAX).collect();
    check(&urls).unwrap_or_default()
}

/// Puts the person's relays in while n0's can't be reached, until the endpoint closes.
pub(crate) async fn run(weak: Weak<Inner>) {
    let Some(changed) = weak.upgrade().map(|i| i.settings.relays_changed.clone()) else {
        return;
    };
    let list = || {
        let urls = weak.upgrade()?.settings.get().relays;
        Some(urls.iter().filter_map(|u| u.parse().ok()).collect())
    };
    loop {
        let Some(mut used): Option<Vec<RelayUrl>> = list() else {
            return;
        };
        if used.is_empty() {
            changed.notified().await;
            continue;
        }
        let Some(endpoint) = weak.upgrade().map(|i| i.node.endpoint.clone()) else {
            return;
        };
        tokio::select! {
            () = out_of_reach(&endpoint) => {}
            () = changed.notified() => continue,
            _ = endpoint.closed() => return,
        }
        log::info!(
            "n0's relays can't be reached: using {} of our own",
            used.len()
        );
        for url in &used {
            insert(&endpoint, url).await;
        }
        // Those that haven't refused us: iroh goes on naming a removed relay as
        // home until it finds another, and one refusal is enough.
        let mut willing = used.clone();
        while !used.is_empty() {
            tokio::select! {
                () = n0_back(&weak, &endpoint) => break,
                url = refused(&endpoint, &willing) => {
                    log::info!("one of our own relays refuses this device: leaving it out");
                    endpoint.remove_relay(&url).await;
                    willing.retain(|u| *u != url);
                }
                () = changed.notified() => {
                    let Some(now) = list() else { return };
                    for url in used.iter().filter(|url| !now.contains(url)) {
                        endpoint.remove_relay(url).await;
                    }
                    for url in now.iter().filter(|url| !used.contains(url)) {
                        insert(&endpoint, url).await;
                        willing.push(url.clone());
                    }
                    willing.retain(|url| now.contains(url));
                    used = now;
                }
                _ = endpoint.closed() => return,
            }
        }
        log::info!("back to n0's relays");
        for url in &used {
            endpoint.remove_relay(url).await;
        }
    }
}

async fn insert(endpoint: &Endpoint, url: &RelayUrl) {
    let config = Arc::new(url.clone().into());
    endpoint.insert_relay(url.clone(), config).await;
}

/// Waits until the endpoint has had no relay for [`AWAY`].
async fn out_of_reach(endpoint: &Endpoint) {
    loop {
        disconnected(endpoint).await;
        if timeout(AWAY, endpoint.online()).await.is_err() {
            return;
        }
    }
}

/// Waits until one of n0's relays takes a connection again. Asked with an
/// endpoint of its own: ours says only how its home relay does.
///
/// Asks as soon as this device is connected, too: when it had only been offline,
/// n0's were never down, and one of ours must not stay its home.
async fn n0_back(weak: &Weak<Inner>, endpoint: &Endpoint) {
    loop {
        let _ = timeout(TRY_AGAIN, endpoint.online()).await;
        #[cfg(test)]
        if weak
            .upgrade()
            .is_some_and(|i| i.n0_back.load(std::sync::atomic::Ordering::SeqCst))
        {
            return;
        }
        #[cfg(not(test))]
        let _ = weak;
        let Ok(probe) = super::ephemeral_endpoint().await else {
            n0_future::time::sleep(AWAY).await;
            continue;
        };
        let back = timeout(AWAY, probe.online()).await.is_ok();
        probe.close().await;
        if back {
            return;
        }
        let _ = timeout(TRY_AGAIN, disconnected(endpoint)).await;
    }
}

/// Waits until the home relay is one of `ours` and refuses this device. iroh
/// stays with such a relay and never comes online, even when another would do.
async fn refused(endpoint: &Endpoint, ours: &[RelayUrl]) -> RelayUrl {
    let mut status = iroh::Watcher::stream(endpoint.home_relay_status());
    while let Some(relays) = status.next().await {
        let refusing =
            (relays.iter()).find(|r| r.auth_denied_reason().is_some() && ours.contains(r.url()));
        if let Some(relay) = refusing {
            return relay.url().clone();
        }
    }
    std::future::pending().await
}

/// Waits until the endpoint has no connected home relay.
async fn disconnected(endpoint: &Endpoint) {
    let mut status = iroh::Watcher::stream(endpoint.home_relay_status());
    while let Some(relays) = status.next().await {
        if !relays.iter().any(|r| r.is_connected()) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(urls: &[&str]) -> Result<Vec<String>> {
        check(&urls.iter().map(|u| (*u).into()).collect::<Vec<_>>())
    }

    #[test]
    fn a_relay_is_kept_once_in_one_form() {
        assert_eq!(
            checked(&[
                " https://Relay.Example.org ",
                "https://relay.example.org/",
                "https://relay.example.org:7443",
            ])
            .unwrap(),
            [
                "https://relay.example.org/",
                "https://relay.example.org:7443/"
            ]
        );
        assert!(checked(&[]).unwrap().is_empty());
    }

    #[test]
    fn what_is_no_relay_address_is_refused_with_an_example() {
        for bad in [
            "",
            "relay.example.org",
            "http://relay.example.org",
            "https://192.0.2.7",
            "https://relay.example.org/path",
            "https://user:secret@relay.example.org",
            "https://relay.example.org/?token=x",
        ] {
            let Err(CoreError::InvalidInput { reason }) = checked(&[bad]) else {
                panic!("{bad} was taken");
            };
            assert!(reason.contains("https://relay.example.org"), "{reason}");
        }
        let many: Vec<_> = (0..=MAX).map(|i| format!("https://r{i}.example")).collect();
        assert!(check(&many).is_err());
        assert!(check(&many[1..]).is_ok());
        assert_eq!(from_peer(&many).len(), MAX);
        assert_eq!(
            from_peer(&["junk".into(), "https://r.example".into()]),
            ["https://r.example/"]
        );
    }
}
