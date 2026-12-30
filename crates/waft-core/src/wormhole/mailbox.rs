//! The mailbox (rendezvous) server: a WebSocket of JSON messages, a SPAKE2
//! exchange over it, then messages encrypted per phase. Written from
//! `server-protocol.md` and `client-protocol.md`, checked against the Python
//! reference's `_rendezvous.py` and `_key.py` (both MIT).

use std::collections::HashSet;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use data_encoding::HEXLOWER;
use hyper::Uri;
use n0_future::{SinkExt, StreamExt};
use serde_json::{Value, json};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_websockets::{
    ClientBuilder, Connector, Limits, MaybeTlsStream, Message, WebSocketStream,
};

use super::{APPID, is_public, open, phase_key, seal, tls_connector};
use crate::error::{CoreError, Result};
use crate::platform::random_bytes;

type Ws = WebSocketStream<Capped<MaybeTlsStream<TcpStream>>>;

/// How long the server gets for each step that is its own to answer:
/// connecting, its welcome, a nameplate, a mailbox, the version message. The
/// other side's PAKE has no such limit: a person is typing the code.
const SERVER_WAIT: Duration = Duration::from_secs(30);
/// How long saying goodbye may hold a transfer up.
const GOODBYE_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
/// The biggest frame the server may send. Wormhole's messages are small; an
/// offer with a long name is a few KiB.
const MAX_FRAME: usize = 1 << 20;
/// The most bytes read before the WebSocket upgrade is done.
const MAX_UPGRADE: usize = 16 << 10;
/// How many of the other side's messages may wait unread.
const MAX_INBOX: usize = 32;

/// A connection to the mailbox server, bound to Wormhole's app id.
struct Server {
    /// `None` once closed, or handed to the cleanup in [`Drop`].
    ws: Option<Ws>,
    side: String,
    /// Mail from the other side not read yet: (its side, phase, body).
    inbox: Vec<(String, String, Vec<u8>)>,
    /// Phases already read: the server sends a mailbox's old mail again.
    read: HashSet<String>,
    /// The nameplate this side claimed and hasn't released.
    nameplate: Option<String>,
    /// The mailbox this side opened and hasn't closed.
    mailbox: Option<String>,
    /// Messages to send if this connection is dropped before it closes.
    last_words: Vec<Value>,
}

/// One side's mailbox after the PAKE: it sends and reads the application's
/// messages, encrypted, in order.
pub(super) struct Mailbox {
    server: Server,
    /// The SPAKE2 key both sides share.
    pub(super) key: [u8; 32],
    /// Numbered phases sent and read so far.
    sent: u64,
    read: u64,
}

/// A nameplate this side holds, waiting for the other side's PAKE.
pub(super) struct Pending {
    server: Server,
    code: String,
}

/// Opens a new nameplate as the sender. Returns its full code (`words` after
/// the nameplate) and the key exchange, waiting for whoever types it.
pub(super) async fn allocate(url: &str, words: &str) -> Result<Pending> {
    let mut server = Server::connect(url, false).await?;
    server.send(json!({ "type": "allocate" })).await?;
    let allocated = within(server.expect("allocated")).await?;
    let nameplate = allocated["nameplate"]
        .as_str()
        .ok_or_else(|| CoreError::network("the Wormhole server sent no nameplate"))?;
    tracing::debug!(%nameplate, "wormhole: nameplate allocated");
    let code = format!("{nameplate}-{words}");
    Ok(Pending { server, code })
}

/// Joins the nameplate `code` names, as the receiver, and runs the PAKE.
/// `linked`: a link named `url`, so it must be a public server.
pub(super) async fn join(url: &str, code: &str, linked: bool) -> Result<Mailbox> {
    let server = Server::connect(url, linked).await?;
    Pending {
        server,
        code: code.to_owned(),
    }
    .exchange()
    .await
}

impl Pending {
    pub(super) fn code(&self) -> &str {
        &self.code
    }

    /// Claims the nameplate, opens its mailbox and runs the PAKE with the other
    /// side, then checks they derived the same key. A wrong code fails here
    /// with [`CoreError::WrongCode`].
    pub(super) async fn exchange(self) -> Result<Mailbox> {
        let Self { mut server, code } = self;
        let nameplate = code.split('-').next().unwrap_or_default();
        server
            .send(json!({ "type": "claim", "nameplate": nameplate }))
            .await?;
        server.nameplate = Some(nameplate.to_owned());
        let claimed = within(server.expect("claimed")).await?;
        let mailbox = claimed["mailbox"]
            .as_str()
            .ok_or_else(|| CoreError::network("the Wormhole server sent no mailbox"))?
            .to_owned();
        server
            .send(json!({ "type": "open", "mailbox": mailbox }))
            .await?;
        server.mailbox = Some(mailbox);
        let (pake, ours) = Spake2::<Ed25519Group>::start_symmetric(
            &Password::new(code.as_bytes()),
            &Identity::new(APPID.as_bytes()),
        );
        let body = json!({ "pake_v1": HEXLOWER.encode(&ours) }).to_string();
        server.add("pake", body.as_bytes()).await?;
        tracing::debug!(%nameplate, "wormhole: waiting for the other side's PAKE");
        let (_, theirs) = server.take("pake").await?;
        let malformed = || CoreError::network("the other side's PAKE message is malformed");
        let theirs: Value = serde_json::from_slice(&theirs).map_err(|_| malformed())?;
        let theirs = theirs["pake_v1"]
            .as_str()
            .and_then(|hex| HEXLOWER.decode(hex.as_bytes()).ok())
            .ok_or_else(malformed)?;
        let key: [u8; 32] = pake
            .finish(&theirs)
            .ok()
            .and_then(|k| k.try_into().ok())
            .ok_or_else(malformed)?;
        // Both sides are in: free the nameplate so nobody else can claim it.
        server
            .send(json!({ "type": "release", "nameplate": nameplate }))
            .await?;
        server.nameplate = None;
        let mut keyed = Mailbox {
            server,
            key,
            sent: 0,
            read: 0,
        };
        // The version messages prove both sides derived the same key.
        let versions = json!({ "app_versions": {} }).to_string();
        keyed.add_sealed("version", versions.as_bytes()).await?;
        let (side, theirs) = within(keyed.server.take("version")).await?;
        if open(&phase_key(&keyed.key, &side, "version"), &theirs).is_none() {
            tracing::warn!("wormhole: key confirmation failed, the code is wrong");
            keyed.close("scary").await;
            return Err(CoreError::WrongCode);
        }
        tracing::debug!("wormhole: PAKE done, keys match");
        Ok(keyed)
    }
}

impl Server {
    async fn connect(url: &str, linked: bool) -> Result<Self> {
        tracing::debug!(%url, "wormhole: connecting to the mailbox");
        let ws = within(dial(url, linked)).await?;
        let mut server = Self {
            ws: Some(ws),
            side: HEXLOWER.encode(&random_bytes::<5>()),
            inbox: Vec::new(),
            read: HashSet::new(),
            nameplate: None,
            mailbox: None,
            last_words: Vec::new(),
        };
        let welcome = within(server.expect("welcome")).await?;
        let welcome = &welcome["welcome"];
        if let Some(error) = welcome["error"].as_str() {
            tracing::warn!(%error, "wormhole: the mailbox refused us");
            return Err(CoreError::network(
                "the Wormhole server refused the connection",
            ));
        }
        if let Some(methods) = welcome["permission-required"].as_object() {
            // TODO(waft): hashcash, if a server ever asks for it (the public one doesn't).
            if !methods.contains_key("none") {
                return Err(CoreError::network(
                    "the Wormhole server asks for a proof of work Waft can't give yet",
                ));
            }
            server
                .send(json!({ "type": "submit-permissions", "method": "none" }))
                .await?;
        }
        let side = server.side.clone();
        server
            .send(json!({
                "type": "bind",
                "appid": APPID,
                "side": side,
                "client_version": ["waft", env!("CARGO_PKG_VERSION")],
            }))
            .await?;
        Ok(server)
    }

    fn ws(&mut self) -> Result<&mut Ws> {
        self.ws
            .as_mut()
            .ok_or_else(|| CoreError::network("the Wormhole connection is closed"))
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        self.ws()?
            .send(frame(message))
            .await
            .map_err(|_| CoreError::network("the Wormhole server hung up"))
    }

    /// Puts `body` in the mailbox under `phase`.
    async fn add(&mut self, phase: &str, body: &[u8]) -> Result<()> {
        let body = HEXLOWER.encode(body);
        self.send(json!({ "type": "add", "phase": phase, "body": body }))
            .await
    }

    /// The next message from the server; the other side's mail also goes in the inbox.
    async fn next(&mut self) -> Result<Value> {
        let hung_up = || CoreError::network("the Wormhole server hung up");
        loop {
            // Reading a ping queues its pong: send it before reading more, so
            // that a server which reads nothing cannot grow the queue.
            timeout(SERVER_WAIT, self.ws()?.flush())
                .await
                .map_err(|_| CoreError::network("the Wormhole server stopped answering"))?
                .map_err(|_| hung_up())?;
            let frame = self
                .ws()?
                .next()
                .await
                .ok_or_else(hung_up)?
                .map_err(|_| hung_up())?;
            let Some(text) = frame.as_text() else {
                continue;
            };
            let message: Value = serde_json::from_str(text)
                .map_err(|_| CoreError::network("the Wormhole server sent something malformed"))?;
            match message["type"].as_str() {
                Some("message") => {
                    let side = message["side"].as_str().unwrap_or_default();
                    // The server echoes our own messages back.
                    if side == self.side {
                        continue;
                    }
                    let phase = message["phase"].as_str().unwrap_or_default();
                    let known =
                        self.read.contains(phase) || self.inbox.iter().any(|(_, p, _)| p == phase);
                    if known {
                        continue;
                    }
                    if self.inbox.len() >= MAX_INBOX {
                        return Err(CoreError::network(
                            "the other Wormhole app sent too many messages",
                        ));
                    }
                    let body = message["body"]
                        .as_str()
                        .and_then(|hex| HEXLOWER.decode(hex.as_bytes()).ok())
                        .ok_or_else(|| CoreError::network("a Wormhole message is malformed"))?;
                    self.inbox.push((side.to_owned(), phase.to_owned(), body));
                    return Ok(message);
                }
                Some("error") => {
                    let error = message["error"].as_str().unwrap_or("unknown error");
                    tracing::warn!(%error, "wormhole: the mailbox reported an error");
                    return Err(if error.contains("crowded") {
                        CoreError::invalid("this Wormhole code is already in use")
                    } else {
                        CoreError::network("the Wormhole server reported an error")
                    });
                }
                _ => return Ok(message),
            }
        }
    }

    /// Waits for the server's message of type `kind`, skipping acks and the like.
    async fn expect(&mut self, kind: &str) -> Result<Value> {
        loop {
            let message = self.next().await?;
            if message["type"] == kind {
                return Ok(message);
            }
        }
    }

    /// The other side's mail for `phase` (its side and body), waiting for it.
    async fn take(&mut self, phase: &str) -> Result<(String, Vec<u8>)> {
        loop {
            if let Some(i) = self.inbox.iter().position(|(_, p, _)| p == phase) {
                let (side, _, body) = self.inbox.remove(i);
                self.read.insert(phase.to_owned());
                return Ok((side, body));
            }
            self.next().await?;
        }
    }
}

impl Mailbox {
    /// Sends one application message (JSON) in the next numbered phase.
    pub(super) async fn send(&mut self, message: &Value) -> Result<()> {
        let phase = self.sent.to_string();
        self.sent += 1;
        self.add_sealed(&phase, message.to_string().as_bytes())
            .await
    }

    /// Reads the other side's next application message.
    pub(super) async fn read(&mut self) -> Result<Value> {
        let phase = self.read.to_string();
        self.read += 1;
        let (side, body) = self.server.take(&phase).await?;
        let plain = open(&phase_key(&self.key, &side, &phase), &body)
            .ok_or_else(|| CoreError::network("a Wormhole message didn't decrypt"))?;
        serde_json::from_slice(&plain)
            .map_err(|_| CoreError::network("a Wormhole message is malformed"))
    }

    /// Tells the server this side is done with the mailbox; best effort, and
    /// never longer than [`GOODBYE_WAIT`].
    pub(super) async fn close(&mut self, mood: &str) {
        let mailbox = self.server.mailbox.take();
        let close = json!({ "type": "close", "mailbox": mailbox, "mood": mood });
        let _ = timeout(GOODBYE_WAIT, async {
            let _ = self.server.send(close).await;
            if let Some(mut ws) = self.server.ws.take() {
                let _ = ws.close().await;
            }
        })
        .await;
    }

    /// Queues one application message to go out, ahead of the close, if this
    /// mailbox is dropped before it closes.
    pub(super) fn send_on_drop(&mut self, message: &Value) {
        let phase = self.sent.to_string();
        self.sent += 1;
        let key = phase_key(&self.key, &self.server.side, &phase);
        let body = HEXLOWER.encode(&seal(&key, message.to_string().as_bytes()));
        self.server
            .last_words
            .push(json!({ "type": "add", "phase": phase, "body": body }));
    }

    async fn add_sealed(&mut self, phase: &str, plain: &[u8]) -> Result<()> {
        let sealed = seal(&phase_key(&self.key, &self.server.side, phase), plain);
        self.server.add(phase, &sealed).await
    }
}

/// A connection dropped part-way (a cancel, an error) still frees its
/// nameplate and closes its mailbox, so the server doesn't keep them and the
/// other side hears it is over. Best effort, in the background.
impl Drop for Server {
    fn drop(&mut self) {
        let Some(mut ws) = self.ws.take() else {
            return;
        };
        let mut goodbye = std::mem::take(&mut self.last_words);
        if let Some(nameplate) = self.nameplate.take() {
            goodbye.push(json!({ "type": "release", "nameplate": nameplate }));
        }
        if let Some(mailbox) = self.mailbox.take() {
            goodbye.push(json!({ "type": "close", "mailbox": mailbox, "mood": "errory" }));
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if goodbye.is_empty() {
            return;
        }
        runtime.spawn(async move {
            let _ = timeout(SERVER_WAIT, async {
                for message in goodbye {
                    if ws.send(frame(message)).await.is_err() {
                        return;
                    }
                }
                let _ = ws.close().await;
            })
            .await;
        });
    }
}

/// Opens the WebSocket to `url`. If a link named it (`linked`), every address
/// of the server must be public, and one of those is used.
async fn dial(url: &str, linked: bool) -> Result<Ws> {
    let malformed = || CoreError::invalid("the Wormhole server address is malformed");
    let unreached = |error: &dyn std::fmt::Display| {
        tracing::warn!(%url, %error, "wormhole: mailbox connection failed");
        CoreError::network("can't reach the Wormhole server")
    };
    let uri: Uri = url.parse().map_err(|_| malformed())?;
    let host = uri.host().ok_or_else(malformed)?;
    let host = host.trim_matches(['[', ']']).to_owned();
    let tls = uri.scheme_str() == Some("wss");
    let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
    let found: Vec<_> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| unreached(&e))?
        .collect();
    if linked && !found.iter().all(|a| is_public(a.ip())) {
        return Err(CoreError::invalid(
            "this Wormhole link names a mailbox server Waft won't use",
        ));
    }
    let tcp = TcpStream::connect(&found[..])
        .await
        .map_err(|e| unreached(&e))?;
    let connector = if tls {
        tls_connector()
    } else {
        Connector::Plain
    };
    let stream = connector
        .wrap(&host, tcp)
        .await
        .map_err(|e| unreached(&e))?;
    let capped = Capped {
        stream,
        left: Some(MAX_UPGRADE),
    };
    let (mut ws, _) = ClientBuilder::from_uri(uri)
        .limits(Limits::default().max_payload_len(Some(MAX_FRAME)))
        .connect_on(capped)
        .await
        .map_err(|e| unreached(&e))?;
    ws.get_mut().left = None;
    Ok(ws)
}

/// A stream that fails once more than `left` bytes were read, while set.
struct Capped<S> {
    stream: S,
    left: Option<usize>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Capped<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(cx, buf))?;
        if let Some(left) = self.left {
            let Some(left) = left.checked_sub(buf.filled().len() - before) else {
                return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
            };
            self.left = Some(left);
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Capped<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, data)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write_vectored(cx, data)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// A message for the server, with the id it acks.
fn frame(mut message: Value) -> Message {
    message["id"] = HEXLOWER.encode(&random_bytes::<2>()).into();
    Message::text(message.to_string())
}

/// `work`, failing if the server takes longer than [`SERVER_WAIT`].
async fn within<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(SERVER_WAIT, work)
        .await
        .map_err(|_| CoreError::network("the Wormhole server stopped answering"))?
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio_websockets::ServerBuilder;

    use super::*;

    async fn server() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1", listener.local_addr().unwrap());
        (listener, url)
    }

    /// A server a link named is checked again at the addresses its name has.
    #[tokio::test]
    async fn a_link_server_at_a_local_address_is_not_dialled() {
        let (listener, url) = server().await;
        let error = join(&url, "4-a-b", true).await.err();
        assert!(matches!(error, Some(CoreError::InvalidInput { .. })));
        let dialled = timeout(Duration::from_millis(100), listener.accept()).await;
        assert!(dialled.is_err(), "nothing connects");
    }

    #[tokio::test]
    async fn an_endless_upgrade_answer_is_cut_off() {
        let (listener, url) = server().await;
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.write_all(b"HTTP/1.1 101 x\r\na: ").await;
            while stream.write_all(&[b'a'; 4096]).await.is_ok() {}
        });
        let joined = timeout(Duration::from_secs(5), join(&url, "1-a-b", false)).await;
        assert!(joined.expect("the answer was read on and on").is_err());
    }

    /// A server that never hangs up does not hold a finished transfer.
    #[tokio::test]
    async fn closing_does_not_wait_for_the_server() {
        let (listener, url) = server().await;
        let silent = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (_, mut ws) = ServerBuilder::new().accept(stream).await.unwrap();
            let welcome = json!({ "type": "welcome", "welcome": {} });
            ws.send(Message::text(welcome.to_string())).await.unwrap();
            // Kept open, and never read.
            std::future::pending::<()>().await;
            drop(ws);
        });
        let mut mailbox = Mailbox {
            server: Server::connect(&url, false).await.unwrap(),
            key: [0; 32],
            sent: 0,
            read: 0,
        };
        let closed = timeout(Duration::from_secs(5), mailbox.close("happy")).await;
        assert!(closed.is_ok(), "still waiting for the server");
        silent.abort();
    }

    /// A server that pings and never reads is not read on and on, as each ping
    /// would leave a pong waiting.
    #[tokio::test]
    async fn a_server_that_only_pings_is_no_longer_read() {
        let (listener, url) = server().await;
        let pinging = async {
            let (stream, _) = listener.accept().await.unwrap();
            let (_, ws) = ServerBuilder::new().accept(stream).await.unwrap();
            let mut stream = ws.into_inner();
            // Pings of 125 bytes, as raw frames: 32 MiB of them.
            let mut ping = vec![0x89, 125];
            ping.resize(127, 0);
            let pings = ping.repeat(500);
            let flood = async {
                for _ in 0..500 {
                    if stream.write_all(&pings).await.is_err() {
                        break;
                    }
                }
            };
            timeout(Duration::from_secs(3), flood).await
        };
        tokio::select! {
            sent = pinging => assert!(sent.is_err(), "every ping was read"),
            joined = join(&url, "1-a-b", false) => panic!("{:?}", joined.err()),
        }
    }
}
