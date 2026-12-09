//! Accepts `waft/control/1` connections and hands each request to its module.

use std::sync::{Arc, Weak};

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler};

use crate::Inner;
use crate::wire::{self, HeldOutcome, Reply, Request};

#[derive(Clone)]
pub(crate) struct Control(pub(crate) Weak<Inner>);

impl std::fmt::Debug for Control {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Control")
    }
}

impl ProtocolHandler for Control {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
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
        request @ (Request::MyDeviceAsk
        | Request::MyDeviceDecline
        | Request::MyDevices(_)
        | Request::SharedDevices(_)
        | Request::Synced(_)) => inner.on_my_devices(conn, request, send, recv).await,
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
