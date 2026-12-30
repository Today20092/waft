//! The LocalSend HTTPS server: `/register` and `/info` for discovery, and the
//! upload API (`/prepare-upload`, `/upload`, `/cancel`) for receiving. What to
//! do with an offer is Transfer's job; this only speaks HTTP.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use iroh_blobs::api::TempTag;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc, oneshot};

use super::{API, Info, PORT, Peer, query, tls};
use crate::Inner;
use crate::net::is_local;
use crate::platform::lock;
use crate::settings::Discoverability;
use crate::text::safe_relative_path;
use crate::transfer::{Pushed, UNWRITTEN};

/// Caps on what a sender may ask: JSON bodies (previews make them big), files
/// per offer (as for Waft shares), and connections at once, in all and from
/// one address.
const MAX_JSON: usize = 4 << 20;
const MAX_FILES: usize = 32 * 1024;
const MAX_CONNECTIONS: usize = 32;
/// Room for a sender's four uploads at once plus connections it keeps open.
const MAX_CONNECTIONS_PER_IP: usize = 8;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A sender that stops sending headers, or body bytes, this long is dropped,
/// so idle connections can't hold every slot.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Also how long a connection lasts unless its address has the session. Short
/// in tests, so both show in seconds.
#[cfg(not(test))]
const BODY_IDLE: Duration = Duration::from_secs(30);
#[cfg(test)]
const BODY_IDLE: Duration = Duration::from_secs(3);
/// What a sender must move in each `BODY_IDLE`, but for the rest of a file.
const LEAST: u64 = 16 * 1024;

type Reply = Response<Full<Bytes>>;

/// The upload session in progress: who may upload which files.
pub(crate) struct Session {
    id: String,
    ip: IpAddr,
    accepted: bool,
    files: HashMap<String, Expected>,
    to_transfer: mpsc::Sender<Pushed>,
    /// Dropped with the session, which ends a question still open.
    _open: oneshot::Sender<()>,
}

impl Session {
    /// Transfer drops its end when the receive ends.
    fn live(&self) -> bool {
        !self.to_transfer.is_closed()
    }
}

#[derive(Clone)]
struct Expected {
    token: String,
    name: String,
    size: u64,
    sha256: Option<String>,
    started: bool,
}

#[derive(Deserialize)]
struct Prepare {
    info: Info,
    files: HashMap<String, FileMeta>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileMeta {
    id: String,
    file_name: String,
    size: u64,
    #[serde(default)]
    sha256: Option<String>,
}

/// Listens on the LocalSend port, or on any port when it's taken (a LocalSend
/// app on this computer): announcements carry the port.
pub(super) async fn bind() -> std::io::Result<TcpListener> {
    match TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)).await {
        Ok(listener) => Ok(listener),
        Err(_) => TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await,
    }
}

pub(super) async fn serve(
    listener: TcpListener,
    tls: Arc<rustls::ServerConfig>,
    inner: Weak<Inner>,
) {
    let acceptor = tokio_rustls::TlsAcceptor::from(tls);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let per_ip = Arc::new(Mutex::new(HashMap::<IpAddr, usize>::new()));
    loop {
        let Ok((tcp, remote)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let ip = remote.ip().to_canonical();
        // Not from this network, or full: drop the connection rather than queue it.
        if !is_local(ip) {
            continue;
        }
        let Some(from_ip) = IpSlot::take(&per_ip, ip) else {
            continue;
        };
        // The device whose offer is open or accepted gets in also when every
        // slot is taken; its own cap still counts.
        let permit = slots.clone().try_acquire_owned().ok();
        if permit.is_none() && !in_session(&inner, ip) {
            continue;
        }
        let (acceptor, inner) = (acceptor.clone(), inner.clone());
        n0_future::task::spawn(async move {
            let _slots = (permit, from_ip);
            let Ok(Ok(stream)) =
                tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await
            else {
                return;
            };
            let client = stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|certs| certs.first())
                .map(|cert| tls::fingerprint_of(cert));
            let ours = inner.clone();
            let uploading = Arc::new(AtomicBool::new(false));
            let busy = uploading.clone();
            let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                let (inner, client, busy) = (ours.clone(), client.clone(), busy.clone());
                async move {
                    busy.store(req.uri().path().ends_with("/upload"), Ordering::Relaxed);
                    let reply = handle(inner, ip, client, req).await;
                    busy.store(false, Ordering::Relaxed);
                    Ok::<_, std::convert::Infallible>(reply)
                }
            });
            // Kept open between requests: a sender reuses it for the next file.
            let serving = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service);
            // Unless the session is this address's, a connection lasts one idle
            // period, and one more to finish what it is at. A file on its way
            // goes on when hiding this device ends the session: `LEAST` bounds it.
            let mut serving = std::pin::pin!(serving);
            let mut closing = false;
            loop {
                tokio::select! {
                    _ = &mut serving => break,
                    () = tokio::time::sleep(BODY_IDLE) => {}
                }
                if !uploading.load(Ordering::Relaxed) && !in_session(&inner, ip) {
                    if closing {
                        break;
                    }
                    closing = true;
                    serving.as_mut().graceful_shutdown();
                }
            }
        });
    }
}

/// Whether the open or accepted offer is from `ip`.
fn in_session(inner: &Weak<Inner>, ip: IpAddr) -> bool {
    inner.upgrade().is_some_and(|inner| {
        let session = lock(&inner.localsend.session);
        session.as_ref().is_some_and(|s| s.ip == ip && s.live())
    })
}

/// Counts an offer against its address unless the person said yes, also when
/// the sender gives up and this is dropped mid-question.
struct Asked<'a> {
    inner: &'a Inner,
    ip: IpAddr,
    yes: bool,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        let mut unaccepted = lock(&self.inner.localsend.unaccepted);
        if self.yes {
            unaccepted.forget(self.ip);
        } else {
            unaccepted.add(self.ip, "", Instant::now());
        }
    }
}

/// A connection counted against its address's cap; freed when dropped.
struct IpSlot {
    counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
    ip: IpAddr,
}

impl IpSlot {
    fn take(counts: &Arc<Mutex<HashMap<IpAddr, usize>>>, ip: IpAddr) -> Option<Self> {
        let mut map = lock(counts);
        let n = map.entry(ip).or_insert(0);
        if *n >= MAX_CONNECTIONS_PER_IP {
            return None;
        }
        *n += 1;
        Some(Self {
            counts: counts.clone(),
            ip,
        })
    }
}

impl Drop for IpSlot {
    fn drop(&mut self) {
        let mut map = lock(&self.counts);
        if let Some(n) = map.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

async fn handle(
    inner: Weak<Inner>,
    ip: IpAddr,
    client: Option<String>,
    req: Request<Incoming>,
) -> Reply {
    let Some(inner) = inner.upgrade() else {
        return status(StatusCode::SERVICE_UNAVAILABLE);
    };
    // The listener only runs while visible to everyone; this closes the gap
    // while it stops.
    if inner.settings.get().discoverability != Discoverability::Everyone {
        return status(StatusCode::FORBIDDEN);
    }
    let path = req
        .uri()
        .path()
        .strip_prefix(API)
        .unwrap_or_default()
        .to_owned();
    let params = query(req.uri().query());
    let param = |name: &str| {
        params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    match (req.method().clone(), path.as_str()) {
        (Method::GET, "/info") => json(&inner.localsend_info(None)),
        (Method::POST, "/register") => {
            let Some(mut info) = read_json::<Info>(req.into_body()).await else {
                return status(StatusCode::BAD_REQUEST);
            };
            // The certificate proves who it is; the body only claims it.
            let proven = client.is_some();
            if let Some(fingerprint) = client {
                info.fingerprint = fingerprint;
            }
            if !info.has_fingerprint() {
                return status(StatusCode::BAD_REQUEST);
            }
            if proven
                || inner
                    .localsend
                    .news(&info.fingerprint, Peer::of(&info, ip).addr)
            {
                inner.nearby.saw_localsend(&info, ip, proven);
            }
            json(&inner.localsend_info(None))
        }
        (Method::POST, "/prepare-upload") => prepare(&inner, ip, client, req.into_body()).await,
        (Method::POST, "/upload") => {
            let (Some(session), Some(file), Some(token)) =
                (param("sessionId"), param("fileId"), param("token"))
            else {
                return status(StatusCode::BAD_REQUEST);
            };
            upload(&inner, ip, (&session, &file, &token), req.into_body()).await
        }
        (Method::POST, "/cancel") => {
            let tx = {
                let mut session = lock(&inner.localsend.session);
                // Until the yes there's no session id to name, and LocalSend
                // sends none.
                let ours = session.as_ref().is_some_and(|s| {
                    s.ip == ip && param("sessionId").map_or(!s.accepted, |id| id == s.id)
                });
                if ours {
                    session.take().map(|s| s.to_transfer)
                } else {
                    None
                }
            };
            if let Some(tx) = tx {
                let _ = tx.send(Pushed::Stopped).await;
            }
            status(StatusCode::OK)
        }
        _ => status(StatusCode::NOT_FOUND),
    }
}

/// Asks the user (through Transfer) and answers once they have: the session
/// and file tokens, or `403` when declined.
async fn prepare(inner: &Arc<Inner>, ip: IpAddr, client: Option<String>, body: Incoming) -> Reply {
    let Some(Prepare { mut info, files }) = read_json::<Prepare>(body).await else {
        return status(StatusCode::BAD_REQUEST);
    };
    let proven = client.is_some();
    if let Some(fingerprint) = client {
        info.fingerprint = fingerprint;
    }
    // Every name must be safe to save and unique; a folder arrives as
    // "folder/sub/file" names.
    let mut names = HashSet::new();
    let valid = info.has_fingerprint()
        && !files.is_empty()
        && files.len() <= MAX_FILES
        && files.iter().all(|(key, f)| {
            *key == f.id && safe_relative_path(&f.file_name).is_ok() && names.insert(&f.file_name)
        })
        // The sizes are the sender's word: their sum must fit.
        && files
            .values()
            .try_fold(0u64, |sum, f| sum.checked_add(f.size))
            .is_some();
    if !valid {
        return status(StatusCode::BAD_REQUEST);
    }
    let id = token();
    let (to_transfer, pushed) = mpsc::channel(64);
    let expected: HashMap<String, Expected> = files
        .into_values()
        .map(|f| {
            let expected = Expected {
                token: token(),
                name: f.file_name,
                size: f.size,
                sha256: f.sha256.filter(|s| !s.is_empty()),
                started: false,
            };
            (f.id, expected)
        })
        .collect();
    let listing = expected
        .values()
        .map(|f| (f.name.clone(), f.size))
        .collect();
    let (open, ended) = oneshot::channel();
    {
        let mut session = lock(&inner.localsend.session);
        if session.as_ref().is_some_and(Session::live) {
            return status(StatusCode::CONFLICT);
        }
        if lock(&inner.localsend.unaccepted).full(ip, Instant::now()) {
            return status(StatusCode::TOO_MANY_REQUESTS);
        }
        *session = Some(Session {
            id: id.clone(),
            ip,
            accepted: false,
            files: expected,
            to_transfer,
            _open: open,
        });
    }
    let mut asked = Asked {
        inner,
        ip,
        yes: false,
    };
    // Listed first, so the question can name the sender.
    let device = inner.nearby.saw_localsend(&info, ip, proven);
    let (answer, mut accepted) = mpsc::channel(1);
    inner.receive_pushed(device, listing, answer, pushed);
    // A `/cancel` or going hidden ends the question: dropping `accepted` says so.
    let accepted = tokio::select! {
        yes = accepted.recv() => yes.unwrap_or(false),
        _ = ended => false,
    };
    asked.yes = accepted;
    let mut session = lock(&inner.localsend.session);
    match session.as_mut() {
        Some(s) if s.id == id && accepted && s.live() => {
            s.accepted = true;
            let tokens: HashMap<_, _> = s
                .files
                .iter()
                .map(|(file, f)| (file.clone(), f.token.clone()))
                .collect();
            json(&serde_json::json!({ "sessionId": id, "files": tokens }))
        }
        Some(s) => {
            if s.id == id {
                session.take();
            }
            status(StatusCode::FORBIDDEN)
        }
        None => status(StatusCode::FORBIDDEN),
    }
}

/// Receives one file of the accepted session into the blob store.
async fn upload(
    inner: &Arc<Inner>,
    ip: IpAddr,
    (session, file, token): (&str, &str, &str),
    body: Incoming,
) -> Reply {
    let (to_transfer, expected) = {
        let mut current = lock(&inner.localsend.session);
        let Some(s) = current.as_mut().filter(|s| s.live() && s.accepted) else {
            return status(StatusCode::CONFLICT);
        };
        if s.id != session || s.ip != ip {
            return status(StatusCode::FORBIDDEN);
        }
        let Some(f) = s
            .files
            .get_mut(file)
            .filter(|f| f.token == token && !f.started)
        else {
            return status(StatusCode::FORBIDDEN);
        };
        f.started = true;
        (s.to_transfer.clone(), f.clone())
    };
    match receive_file(inner, body, &expected, &to_transfer).await {
        Ok(tag) => {
            let file = Pushed::File {
                name: expected.name,
                tag,
            };
            if to_transfer.send(file).await.is_ok() {
                status(StatusCode::OK)
            } else {
                status(StatusCode::CONFLICT)
            }
        }
        Err(code) => {
            // A file that didn't arrive fails the receive now, rather than
            // leaving it waiting for bytes that won't come. CONFLICT: the
            // receive already ended.
            if code != StatusCode::CONFLICT {
                let error = match code {
                    StatusCode::UNPROCESSABLE_ENTITY => crate::CoreError::invalid(
                        "a file arrived damaged (its checksum didn't match)",
                    ),
                    StatusCode::INTERNAL_SERVER_ERROR => crate::CoreError::storage(UNWRITTEN),
                    _ => crate::CoreError::network("a file didn't arrive whole"),
                };
                let _ = to_transfer.send(Pushed::Failed(error)).await;
            }
            status(code)
        }
    }
}

/// Streams a body into the store, counting bytes for progress and checking
/// the size and, when the sender gave one, the SHA-256.
async fn receive_file(
    inner: &Inner,
    mut body: Incoming,
    file: &Expected,
    to_transfer: &mpsc::Sender<Pushed>,
) -> Result<TempTag, StatusCode> {
    let (chunks, rx) = mpsc::channel::<std::io::Result<Bytes>>(8);
    let stream =
        n0_future::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|c| (c, rx)) });
    let adding = async {
        inner
            .node
            .blobs
            .inbox()
            .add_stream(stream)
            .await
            .temp_tag()
            .await
    };
    let reading = async move {
        let mut hasher = file.sha256.as_ref().map(|_| Sha256::new());
        let mut got = 0u64;
        let mut owed = LEAST.min(file.size);
        let mut until = tokio::time::Instant::now() + BODY_IDLE;
        loop {
            let frame = tokio::time::timeout_at(until, body.frame())
                .await
                .map_err(|_| StatusCode::REQUEST_TIMEOUT)?;
            let Some(frame) = frame else { break };
            let frame = frame.map_err(|_| StatusCode::BAD_REQUEST)?;
            let Ok(data) = frame.into_data() else {
                continue;
            };
            got += data.len() as u64;
            if got > file.size {
                return Err(StatusCode::BAD_REQUEST);
            }
            if let Some(hasher) = hasher.as_mut() {
                hasher.update(&data);
            }
            let storing = tokio::time::Instant::now();
            let len = data.len() as u64;
            // The receive ended (cancelled here): stop taking bytes.
            if to_transfer
                .send(Pushed::Bytes(data.len() as u64))
                .await
                .is_err()
            {
                return Err(StatusCode::CONFLICT);
            }
            chunks
                .send(Ok(data))
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            // Time spent storing is not the sender's.
            until += storing.elapsed();
            owed = owed.saturating_sub(len);
            if owed == 0 {
                owed = LEAST.min(file.size - got);
                until = tokio::time::Instant::now() + BODY_IDLE;
            }
        }
        if got != file.size {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(hasher.map(|h| data_encoding::HEXLOWER.encode(&h.finalize())))
    };
    let (added, read) = tokio::join!(adding, reading);
    let digest = read?;
    let tag = added.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if let (Some(want), Some(got)) = (&file.sha256, digest)
        && !want.eq_ignore_ascii_case(&got)
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    Ok(tag)
}

/// A random session id or file token.
fn token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    data_encoding::HEXLOWER.encode(&bytes)
}

async fn read_json<T: serde::de::DeserializeOwned>(body: Incoming) -> Option<T> {
    // shortcut: one deadline for the whole JSON body rather than per read; 4 MiB
    // on a LAN takes well under it.
    let collect = Limited::new(body, MAX_JSON).collect();
    let bytes = tokio::time::timeout(BODY_IDLE, collect)
        .await
        .ok()?
        .ok()?
        .to_bytes();
    serde_json::from_slice(&bytes).ok()
}

fn json(value: &impl serde::Serialize) -> Reply {
    let body = serde_json::to_vec(value).unwrap_or_default();
    let mut reply = Response::new(Full::new(Bytes::from(body)));
    reply.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    reply
}

fn status(code: StatusCode) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::new()));
    *reply.status_mut() = code;
    reply
}
