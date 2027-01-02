//! LocalSend over loopback, through Nearby's and Transfer's interfaces: Waft's
//! client against Waft's server, and a hand-written client and peer that
//! follow the protocol spec's request shapes byte for byte.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::REPEATS;
use super::tls::Identity;
use crate::tests_network::Device;
use crate::*;

const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const WAIT: Duration = Duration::from_secs(60);

/// A device visible to everyone, with its LocalSend listener up.
async fn visible(name: &str) -> (Device, u16) {
    let device = Device::start(name).await;
    device
        .core
        .set_discoverability(Discoverability::Everyone)
        .unwrap();
    device.until(|c| c.inner.localsend.port().is_some()).await;
    let port = device.core.inner.localsend.port().unwrap();
    (device, port)
}

fn fingerprint(device: &Device) -> String {
    device.core.inner.localsend.identity.fingerprint.clone()
}

/// One HTTPS request written by hand, as a LocalSend app sends it, presenting
/// `client`'s certificate. Returns the status and body.
async fn raw_post(
    client: &Identity,
    server: &str,
    port: u16,
    path: &str,
    body: &[u8],
) -> (u16, Vec<u8>) {
    raw_post_with(client.client_config(server).unwrap(), port, path, body).await
}

async fn raw_post_with(
    config: std::sync::Arc<rustls::ClientConfig>,
    port: u16,
    path: &str,
    body: &[u8],
) -> (u16, Vec<u8>) {
    let tcp = TcpStream::connect((LOCALHOST, port)).await.unwrap();
    let name = rustls::pki_types::ServerName::IpAddress(LOCALHOST.into());
    let mut tls = tokio_rustls::TlsConnector::from(config)
        .connect(name, tcp)
        .await
        .unwrap();
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    // A bad upload token gets a 403 from the headers alone. Send these
    // small requests together so a late body cannot race the server closing
    // the connection and reset it before we read that response on Windows.
    let mut request = head.into_bytes();
    request.extend_from_slice(body);
    tls.write_all(&request).await.unwrap();
    tls.flush().await.unwrap();
    let mut answer = Vec::new();
    // The server may close without a TLS close_notify; what arrived counts.
    let read = tls.read_to_end(&mut answer).await;
    let text = String::from_utf8_lossy(&answer);
    let status = text
        .get(9..12)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| {
            panic!(
                "missing HTTP status on {} ({read:?}): {text:?}",
                path.split('?').next().unwrap()
            )
        });
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.as_bytes().to_vec())
        .unwrap_or_default();
    (status, body)
}

fn sender_info() -> Value {
    json!({
        "alias": "Phone", "version": "2.1", "deviceModel": "Pixel", "deviceType": "mobile",
        "fingerprint": "ignored-in-https-mode", "port": 53317, "protocol": "https", "download": false
    })
}

async fn next_offer(device: &mut Device) -> IncomingOffer {
    device
        .wait(|e| match e {
            CoreEvent::IncomingOffer(offer) if !offer.declined => Some(offer.clone()),
            _ => None,
        })
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_announcement_is_listed_and_answered() {
    let (a, _) = visible("Alpha").await;
    // A LocalSend device, played by hand.
    let phone = Identity::generate();
    let peer = TcpListener::bind((LOCALHOST, 0)).await.unwrap();
    let port = peer.local_addr().unwrap().port();
    let announcement = |port: u16, protocol: &str| {
        let message = json!({
            "alias": "Nice Orange", "version": "2.0", "deviceModel": "Samsung",
            "deviceType": "mobile", "fingerprint": phone.fingerprint, "port": port,
            "protocol": protocol, "download": false, "announce": true
        });
        message.to_string().into_bytes()
    };
    let id = format!("localsend:{}", phone.fingerprint);
    // Other devices may already be nearby. Check only this phone.
    // HTTP mode: not listed, since files would travel in cleartext.
    a.core
        .inner
        .localsend_heard(&announcement(port, "http"), LOCALHOST);
    assert!(a.core.nearby().iter().all(|d| d.id != id));

    a.core
        .inner
        .localsend_heard(&announcement(port, "https"), LOCALHOST);
    let listed = a.core.nearby();
    let device = listed.iter().find(|d| d.id == id).expect("listed");
    assert_eq!(
        (device.name.as_str(), device.app),
        ("Nice Orange", NearbyApp::LocalSend)
    );
    assert_eq!(
        a.core.request_nearby_pair(&device.id).await,
        Err(CoreError::NotPairable)
    );

    // Someone else claiming its fingerprint can't move it.
    a.core
        .inner
        .localsend_heard(&announcement(1, "https"), LOCALHOST);
    let addr = || a.core.inner.nearby.localsend_peer(&id).unwrap().addr.port();
    assert_eq!(addr(), port);

    // The answer: `POST /register` with this device's info, over TLS pinned to
    // the announced fingerprint. Other tests' Cores announce on this machine
    // too and can fill Alpha's lookup slots; a busy device answers the next
    // announcement, so the phone announces again until answered, as LocalSend does.
    let tcp = tokio::time::timeout(WAIT, async {
        loop {
            tokio::select! {
                accepted = peer.accept() => break accepted.unwrap().0,
                () = tokio::time::sleep(Duration::from_secs(1)) => a
                    .core
                    .inner
                    .localsend_heard(&announcement(port, "https"), LOCALHOST),
            }
        }
    })
    .await
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(phone.server_config().unwrap());
    let mut conn = acceptor.accept(tcp).await.unwrap();
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    let body = loop {
        let n = conn.read(&mut buf).await.unwrap();
        request.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&request).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(str::to_owned)
                })
                .unwrap()
                .parse()
                .unwrap();
            if body.len() >= length {
                assert!(head.starts_with("POST /api/localsend/v2/register HTTP/1.1"));
                break body.to_owned();
            }
        }
        assert!(n > 0, "the request ended early");
    };
    let info: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(info["alias"], "Alpha");
    assert_eq!(info["fingerprint"], fingerprint(&a));
    assert_eq!(info["protocol"], "https");
    assert!(info.get("announce").is_none());
    let reply = r#"{"alias":"Orange Phone","version":"2.0","fingerprint":"whatever"}"#;
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
        reply.len()
    );
    conn.write_all(answer.as_bytes()).await.unwrap();
    conn.flush().await.unwrap();
    // The pinned answer proves the device: it may rename its entry.
    a.until(|c| {
        c.nearby()
            .iter()
            .any(|d| d.id == id && d.name == "Orange Phone")
    })
    .await;
    assert_eq!(addr(), port);

    // Its own echo, other Waft devices (listed by mDNS) and junk are skipped.
    let own = a.core.inner.localsend_info(Some(true));
    a.core
        .inner
        .localsend_heard(&serde_json::to_vec(&own).unwrap(), LOCALHOST);
    let mut waft = own.clone();
    waft.fingerprint = "OTHER".into();
    a.core
        .inner
        .localsend_heard(&serde_json::to_vec(&waft).unwrap(), LOCALHOST);
    a.core.inner.localsend_heard(b"not json", LOCALHOST);
    // Checked by id, not count: other tests' Cores on this machine may be listed too.
    let ids: Vec<String> = a.core.nearby().into_iter().map(|d| d.id).collect();
    let skipped = [own.fingerprint.as_str(), "OTHER"]
        .map(|f| format!("localsend:{}", f.to_ascii_uppercase()));
    assert!(ids.iter().all(|id| !skipped.contains(id)), "{ids:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hand_written_client_follows_the_upload_api() {
    let (mut b, port) = visible("Bravo").await;
    let server = fingerprint(&b);
    let phone = Identity::generate();
    let prepare = "/api/localsend/v2/prepare-upload";

    // A name that climbs out of the download folder is refused outright.
    let evil = json!({ "info": sender_info(), "files": {
        "f1": { "id": "f1", "fileName": "../evil.txt", "size": 1, "fileType": "text/plain" }
    }});
    let (status, _) = raw_post(&phone, &server, port, prepare, evil.to_string().as_bytes()).await;
    assert_eq!(status, 400);

    // Declined: 403. The sender is named by its certificate, not its body.
    let one = json!({ "info": sender_info(), "files": {
        "f1": { "id": "f1", "fileName": "a.txt", "size": 5, "fileType": "text/plain",
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000" }
    }});
    let asked = {
        let (phone, server, body) = (Identity::generate(), server.clone(), one.to_string());
        tokio::spawn(async move { raw_post(&phone, &server, port, prepare, body.as_bytes()).await })
    };
    let offer = next_offer(&mut b).await;
    assert!(offer.from.0.starts_with("localsend:"));
    assert_eq!(
        offer.items,
        vec![ItemSummary {
            name: "a.txt".into(),
            size: 5,
            text: None,
        }]
    );
    let listed = b.core.nearby();
    assert!(
        listed
            .iter()
            .any(|d| d.id == offer.from.0 && d.name == "Phone")
    );
    b.core.respond_to_offer(&offer.id, false).unwrap();
    assert_eq!(asked.await.unwrap().0, 403);
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Declined);

    // Accepted, but the bytes don't match the checksum: 422, and the receive fails.
    let asked = {
        let (server, body) = (server.clone(), one.to_string());
        let phone = Identity::generate();
        tokio::spawn(async move {
            let (status, body) = raw_post(&phone, &server, port, prepare, body.as_bytes()).await;
            (phone, status, body)
        })
    };
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    let (phone2, status, body) = asked.await.unwrap();
    assert_eq!(status, 200);
    let session: Value = serde_json::from_slice(&body).unwrap();
    let (sid, token) = (
        session["sessionId"].as_str().unwrap(),
        session["files"]["f1"].as_str().unwrap(),
    );
    let wrong = format!("/api/localsend/v2/upload?sessionId={sid}&fileId=f1&token=nope");
    assert_eq!(
        raw_post(&phone2, &server, port, &wrong, b"hello").await.0,
        403
    );
    let upload = format!("/api/localsend/v2/upload?sessionId={sid}&fileId=f1&token={token}");
    assert_eq!(
        raw_post(&phone2, &server, port, &upload, b"hello").await.0,
        422
    );
    assert!(matches!(
        b.finished(&offer.id).await,
        TransferOutcome::Failed { .. }
    ));

    // Sizes that overflow when summed: 400.
    let huge = json!({ "info": sender_info(), "files": {
        "a": { "id": "a", "fileName": "a", "size": u64::MAX, "fileType": "text/plain" },
        "b": { "id": "b", "fileName": "b", "size": 1, "fileType": "text/plain" }
    }});
    let (status, _) = raw_post(&phone2, &server, port, prepare, huge.to_string().as_bytes()).await;
    assert_eq!(status, 400);

    // Accepted, but more bytes than promised: 400, and the receive fails at
    // once rather than waiting for the rest, which frees the session.
    let asked = {
        let (server, body) = (server.clone(), one.to_string());
        tokio::spawn(async move {
            let (status, body) = raw_post(&phone2, &server, port, prepare, body.as_bytes()).await;
            (phone2, status, body)
        })
    };
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    let (_, status, body) = asked.await.unwrap();
    assert_eq!(status, 200);
    let session: Value = serde_json::from_slice(&body).unwrap();
    let (sid, token) = (
        session["sessionId"].as_str().unwrap(),
        session["files"]["f1"].as_str().unwrap(),
    );
    let upload = format!("/api/localsend/v2/upload?sessionId={sid}&fileId=f1&token={token}");
    assert_eq!(
        raw_post(&phone, &server, port, &upload, b"hello world")
            .await
            .0,
        400
    );
    let failed = tokio::time::timeout(Duration::from_secs(10), b.finished(&offer.id))
        .await
        .expect("fails at once, not after the idle timeout");
    assert!(matches!(failed, TransferOutcome::Failed { .. }));

    // Accepted, but bigger than the disk: refused up front (403), as the
    // other carriers refuse it.
    let vast = json!({ "info": sender_info(), "files": {
        "v": { "id": "v", "fileName": "vast.bin", "size": u64::MAX / 2, "fileType": "application/octet-stream" }
    }});
    let asked = {
        let (server, body) = (server.clone(), vast.to_string());
        tokio::spawn(async move {
            let (status, _) = raw_post(&phone, &server, port, prepare, body.as_bytes()).await;
            (phone, status)
        })
    };
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    let (phone, status) = asked.await.unwrap();
    assert_eq!(status, 403);
    assert!(matches!(
        b.finished(&offer.id).await,
        TransferOutcome::Failed { error } if error.to_string().contains("not enough free space")
    ));

    // A folder arrives as relative names, verified, into the Download folder.
    let digest = |data: &[u8]| {
        use sha2::Digest;
        data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(data))
    };
    let folder = json!({ "info": sender_info(), "files": {
        "x": { "id": "x", "fileName": "pics/a.txt", "size": 3, "fileType": "text/plain", "sha256": digest(b"one") },
        "y": { "id": "y", "fileName": "pics/sub/b.txt", "size": 3, "fileType": "text/plain" }
    }});
    let asked = {
        let (server, body) = (server.clone(), folder.to_string());
        tokio::spawn(async move {
            let (status, body) = raw_post(&phone, &server, port, prepare, body.as_bytes()).await;
            (phone, status, body)
        })
    };
    let offer = next_offer(&mut b).await;
    assert_eq!(
        offer.items,
        vec![ItemSummary {
            name: "pics".into(),
            size: 6,
            text: None,
        }]
    );
    b.core.respond_to_offer(&offer.id, true).unwrap();
    let (phone, status, body) = asked.await.unwrap();
    assert_eq!(status, 200);
    let session: Value = serde_json::from_slice(&body).unwrap();
    let sid = session["sessionId"].as_str().unwrap();
    for (file, data) in [("x", b"one"), ("y", b"two")] {
        let token = session["files"][file].as_str().unwrap();
        let path = format!("/api/localsend/v2/upload?sessionId={sid}&fileId={file}&token={token}");
        assert_eq!(raw_post(&phone, &server, port, &path, data).await.0, 200);
    }
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("pics/a.txt"), b"one");
    assert_eq!(b.downloaded("pics/sub/b.txt"), b"two");
    assert_eq!(b.core.history()[0].peer_name.as_deref(), Some("Phone"));
}

#[tokio::test(flavor = "multi_thread")]
async fn waft_sends_to_a_localsend_server_and_off_stops_it() {
    let (mut a, _) = visible("Alpha").await;
    let (mut b, port) = visible("Bravo").await;
    // List `b` in `a`'s Nearby as a LocalSend device (a real Waft device would
    // be skipped there: mDNS lists it).
    let mut info = b.core.inner.localsend_info(None);
    info.device_model = Some("Test".into());
    a.core
        .inner
        .localsend_heard(&serde_json::to_vec(&info).unwrap(), LOCALHOST);
    let to = Recipient::Nearby {
        device_id: format!("localsend:{}", fingerprint(&b)),
    };

    // Accepted: delivered into the Download folder.
    let item = a.file("hello.txt", b"hello over LocalSend");
    let sent = a
        .core
        .send_one(vec![item.clone()], to.clone())
        .await
        .unwrap();
    let offer = next_offer(&mut b).await;
    assert_eq!(offer.from.0, format!("localsend:{}", fingerprint(&a)));
    b.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("hello.txt"), b"hello over LocalSend");
    // History names the device, whether or not Nearby still lists it.
    assert_eq!(a.core.history()[0].peer_name.as_deref(), Some("Bravo"));

    // Declined: the recipient shows Declined.
    let sent = a
        .core
        .send_one(vec![item.clone()], to.clone())
        .await
        .unwrap();
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, false).unwrap();
    a.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent {
            id,
            change: TransferChange::Recipient { state, .. },
        }) if *id == sent && *state == RecipientState::Declined => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(a.finished(&sent).await, TransferOutcome::Declined);

    // Cancelled by the receiver as soon as it accepted: neither side completes.
    let sent = a.core.send_one(vec![item], to.clone()).await.unwrap();
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    b.core.cancel_transfer(&offer.id).unwrap();
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);
    assert_ne!(a.finished(&sent).await, TransferOutcome::Completed);

    // Discoverability `contactsOnly`: the listener closes.
    b.core
        .set_discoverability(Discoverability::ContactsOnly)
        .unwrap();
    b.until(|c| c.inner.localsend.port().is_none()).await;
    tokio::time::timeout(WAIT, async {
        while TcpStream::connect((LOCALHOST, port)).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the listener stops");
}

/// Reads one request's head, and its body if `with_body`.
async fn read_request(conn: &mut (impl AsyncReadExt + Unpin), with_body: bool) -> String {
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = conn.read(&mut buf).await.unwrap();
        assert!(n > 0, "the request ended early");
        request.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&request).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(str::to_owned)
                })
                .unwrap()
                .parse()
                .unwrap();
            if !with_body || body.len() >= length {
                return head.to_owned();
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_the_receiver_stops_reading_fails_and_closes() {
    let a = Device::start("Alpha").await;
    // A LocalSend device, played by hand: it accepts, then stops reading.
    let phone = Identity::generate();
    let listener = TcpListener::bind((LOCALHOST, 0)).await.unwrap();
    let peer = super::Peer {
        addr: listener.local_addr().unwrap(),
        fingerprint: phone.fingerprint.clone(),
    };
    let acceptor = tokio_rustls::TlsAcceptor::from(phone.server_config().unwrap());
    let receiver = tokio::spawn(async move {
        let mut prepare = acceptor
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let head = read_request(&mut prepare, true).await;
        assert!(head.starts_with("POST /api/localsend/v2/prepare-upload"));
        // One request per connection, as some LocalSend servers do: the
        // upload must come on a new one.
        let reply = r#"{"sessionId":"s","files":{"0":"t"}}"#;
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        );
        prepare.write_all(answer.as_bytes()).await.unwrap();
        prepare.flush().await.unwrap();
        let mut upload = acceptor
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let head = read_request(&mut upload, false).await;
        assert!(head.starts_with("POST /api/localsend/v2/upload"));
        (prepare, upload)
    });
    // Far more than the socket buffers hold, so the sender must wait on reads.
    let size = 64 << 20;
    let blob = a
        .core
        .inner
        .node
        .blobs
        .serving()
        .add_bytes(vec![7; size])
        .temp_tag()
        .await
        .unwrap();
    let files = vec![super::OutFile {
        name: "big.bin".into(),
        hash: blob.hash(),
        size: size as u64,
    }];
    let me = a.core.inner.localsend_info(None);
    let upload =
        a.core
            .inner
            .localsend
            .upload(&me, &peer, a.core.inner.node.blobs.serving(), files, |_| {});
    let failed = tokio::time::timeout(Duration::from_secs(30), upload)
        .await
        .expect("fails after the idle time, not hanging");
    assert_eq!(
        failed,
        Err(CoreError::network("the device stopped receiving"))
    );

    // The sender let go of the connection: reading on reaches its end.
    let (_prepare, mut upload) = receiver.await.unwrap();
    tokio::time::timeout(WAIT, async {
        let mut buf = vec![0; 1 << 16];
        while matches!(upload.read(&mut buf).await, Ok(n) if n > 0) {}
    })
    .await
    .expect("the connection closes");
}

/// A LocalSend device that keeps connections open: its prepare-upload
/// connection carries an upload too, six files go over four connections,
/// four at a time, and progress adds up across them.
#[tokio::test(flavor = "multi_thread")]
async fn uploads_reuse_connections_four_at_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use http_body_util::{BodyExt, Full};
    use hyper_util::rt::TokioIo;

    let a = Device::start("Alpha").await;
    let phone = Identity::generate();
    let listener = TcpListener::bind((LOCALHOST, 0)).await.unwrap();
    let peer = super::Peer {
        addr: listener.local_addr().unwrap(),
        fingerprint: phone.fingerprint.clone(),
    };
    let acceptor = tokio_rustls::TlsAcceptor::from(phone.server_config().unwrap());
    let sizes = [10, 200_000, 3, 70_000, 1, 500_000];
    let connections = Arc::new(AtomicUsize::new(0));
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let server = {
        let (connections, now, most, got) =
            (connections.clone(), now.clone(), most.clone(), got.clone());
        tokio::spawn(async move {
            loop {
                let tcp = listener.accept().await.unwrap().0;
                connections.fetch_add(1, Ordering::SeqCst);
                let stream = acceptor.accept(tcp).await.unwrap();
                let (now, most, got) = (now.clone(), most.clone(), got.clone());
                let service = hyper::service::service_fn(
                    move |req: hyper::Request<hyper::body::Incoming>| {
                        let (now, most, got) = (now.clone(), most.clone(), got.clone());
                        async move {
                            let path = req.uri().to_string();
                            let reply = if path.contains("/prepare-upload") {
                                req.into_body().collect().await.unwrap();
                                let files: serde_json::Map<String, Value> = (0..sizes.len())
                                    .map(|i| (i.to_string(), json!(format!("t{i}"))))
                                    .collect();
                                json!({ "sessionId": "s", "files": files }).to_string()
                            } else {
                                let at_once = now.fetch_add(1, Ordering::SeqCst) + 1;
                                most.fetch_max(at_once, Ordering::SeqCst);
                                // Held long enough for the others to arrive.
                                tokio::time::sleep(Duration::from_millis(200)).await;
                                let body = req.into_body().collect().await.unwrap().to_bytes();
                                got.lock().unwrap().push((path, body.len()));
                                now.fetch_sub(1, Ordering::SeqCst);
                                String::new()
                            };
                            Ok::<_, std::convert::Infallible>(hyper::Response::new(Full::new(
                                bytes::Bytes::from(reply),
                            )))
                        }
                    },
                );
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service),
                );
            }
        })
    };
    let mut files = Vec::new();
    for (i, size) in sizes.iter().enumerate() {
        let blob = a
            .core
            .inner
            .node
            .blobs
            .serving()
            .add_bytes(vec![i as u8; *size])
            .temp_tag()
            .await
            .unwrap();
        files.push((
            super::OutFile {
                name: format!("{i}.bin"),
                hash: blob.hash(),
                size: *size as u64,
            },
            blob,
        ));
    }
    let (files, _tags): (Vec<_>, Vec<_>) = files.into_iter().unzip();
    let me = a.core.inner.localsend_info(None);
    let mut progress = Vec::new();
    let sent = a.core.inner.localsend.upload(
        &me,
        &peer,
        a.core.inner.node.blobs.serving(),
        files,
        |step| {
            if let super::client::Step::Progress { done, total } = step {
                progress.push((done, total));
            }
        },
    );
    assert_eq!(tokio::time::timeout(WAIT, sent).await.unwrap(), Ok(true));
    server.abort();
    let mut got = got.lock().unwrap().clone();
    got.sort();
    let want: Vec<_> = sizes
        .iter()
        .enumerate()
        .map(|(i, size)| {
            (
                format!("/api/localsend/v2/upload?sessionId=s&fileId={i}&token=t{i}"),
                *size,
            )
        })
        .collect();
    assert_eq!(got, want);
    assert_eq!(most.load(Ordering::SeqCst), 4, "uploads at once");
    assert_eq!(connections.load(Ordering::SeqCst), 4, "connections");
    let total = sizes.iter().sum::<usize>() as u64;
    assert_eq!(progress.last(), Some(&(total, total)));
    assert!(
        progress.windows(2).all(|w| w[0].0 <= w[1].0),
        "{progress:?}"
    );
}

/// A device that proves its key is listed though made-up ones filled the list
/// of what was heard, and cannot change its name without end.
#[tokio::test(flavor = "multi_thread")]
async fn a_proven_device_is_listed_but_only_so_often() {
    let (b, port) = visible("Bravo").await;
    let local = &b.core.inner.localsend;
    while local.news(&"0".repeat(64), (LOCALHOST, 1).into(), false) {}
    let phone = Identity::generate();
    let id = format!("localsend:{}", phone.fingerprint);
    let name = || b.core.nearby().into_iter().find(|d| d.id == id);
    for n in 0..=REPEATS {
        let mut info = sender_info();
        info["alias"] = format!("Name {n}").into();
        let body = info.to_string();
        let register = "/api/localsend/v2/register";
        let (status, _) = raw_post(&phone, &fingerprint(&b), port, register, body.as_bytes()).await;
        assert_eq!(status, 200);
        let last = n.min(REPEATS - 1);
        assert_eq!(name().expect("listed").name, format!("Name {last}"));
    }
}

/// A `/prepare-upload` body for one 5-byte file.
fn one_file() -> String {
    let file = json!({ "id": "f", "fileName": "a.txt", "size": 5, "fileType": "text/plain" });
    json!({ "info": sender_info(), "files": { "f": file } }).to_string()
}

/// Posts `body` to `b` in the background.
fn post_later(
    b: &Device,
    port: u16,
    path: &'static str,
    body: String,
) -> tokio::task::JoinHandle<(u16, Vec<u8>)> {
    let server = fingerprint(b);
    tokio::spawn(async move {
        let phone = Identity::generate();
        raw_post(&phone, &server, port, path, body.as_bytes()).await
    })
}

const PREPARE: &str = "/api/localsend/v2/prepare-upload";

#[tokio::test(flavor = "multi_thread")]
async fn a_question_ends_on_its_own_or_with_a_cancel_and_only_so_many_go_unaccepted() {
    let (mut b, port) = visible("Bravo").await;
    let phone = Identity::generate();
    let server = fingerprint(&b);
    let cancel = "/api/localsend/v2/cancel";

    // Nobody answers: the sender hears no once the time is up.
    *crate::platform::lock(&b.core.inner.transfers.prompt_wait) = Duration::from_secs(1);
    let asked = post_later(&b, port, PREPARE, one_file());
    let offer = next_offer(&mut b).await;
    assert_eq!(asked.await.unwrap().0, 403);
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);
    *crate::platform::lock(&b.core.inner.transfers.prompt_wait) = WAIT;

    // `/cancel` without a session id, as LocalSend sends it, ends the question.
    let asked = post_later(&b, port, PREPARE, one_file());
    let offer = next_offer(&mut b).await;
    assert_eq!(raw_post(&phone, &server, port, cancel, b"").await.0, 200);
    assert_eq!(asked.await.unwrap().0, 403);
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);

    // A few noes are fine, and a yes forgets them. After the yes, a `/cancel`
    // without an id changes nothing.
    for _ in 0..2 {
        let asked = post_later(&b, port, PREPARE, one_file());
        let offer = next_offer(&mut b).await;
        b.core.respond_to_offer(&offer.id, false).unwrap();
        assert_eq!(asked.await.unwrap().0, 403);
        b.finished(&offer.id).await;
    }
    let asked = post_later(&b, port, PREPARE, one_file());
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    let (status, body) = asked.await.unwrap();
    assert_eq!(status, 200);
    assert_eq!(raw_post(&phone, &server, port, cancel, b"").await.0, 200);
    let session: Value = serde_json::from_slice(&body).unwrap();
    let upload = format!(
        "/api/localsend/v2/upload?sessionId={}&fileId=f&token={}",
        session["sessionId"].as_str().unwrap(),
        session["files"]["f"].as_str().unwrap()
    );
    assert_eq!(
        raw_post(&phone, &server, port, &upload, b"hello").await.0,
        200
    );
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);

    // Past the limit, the address is not asked about for a while.
    for _ in 0..5 {
        let asked = post_later(&b, port, PREPARE, one_file());
        let offer = next_offer(&mut b).await;
        b.core.respond_to_offer(&offer.id, false).unwrap();
        assert_eq!(asked.await.unwrap().0, 403);
        b.finished(&offer.id).await;
    }
    let asked = post_later(&b, port, PREPARE, one_file());
    assert_eq!(asked.await.unwrap().0, 429);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_while_the_person_there_chooses_ends_their_question() {
    let (mut a, _) = visible("Alpha").await;
    let (mut b, _) = visible("Bravo").await;
    let mut info = b.core.inner.localsend_info(None);
    info.device_model = Some("Test".into());
    a.core
        .inner
        .localsend_heard(&serde_json::to_vec(&info).unwrap(), LOCALHOST);
    let to = Recipient::Nearby {
        device_id: format!("localsend:{}", fingerprint(&b)),
    };
    let item = a.file("hello.txt", b"hello");
    let sent = a.core.send_one(vec![item], to).await.unwrap();
    let offer = next_offer(&mut b).await;
    a.core.cancel_transfer(&sent).unwrap();
    assert_eq!(a.finished(&sent).await, TransferOutcome::Cancelled);
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);
}

/// Offers `b` a file of `size` bytes, which it accepts, and sends the head of
/// the upload.
async fn start_upload(
    b: &mut Device,
    port: u16,
    size: usize,
) -> (IncomingOffer, tokio_rustls::client::TlsStream<TcpStream>) {
    let server = fingerprint(b);
    let file = json!({ "id": "f", "fileName": "a", "size": size, "fileType": "text/plain" });
    let body = json!({ "info": sender_info(), "files": { "f": file } });
    let asked = post_later(b, port, PREPARE, body.to_string());
    let offer = next_offer(b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    let session: Value = serde_json::from_slice(&asked.await.unwrap().1).unwrap();

    let phone = Identity::generate();
    let tcp = TcpStream::connect((LOCALHOST, port)).await.unwrap();
    let name = rustls::pki_types::ServerName::IpAddress(LOCALHOST.into());
    let mut tls = tokio_rustls::TlsConnector::from(phone.client_config(&server).unwrap())
        .connect(name, tcp)
        .await
        .unwrap();
    let head = format!(
        "POST /api/localsend/v2/upload?sessionId={}&fileId=f&token={} HTTP/1.1\r\n\
         Host: localhost\r\nContent-Length: {size}\r\n\r\n",
        session["sessionId"].as_str().unwrap(),
        session["files"]["f"].as_str().unwrap(),
    );
    tls.write_all(head.as_bytes()).await.unwrap();
    (offer, tls)
}

/// It outlasts the time that a connection without a session gets.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_on_its_way_arrives_though_the_device_is_hidden() {
    for hidden in [Discoverability::Off, Discoverability::ContactsOnly] {
        let (mut b, port) = visible("Bravo").await;
        let inner = b.core.inner.clone();
        inner.node.blobs.keep_partial_of(&[7; 18 * 20_000]).await;
        let (offer, mut tls) = start_upload(&mut b, port, 18 * 20_000).await;
        for part in 0..18 {
            tls.write_all(&[7; 20_000]).await.unwrap();
            tls.flush().await.unwrap();
            if part == 1 {
                b.core.set_discoverability(hidden).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);
        let kept = inner.node.blobs.partials().await;
        assert!(kept.is_empty(), "the link starts over");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sender_that_trickles_is_cut_off() {
    let (mut b, port) = visible("Bravo").await;
    let (offer, tls) = start_upload(&mut b, port, 1 << 20).await;
    let (mut read, mut write) = tokio::io::split(tls);
    // Never silent for a whole idle period.
    let trickling = tokio::spawn(async move {
        while write.write_all(b"x").await.is_ok() && write.flush().await.is_ok() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    let mut status = [0; 12];
    tokio::time::timeout(WAIT, read.read_exact(&mut status))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&status[9..], b"408");
    trickling.abort();
    assert!(matches!(
        b.finished(&offer.id).await,
        TransferOutcome::Failed { .. }
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_without_the_session_does_not_last() {
    let (b, port) = visible("Bravo").await;
    let config = Identity::anonymous_client_config(&fingerprint(&b));
    let tcp = TcpStream::connect((LOCALHOST, port)).await.unwrap();
    let name = rustls::pki_types::ServerName::IpAddress(LOCALHOST.into());
    let mut tls = tokio_rustls::TlsConnector::from(config)
        .connect(name, tcp)
        .await
        .unwrap();
    let asking = async {
        let request = b"GET /api/localsend/v2/info HTTP/1.1\r\nHost: localhost\r\n\r\n";
        while tls.write_all(request).await.is_ok() {
            if !matches!(tls.read(&mut [0; 4096]).await, Ok(n) if n > 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), asking)
        .await
        .expect("the connection closes");
}

/// macOS has only one loopback address.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_sender_with_the_session_gets_in_when_every_slot_is_taken() {
    let (mut b, port) = visible("Bravo").await;
    let asked = post_later(&b, port, PREPARE, one_file());
    let offer = next_offer(&mut b).await;
    b.core.respond_to_offer(&offer.id, true).unwrap();
    let session: Value = serde_json::from_slice(&asked.await.unwrap().1).unwrap();
    // The sender's own connection is one of the 32 until it closes.
    let mut held = Vec::new();
    for n in 2..6 {
        for _ in 0..8 {
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            socket
                .bind((Ipv4Addr::new(127, 0, 0, n), 0).into())
                .unwrap();
            held.push(socket.connect((LOCALHOST, port).into()).await.unwrap());
        }
    }
    let upload = format!(
        "/api/localsend/v2/upload?sessionId={}&fileId=f&token={}",
        session["sessionId"].as_str().unwrap(),
        session["files"]["f"].as_str().unwrap()
    );
    let phone = Identity::generate();
    let server = fingerprint(&b);
    assert_eq!(
        raw_post(&phone, &server, port, &upload, b"hello").await.0,
        200
    );
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);
}

/// Sends a big file to a device played by hand, which names the session
/// `session` and answers the upload `200` without reading it.
async fn send_to_hasty_receiver(session: String) -> Result<bool> {
    let a = Device::start("Alpha").await;
    let phone = Identity::generate();
    let listener = TcpListener::bind((LOCALHOST, 0)).await.unwrap();
    let peer = super::Peer {
        addr: listener.local_addr().unwrap(),
        fingerprint: phone.fingerprint.clone(),
    };
    let acceptor = tokio_rustls::TlsAcceptor::from(phone.server_config().unwrap());
    let receiver = tokio::spawn(async move {
        let mut held = Vec::new();
        let mut reply = json!({ "sessionId": session, "files": { "0": "t" } }).to_string();
        loop {
            let tcp = listener.accept().await.unwrap().0;
            let mut conn = acceptor.accept(tcp).await.unwrap();
            read_request(&mut conn, held.is_empty()).await;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            conn.write_all(answer.as_bytes()).await.unwrap();
            conn.flush().await.unwrap();
            reply.clear();
            held.push(conn);
        }
    });
    let size = 64 << 20;
    let blob = a
        .core
        .inner
        .node
        .blobs
        .serving()
        .add_bytes(vec![7; size])
        .temp_tag()
        .await
        .unwrap();
    let files = vec![super::OutFile {
        name: "big.bin".into(),
        hash: blob.hash(),
        size: size as u64,
    }];
    let me = a.core.inner.localsend_info(None);
    let store = a.core.inner.node.blobs.serving();
    let upload = a
        .core
        .inner
        .localsend
        .upload(&me, &peer, store, files, |_| {});
    let sent = tokio::time::timeout(WAIT, upload).await.unwrap();
    receiver.abort();
    sent
}

#[tokio::test(flavor = "multi_thread")]
async fn an_early_ok_or_an_overlong_session_fails_the_send() {
    assert_eq!(
        send_to_hasty_receiver("s".into()).await,
        Err(CoreError::network(
            "the device answered before it had the file"
        ))
    );
    assert_eq!(
        send_to_hasty_receiver("s".repeat(257)).await,
        Err(CoreError::network("the device's answer is unreadable"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_fingerprints_and_names_are_refused() {
    let (c, port) = visible("Charlie").await;
    let anonymous = Identity::anonymous_client_config(&fingerprint(&c));
    let post = |path: &'static str, body: Value| {
        let config = anonymous.clone();
        async move {
            raw_post_with(config, port, path, body.to_string().as_bytes())
                .await
                .0
        }
    };
    let register = "/api/localsend/v2/register";
    let prepare = "/api/localsend/v2/prepare-upload";
    let with_fingerprint = |fingerprint: String| {
        let mut info = sender_info();
        info["fingerprint"] = fingerprint.into();
        info
    };
    let file = |name: String| json!({ "f": { "id": "f", "fileName": name, "size": 1, "fileType": "text/plain" } });

    // A body's fingerprint must be a SHA-256 in hex, not megabytes of anything.
    for bad in ["x".repeat(64), "A".repeat(4096), String::new()] {
        assert_eq!(post(register, with_fingerprint(bad.clone())).await, 400);
        let offer = json!({ "info": with_fingerprint(bad), "files": file("a.txt".into()) });
        assert_eq!(post(prepare, offer).await, 400);
    }
    let good = "AB".repeat(32);
    assert_eq!(post(register, with_fingerprint(good.clone())).await, 200);
    assert!(
        c.core
            .nearby()
            .iter()
            .any(|d| d.id == format!("localsend:{good}"))
    );
    // Announcements too.
    let mut heard = with_fingerprint("C".repeat(65));
    heard["announce"] = false.into();
    c.core
        .inner
        .localsend_heard(heard.to_string().as_bytes(), LOCALHOST);
    assert!(c.core.nearby().iter().all(|d| !d.id.contains("CCCC")));

    // A name part over 255 bytes, or a whole name over 4 KiB.
    let phone = Identity::generate();
    let part = "x".repeat(255);
    for name in [format!("{part}x"), vec![part.as_str(); 17].join("/")] {
        let offer = json!({ "info": sender_info(), "files": file(name) });
        let (status, _) = raw_post(
            &phone,
            &fingerprint(&c),
            port,
            prepare,
            offer.to_string().as_bytes(),
        )
        .await;
        assert_eq!(status, 400);
    }
}
