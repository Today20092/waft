//! Accepts `waft/control/1` connections and hands each request to its module.

use std::sync::{Arc, Weak};

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler};

use n0_future::time::timeout;

use crate::Inner;
use crate::wire::{self, Reply, Request};

const REQUEST_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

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
    let Ok(Ok(request)) = timeout(REQUEST_WAIT, wire::read::<Request>(&mut recv)).await else {
        return;
    };
    match request {
        Request::Hello(profile) => inner.on_hello(conn, profile, send).await,
        Request::Pair {
            invite,
            profile,
            commit,
        } => {
            inner
                .on_pair(conn, invite, profile, commit, send, recv)
                .await;
        }
        Request::Offer(offer) => inner.on_offer(conn, offer, send, recv).await,
        // Only a short code's rendezvous endpoint answers `Locate`.
        Request::Locate => {
            let _ = wire::write(&mut send, &Reply::Refused).await;
        }
    }
}
