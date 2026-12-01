//! LocalSend over loopback, through Nearby's and Transfer's interfaces: Waft's
//! client against Waft's server, and a hand-written client and peer that
//! follow the protocol spec's request shapes byte for byte.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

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
    let config = client.client_config(server).unwrap();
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
    tls.write_all(head.as_bytes()).await.unwrap();
    tls.write_all(body).await.unwrap();
    tls.flush().await.unwrap();
    let mut answer = Vec::new();
    // The server may close without a TLS close_notify; what arrived counts.
    let _ = tls.read_to_end(&mut answer).await;
    let text = String::from_utf8_lossy(&answer);
    let status = text[9..12].parse().unwrap();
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
            CoreEvent::IncomingOffer(offer) => Some(offer.clone()),
            _ => None,
        })
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_announcement_is_listed_and_answered() {
    let (a, _) = visible("Alpha").await;
    // A LocalSend device in HTTP mode, played by hand.
    let peer = TcpListener::bind((LOCALHOST, 0)).await.unwrap();
    let announcement = json!({
        "alias": "Nice Orange", "version": "2.0", "deviceModel": "Samsung", "deviceType": "mobile",
        "fingerprint": "random-string", "port": peer.local_addr().unwrap().port(),
        "protocol": "http", "download": false, "announce": true
    });
    a.core
        .inner
        .localsend_heard(announcement.to_string().as_bytes(), LOCALHOST);

    let listed = a.core.nearby();
    let device = listed
        .iter()
        .find(|d| d.id == "localsend:RANDOM-STRING")
        .expect("listed");
    assert_eq!(
        (device.name.as_str(), device.app),
        ("Nice Orange", NearbyApp::LocalSend)
    );
    assert_eq!(
        a.core.request_nearby_pair(&device.id).await,
        Err(CoreError::NotPairable)
    );

    // The answer: `POST /register` with this device's info.
    let (mut conn, _) = tokio::time::timeout(WAIT, peer.accept())
        .await
        .unwrap()
        .unwrap();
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
    let reply = r#"{"alias":"Nice Orange","version":"2.0","fingerprint":"random-string"}"#;
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
        reply.len()
    );
    conn.write_all(answer.as_bytes()).await.unwrap();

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
    assert_eq!(a.core.nearby().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hand_written_client_follows_the_upload_api() {
    let (mut b, port) = visible("Bravo").await;
    let server = fingerprint(&b);
    let phone = Identity::load(&MemoryStorage::default()).unwrap();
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
        let (phone, server, body) = (
            Identity::load(&MemoryStorage::default()).unwrap(),
            server.clone(),
            one.to_string(),
        );
        tokio::spawn(async move { raw_post(&phone, &server, port, prepare, body.as_bytes()).await })
    };
    let offer = next_offer(&mut b).await;
    assert!(offer.from.0.starts_with("localsend:"));
    assert_eq!(
        offer.items,
        vec![ItemSummary {
            name: "a.txt".into(),
            size: 5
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
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Cancelled);

    // Accepted, but the bytes don't match the checksum: 422, and the receive fails.
    let asked = {
        let (server, body) = (server.clone(), one.to_string());
        let phone = Identity::load(&MemoryStorage::default()).unwrap();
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
            size: 6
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
    let sent = a.core.send(vec![item.clone()], to.clone()).await.unwrap();
    let offer = next_offer(&mut b).await;
    assert_eq!(offer.from.0, format!("localsend:{}", fingerprint(&a)));
    b.core.respond_to_offer(&offer.id, true).unwrap();
    assert_eq!(b.finished(&offer.id).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("hello.txt"), b"hello over LocalSend");

    // Declined: the recipient shows Declined.
    let sent = a.core.send(vec![item.clone()], to.clone()).await.unwrap();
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
    assert!(matches!(
        a.finished(&sent).await,
        TransferOutcome::Failed { .. }
    ));

    // Cancelled by the receiver as soon as it accepted: neither side completes.
    let sent = a.core.send(vec![item], to.clone()).await.unwrap();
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
