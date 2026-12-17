//! `waft/control/1`: accepts connections and hands each request to its
//! module, and makes every outbound call ([`Inner::on_link`]).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use iroh::EndpointId;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler};
use n0_future::time::timeout;

use crate::Inner;
use crate::error::{CoreError, Result};
use crate::net::CONTROL_ALPN;
use crate::transfer::delivery::DeliveryKey;
use crate::wire::{self, HeldOutcome, Reply, Request};

/// How an outbound call reaches a peer with no live presence link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dial {
    /// Not at all: the call needs the contact online.
    Live,
    /// Within [`QUICK_DIAL`]: a device not known to be online, so a try stuck
    /// on an old address doesn't hold up the next one.
    Quick,
    /// Within [`crate::transfer::CONNECT_TIMEOUT`].
    Standard,
}

/// [`Dial::Quick`]'s limit.
const QUICK_DIAL: Duration = Duration::from_secs(10);

impl Inner {
    /// The control connection kept to `peer`, or a new one as `dial` allows.
    /// [`Dial::Live`] dials one only while `peer` is online.
    pub(crate) async fn control_link(
        self: &Arc<Self>,
        peer: EndpointId,
        dial: Dial,
    ) -> Result<Connection> {
        if let Some(conn) = self.contacts.control(peer) {
            return Ok(conn);
        }
        let wait = match dial {
            Dial::Live if self.contacts.link(peer).is_none() => {
                return Err(CoreError::network("offline"));
            }
            Dial::Quick => QUICK_DIAL,
            Dial::Live | Dial::Standard => crate::transfer::CONNECT_TIMEOUT,
        };
        let conn = timeout(wait, self.node.endpoint.connect(peer, CONTROL_ALPN))
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))?
            .map_err(|_| CoreError::network("couldn't connect to the device"))?;
        // A contact's is kept, and answers what the contact asks over it too.
        if self
            .contacts
            .get(&crate::ContactId(peer.to_string()))
            .is_some()
        {
            self.contacts.keep_control(peer, conn.clone());
            n0_future::task::spawn(serve(Arc::downgrade(self), conn.clone()));
        }
        Ok(conn)
    }

    /// Runs `call` on a control connection to `peer`. When the link it rode
    /// closes under it, lost to a crossed dial (both devices dialled at once
    /// and keep one link), `call` runs once more on the link kept, as soon as
    /// presence has it (#463, #465).
    pub(crate) async fn on_link<T, F>(
        self: &Arc<Self>,
        peer: EndpointId,
        dial: Dial,
        mut call: impl FnMut(Connection) -> F,
    ) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let conn = self.control_link(peer, dial).await?;
        let first = call(conn.clone()).await;
        if first.is_ok() || !self.contacts.lost_link(peer, &conn) {
            return first;
        }
        match self.contacts.relink(peer, &conn).await {
            Some(kept) => call(kept).await,
            None => first,
        }
    }

    /// Sends `request` to `peer` and reads its one reply. An older peer that
    /// doesn't know the request drops the stream: an error, nothing more.
    pub(crate) async fn call(
        self: &Arc<Self>,
        peer: EndpointId,
        dial: Dial,
        request: &Request,
    ) -> Result<Reply> {
        self.on_link(peer, dial, |conn| async move {
            let (mut send, mut recv) = conn.open_bi().await.map_err(wire::closed)?;
            wire::write(&mut send, request).await?;
            let _ = send.finish();
            wire::read(&mut recv).await
        })
        .await
    }
}

/// The most connections open at once from devices that aren't contacts
/// (#483); contacts and my devices are never turned away.
const MAX_STRANGERS: usize = 32;

#[derive(Clone)]
pub(crate) struct Control(Weak<Inner>, Arc<AtomicUsize>);

impl Control {
    pub(crate) fn new(inner: Weak<Inner>) -> Self {
        Self(inner, Arc::default())
    }
}

/// A place among the connections from strangers; freed when dropped.
struct Stranger(Arc<AtomicUsize>);

impl Stranger {
    fn take(open: &Arc<AtomicUsize>) -> Option<Self> {
        let slot = Self(open.clone());
        // Dropping it gives the place back when there was none.
        (open.fetch_add(1, Ordering::SeqCst) < MAX_STRANGERS).then_some(slot)
    }
}

impl Drop for Stranger {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl std::fmt::Debug for Control {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Control")
    }
}

impl ProtocolHandler for Control {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let id = crate::ContactId(conn.remote_id().to_string());
        let inner = self.0.upgrade();
        let known = inner.is_some_and(|inner| {
            let known = inner.contacts.get(&id).is_some();
            if known {
                // Kept for this device's own requests to the contact too.
                inner.contacts.keep_control(conn.remote_id(), conn.clone());
            }
            known
        });
        let _stranger = match known {
            true => None,
            false => match Stranger::take(&self.1) {
                Some(slot) => Some(slot),
                None => {
                    conn.close(0u32.into(), b"busy");
                    return Ok(());
                }
            },
        };
        serve(self.0.clone(), conn).await;
        Ok(())
    }
}

/// Answers requests on `conn` until it closes. Connections this device dialed
/// need it too: a contact sends offers over whichever presence link exists.
pub(crate) async fn serve(inner: Weak<Inner>, conn: Connection) {
    let peer = conn.remote_id();
    while let Ok((send, recv)) = conn.accept_bi().await {
        let Some(inner) = inner.upgrade() else { break };
        if inner.contacts.is_blocked(peer) {
            conn.close(0u32.into(), b"blocked");
            break;
        }
        let conn = conn.clone();
        n0_future::task::spawn(async move { handle(inner, conn, send, recv).await });
    }
}

async fn handle(inner: Arc<Inner>, conn: Connection, mut send: SendStream, mut recv: RecvStream) {
    // A request starts right away; a stream that stays silent is dropped.
    let Ok(body) = wire::read_body(&mut recv, wire::START_WAIT).await else {
        return;
    };
    // A newer peer's request this version can't read: said so, so the peer
    // doesn't wait or retry, and the connection stays up for what it can.
    let Ok(request) = wire::parse::<Request>(&body) else {
        let _ = wire::write(&mut send, &Reply::Unsupported).await;
        return;
    };
    match request {
        Request::Hello(profile) => inner.on_hello(conn, Some(profile), send).await,
        Request::Probe => inner.on_hello(conn, None, send).await,
        Request::Pair { invite, commit } => {
            inner.on_pair(conn, invite, commit, send, recv).await;
        }
        Request::Offer(offer) => inner.on_offer(conn, offer, send, recv).await,
        Request::Delivery { id, root } => {
            let reply = DeliveryKey::new(conn.remote_id(), &id, &root)
                .map_or(Reply::Unrecorded { saving: false }, |key| {
                    inner.deliveries.status(&key)
                });
            let _ = wire::write(&mut send, &reply).await;
        }
        request @ (Request::MyDeviceAsk
        | Request::MyDeviceDecline
        | Request::MyDevices(_)
        | Request::SharedDevices(_)
        | Request::Synced(_)
        | Request::TurnOnHolding) => inner.on_my_devices(conn, request, send, recv).await,
        Request::Hold(hold) => inner.on_hold(conn, hold, send).await,
        Request::HoldCancel { root, for_device } => {
            inner.on_hold_cancel(conn, root, for_device, send).await;
        }
        Request::HoldRelease { root, for_device } => {
            inner.on_hold_release(conn, root, for_device, send).await;
        }
        Request::HoldCopies {
            root,
            for_device,
            copies,
        } => {
            let from = conn.remote_id().to_string();
            // To a holder from the sender, or to the sender from its holder (#322).
            let mine = inner
                .held
                .set_copies(&root, &for_device, &from, copies.clone())
                || inner.held_copied(&from, &root, &for_device, copies);
            let reply = if mine { Reply::Done } else { Reply::Refused };
            let _ = wire::write(&mut send, &reply).await;
        }
        Request::HeldEnded {
            root,
            for_device,
            outcome,
            receipt,
            outdated,
        } => {
            let outcome = match outcome {
                HeldOutcome::Declined if outdated => HeldOutcome::Outdated,
                other => other,
            };
            inner
                .on_held_ended(conn, root, for_device, outcome, receipt, send)
                .await
        }
        // Only a short code's rendezvous endpoint answers `Locate`.
        Request::Locate => {
            let _ = wire::write(&mut send, &Reply::Refused).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strangers' connections are capped, and a closed one frees its place.
    #[test]
    fn strangers_connections_are_capped() {
        let open = Arc::default();
        let slots: Vec<_> = (0..MAX_STRANGERS)
            .map(|_| Stranger::take(&open).unwrap())
            .collect();
        assert!(Stranger::take(&open).is_none());
        drop(slots);
        assert!(Stranger::take(&open).is_some());
    }
}
