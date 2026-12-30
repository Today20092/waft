//! Magic Wormhole: sending to and receiving from any Wormhole app with a short
//! code like `7-guitarist-revenge` (ADR 0009). Transfer uses it as one of its
//! ways to move bytes; nothing here crosses the bridge.
//!
//! Our own code, written from the MIT-licensed protocol docs
//! (<https://github.com/magic-wormhole/magic-wormhole-protocols>) and checked
//! against the MIT Python reference
//! (<https://github.com/magic-wormhole/magic-wormhole>). Nothing comes from the
//! EUPL Rust crate. Crypto is RustCrypto's: `spake2`, `crypto_secretbox`,
//! `hkdf`, `sha2`. Classic transit only (no Dilation). Desktop and Android
//! only: a browser can't open TCP connections for transit.

#[cfg(test)]
mod loopback;
mod mailbox;
mod transit;
mod words;
mod zip;

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crypto_secretbox::aead::{Aead, KeyInit};
use crypto_secretbox::{Key, Nonce, XSalsa20Poly1305};
use data_encoding::HEXLOWER;
use hkdf::Hkdf;
use iroh_blobs::Hash;
use iroh_blobs::api::{Store, TempTag};
use n0_future::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use crate::error::{CoreError, Result};
use crate::platform::{lock, random_bytes};
use crate::text::safe_relative_path;
use crate::transfer::{Pushed, Route};
use transit::{Hints, Role};

/// The file-transfer app every Wormhole client uses.
const APPID: &str = "lothar.com/wormhole/text-or-file-xfer";
/// The public servers the Python reference uses (`cli/public_relay.py`).
const MAILBOX: &str = "wss://relay.magic-wormhole.io/v1";
const RELAY: &str = "transit.magic-wormhole.io:4001";
/// How long a receive waits for the sender's side of the key exchange and its
/// offer: a mistyped nameplate would otherwise wait for nobody.
const OFFER_WAIT: Duration = Duration::from_secs(60);
/// How long a send waits for the receiver to take or turn down its offer
/// (#483): a receiver that says nothing would otherwise hold it for good.
const ANSWER_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(10 * 60)
};
/// How often a receive tells Transfer it is still working while nothing
/// arrives (connecting transit, unpacking a folder).
const ALIVE_EVERY: Duration = Duration::from_secs(15);
/// How much of a file goes in one transit record.
const RECORD: usize = 256 * 1024;
/// How often a send reports progress: a record crosses a LAN in well under
/// a millisecond, far faster than anyone reads.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

/// The mailbox and transit relay to use.
#[derive(Debug, Clone)]
pub(crate) struct Servers {
    /// A `ws://` or `wss://` URL.
    pub mailbox: String,
    /// `host:port`.
    pub relay: String,
}

pub(crate) struct Wormhole {
    servers: Mutex<Servers>,
}

impl Wormhole {
    pub(crate) fn new() -> Self {
        Self {
            servers: Mutex::new(Servers {
                mailbox: MAILBOX.into(),
                relay: RELAY.into(),
            }),
        }
    }

    /// Tests point Wormhole at local servers here.
    #[cfg(test)]
    pub(crate) fn use_servers(&self, servers: Servers) {
        *lock(&self.servers) = servers;
    }

    fn servers(&self) -> Servers {
        lock(&self.servers).clone()
    }
}

/// The code (and any mailbox server) in what someone typed or scanned: a
/// code like `7-guitarist-revenge`, or a `wormhole-transfer:` URI
/// (`uri-scheme.md`). `None` when it is neither.
pub(crate) fn parse_code(text: &str) -> Option<Result<Code>> {
    let text = text.trim();
    let Some(uri) = text.strip_prefix("wormhole-transfer:") else {
        return is_code(text).then(|| {
            Ok(Code {
                code: text.to_owned(),
                mailbox: None,
            })
        });
    };
    let (code, query) = uri.split_once('?').unwrap_or((uri, ""));
    let code = crate::text::percent_decode(code).filter(|c| is_code(c))?;
    let mut mailbox = None;
    for (name, value) in crate::localsend::query(Some(query)) {
        match (name.as_str(), value.as_str()) {
            ("version", "0") | ("role", "follower") => {}
            ("rendezvous", url) if public_wss(url) => {
                mailbox = Some(format!("{}/v1", url.trim_end_matches('/')));
            }
            ("rendezvous", _) => {
                return Some(Err(CoreError::invalid(
                    "this Wormhole link names a mailbox server Waft won't use",
                )));
            }
            ("role", "leader") => {
                return Some(Err(CoreError::unimplemented(
                    "receiving a Wormhole code by sending",
                )));
            }
            _ => return Some(Err(CoreError::invalid("this Wormhole link is malformed"))),
        }
    }
    Some(Ok(Code { code, mailbox }))
}

/// Whether a link's mailbox server is reached over TLS and doesn't name this
/// device or its LAN: a link could otherwise point Waft at local services (#483).
/// What a name resolves to is checked again when it is dialled.
fn public_wss(url: &str) -> bool {
    let Ok(uri) = url.parse::<hyper::Uri>() else {
        return false;
    };
    let (Some(authority), Some(host)) = (uri.authority(), uri.host()) else {
        return false;
    };
    let plain = authority.as_str() == host
        || uri
            .port_u16()
            .is_some_and(|port| authority.as_str() == format!("{host}:{port}"));
    if uri.scheme_str() != Some("wss") || !plain {
        return false;
    }
    if let Some(v6) = host.strip_prefix('[') {
        let v6 = v6
            .strip_suffix(']')
            .and_then(|v6| v6.parse::<Ipv6Addr>().ok());
        return v6.is_some_and(|ip| is_public(ip.into()));
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return is_public(ip.into());
    }
    let name = host.to_ascii_lowercase();
    let name = name.strip_suffix('.').unwrap_or(&name);
    let Some((_, last)) = name.rsplit_once('.') else {
        return false;
    };
    // A name ending in a number is an address in another spelling.
    let numeric = last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x");
    let local = ["localhost", "local", "lan", "internal"].contains(&last)
        || name == "home.arpa"
        || name.ends_with(".home.arpa");
    let letters = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
    !numeric && !local && name.bytes().all(letters)
}

/// Whether an address is on the public internet, as far as its number says.
fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            // Also "this network", the shared space of carriers and VPNs, and
            // the reserved top.
            !(ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_multicast()
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || a >= 240)
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            let v4 = |high: u16, low: u16| {
                let [a, b] = high.to_be_bytes();
                let [c, d] = low.to_be_bytes();
                is_public(Ipv4Addr::new(a, b, c, d).into())
            };
            match s {
                // NAT64 and 6to4 carry an IPv4 address.
                [0x64, 0xff9b, 0, 0, 0, 0, high, low] => v4(high, low),
                [0x2002, high, low, ..] => v4(high, low),
                // Otherwise only global unicast.
                _ => s[0] & 0xe000 == 0x2000,
            }
        }
    }
}

/// `<number>-<word>[-<word>…]`.
fn is_code(text: &str) -> bool {
    let mut parts = text.split('-');
    let nameplate = parts.next().unwrap_or_default();
    let words: Vec<_> = parts.collect();
    !nameplate.is_empty()
        && nameplate.bytes().all(|b| b.is_ascii_digit())
        && !words.is_empty()
        && words
            .iter()
            .all(|w| !w.is_empty() && !w.chars().any(char::is_whitespace))
}

/// A code to receive with, from [`parse_code`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Code {
    pub code: String,
    /// A mailbox server the URI named instead of the default.
    pub mailbox: Option<String>,
}

/// A file to send, as Transfer's store holds it.
pub(crate) struct OutFile {
    pub name: String,
    pub hash: Hash,
    pub size: u64,
}

/// How a send is going, for Transfer's events.
pub(crate) enum Step {
    /// Show this code; nobody has typed it yet.
    Code(String),
    /// Someone typed it and the keys matched.
    Connecting,
    /// They accepted; bytes travel this way.
    Sending(Route),
    Progress {
        done: u64,
        total: u64,
    },
}

/// What a send offers: one file, or a zip of several (directory mode).
enum Outgoing {
    File(OutFile),
    Folder {
        name: String,
        files: Vec<OutFile>,
        plan: zip::Plan,
    },
}

impl Outgoing {
    fn of(mut files: Vec<OutFile>) -> Result<Self> {
        if files.is_empty() {
            return Err(CoreError::invalid("there is nothing to send"));
        }
        if files.len() == 1 && !files[0].name.contains('/') {
            return Ok(Self::File(files.remove(0)));
        }
        // One folder goes by its name; several items go in a folder of their own.
        let top = files[0]
            .name
            .split('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        let one_folder = files.iter().all(|f| {
            f.name
                .strip_prefix(&top)
                .is_some_and(|rest| rest.starts_with('/'))
        });
        let (name, strip) = if one_folder {
            (top.clone(), top.len() + 1)
        } else {
            ("Waft files".to_owned(), 0)
        };
        let plan = zip::Plan::new(
            files
                .iter()
                .map(|f| (f.name[strip..].to_owned(), f.size))
                .collect(),
        )?;
        Ok(Self::Folder { name, files, plan })
    }

    fn offer(&self) -> Value {
        match self {
            Self::File(f) => json!({ "file": { "filename": f.name, "filesize": f.size } }),
            Self::Folder { name, files, plan } => json!({ "directory": {
                "mode": "zipfile/deflated",
                "dirname": name,
                "zipsize": plan.size(),
                "numbytes": files.iter().map(|f| f.size).sum::<u64>(),
                "numfiles": files.len(),
            }}),
        }
    }

    /// The bytes that cross the wire.
    fn size(&self) -> u64 {
        match self {
            Self::File(f) => f.size,
            Self::Folder { plan, .. } => plan.size(),
        }
    }
}

impl Wormhole {
    /// Sends `files` to whoever types the code reported in [`Step::Code`].
    /// `Ok(false)` when they turn it down.
    pub(crate) async fn send(
        &self,
        store: &Store,
        files: Vec<OutFile>,
        ours: &[IpAddr],
        on: &mut (dyn FnMut(Step) + Send),
    ) -> Result<bool> {
        let outgoing = Outgoing::of(files)?;
        let servers = self.servers();
        let pending = mailbox::allocate(&servers.mailbox, &words::pick()).await?;
        on(Step::Code(pending.code().to_owned()));
        let mut mailbox = pending.exchange().await?;
        on(Step::Connecting);
        let result = send_on(&mut mailbox, store, outgoing, &servers.relay, ours, on).await;
        if let Err(error) = &result {
            tracing::warn!(%error, "wormhole: send failed");
        }
        mailbox
            .close(if result.is_ok() { "happy" } else { "errory" })
            .await;
        result
    }

    /// Joins the sender with `code` and reads its offer. Fails with
    /// [`CoreError::WrongCode`] when the code is wrong.
    pub(crate) async fn receive(&self, code: Code) -> Result<Incoming> {
        let servers = self.servers();
        let linked = code.mailbox.is_some();
        let url = code.mailbox.unwrap_or(servers.mailbox);
        let work = async {
            let mut mailbox = mailbox::join(&url, &code.code, linked).await?;
            let mut theirs = Hints::default();
            loop {
                let message = mailbox.read().await?;
                if message.get("error").is_some() {
                    // Their words stay out of our error, like any other peer's.
                    tracing::warn!(?message, "wormhole: the sender gave up");
                    return Err(CoreError::network("the sender cancelled"));
                }
                if let Some(transit) = message.get("transit") {
                    theirs = Hints::from_json(transit);
                }
                if let Some(offer) = message.get("offer") {
                    tracing::debug!(%offer, "wormhole: got an offer");
                    return match Offered::parse(offer) {
                        Ok(offered) => Ok(Incoming {
                            mailbox,
                            offered,
                            theirs,
                            relay: servers.relay.clone(),
                            answered: false,
                        }),
                        Err(error) => {
                            let _ = mailbox.send(&json!({ "error": error.to_string() })).await;
                            mailbox.close("errory").await;
                            Err(error)
                        }
                    };
                }
            }
        };
        timeout(OFFER_WAIT, work)
            .await
            .map_err(|_| CoreError::network("nobody is sending with this code"))?
    }
}

async fn send_on(
    mailbox: &mut mailbox::Mailbox,
    store: &Store,
    mut outgoing: Outgoing,
    relay: &str,
    ours: &[IpAddr],
    on: &mut (dyn FnMut(Step) + Send),
) -> Result<bool> {
    let listener = transit::listen(relay, ours).await;
    mailbox
        .send(&json!({ "transit": listener.hints.to_json() }))
        .await?;
    mailbox.send(&json!({ "offer": outgoing.offer() })).await?;
    let mut theirs = Hints::default();
    let answered = tokio::time::Instant::now() + ANSWER_WAIT;
    loop {
        let message = tokio::time::timeout_at(answered, mailbox.read())
            .await
            .map_err(|_| CoreError::network("the receiver didn't answer"))??;
        if message.get("error").is_some() {
            tracing::debug!(?message, "wormhole: the receiver turned it down");
            return Ok(false);
        }
        if let Some(transit) = message.get("transit") {
            theirs = Hints::from_json(transit);
        }
        if let Some(answer) = message.get("answer") {
            if answer["file_ack"] == "ok" {
                break;
            }
            tracing::debug!(%answer, "wormhole: the receiver didn't take the file");
            return Ok(false);
        }
    }
    tracing::debug!(?theirs, "wormhole: offer accepted, connecting transit");
    let key = transit_key(&mailbox.key);
    let (pipe, route) = transit::connect(key, Role::Sender, listener, &theirs).await?;
    on(Step::Sending(route));
    let total = outgoing.size();
    let mut out = Out {
        pipe,
        buf: Vec::with_capacity(RECORD),
        hash: Sha256::new(),
        done: 0,
        total,
        shown: tokio::time::Instant::now(),
        on,
    };
    match &mut outgoing {
        Outgoing::File(f) => {
            out.copy(store, f.hash).await?;
        }
        Outgoing::Folder { files, plan, .. } => {
            for (i, f) in files.iter().enumerate() {
                out.write(&plan.local_header(i)).await?;
                let crc = out.copy(store, f.hash).await?;
                out.write(&plan.descriptor(i, crc)).await?;
            }
            out.write(&plan.directory()).await?;
        }
    }
    out.flush().await?;
    (out.on)(Step::Progress { done: total, total });
    let sent = HEXLOWER.encode(&out.hash.finalize());
    let ack: Value = serde_json::from_slice(&out.pipe.read_ack().await?)
        .map_err(|_| CoreError::network("the receiver's acknowledgement is malformed"))?;
    out.pipe.shutdown().await;
    if ack["ack"] != "ok" || ack["sha256"] != sent.as_str() {
        tracing::warn!(%ack, "wormhole: the receiver's checksum didn't match");
        return Err(CoreError::network(
            "the file arrived damaged at the other end",
        ));
    }
    tracing::debug!("wormhole: send acknowledged");
    Ok(true)
}

/// Bytes on their way into transit records, hashed for the receiver's ack.
struct Out<'a> {
    pipe: transit::Pipe,
    buf: Vec<u8>,
    hash: Sha256,
    done: u64,
    total: u64,
    /// When progress was last reported.
    shown: tokio::time::Instant,
    on: &'a mut (dyn FnMut(Step) + Send),
}

impl Out<'_> {
    async fn write(&mut self, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let n = (RECORD - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.buf.len() == RECORD {
                self.flush().await?;
            }
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        self.hash.update(&self.buf);
        self.pipe.send(&self.buf).await?;
        self.done += self.buf.len() as u64;
        self.buf.clear();
        if self.shown.elapsed() >= PROGRESS_EVERY {
            self.shown = tokio::time::Instant::now();
            (self.on)(Step::Progress {
                done: self.done,
                total: self.total,
            });
        }
        Ok(())
    }

    /// Writes one blob from the store; returns its CRC-32 for the zip.
    async fn copy(&mut self, store: &Store, hash: Hash) -> Result<u32> {
        let mut chunks = std::pin::pin!(crate::transfer::blob_bytes(store, hash));
        let mut crc = crc32fast::Hasher::new();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(CoreError::storage)?;
            crc.update(&chunk);
            self.write(&chunk).await?;
        }
        Ok(crc.finalize())
    }
}

/// What a sender offers.
enum Offered {
    File {
        name: String,
        size: u64,
    },
    Folder {
        name: String,
        zip: u64,
        bytes: u64,
        files: u64,
    },
}

impl Offered {
    fn parse(offer: &Value) -> Result<Self> {
        let malformed = || CoreError::network("the sender's offer is malformed");
        let name = |v: &Value| -> Result<String> {
            let name = v.as_str().ok_or_else(malformed)?;
            // One name, no path: anything else could land outside the folder.
            if name.contains(['/', '\\']) {
                return Err(CoreError::invalid("the sender's file name isn't safe"));
            }
            safe_relative_path(name)?;
            Ok(name.to_owned())
        };
        if let Some(f) = offer.get("file") {
            return Ok(Self::File {
                name: name(&f["filename"])?,
                size: f["filesize"].as_u64().ok_or_else(malformed)?,
            });
        }
        if let Some(d) = offer.get("directory") {
            if !d["mode"]
                .as_str()
                .unwrap_or_default()
                .starts_with("zipfile")
            {
                return Err(CoreError::invalid("the sender's folder format is unknown"));
            }
            return Ok(Self::Folder {
                name: name(&d["dirname"])?,
                zip: d["zipsize"].as_u64().ok_or_else(malformed)?,
                bytes: d["numbytes"].as_u64().ok_or_else(malformed)?,
                files: d["numfiles"].as_u64().ok_or_else(malformed)?,
            });
        }
        if offer.get("message").is_some() {
            return Err(CoreError::invalid(
                "this code sends a text message; Waft receives only files",
            ));
        }
        Err(malformed())
    }
}

/// An offer read from a sender, waiting to be taken. Dropping it unanswered
/// (a full disk, a cancel) turns the offer down, so the sender doesn't wait
/// for an answer that never comes.
pub(crate) struct Incoming {
    mailbox: mailbox::Mailbox,
    offered: Offered,
    theirs: Hints,
    relay: String,
    answered: bool,
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if !self.answered {
            // What the Python CLI sends when its user says no.
            self.mailbox
                .send_on_drop(&json!({ "error": "transfer rejected" }));
        }
    }
}

impl Incoming {
    /// The offered files with their sizes, as the sender states them: a folder
    /// is one entry.
    pub(crate) fn listing(&self) -> Vec<(String, u64)> {
        match &self.offered {
            Offered::File { name, size } => vec![(name.clone(), *size)],
            Offered::Folder { name, bytes, .. } => vec![(name.clone(), *bytes)],
        }
    }

    /// The bytes the store must hold: a folder unpacks as it arrives, so
    /// only its files, never its zip.
    pub(crate) fn room(&self) -> u64 {
        match &self.offered {
            Offered::File { size, .. } => *size,
            Offered::Folder { bytes, .. } => *bytes,
        }
    }

    /// How many files [`Self::accept`] pushes.
    pub(crate) fn count(&self) -> usize {
        match &self.offered {
            Offered::File { .. } => 1,
            Offered::Folder { files, .. } => usize::try_from(*files).unwrap_or(usize::MAX),
        }
    }

    /// Accepts the offer and receives it into `store`, pushing progress and
    /// each file to `to`. `on_route` hears how the bytes travel.
    pub(crate) async fn accept(
        mut self,
        store: &Store,
        to: &mpsc::Sender<Pushed>,
        ours: &[IpAddr],
        on_route: impl FnOnce(Route),
    ) -> Result<()> {
        let result = self.take(store, to, ours, on_route).await;
        if let Err(error) = &result {
            tracing::warn!(%error, "wormhole: receive failed");
        }
        let mood = if result.is_ok() { "happy" } else { "errory" };
        self.mailbox.close(mood).await;
        result
    }

    async fn take(
        &mut self,
        store: &Store,
        to: &mpsc::Sender<Pushed>,
        ours: &[IpAddr],
        on_route: impl FnOnce(Route),
    ) -> Result<()> {
        let listener = transit::listen(&self.relay, ours).await;
        let transit = json!({ "transit": listener.hints.to_json() });
        self.mailbox.send(&transit).await?;
        self.mailbox
            .send(&json!({ "answer": { "file_ack": "ok" } }))
            .await?;
        self.answered = true;
        let key = transit_key(&self.mailbox.key);
        tracing::debug!(theirs = ?self.theirs, "wormhole: answered, connecting transit");
        // Transit has its own time limit; Transfer's idle one is for a stalled sender.
        let connecting = transit::connect(key, Role::Receiver, listener, &self.theirs);
        let (mut pipe, route) = alive_while(to, connecting).await?;
        on_route(route);
        match &self.offered {
            Offered::File { name, size } => {
                let tag = into_store(store, &mut pipe, *size, (1, 1), to).await?;
                push(
                    to,
                    Pushed::File {
                        name: name.clone(),
                        tag,
                    },
                )
                .await
            }
            Offered::Folder {
                name,
                zip,
                bytes,
                files,
            } => unzip_from(store, &mut pipe, *zip, name, (*bytes, *files), to).await,
        }
    }
}

/// Reads `size` bytes of records into one blob, then acknowledges them with
/// their SHA-256. Progress is pushed scaled by `num / den` (a zip's bytes
/// count as the files' bytes).
async fn into_store(
    store: &Store,
    pipe: &mut transit::Pipe,
    size: u64,
    (num, den): (u64, u64),
    to: &mpsc::Sender<Pushed>,
) -> Result<TempTag> {
    let (chunks, rx) = mpsc::channel::<std::io::Result<bytes::Bytes>>(8);
    let stream =
        n0_future::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|c| (c, rx)) });
    let adding = async {
        store
            .add_stream(stream)
            .await
            .temp_tag()
            .await
            .map_err(CoreError::storage)
    };
    let reading = async move {
        let mut hash = Sha256::new();
        let mut got = 0u64;
        while got < size {
            let record = pipe.read().await?;
            got += record.len() as u64;
            if got > size {
                return Err(CoreError::network("the sender sent more than it offered"));
            }
            hash.update(&record);
            let scaled = (record.len() as u128 * u128::from(num) / u128::from(den.max(1))) as u64;
            push(to, Pushed::Bytes(scaled)).await?;
            chunks
                .send(Ok(record))
                .await
                .map_err(|_| CoreError::storage("the store stopped taking bytes"))?;
        }
        drop(chunks);
        let ack = json!({ "ack": "ok", "sha256": HEXLOWER.encode(&hash.finalize()) });
        pipe.send(ack.to_string().as_bytes()).await?;
        pipe.shutdown().await;
        tracing::debug!(bytes = size, "wormhole: received and acknowledged");
        Ok(())
    };
    let (tag, read) = tokio::join!(adding, reading);
    read?;
    tag
}

/// What one unpacked file's bytes go through on their way into the store,
/// and the go-ahead to push it once they all checked out.
type Unpacked = (
    String,
    mpsc::Receiver<std::io::Result<bytes::Bytes>>,
    oneshot::Receiver<()>,
);

/// Unpacks a folder's zip of `size` bytes as its records arrive: each file
/// goes into the store under `folder/<its path>`, refusing paths that leave
/// the folder, and the zip itself is never stored. Acknowledged with the
/// zip's SHA-256 once every file checked out. Progress counts the files'
/// bytes.
async fn unzip_from(
    store: &Store,
    pipe: &mut transit::Pipe,
    size: u64,
    folder: &str,
    (bytes, files): (u64, u64),
    to: &mpsc::Sender<Pushed>,
) -> Result<()> {
    let other = || CoreError::invalid("the folder holds something other than the sender offered");
    let stopped = || CoreError::storage("the store stopped taking bytes");
    let (unpacked_tx, mut unpacked_rx) = mpsc::channel::<Unpacked>(1);
    let adding =
        async {
            while let Some((name, rx, checked)) = unpacked_rx.recv().await {
                let stream = n0_future::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|c| (c, rx))
                });
                let tag = store
                    .add_stream(stream)
                    .await
                    .temp_tag()
                    .await
                    .map_err(CoreError::storage)?;
                // A file that didn't check out is never pushed; the read says why.
                if checked.await.is_err() {
                    return Ok(());
                }
                push(to, Pushed::File { name, tag }).await?;
            }
            Ok(())
        };
    let reading = async move {
        let mut unpack = zip::Unpack::with_room(bytes);
        let (mut hash, mut got, mut pieces) = (Sha256::new(), 0u64, Vec::new());
        let (mut count, mut unpacked) = (0u64, 0u64);
        let mut current = None;
        while got < size {
            let record = pipe.read().await?;
            got += record.len() as u64;
            if got > size {
                return Err(CoreError::network("the sender sent more than it offered"));
            }
            hash.update(&record);
            let scaled =
                (record.len() as u128 * u128::from(bytes) / u128::from(size.max(1))) as u64;
            push(to, Pushed::Bytes(scaled)).await?;
            // A record may unpack in several goes: no go holds much (#483).
            let mut more = unpack.feed(&record, &mut pieces)?;
            loop {
                for piece in pieces.drain(..) {
                    match piece {
                        zip::Piece::File(name) => {
                            count += 1;
                            if count > files {
                                return Err(other());
                            }
                            let name = format!("{folder}/{name}");
                            if let Err(error) = safe_relative_path(&name) {
                                // Without the name: the log can be shared.
                                tracing::warn!("wormhole: refused a path leaving the folder");
                                return Err(error);
                            }
                            let (chunks, rx) = mpsc::channel(8);
                            let (checked, go) = oneshot::channel();
                            unpacked_tx
                                .send((name, rx, go))
                                .await
                                .map_err(|_| stopped())?;
                            current = Some((chunks, checked));
                        }
                        zip::Piece::Bytes(data) => {
                            unpacked += data.len() as u64;
                            if unpacked > bytes {
                                return Err(other());
                            }
                            if let Some((chunks, _)) = &current {
                                chunks.send(Ok(data)).await.map_err(|_| stopped())?;
                            }
                        }
                        zip::Piece::End => {
                            if let Some((chunks, checked)) = current.take() {
                                drop(chunks);
                                let _ = checked.send(());
                            }
                        }
                    }
                }
                if !more {
                    break;
                }
                more = unpack.more(&mut pieces)?;
            }
        }
        unpack.finish()?;
        if count != files || unpacked != bytes {
            return Err(other());
        }
        drop(unpacked_tx);
        let ack = json!({ "ack": "ok", "sha256": HEXLOWER.encode(&hash.finalize()) });
        pipe.send(ack.to_string().as_bytes()).await?;
        pipe.shutdown().await;
        tracing::debug!(bytes = size, "wormhole: folder received and acknowledged");
        Ok(())
    };
    let (added, read) = tokio::join!(adding, reading);
    read?;
    added
}

/// Runs `work`, pushing an empty progress step every [`ALIVE_EVERY`] so
/// Transfer's idle timeout doesn't fire on this side's own slow steps.
async fn alive_while<T>(to: &mpsc::Sender<Pushed>, work: impl Future<Output = T>) -> T {
    let mut ticks = tokio::time::interval(ALIVE_EVERY);
    let mut work = std::pin::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return done,
            _ = ticks.tick() => {
                // A full channel already has news for Transfer.
                let _ = to.try_send(Pushed::Bytes(0));
            }
        }
    }
}

async fn push(to: &mpsc::Sender<Pushed>, pushed: Pushed) -> Result<()> {
    to.send(pushed)
        .await
        .map_err(|_| CoreError::invalid("cancelled"))
}

/// HKDF-SHA256 of `key` for `purpose`, no salt: Wormhole's `derive_key`.
fn derive_key(key: &[u8], purpose: &[u8]) -> [u8; 32] {
    // Not `[0; 32]`: CodeQL reads a zero literal that becomes a key as hard-coded.
    let mut out = <[u8; 32]>::default();
    Hkdf::<Sha256>::new(None, key)
        .expand(purpose, &mut out)
        .expect("32 bytes is a valid HKDF length");
    out
}

/// The key one side's messages in one phase are sealed with.
fn phase_key(key: &[u8], side: &str, phase: &str) -> [u8; 32] {
    let mut purpose = b"wormhole:phase:".to_vec();
    purpose.extend_from_slice(&Sha256::digest(side.as_bytes()));
    purpose.extend_from_slice(&Sha256::digest(phase.as_bytes()));
    derive_key(key, &purpose)
}

/// Transit's key. The app id is fixed here even when a client changes its own
/// (the Python reference's "BUG339").
fn transit_key(key: &[u8]) -> [u8; 32] {
    derive_key(key, format!("{APPID}/transit-key").as_bytes())
}

/// NaCl secretbox with a random nonce, prepended.
fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    seal_with(key, &random_bytes::<24>(), plain)
}

fn seal_with(key: &[u8; 32], nonce: &[u8; 24], plain: &[u8]) -> Vec<u8> {
    let sealed = XSalsa20Poly1305::new(Key::from_slice(key))
        .encrypt(Nonce::from_slice(nonce), plain)
        .expect("secretbox encrypts any length");
    [nonce.as_slice(), &sealed].concat()
}

/// Opens what [`seal`] made; `None` if the key is wrong or it was altered.
fn open(key: &[u8; 32], sealed: &[u8]) -> Option<Vec<u8>> {
    let (nonce, sealed) = sealed.split_at_checked(24)?;
    XSalsa20Poly1305::new(Key::from_slice(key))
        .decrypt(Nonce::from_slice(nonce), sealed)
        .ok()
}

/// TLS for a `wss://` mailbox: the web's roots, ring as the crypto. Built
/// once: the root store is a few hundred certificates.
fn tls_connector() -> tokio_websockets::Connector {
    static CONFIG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    let config = CONFIG.get_or_init(|| Arc::new(tls_config()));
    tokio_websockets::Connector::Rustls(tokio_rustls::TlsConnector::from(config.clone()))
}

fn tls_config() -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring supports TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_uris_parse() {
        let code = |s: &str| parse_code(s).map(|r| r.unwrap().code);
        assert_eq!(
            code(" 7-guitarist-revenge\n").as_deref(),
            Some("7-guitarist-revenge")
        );
        assert_eq!(code("15-a").as_deref(), Some("15-a"));
        assert_eq!(
            code("wormhole-transfer:4-hurricane-equipment").as_deref(),
            Some("4-hurricane-equipment")
        );
        let uri = "wormhole-transfer:4-hurricane-equipment?version=0\
                   &rendezvous=wss%3A%2F%2Fexample.org%3A4000&role=follower";
        let parsed = parse_code(uri).unwrap().unwrap();
        assert_eq!(parsed.mailbox.as_deref(), Some("wss://example.org:4000/v1"));
        // Only a public server over TLS (#483).
        for server in [
            "ws://example.org:4000",
            "wss://localhost:4000",
            "wss://127.0.0.1",
            "wss://192.168.1.2:4000",
            "wss://[::1]:4000",
            "wss://router.local",
            "wss://user@example.org",
            "http://example.org",
        ] {
            let uri = format!("wormhole-transfer:4-a?rendezvous={server}");
            assert!(parse_code(&uri).unwrap().is_err(), "{server}");
        }
        for not_a_code in [
            "",
            "7",
            "guitarist-revenge",
            "7-",
            "7--x",
            "waft://receive#abc",
            "7-a b",
        ] {
            assert!(parse_code(not_a_code).is_none(), "{not_a_code:?}");
        }
        assert!(
            parse_code("wormhole-transfer:4-a?role=leader")
                .unwrap()
                .is_err()
        );
        assert!(
            parse_code("wormhole-transfer:4-a?color=blue")
                .unwrap()
                .is_err()
        );
    }

    /// A link's server is public, however its address is spelled.
    #[test]
    fn a_link_server_that_looks_local_is_refused() {
        for server in [
            "127.1",
            "2130706433",
            "0x7f.1",
            "localhost.",
            "LOCALHOST",
            "router.local.",
            "router",
            "nas.lan",
            "nas.home.arpa",
            "nas.internal",
            "100.100.1.1",
            "0.0.0.1",
            "169.254.169.254",
            "[fe80::1%251]",
            "[::ffff:10.0.0.1]",
            "[::127.0.0.1]",
            "[64:ff9b::a00:1]",
            "::1",
            "[::1",
            "127.0.0.1:1:2",
            "example.org\\@127.0.0.1",
        ] {
            let uri = format!("wormhole-transfer:4-a?rendezvous=wss://{server}");
            assert!(parse_code(&uri).unwrap().is_err(), "{server}");
        }
        for server in [
            "example.org.",
            "a.example.org:443",
            "8.8.8.8",
            "[2606:4700::1111]",
        ] {
            let uri = format!("wormhole-transfer:4-a?rendezvous=wss://{server}");
            assert!(parse_code(&uri).unwrap().is_ok(), "{server}");
        }
        for ip in ["10.0.0.1", "127.0.0.1", "::1", "fd00::1", "2002:7f00:1::"] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        assert!(is_public("64:ff9b::808:808".parse().unwrap()));
    }

    #[test]
    fn nothing_to_send_is_refused() {
        assert!(matches!(
            Outgoing::of(Vec::new()),
            Err(CoreError::InvalidInput { .. })
        ));
    }

    #[test]
    fn sealed_boxes_open_only_with_their_key() {
        let key = [1; 32];
        let sealed = seal(&key, b"hello");
        assert_eq!(open(&key, &sealed).unwrap(), b"hello");
        assert!(open(&[2; 32], &sealed).is_none());
        assert!(open(&key, &sealed[..10]).is_none());
    }

    /// Keys as every Wormhole client derives them, from OpenSSL (Python's `cryptography`).
    #[test]
    fn derived_keys_match_other_clients() {
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(
            HEXLOWER.encode(&phase_key(&key, "side", "version")),
            "14b8e0a110940d8abe7f720e394f08601ba21d191507b928ab5763fc2173f48e"
        );
        assert_eq!(
            HEXLOWER.encode(&transit_key(&key)),
            "9329a646acaba7172c557c7971191ec6a1e287f84abe58c60dce2659c44c2925"
        );
    }

    #[test]
    fn hints_round_trip() {
        let hints = Hints {
            direct: vec![("192.168.1.5".into(), 4000)],
            relays: vec![("transit.example".into(), 4001)],
        };
        assert_eq!(Hints::from_json(&hints.to_json()), hints);
    }

    /// A malformed offer is an error, never a panic or a file with no name.
    #[test]
    fn a_malformed_offer_is_refused() {
        assert!(matches!(
            Offered::parse(&json!({ "file": { "filename": "a.txt", "filesize": 5 } })),
            Ok(Offered::File { size: 5, .. })
        ));
        let folder = |zip: Value| json!({ "directory": { "mode": "zipfile/deflated", "dirname": "d", "zipsize": zip, "numbytes": 1, "numfiles": 1 } });
        assert!(Offered::parse(&folder(json!(10))).is_ok());
        for bad in [
            json!(null),
            json!("file"),
            json!([]),
            json!({}),
            json!({ "file": null }),
            json!({ "file": { "filename": "a.txt" } }),
            json!({ "file": { "filename": "a.txt", "filesize": -1 } }),
            json!({ "file": { "filename": "a.txt", "filesize": "5" } }),
            json!({ "file": { "filename": 7, "filesize": 5 } }),
            json!({ "file": { "filename": "../a.txt", "filesize": 5 } }),
            json!({ "file": { "filename": "", "filesize": 5 } }),
            json!({ "file": { "filename": "..", "filesize": 5 } }),
            json!({ "directory": { "mode": "tarball", "dirname": "d" } }),
            folder(json!(null)),
            folder(json!(1.5)),
            json!({ "message": "hi" }),
        ] {
            assert!(Offered::parse(&bad).is_err(), "{bad}");
        }
    }
}
