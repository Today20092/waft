//! Wormhole codes through Core: two devices against a mailbox server and a
//! transit relay on loopback that follow `server-protocol.md` and `transit.md`.
//! The protocol itself is tested in `peerdrop-wormhole`.

use std::collections::HashMap;

use n0_future::{SinkExt, StreamExt};
use peerdrop_wormhole::{Options, Transit};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio_websockets::{Message, ServerBuilder};

use super::*;

/// A device that uses these servers.
async fn device(name: &str, servers: &Servers) -> Device {
    let device = Device::start(name).await;
    *device.core.inner.wormhole.lock().unwrap() = servers.options.clone();
    device
}

/// Two devices whose bytes stop at the relay after `bytes` of them.
async fn cut_off_after(bytes: usize) -> (Device, Device, Servers) {
    let mut servers = Servers::start(bytes).await;
    let Transit::DirectOrRelay(relay) = servers.options.transit.clone() else {
        unreachable!()
    };
    servers.options.transit = Transit::RelayOnly(relay);
    let (a, b) = (device("A", &servers).await, device("B", &servers).await);
    (a, b, servers)
}

/// Starts a send by code; returns the transfer and its code.
async fn send_by_code(sender: &mut Device, items: Vec<SendItem>) -> (TransferId, String) {
    let id = sender
        .core
        .send_one(items, Recipient::Wormhole)
        .await
        .unwrap();
    let code = sender
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                change: TransferChange::WormholeCodeReady { code },
                ..
            }) => Some(code.clone()),
            _ => None,
        })
        .await;
    (id, code)
}

async fn receive(device: &Device, code: &str) -> Result<TransferId> {
    let ticket = code.to_owned();
    (device.core)
        .receive(Offer { ticket }, ReceiveSink::DownloadDir)
        .await
}

/// A folder "photos" of two files: "a.txt" and "trip/b.bin", `size` long.
async fn photos(device: &Device, size: usize) -> Vec<SendItem> {
    let folder = device.data_dir().join("photos");
    std::fs::create_dir_all(folder.join("trip")).unwrap();
    std::fs::write(folder.join("a.txt"), b"first").unwrap();
    std::fs::write(folder.join("trip").join("b.bin"), vec![9; size]).unwrap();
    device
        .core
        .describe_paths(vec![folder.to_string_lossy().into_owned()])
        .await
        .unwrap()
}

/// What is left where folders are unpacked.
fn staged(device: &Device) -> usize {
    let dir = std::fs::read_dir(device.data_dir().join("wormhole-staging"));
    dir.map_or(0, |dir| dir.count())
}

fn saved(device: &Device) -> usize {
    std::fs::read_dir(device.downloads_dir()).unwrap().count()
}

async fn declined(device: &mut Device, sent: &TransferId) {
    device
        .wait(|e| match e {
            CoreEvent::Transfer(TransferEvent {
                id,
                change: TransferChange::Recipient { state, .. },
            }) if id == sent && *state == RecipientState::Declined => Some(()),
            _ => None,
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_goes_by_code_and_arrives_whole() {
    let servers = Servers::start(Semaphore::MAX_PERMITS).await;
    let mut a = device("A", &servers).await;
    let mut b = device("B", &servers).await;
    let contents = vec![42u8; 700_000];
    let item = a.file("big.bin", &contents);
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let got = receive(&b, &code).await.unwrap();
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("big.bin"), contents);
    // History names the code as the other side.
    let entry = &b.core.history()[0];
    assert_eq!(entry.recipients, vec![Recipient::Wormhole]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_goes_by_code_and_leaves_no_copy() {
    let servers = Servers::start(Semaphore::MAX_PERMITS).await;
    let mut a = device("A", &servers).await;
    let mut b = device("B", &servers).await;
    let items = photos(&a, 300_000).await;
    let (sent, code) = send_by_code(&mut a, items).await;
    let got = receive(&b, &code).await.unwrap();
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("photos/a.txt"), b"first");
    assert_eq!(b.downloaded("photos/trip/b.bin"), vec![9; 300_000]);
    assert_eq!(staged(&b), 0);
    assert_eq!(b.core.inner.held_room(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_fails_on_both_sides() {
    let servers = Servers::start(Semaphore::MAX_PERMITS).await;
    let mut a = device("A", &servers).await;
    let b = device("B", &servers).await;
    let item = a.file("secret.txt", b"not for you");
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let nameplate = code.split('-').next().unwrap();
    let wrong = format!("{nameplate}-wrong-guess");
    assert_eq!(receive(&b, &wrong).await, Err(CoreError::WrongCode));
    let error = CoreError::WrongCode;
    assert_eq!(a.finished(&sent).await, TransferOutcome::Failed { error });
}

/// A folder needs room for two copies. Without it the offer is turned down,
/// so the sender stops waiting.
#[tokio::test(flavor = "multi_thread")]
async fn an_offer_there_is_no_room_for_is_turned_down() {
    let servers = Servers::start(Semaphore::MAX_PERMITS).await;
    let mut a = device("A", &servers).await;
    let b = device("B", &servers).await;
    let items = photos(&a, 8 * MIB).await;
    let (sent, code) = send_by_code(&mut a, items).await;
    *b.core.inner.transfers.free.lock().unwrap() = Some(12 * MIB as u64);
    let refused = receive(&b, &code).await;
    assert!(
        matches!(refused, Err(CoreError::Storage { .. })),
        "{refused:?}"
    );
    declined(&mut a, &sent).await;
    assert_eq!((staged(&b), saved(&b)), (0, 0));
}

/// What a receive still waits for stays held against other receives until it
/// ends (#594), here when its sender stops half way.
#[tokio::test(flavor = "multi_thread")]
async fn a_receive_holds_its_room_until_its_sender_stops() {
    const M: u64 = MIB as u64;
    let (mut a, mut b, _servers) = cut_off_after(5 * MIB).await;
    let item = a.file("big.bin", &vec![7; 32 * MIB]);
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let inner = b.core.inner.clone();
    let disk_has = |bytes| *inner.transfers.free.lock().unwrap() = Some(bytes);
    let fits = |bytes| {
        let room = inner.check_room(&ReceiveSink::DownloadDir, bytes, bytes, false);
        room.is_ok()
    };
    disk_has(100 * M);
    let got = receive(&b, &code).await.unwrap();
    b.until(|_| (1..30 * M).contains(&inner.held_room())).await;
    disk_has(40 * M);
    assert!(fits(5 * M), "at most 30 MiB to come and 5 more fit in 40");
    assert!(!fits(20 * M), "at least 27 MiB to come and 20 more don't");
    a.core.cancel_transfer(&sent).unwrap();
    assert_eq!(a.finished(&sent).await, TransferOutcome::Cancelled);
    assert_eq!(b.finished(&got).await, TransferOutcome::Cancelled);
    assert_eq!((inner.held_room(), saved(&b)), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_cancelled_half_way_leaves_nothing() {
    let (mut a, mut b, _servers) = cut_off_after(5 * MIB).await;
    let items = photos(&a, 32 * MIB).await;
    let (sent, code) = send_by_code(&mut a, items).await;
    let got = receive(&b, &code).await.unwrap();
    b.progress(&got).await;
    assert_eq!(staged(&b), 1);
    b.core.cancel_transfer(&got).unwrap();
    assert_eq!(b.finished(&got).await, TransferOutcome::Cancelled);
    declined(&mut a, &sent).await;
    assert_eq!((staged(&b), saved(&b)), (0, 0));
    assert_eq!(b.core.inner.held_room(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_s_leftovers_go_at_the_next_start() {
    let b = Device::start("B").await;
    let left = b.data_dir().join("wormhole-staging").join("left");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("0"), b"half").unwrap();
    let b = b.restart().await;
    b.until(|_| !left.exists()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_name_is_asked_about() {
    let servers = Servers::start(Semaphore::MAX_PERMITS).await;
    let mut a = device("A", &servers).await;
    let mut b = device("B", &servers).await;
    std::fs::write(b.downloads_dir().join("note.txt"), b"old").unwrap();
    let item = a.file("note.txt", b"new");
    let (_, code) = send_by_code(&mut a, vec![item]).await;
    let got = receive(&b, &code).await.unwrap();
    assert_eq!(b.conflict().await.names, ["note.txt"]);
    b.core.resolve_conflict(&got, false).unwrap();
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("note.txt"), b"old");
    assert_eq!(b.downloaded("note (1).txt"), b"new");
}

/// Android's picked folder, which only the host can write to.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_by_code_lands_in_a_picked_folder() {
    let servers = Servers::start(Semaphore::MAX_PERMITS).await;
    let mut a = device("A", &servers).await;
    let mut b = device("B", &servers).await;
    save_to_tree(&b, "content://tree");
    let item = a.file("note.txt", b"new");
    let (_, code) = send_by_code(&mut a, vec![item]).await;
    let got = receive(&b, &code).await.unwrap();
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("note.txt"), b"new");
}

/// A send cancelled while it waits for someone to type the code frees its
/// nameplate and closes its mailbox.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_send_frees_its_nameplate() {
    let servers = Servers::start(Semaphore::MAX_PERMITS).await;
    let mut a = device("A", &servers).await;
    let item = a.file("later.txt", b"maybe later");
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let nameplate = code.split('-').next().unwrap().to_owned();
    let mailbox = &servers.mailbox;
    a.until(|_| !mailbox.lock().unwrap().open.is_empty()).await;
    a.core.cancel_transfer(&sent).unwrap();
    assert_eq!(a.finished(&sent).await, TransferOutcome::Cancelled);
    a.until(|_| {
        let s = mailbox.lock().unwrap();
        s.released.contains(&nameplate) && s.moods.iter().any(|m| m == "errory")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_no_code_says_so() {
    let b = Device::start("B").await;
    let error = receive(&b, "hello there").await.unwrap_err();
    assert!(error.to_string().contains("Wormhole code"), "{error}");
    for query in [
        "rendezvous=ws%3A%2F%2Fexample.com",
        "rendezvous=wss%3A%2F%2Flocalhost",
        "role=leader",
        "version=9",
    ] {
        let link = format!("wormhole-transfer:1-two-three?{query}");
        let error = receive(&b, &link).await.unwrap_err();
        assert!(error.to_string().contains("Wormhole link"), "{error}");
    }
}

/// The other side is told these addresses, also when the bytes go by relay.
#[tokio::test(flavor = "multi_thread")]
async fn a_code_does_not_tell_the_public_address() {
    let b = Device::start("B").await;
    let endpoint = &b.core.inner.node.endpoint;
    let public = std::net::SocketAddr::from(([203, 0, 113, 7], 4433));
    endpoint.add_external_addr(public).await;
    b.until(|_| crate::net::own_ips(endpoint).contains(&public.ip()))
        .await;
    let told = b.core.inner.wormhole_options().interfaces;
    assert!(!told.contains(&public.ip()), "{told:?}");
}

/// By hand, against the Python program (`uv tool install magic-wormhole`).
/// `WORMHOLE_MAILBOX` and `WORMHOLE_RELAY` name servers other than the public
/// ones. `WORMHOLE_CANCEL=1` cancels at the first progress, and
/// `WORMHOLE_NO_ROOM=1` leaves no room for what arrives.
///
/// - `WORMHOLE_CODE=<code from wormhole send> cargo test -p waft-core --lib interop_receive -- --ignored --nocapture`
/// - `WORMHOLE_SEND=<file or folder> cargo test -p waft-core --lib interop_send -- --ignored --nocapture`,
///   then `wormhole receive <the printed code>`.
mod interop {
    use super::*;

    async fn waft() -> Device {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_target(false)
            .try_init();
        let mut options = Options::default();
        if let Ok(mailbox) = std::env::var("WORMHOLE_MAILBOX") {
            options.mailbox = mailbox;
        }
        if let Ok(relay) = std::env::var("WORMHOLE_RELAY") {
            options.transit = Transit::DirectOrRelay(relay);
        }
        let device = Device::start("Waft").await;
        *device.core.inner.wormhole.lock().unwrap() = options;
        if std::env::var("WORMHOLE_NO_ROOM").is_ok() {
            *device.core.inner.transfers.free.lock().unwrap() = Some(0);
        }
        device
    }

    /// Waits for the end, however long a big folder takes.
    async fn ended(mut device: Device, id: TransferId) -> Device {
        let mut moving = false;
        loop {
            let Ok(CoreEvent::Transfer(event)) = device.events.recv().await else {
                continue;
            };
            match event.change {
                TransferChange::Progress { .. } if !moving => {
                    moving = true;
                    eprintln!("moving");
                    if std::env::var("WORMHOLE_CANCEL").is_ok() {
                        device.core.cancel_transfer(&id).unwrap();
                    }
                }
                TransferChange::Route { route, .. } => eprintln!("route: {route:?}"),
                TransferChange::Recipient { state, .. } => eprintln!("state: {state:?}"),
                TransferChange::Finished { outcome } => {
                    eprintln!("outcome: {outcome:?}");
                    return device;
                }
                _ => {}
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the Python program"]
    async fn interop_receive() {
        let code = std::env::var("WORMHOLE_CODE").expect("WORMHOLE_CODE");
        let b = waft().await;
        match receive(&b, &code).await {
            Ok(id) => {
                let b = ended(b, id).await;
                eprintln!("left in staging: {}", staged(&b));
                for path in walk(b.downloads_dir()) {
                    let mut hasher = blake3::Hasher::new();
                    let file = std::fs::File::open(&path).unwrap();
                    let hash = hasher.update_reader(file).unwrap().finalize();
                    let name = path.strip_prefix(b.downloads_dir()).unwrap();
                    eprintln!("received: {} {}", hash.to_hex(), name.display());
                }
            }
            Err(error) => eprintln!("receive failed: {error:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the Python program"]
    async fn interop_send() {
        let path = std::env::var("WORMHOLE_SEND").expect("WORMHOLE_SEND");
        let mut a = waft().await;
        let items = a.core.describe_paths(vec![path]).await.unwrap();
        let (id, code) = send_by_code(&mut a, items).await;
        eprintln!("code: {code}");
        ended(a, id).await;
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
        out
    }
}

/// A mailbox server and a transit relay on loopback.
struct Servers {
    options: Options,
    mailbox: Arc<Mutex<Rendezvous>>,
}

impl Servers {
    /// The relay lets `bytes` through in all, and holds the rest back.
    async fn start(bytes: usize) -> Self {
        let mailbox = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut options = Options::default();
        options.mailbox = format!("ws://{}/v1", mailbox.local_addr().unwrap());
        options.transit = Transit::DirectOrRelay(relay.local_addr().unwrap().to_string());
        let state = Arc::new(Mutex::new(Rendezvous::default()));
        let watched = state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = mailbox.accept().await {
                tokio::spawn(serve_mailbox(stream, state.clone()));
            }
        });
        tokio::spawn(async move {
            let waiting = Arc::new(Mutex::new(HashMap::new()));
            let allowed = Arc::new(Semaphore::new(bytes));
            while let Ok((stream, _)) = relay.accept().await {
                tokio::spawn(serve_relay(stream, waiting.clone(), allowed.clone()));
            }
        });
        Self {
            options,
            mailbox: watched,
        }
    }
}

#[derive(Default)]
struct Rendezvous {
    next_nameplate: u32,
    /// Nameplate to mailbox.
    nameplates: HashMap<String, String>,
    /// Each mailbox's messages so far, and who has it open.
    mail: HashMap<String, Vec<String>>,
    open: HashMap<String, Vec<mpsc::UnboundedSender<String>>>,
    /// Nameplates released and the moods mailboxes closed with, in order.
    released: Vec<String>,
    moods: Vec<String>,
}

async fn serve_mailbox(stream: TcpStream, state: Arc<Mutex<Rendezvous>>) {
    let Ok((_, mut ws)) = ServerBuilder::new().accept(stream).await else {
        return;
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let send = |v: Value| Message::text(v.to_string());
    ws.send(send(json!({ "type": "welcome", "welcome": {} })))
        .await
        .unwrap();
    let (mut side, mut opened) = (String::new(), None::<String>);
    loop {
        let message = tokio::select! {
            m = ws.next() => match m {
                Some(Ok(m)) => m,
                _ => return,
            },
            Some(out) = rx.recv() => {
                let _ = ws.send(Message::text(out)).await;
                continue;
            }
        };
        let Some(text) = message.as_text() else {
            continue;
        };
        let m: Value = serde_json::from_str(text).unwrap();
        let _ = ws.send(send(json!({ "type": "ack", "id": m["id"] }))).await;
        let reply = {
            let mut s = state.lock().unwrap();
            match m["type"].as_str().unwrap() {
                "bind" => {
                    side = m["side"].as_str().unwrap().to_owned();
                    None
                }
                "allocate" => {
                    s.next_nameplate += 1;
                    let nameplate = s.next_nameplate.to_string();
                    Some(json!({ "type": "allocated", "nameplate": nameplate }))
                }
                "claim" => {
                    let nameplate = m["nameplate"].as_str().unwrap().to_owned();
                    let count = s.nameplates.len();
                    let mailbox = s
                        .nameplates
                        .entry(nameplate)
                        .or_insert_with(|| format!("mailbox{count}"))
                        .clone();
                    Some(json!({ "type": "claimed", "mailbox": mailbox }))
                }
                "open" => {
                    let mailbox = m["mailbox"].as_str().unwrap().to_owned();
                    for old in s.mail.get(&mailbox).into_iter().flatten() {
                        let _ = tx.send(old.clone());
                    }
                    s.open.entry(mailbox.clone()).or_default().push(tx.clone());
                    opened = Some(mailbox);
                    None
                }
                "add" => {
                    let mailbox = opened.clone().unwrap();
                    let out = json!({
                        "type": "message", "side": side, "phase": m["phase"],
                        "body": m["body"], "id": m["id"],
                    })
                    .to_string();
                    s.mail.entry(mailbox.clone()).or_default().push(out.clone());
                    for member in s.open.get(&mailbox).into_iter().flatten() {
                        let _ = member.send(out.clone());
                    }
                    None
                }
                "release" => {
                    s.released.push(m["nameplate"].as_str().unwrap().to_owned());
                    Some(json!({ "type": "released" }))
                }
                "close" => {
                    s.moods.push(m["mood"].as_str().unwrap().to_owned());
                    Some(json!({ "type": "closed" }))
                }
                _ => None,
            }
        };
        if let Some(reply) = reply {
            let _ = ws.send(send(reply)).await;
        }
    }
}

type Waiting = Arc<Mutex<HashMap<String, (String, TcpStream)>>>;

/// Pairs two connections that ask for the same channel from different sides.
async fn serve_relay(stream: TcpStream, waiting: Waiting, allowed: Arc<Semaphore>) {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    if stream.read_line(&mut line).await.is_err() {
        return;
    }
    let mut stream = stream.into_inner();
    let Some(rest) = line.trim_end().strip_prefix("please relay ") else {
        return;
    };
    let Some((channel, side)) = rest.split_once(" for side ") else {
        return;
    };
    let other = {
        let mut waiting = waiting.lock().unwrap();
        match waiting.remove(channel) {
            Some((s, other)) if s != side => Some(other),
            _ => {
                waiting.insert(channel.to_owned(), (side.to_owned(), stream));
                return;
            }
        }
    };
    let mut other = other.unwrap();
    let _ = other.write_all(b"ok\n").await;
    let _ = stream.write_all(b"ok\n").await;
    let (from, to) = (stream.into_split(), other.into_split());
    tokio::join!(
        pass_on(from.0, to.1, &allowed),
        pass_on(to.0, from.1, &allowed)
    );
}

/// Copies what `allowed` still lets through.
async fn pass_on(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, allowed: &Semaphore) {
    let mut chunk = vec![0; 16 << 10];
    while let Ok(n @ 1..) = from.read(&mut chunk).await {
        allowed.acquire_many(n as u32).await.unwrap().forget();
        if to.write_all(&chunk[..n]).await.is_err() {
            return;
        }
    }
    let _ = to.shutdown().await;
}
