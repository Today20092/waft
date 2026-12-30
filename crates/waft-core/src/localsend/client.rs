//! The LocalSend HTTP client: `/register` to answer an announcement, and the
//! upload API to send. Transfer maps the steps to its own states.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use iroh_blobs::Hash;
use iroh_blobs::api::Store;
use n0_future::task::AbortHandle;
use n0_future::{BufferedStreamExt, StreamExt};
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::sync::oneshot::{self, error::TryRecvError};
use tokio::time::timeout;

use super::{API, Info, LocalSend, Peer, encode};
use crate::error::{CoreError, Result};
use crate::platform::lock;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long an answer, or an upload, may go without progress: the server's
/// body timeout. Short in tests, so a stall shows in seconds.
#[cfg(not(test))]
const IDLE: Duration = Duration::from_secs(30);
#[cfg(test)]
const IDLE: Duration = Duration::from_secs(3);
/// How long the person on the other device may take to choose.
const CHOOSE_WAIT: Duration = Duration::from_secs(10 * 60);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// Files uploading at once, each on its own connection.
const UPLOADS_AT_ONCE: usize = 4;
const MAX_ANSWER: usize = 4 << 20;
/// The longest session id or file token a receiver may hand out: they go into
/// the path of every upload.
const MAX_SECRET: usize = 256;

/// One file to upload, already in the blob store.
pub(crate) struct OutFile {
    pub name: String,
    pub hash: Hash,
    pub size: u64,
}

/// How an upload is going.
pub(crate) enum Step {
    /// Asked; the person on the other device is choosing.
    Waiting,
    /// Accepted; bytes are moving.
    Sending,
    /// Bytes sent so far, of the files the receiver accepted.
    Progress { done: u64, total: u64 },
    /// The device has this file, by its place in the list, whole.
    Taken(usize),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Accepted {
    session_id: String,
    #[serde(default)]
    files: HashMap<String, String>,
}

/// What the receiver said to `/prepare-upload`.
enum Answer {
    Accepted(Accepted),
    /// Nothing needed sending.
    Nothing,
    Declined,
}

type Body = UnsyncBoxBody<Bytes, std::io::Error>;
type Sender = hyper::client::conn::http1::SendRequest<Body>;

/// Requests to one device over HTTP/1.1 connections it keeps open between
/// requests; a device that closes after each answer gets a new one each time.
#[derive(Clone)]
struct Client {
    peer: Peer,
    tls: tokio_rustls::TlsConnector,
    /// Connections free for another request once their last answer is read.
    idle: Arc<Mutex<Vec<Sender>>>,
}

impl Client {
    fn new(local: &LocalSend, peer: &Peer) -> Result<Self> {
        Ok(Self {
            peer: peer.clone(),
            tls: local.identity.client_config(&peer.fingerprint)?.into(),
            idle: Arc::default(),
        })
    }

    async fn dial(&self) -> Result<Sender> {
        let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(self.peer.addr))
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))?
            .map_err(CoreError::network)?;
        let _ = tcp.set_nodelay(true);
        let name = rustls::pki_types::ServerName::IpAddress(self.peer.addr.ip().into());
        let io = timeout(CONNECT_TIMEOUT, self.tls.connect(name, tcp))
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))?
            .map_err(CoreError::network)?;
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
            .await
            .map_err(CoreError::network)?;
        // Ends once the device closes it, or every sender for it is dropped.
        n0_future::task::spawn(async move {
            let _ = conn.await;
        });
        Ok(sender)
    }

    async fn post(&self, path: &str, body: Body, length: u64) -> Result<Response<Incoming>> {
        let mut request = Request::post(path)
            .header(hyper::header::HOST, self.peer.addr.to_string())
            .header(hyper::header::CONTENT_LENGTH, length)
            .body(body)
            .map_err(CoreError::network)?;
        loop {
            let (mut sender, reused) = match self.take_idle().await {
                Some(sender) => (sender, true),
                None => (self.dial().await?, false),
            };
            match sender.try_send_request(request).await {
                Ok(response) => {
                    // Free for the next request once this answer is read.
                    lock(&self.idle).push(sender);
                    return Ok(response);
                }
                Err(mut error) => match error.take_message() {
                    // A kept connection the device closed meanwhile: the
                    // request never went out, so it goes on a new one.
                    Some(back) if reused => request = back,
                    _ => return Err(CoreError::network(error.into_error())),
                },
            }
        }
    }

    /// A kept connection, once its last answer is read. One the device
    /// closed (it answered `Connection: close`, or hung up) is dropped.
    async fn take_idle(&self) -> Option<Sender> {
        loop {
            let mut sender = lock(&self.idle).pop()?;
            if sender.ready().await.is_ok() {
                return Some(sender);
            }
        }
    }

    /// Posts `value` and waits up to `wait` for the answer's head.
    async fn post_json(
        &self,
        path: &str,
        value: &impl serde::Serialize,
        wait: Duration,
    ) -> Result<Response<Incoming>> {
        let bytes = Bytes::from(serde_json::to_vec(value).map_err(CoreError::network)?);
        let length = bytes.len() as u64;
        let body = Full::new(bytes)
            .map_err(|never| match never {})
            .boxed_unsync();
        within(wait, self.post(path, body, length)).await
    }
}

/// `request`, or an error once `wait` passes. Dropping a request closes its
/// connection.
async fn within<T>(wait: Duration, request: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(wait, request)
        .await
        .map_err(|_| CoreError::network("the device stopped answering"))?
}

async fn read_json<T: serde::de::DeserializeOwned>(response: Response<Incoming>) -> Result<T> {
    let collect = async {
        Limited::new(response.into_body(), MAX_ANSWER)
            .collect()
            .await
            .map_err(CoreError::network)
    };
    let bytes = within(IDLE, collect).await?.to_bytes();
    serde_json::from_slice(&bytes)
        .map_err(|_| CoreError::network("the device's answer is unreadable"))
}

impl LocalSend {
    /// Introduces this device to `peer` (the answer to its announcement).
    pub(crate) async fn register(&self, me: &Info, peer: &Peer) -> Result<Info> {
        let client = Client::new(self, peer)?;
        let response = client
            .post_json(&format!("{API}/register"), me, IDLE)
            .await?;
        if response.status() != StatusCode::OK {
            return Err(CoreError::network(format!(
                "the device answered {}",
                response.status()
            )));
        }
        read_json(response).await
    }

    /// Sends `files` with the upload API. `Ok(false)`: the person declined.
    /// Dropping the future mid-way tells the device the send is cancelled.
    pub(crate) async fn upload(
        &self,
        me: &Info,
        peer: &Peer,
        store: &Store,
        files: Vec<OutFile>,
        mut step: impl FnMut(Step),
    ) -> Result<bool> {
        let client = Client::new(self, peer)?;
        let listing: HashMap<String, serde_json::Value> = files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let meta = serde_json::json!({
                    "id": i.to_string(),
                    "fileName": f.name,
                    "size": f.size,
                    "fileType": "application/octet-stream",
                });
                (i.to_string(), meta)
            })
            .collect();
        step(Step::Waiting);
        let prepare = serde_json::json!({ "info": me, "files": listing });
        // Armed before the answer: a send cancelled while the person chooses
        // still tells the device, once the session id arrives.
        let (armed, session) = oneshot::channel();
        let asking = {
            let client = client.clone();
            n0_future::task::spawn(async move {
                let response = client
                    .post_json(&format!("{API}/prepare-upload"), &prepare, CHOOSE_WAIT)
                    .await?;
                let accepted: Accepted = match response.status() {
                    StatusCode::OK => read_accepted(response).await?,
                    // Nothing needed sending.
                    StatusCode::NO_CONTENT => return Ok(Answer::Nothing),
                    StatusCode::FORBIDDEN => return Ok(Answer::Declined),
                    StatusCode::UNAUTHORIZED => return Err(CoreError::PinRequired),
                    StatusCode::CONFLICT => return Err(CoreError::Busy),
                    other => {
                        return Err(CoreError::network(format!("the device answered {other}")));
                    }
                };
                let _ = armed.send(accepted.session_id.clone());
                Ok(Answer::Accepted(accepted))
            })
        };
        let mut cancel = CancelOnDrop(Some((client.clone(), session, asking.abort_handle())));
        let accepted = match asking.await {
            Ok(Ok(Answer::Accepted(accepted))) => accepted,
            Ok(Ok(Answer::Nothing)) => return Ok(true),
            Ok(Ok(Answer::Declined)) => return Ok(false),
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err(CoreError::network("the send stopped")),
        };
        step(Step::Sending);
        // The receiver may take only some files; only those count.
        let total = files
            .iter()
            .enumerate()
            .filter(|(i, _)| accepted.files.contains_key(&i.to_string()))
            .map(|(_, f)| f.size)
            .sum();
        let sent = Arc::new(AtomicU64::new(0));
        // Each upload owns what it needs: borrowing here trips the compiler's
        // `Send` check on the spawned transfer.
        let session: Arc<str> = encode(&accepted.session_id).into();
        let uploads: Vec<_> = files
            .iter()
            .enumerate()
            .filter_map(|(i, file)| {
                let token = accepted.files.get(&i.to_string())?;
                let (client, size) = (client.clone(), file.size);
                let (session, token) = (session.clone(), token.clone());
                let read = Arc::new(AtomicU64::new(0));
                let body = file_body(store, file.hash, sent.clone(), read.clone());
                Some(async move {
                    // Built when its turn comes, so only a few exist.
                    let path = format!(
                        "{API}/upload?sessionId={session}&fileId={i}&token={}",
                        encode(&token)
                    );
                    check_upload(client.post(&path, body, size).await?)?;
                    // An OK before the last byte proves nothing.
                    if read.load(Ordering::Relaxed) < size {
                        return Err(CoreError::network(
                            "the device answered before it had the file",
                        ));
                    }
                    Ok::<_, CoreError>(i)
                })
            })
            .collect();
        let mut uploads = n0_future::stream::iter(uploads).buffered_unordered(UPLOADS_AT_ONCE);
        let mut tick = tokio::time::interval(PROGRESS_EVERY);
        // A receiver that stops reading, or never answers, stalls here.
        let (mut seen, mut moved) = (0, tokio::time::Instant::now());
        loop {
            tokio::select! {
                uploaded = uploads.next() => match uploaded {
                    Some(result) => step(Step::Taken(result?)),
                    None => break,
                },
                _ = tick.tick() => {
                    let now = sent.load(Ordering::Relaxed);
                    if now != seen {
                        (seen, moved) = (now, tokio::time::Instant::now());
                    } else if moved.elapsed() >= IDLE {
                        return Err(CoreError::network("the device stopped receiving"));
                    }
                    step(Step::Progress { done: now.min(total), total });
                }
            }
        }
        step(Step::Progress { done: total, total });
        cancel.0 = None;
        Ok(true)
    }
}

/// A yes to `/prepare-upload`, with a session id and tokens of sane length.
async fn read_accepted(response: Response<Incoming>) -> Result<Accepted> {
    let accepted: Accepted = read_json(response).await?;
    let tokens = accepted.files.values().map(String::len);
    if tokens.chain([accepted.session_id.len()]).max() > Some(MAX_SECRET) {
        return Err(CoreError::network("the device's answer is unreadable"));
    }
    Ok(accepted)
}

/// What a device's answer to one upload means.
fn check_upload(response: Response<Incoming>) -> Result<()> {
    match response.status() {
        StatusCode::OK => Ok(()),
        StatusCode::UNPROCESSABLE_ENTITY => {
            Err(CoreError::network("a file arrived damaged on the device"))
        }
        StatusCode::FORBIDDEN | StatusCode::CONFLICT => {
            Err(CoreError::network("the device stopped the transfer"))
        }
        other => Err(CoreError::network(format!("the device answered {other}"))),
    }
}

/// A file's bytes from the store, counting what has been read: of all files in
/// `sent`, of this one in `read`.
fn file_body(store: &Store, hash: Hash, sent: Arc<AtomicU64>, read: Arc<AtomicU64>) -> Body {
    let chunks = crate::transfer::blob_bytes(store, hash).map(move |chunk| {
        let chunk = chunk?;
        sent.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        read.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        Ok(Frame::data(chunk))
    });
    BodyExt::boxed_unsync(StreamBody::new(chunks))
}

/// Tells the device a send stopped half-way, unless defused: by its session id,
/// or without one while the person there is still choosing.
struct CancelOnDrop(Option<(Client, oneshot::Receiver<String>, AbortHandle)>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let Some((client, mut session, asking)) = self.0.take() else {
            return;
        };
        n0_future::task::spawn(async move {
            let cancel = async |query: String| {
                let path = format!("{API}/cancel{query}");
                let empty = Full::new(Bytes::new())
                    .map_err(|never| match never {})
                    .boxed_unsync();
                let _ = within(IDLE, client.post(&path, empty, 0)).await;
            };
            let id = match session.try_recv() {
                Ok(id) => id,
                // Declined or never answered: there's no session to cancel.
                Err(TryRecvError::Closed) => return,
                Err(TryRecvError::Empty) => {
                    cancel(String::new()).await;
                    // A yes that crossed it is cancelled by name; otherwise the
                    // question's connection closes with its task.
                    let id = session.try_recv();
                    asking.abort();
                    match id {
                        Ok(id) => id,
                        Err(_) => return,
                    }
                }
            };
            cancel(format!("?sessionId={}", encode(&id))).await;
        });
    }
}
