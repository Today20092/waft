//! Radios in memory: every device on one [`Air`] hears the others.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::EndpointAddr;
use iroh::endpoint::{AfterHandshakeOutcome, BeforeConnectOutcome, Connection, EndpointHooks};
use tokio::sync::{mpsc, oneshot};

use super::{HostedWifi, PeerLink, PeerLinkEvent, WifiNetwork};
use crate::platform::lock;
use crate::{BoxFuture, CoreError, Result};

#[derive(Default)]
pub(crate) struct Air {
    radios: Mutex<HashMap<String, Arc<Shared>>>,
}

#[derive(Default)]
struct Shared {
    events: Mutex<Option<mpsc::Sender<PeerLinkEvent>>>,
    hint: Mutex<Option<[u8; 8]>>,
    hosted: Mutex<Option<WifiNetwork>>,
    /// The name of the network this device is on.
    joined: Mutex<Option<String>>,
    /// Its person says no to the system's question, or never answers it.
    declines: AtomicBool,
    hangs: AtomicBool,
    /// Every request it sent and the answer, as an eavesdropper hears them.
    said: Mutex<Vec<Vec<u8>>>,
}

/// One device's radios.
pub(crate) struct Radio {
    name: String,
    me: Arc<Shared>,
    air: Arc<Air>,
}

impl Air {
    pub(crate) fn radio(self: &Arc<Self>, name: &str) -> Arc<Radio> {
        let me = Arc::<Shared>::default();
        lock(&self.radios).insert(name.into(), me.clone());
        Arc::new(Radio {
            name: name.into(),
            me,
            air: self.clone(),
        })
    }
}

impl Air {
    /// Calls to `name` reach `radio` from now on.
    pub(crate) fn take_over(&self, name: &str, radio: &Radio) {
        lock(&self.radios).insert(name.into(), radio.me.clone());
    }
}

impl Radio {
    pub(crate) fn visible(&self) -> bool {
        lock(&self.me.hint).is_some()
    }

    pub(crate) fn hint(&self) -> Option<[u8; 8]> {
        *lock(&self.me.hint)
    }

    pub(crate) fn hosts(&self) -> bool {
        lock(&self.me.hosted).is_some()
    }

    pub(crate) fn joined(&self) -> Option<String> {
        lock(&self.me.joined).clone()
    }

    pub(crate) fn decline_joins(&self) {
        self.me.declines.store(true, Ordering::SeqCst);
    }

    pub(crate) fn hang_joins(&self) {
        self.me.hangs.store(true, Ordering::SeqCst);
    }

    pub(crate) fn only_on_wifi(&self) -> OnlyOnWifi {
        OnlyOnWifi(self.me.clone())
    }

    pub(crate) fn said(&self) -> Vec<Vec<u8>> {
        lock(&self.me.said).clone()
    }
}

/// The test Wi-Fi is loopback, which never goes away: without this, a device
/// that left the network could still connect over it.
pub(crate) struct OnlyOnWifi(Arc<Shared>);

impl std::fmt::Debug for OnlyOnWifi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnlyOnWifi")
    }
}

impl OnlyOnWifi {
    fn there(&self) -> bool {
        lock(&self.0.hosted).is_some() || lock(&self.0.joined).is_some()
    }
}

impl EndpointHooks for OnlyOnWifi {
    async fn before_connect(&self, _: &EndpointAddr, _: &[u8]) -> BeforeConnectOutcome {
        if self.there() {
            BeforeConnectOutcome::Accept
        } else {
            BeforeConnectOutcome::Reject
        }
    }

    async fn after_handshake(&self, _: &Connection) -> AfterHandshakeOutcome {
        if self.there() {
            AfterHandshakeOutcome::Accept
        } else {
            AfterHandshakeOutcome::Reject {
                error_code: 0u32.into(),
                reason: b"not on this network".to_vec(),
            }
        }
    }
}

impl PeerLink for Radio {
    fn start(&self, events: mpsc::Sender<PeerLinkEvent>) {
        *lock(&self.me.events) = Some(events.clone());
        let me = Arc::downgrade(&self.me);
        let (air, name) = (self.air.clone(), self.name.clone());
        tokio::spawn(async move {
            while !events.is_closed() {
                let listening = match me.upgrade() {
                    Some(me) => lock(&me.hint).is_some(),
                    None => return,
                };
                let heard: Vec<_> = lock(&air.radios)
                    .iter()
                    .filter(|(peer, _)| listening && **peer != name)
                    .filter_map(|(peer, radio)| Some((peer.clone(), (*lock(&radio.hint))?)))
                    .collect();
                for (peer, hint) in heard {
                    let hint = Some(hint);
                    let _ = events.send(PeerLinkEvent::Seen { peer, hint }).await;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
    }

    fn set_visible(&self, hint: Option<[u8; 8]>) {
        *lock(&self.me.hint) = hint;
    }

    fn call(&self, peer: String, request: Vec<u8>) -> BoxFuture<Result<Vec<u8>>> {
        let (me, from) = (self.me.clone(), self.name.clone());
        let to = lock(&self.air.radios).get(&peer).cloned();
        Box::pin(async move {
            let gone = || CoreError::network("out of range");
            let events = to.and_then(|to| lock(&to.events).clone());
            let (answer, answered) = oneshot::channel();
            lock(&me.said).push(request.clone());
            let called = PeerLinkEvent::Called {
                peer: from,
                request,
                answer,
            };
            let sent = events.ok_or_else(gone)?.send(called).await;
            sent.map_err(|_| gone())?;
            let answer = answered.await.map_err(|_| gone())?;
            lock(&me.said).push(answer.clone());
            Ok(answer)
        })
    }

    fn host(&self) -> BoxFuture<Result<HostedWifi>> {
        let wifi = WifiNetwork {
            ssid: format!("AndroidShare {}", self.name),
            password: Some("correct horse".into()),
            wpa3_only: false,
        };
        let me = self.me.clone();
        Box::pin(async move {
            *lock(&me.hosted) = Some(wifi.clone());
            Ok(HostedWifi {
                wifi,
                address: Ipv4Addr::LOCALHOST,
            })
        })
    }

    fn stop_hosting(&self) {
        *lock(&self.me.hosted) = None;
    }

    fn join(&self, wifi: WifiNetwork, gateway: Ipv4Addr) -> BoxFuture<Result<()>> {
        let (me, air) = (self.me.clone(), self.air.clone());
        Box::pin(async move {
            if me.hangs.load(Ordering::SeqCst) {
                *lock(&me.joined) = Some("joining".into());
                return std::future::pending().await;
            }
            let there = lock(&air.radios)
                .values()
                .any(|r| lock(&r.hosted).as_ref() == Some(&wifi));
            if gateway != Ipv4Addr::LOCALHOST || !there || me.declines.load(Ordering::SeqCst) {
                return Err(CoreError::network("couldn't join"));
            }
            *lock(&me.joined) = Some(wifi.ssid);
            Ok(())
        })
    }

    fn leave(&self) {
        *lock(&self.me.joined) = None;
    }
}
