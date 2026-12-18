//! Wormhole over loopback, through Transfer's interface: two Waft devices
//! against a fake mailbox and transit relay that follow `server-protocol.md`
//! and `transit.md`, and a hand-written sender for what Waft never sends.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use n0_future::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_websockets::{Message, ServerBuilder};

use super::transit::{self, Role};
use super::{Hints, Servers, mailbox, transit_key, zip};
use crate::tests_network::Device;
use crate::*;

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

/// Starts a fake mailbox server and transit relay on loopback.
async fn servers() -> Servers {
    watched_servers().await.0
}

/// [`servers`], and the mailbox's state to look at.
async fn watched_servers() -> (Servers, Arc<Mutex<Rendezvous>>) {
    let mailbox = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let servers = Servers {
        mailbox: format!("ws://{}/v1", mailbox.local_addr().unwrap()),
        relay: relay.local_addr().unwrap().to_string(),
    };
    let state = Arc::new(Mutex::new(Rendezvous::default()));
    let watched = state.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = mailbox.accept().await {
            tokio::spawn(serve_mailbox(stream, state.clone()));
        }
    });
    tokio::spawn(async move {
        let waiting = Arc::new(Mutex::new(HashMap::new()));
        while let Ok((stream, _)) = relay.accept().await {
            tokio::spawn(serve_relay(stream, waiting.clone()));
        }
    });
    (servers, watched)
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
async fn serve_relay(stream: TcpStream, waiting: Waiting) {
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
    let _ = tokio::io::copy_bidirectional(&mut stream, &mut other).await;
}

/// A device that uses the fake servers.
async fn device(name: &str, servers: &Servers) -> Device {
    let device = Device::start(name).await;
    device.core.inner.wormhole.use_servers(servers.clone());
    device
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

fn offer(code: &str) -> Offer {
    Offer {
        ticket: code.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_goes_by_code_and_arrives_whole() {
    let servers = servers().await;
    let mut a = device("A", &servers).await;
    let mut b = device("B", &servers).await;
    let contents = vec![42u8; 700_000];
    let item = a.file("big.bin", &contents);
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let got = b
        .core
        .receive(offer(&code), ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("big.bin"), contents);
    // History names the code as the other side.
    let entry = &b.core.history()[0];
    assert_eq!(entry.recipients, vec![Recipient::Wormhole]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_goes_as_one_zip() {
    let servers = servers().await;
    let mut a = device("A", &servers).await;
    let mut b = device("B", &servers).await;
    let folder = a.data_dir().join("photos");
    std::fs::create_dir_all(folder.join("trip")).unwrap();
    std::fs::write(folder.join("a.txt"), b"first").unwrap();
    std::fs::write(folder.join("trip").join("b.txt"), vec![9; 300_000]).unwrap();
    let items = a
        .core
        .describe_paths(vec![folder.to_string_lossy().into_owned()])
        .await
        .unwrap();
    let (sent, code) = send_by_code(&mut a, items).await;
    let got = b
        .core
        .receive(offer(&code), ReceiveSink::DownloadDir)
        .await
        .unwrap();
    assert_eq!(b.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(a.finished(&sent).await, TransferOutcome::Completed);
    assert_eq!(b.downloaded("photos/a.txt"), b"first");
    assert_eq!(b.downloaded("photos/trip/b.txt"), vec![9; 300_000]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_fails_on_both_sides() {
    let servers = servers().await;
    let mut a = device("A", &servers).await;
    let b = device("B", &servers).await;
    let item = a.file("secret.txt", b"not for you");
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let nameplate = code.split('-').next().unwrap();
    let wrong = format!("{nameplate}-wrong-guess");
    let error = b
        .core
        .receive(offer(&wrong), ReceiveSink::DownloadDir)
        .await
        .unwrap_err();
    assert_eq!(error, CoreError::WrongCode);
    assert_eq!(
        a.finished(&sent).await,
        TransferOutcome::Failed {
            error: CoreError::WrongCode
        }
    );
}

/// A receiver that drops the offer without taking it (no room, a cancel)
/// turns it down, so the sender stops waiting.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_offer_is_turned_down() {
    let servers = servers().await;
    let mut a = device("A", &servers).await;
    let item = a.file("unwanted.txt", b"no thanks");
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let receiver = super::Wormhole::new();
    receiver.use_servers(servers);
    let code = super::Code {
        code,
        mailbox: None,
    };
    let incoming = receiver.receive(code).await.unwrap();
    drop(incoming);
    a.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent {
            id,
            change: TransferChange::Recipient { state, .. },
        }) if *id == sent && *state == RecipientState::Declined => Some(()),
        _ => None,
    })
    .await;
}

/// A receiver that takes the code but never answers the offer doesn't hold
/// the send for good: it fails once the answer wait passes (#483).
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_receiver_times_out() {
    let servers = servers().await;
    let mut a = device("A", &servers).await;
    let item = a.file("waiting.txt", b"anyone?");
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let receiver = super::Wormhole::new();
    receiver.use_servers(servers);
    let code = super::Code {
        code,
        mailbox: None,
    };
    let _silent = receiver.receive(code).await.unwrap();
    assert!(matches!(
        a.finished(&sent).await,
        TransferOutcome::Failed { .. }
    ));
}

/// A send cancelled while it waits for someone to type the code frees its
/// nameplate and closes its mailbox.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_send_frees_its_nameplate() {
    let (servers, state) = watched_servers().await;
    let mut a = device("A", &servers).await;
    let item = a.file("later.txt", b"maybe later");
    let (sent, code) = send_by_code(&mut a, vec![item]).await;
    let nameplate = code.split('-').next().unwrap().to_owned();
    // Until `check` holds of the fake mailbox, or ten seconds pass.
    let until = |check: &dyn Fn(&Rendezvous) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if check(&state.lock().unwrap()) {
                return;
            }
            let s = state.lock().unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "released {:?}, moods {:?}",
                s.released,
                s.moods
            );
            drop(s);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    // The sender has claimed the nameplate and opened its mailbox.
    until(&|s| !s.open.is_empty());
    a.core.cancel_transfer(&sent).unwrap();
    assert_eq!(a.finished(&sent).await, TransferOutcome::Cancelled);
    until(&|s| s.released.contains(&nameplate) && s.moods.iter().any(|m| m == "errory"));
}

#[tokio::test(flavor = "multi_thread")]
async fn not_a_code_or_link_says_so() {
    let b = Device::start("B").await;
    let error = b
        .core
        .receive(offer("hello there"), ReceiveSink::DownloadDir)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Wormhole code"), "{error}");
}

/// A send reports progress at most every 200 ms however fast records cross,
/// and always reports its end.
#[tokio::test(flavor = "multi_thread")]
async fn send_progress_is_throttled() {
    let servers = servers().await;
    let a = device("A", &servers).await;
    let mut b = device("B", &servers).await;
    let size = 32u64 << 20;
    let store = a.core.inner.node.blobs.serving();
    let blob = store
        .add_bytes(vec![5u8; size as usize])
        .temp_tag()
        .await
        .unwrap();
    let files = vec![super::OutFile {
        name: "big.bin".into(),
        hash: blob.hash(),
        size,
    }];
    let (code_tx, code_rx) = tokio::sync::oneshot::channel();
    let mut code_tx = Some(code_tx);
    let mut progress = Vec::new();
    let started = tokio::time::Instant::now();
    let sending = async {
        let mut on = |step| match step {
            super::Step::Code(code) => {
                if let Some(tx) = code_tx.take() {
                    let _ = tx.send(code);
                }
            }
            super::Step::Progress { done, total } => {
                progress.push((tokio::time::Instant::now(), done, total));
            }
            _ => {}
        };
        a.core.inner.wormhole.send(store, files, &[], &mut on).await
    };
    let receiving = async {
        let code = code_rx.await.unwrap();
        let got = b
            .core
            .receive(offer(&code), ReceiveSink::DownloadDir)
            .await
            .unwrap();
        b.finished(&got).await
    };
    let (sent, received) = tokio::join!(sending, receiving);
    assert_eq!(sent, Ok(true));
    assert_eq!(received, TransferOutcome::Completed);
    assert_eq!(progress.last().map(|p| (p.1, p.2)), Some((size, size)));
    // A slower transfer may legitimately report more often per record.
    // Only the final report is exempt from the time limit.
    let mut previous = started;
    for &(at, _, _) in &progress[..progress.len() - 1] {
        assert!(at - previous >= super::PROGRESS_EVERY, "{progress:?}");
        previous = at;
    }
}

/// A sender written by hand, through the relay, offering a zip with a path
/// that climbs out of its folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_zip_that_leaves_its_folder_is_refused() {
    let servers = servers().await;
    let mut b = device("B", &servers).await;
    let evil = b"you've been zip-slipped".to_vec();
    let mut plan = zip::Plan::new(vec![("../evil.txt".into(), evil.len() as u64)]).unwrap();
    let mut bytes = plan.local_header(0);
    bytes.extend(&evil);
    bytes.extend(plan.descriptor(0, crc32fast::hash(&evil)));
    bytes.extend(plan.directory());
    let pending = mailbox::allocate(&servers.mailbox, "zip-slip")
        .await
        .unwrap();
    let code = pending.code().to_owned();
    let relay = servers.relay.clone();
    let sender = tokio::spawn(async move {
        let mut mailbox = pending.exchange().await.unwrap();
        let listener = transit::relay_only(&relay);
        let hints = listener.hints.to_json();
        mailbox.send(&json!({ "transit": hints })).await.unwrap();
        let offer = json!({ "offer": { "directory": {
            "mode": "zipfile/deflated", "dirname": "innocent", "zipsize": bytes.len(),
            "numbytes": evil.len(), "numfiles": 1,
        }}});
        mailbox.send(&offer).await.unwrap();
        let mut theirs = Hints::default();
        loop {
            let m = mailbox.read().await.unwrap();
            if let Some(t) = m.get("transit") {
                theirs = Hints::from_json(t);
            }
            if m.get("answer").is_some() {
                break;
            }
        }
        // Relay only: drop the receiver's direct hints.
        theirs.direct.clear();
        let key = transit_key(&mailbox.key);
        let (mut pipe, route) = transit::connect(key, Role::Sender, listener, &theirs)
            .await
            .unwrap();
        assert_eq!(route, Route::Relay);
        pipe.send(&bytes).await.unwrap();
        pipe.read().await.ok()
    });
    let got = b
        .core
        .receive(offer(&code), ReceiveSink::DownloadDir)
        .await
        .unwrap();
    let outcome = b.finished(&got).await;
    assert!(
        matches!(outcome, TransferOutcome::Failed { .. }),
        "{outcome:?}"
    );
    // Refused at the entry's header, as the zip arrived: never acknowledged.
    let ack = sender.await.unwrap();
    assert!(
        ack.as_ref()
            .is_none_or(|a| serde_json::from_slice::<Value>(a).map_or(true, |a| a["ack"] != "ok")),
        "{ack:?}"
    );
    let downloads = b.downloads_dir();
    assert!(!downloads.join("evil.txt").exists());
    assert!(!downloads.parent().unwrap().join("evil.txt").exists());
}

/// What a Wormhole receive still waits for stays held against other receives
/// until it ends (#594).
#[tokio::test(flavor = "multi_thread")]
async fn a_receive_holds_its_room_until_it_ends() {
    const M: u64 = 1 << 20;
    let servers = servers().await;
    let mut b = device("B", &servers).await;
    let pending = mailbox::allocate(&servers.mailbox, "hold-room")
        .await
        .unwrap();
    let code = pending.code().to_owned();
    let relay = servers.relay.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let sender = tokio::spawn(async move {
        let mut mailbox = pending.exchange().await.unwrap();
        let listener = transit::relay_only(&relay);
        let hints = listener.hints.to_json();
        mailbox.send(&json!({ "transit": hints })).await.unwrap();
        let offer = json!({ "offer": { "file": { "filename": "big.bin", "filesize": 8 * M }}});
        mailbox.send(&offer).await.unwrap();
        let mut theirs = Hints::default();
        loop {
            let m = mailbox.read().await.unwrap();
            if let Some(t) = m.get("transit") {
                theirs = Hints::from_json(t);
            }
            if m.get("answer").is_some() {
                break;
            }
        }
        theirs.direct.clear();
        let key = transit_key(&mailbox.key);
        let (mut pipe, _) = transit::connect(key, Role::Sender, listener, &theirs)
            .await
            .unwrap();
        for _ in 0..4 * 16 {
            pipe.send(&vec![7u8; 1 << 16]).await.unwrap();
        }
        // Gone with half still to come.
        let _ = stopped.await;
    });
    let inner = b.core.inner.clone();
    let disk_has = |bytes| *inner.transfers.free.lock().unwrap() = Some(bytes);
    let fits = |bytes| {
        let room = inner.check_room(&ReceiveSink::DownloadDir, bytes, bytes, false);
        room.is_ok()
    };
    disk_has(20 * M);
    let got = b
        .core
        .receive(offer(&code), ReceiveSink::DownloadDir)
        .await
        .unwrap();
    b.until(|_| inner.held_room() > 0).await;
    b.until(|_| inner.held_room() < 5 * M).await;
    disk_has(8 * M);
    assert!(fits(3 * M), "4 MiB to come and 3 more fit in 8");
    assert!(!fits(5 * M), "4 MiB to come and 5 more don't");
    stop.send(()).unwrap();
    assert!(matches!(
        b.finished(&got).await,
        TransferOutcome::Failed { .. }
    ));
    assert_eq!(inner.held_room(), 0);
    sender.await.unwrap();
}

/// By hand, against the public servers and the Python CLI
/// (`uv tool install magic-wormhole`). Not run by default:
///
/// - `WORMHOLE_CODE=<code from wormhole send> cargo test -p waft-core --lib interop_receive -- --ignored --nocapture`
/// - `WORMHOLE_SEND=<file or folder> cargo test -p waft-core --lib interop_send -- --ignored --nocapture`,
///   then `wormhole receive <the printed code>`.
mod interop {
    use super::*;

    fn logs() {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_target(false)
            .try_init();
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the Python CLI and the internet"]
    async fn interop_receive() {
        logs();
        let code = std::env::var("WORMHOLE_CODE").expect("WORMHOLE_CODE");
        let mut b = Device::start("Waft").await;
        match b.core.receive(offer(&code), ReceiveSink::DownloadDir).await {
            Ok(id) => {
                let outcome = b.finished(&id).await;
                eprintln!("outcome: {outcome:?}");
                for entry in walk(b.downloads_dir()) {
                    let size = std::fs::metadata(&entry).unwrap().len();
                    let name = entry.strip_prefix(b.downloads_dir()).unwrap();
                    eprintln!("received: {} ({size} bytes)", name.display());
                }
            }
            Err(error) => eprintln!("receive failed: {error:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the Python CLI and the internet"]
    async fn interop_send() {
        logs();
        let path = std::env::var("WORMHOLE_SEND").expect("WORMHOLE_SEND");
        let mut a = Device::start("Waft").await;
        let items = a.core.describe_paths(vec![path]).await.unwrap();
        let (id, code) = send_by_code(&mut a, items).await;
        eprintln!("code: {code}");
        eprintln!("outcome: {:?}", a.finished(&id).await);
    }

    fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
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
