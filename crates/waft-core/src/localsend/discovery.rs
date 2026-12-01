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

pub(super) async fn run(inner: Weak<Inner>) {
    // No multicast here: the server still answers devices that find us.
    let Ok(socket) = socket() else {
        return std::future::pending().await;
    };
    let mut tick = tokio::time::interval(ANNOUNCE_EVERY);
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let Some(this) = inner.upgrade() else { return };
                this.nearby.forget_quiet_localsend(FORGET_AFTER);
                let ours = own_v4(&this);
                for ip in &ours {
                    // Already joined on most ticks; the error says so.
                    let _ = socket.join_multicast_v4(GROUP, *ip);
                }
                let Ok(message) = serde_json::to_vec(&this.localsend_info(Some(true))) else { continue };
                announce(&socket, &ours, &message).await;
            }
            got = socket.recv_from(&mut buf) => {
                let Ok((n, from)) = got else { continue };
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
        if info.fingerprint.is_empty()
            || info
                .fingerprint
                .eq_ignore_ascii_case(&self.localsend.identity.fingerprint)
        {
            return;
        }
        self.nearby.saw_localsend(&info, from);
        if info.announce == Some(true) {
            let inner = self.clone();
            let peer = Peer::of(&info, from);
            n0_future::task::spawn(async move {
                // shortcut: no multicast fallback when this fails; the device
                // still finds us at our next announcement.
                let _ = inner
                    .localsend
                    .register(&inner.localsend_info(None), &peer)
                    .await;
            });
        }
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

/// Sends on every network, then once on the default route.
async fn announce(socket: &UdpSocket, ours: &[Ipv4Addr], message: &[u8]) {
    let group = SocketAddr::from((GROUP, PORT));
    let sock = socket2::SockRef::from(socket);
    for ip in ours {
        if sock.set_multicast_if_v4(ip).is_ok() {
            let _ = socket.send_to(message, group).await;
        }
    }
    let _ = sock.set_multicast_if_v4(&Ipv4Addr::UNSPECIFIED);
    let _ = socket.send_to(message, group).await;
}
