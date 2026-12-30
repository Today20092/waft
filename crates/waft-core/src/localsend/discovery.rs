//! LocalSend discovery: multicast announcements on 224.0.0.167:53317. Devices
//! that hear one answer with `POST /register`, which the server takes.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::net::UdpSocket;

use super::{Info, PORT, Peer};
use crate::Inner;

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
/// LocalSend devices answer every announcement, so announcing again keeps the
/// list fresh; one that stops answering leaves Nearby.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(30);
const FORGET_AFTER: Duration = Duration::from_secs(100);
/// The whole `/register` answer to one announcement, connection included.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) async fn run(inner: Weak<Inner>) {
    // No multicast here: the server still answers devices that find us, and
    // devices it heard from still leave Nearby when they go quiet.
    let socket = socket().ok();
    let Some(announce_now) = inner.upgrade().map(|i| i.localsend.announce_now.clone()) else {
        return;
    };
    let mut tick = tokio::time::interval(ANNOUNCE_EVERY);
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let heard = async {
            match &socket {
                Some(socket) => socket.recv_from(&mut buf).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = announce_now.notified() => tick.reset_immediately(),
            _ = tick.tick() => {
                let Some(this) = inner.upgrade() else { return };
                this.nearby.forget_quiet_localsend(FORGET_AFTER);
                let Some(socket) = &socket else { continue };
                let ours = own_v4(&this);
                for ip in &ours {
                    // Already joined on most ticks; the error says so.
                    let _ = socket.join_multicast_v4(GROUP, *ip);
                }
                let Ok(message) = serde_json::to_vec(&this.localsend_info(Some(true))) else { continue };
                announce(socket, &ours, &message).await;
            }
            got = heard => {
                let Ok((n, from)) = got else {
                    // It may fail again at once.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let Some(this) = inner.upgrade() else { return };
                this.localsend_heard(&buf[..n], from.ip().to_canonical());
            }
        }
    }
}

impl Inner {
    /// Takes a multicast message from `from`: lists the device and, if it
    /// announced itself, introduces this device to it.
    pub(crate) fn localsend_heard(self: &Arc<Self>, message: &[u8], from: IpAddr) {
        let Ok(info) = serde_json::from_slice::<Info>(message) else {
            return;
        };
        if !crate::net::is_local(from)
            || !info.has_fingerprint()
            || info
                .fingerprint
                .eq_ignore_ascii_case(&self.localsend.identity.fingerprint)
        {
            return;
        }
        let peer = Peer::of(&info, from);
        // HTTP ones aren't listed, and mustn't count for the HTTPS one.
        let http = info.protocol.as_deref() == Some("http");
        if !http && !self.localsend.news(&info.fingerprint, peer.addr, false) {
            return;
        }
        // Anyone can multicast: this only claims the fingerprint.
        self.nearby.saw_localsend(&info, from, false);
        // One answer per device and address at a time, a few in all; a
        // device skipped while busy is answered at its next announcement.
        let key = format!(
            "{}{}@{}",
            crate::nearby::LOCALSEND_LOOKUP,
            info.fingerprint,
            peer.addr
        );
        if info.announce != Some(true) || http || !self.nearby.start_lookup(&key) {
            return;
        }
        let inner = self.clone();
        n0_future::task::spawn(async move {
            let me = inner.localsend_info(None);
            let register = inner.localsend.register(&me, &peer);
            // shortcut: no multicast fallback when this fails; the device
            // still finds us at our next announcement.
            if let Ok(Ok(mut reply)) = tokio::time::timeout(REGISTER_TIMEOUT, register).await {
                // The answer came over TLS pinned to the fingerprint: proven.
                reply.fingerprint = peer.fingerprint;
                reply.port = Some(peer.addr.port());
                reply.protocol = Some("https".into());
                inner.nearby.saw_localsend(&reply, from, true);
            }
            inner.nearby.end_lookup(&key);
        });
    }
}

/// Shares the port with a LocalSend app on the same computer.
fn socket() -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
    socket.set_reuse_port(true)?;
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    socket.set_nonblocking(true)?;
    socket.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED)?;
    UdpSocket::from_std(socket.into())
}

/// This device's IPv4 addresses, one per network it's on.
fn own_v4(inner: &Inner) -> Vec<Ipv4Addr> {
    crate::net::own_ips(&inner.node.endpoint)
        .into_iter()
        .filter_map(|ip| match ip {
            IpAddr::V4(v4) if !v4.is_loopback() => Some(v4),
            _ => None,
        })
        .collect()
}

/// Sends on each of this device's networks; on the default route only if that
/// worked on none, as when its addresses are not known yet or just changed.
async fn announce(socket: &UdpSocket, ours: &[Ipv4Addr], message: &[u8]) {
    let group = SocketAddr::from((GROUP, PORT));
    let sock = socket2::SockRef::from(socket);
    let mut sent = false;
    for ip in ours {
        if sock.set_multicast_if_v4(ip).is_ok() {
            sent |= socket.send_to(message, group).await.is_ok();
        }
    }
    if !sent {
        let _ = sock.set_multicast_if_v4(&Ipv4Addr::UNSPECIFIED);
        let _ = socket.send_to(message, group).await;
    }
}
