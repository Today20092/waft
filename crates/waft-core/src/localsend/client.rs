//! The LocalSend HTTP client: `/register` to answer an announcement, and the
//! upload API to send. Transfer maps the steps to its own states.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use iroh_blobs::Hash;
use iroh_blobs::api::Store;
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::timeout;

use super::{API, Info, LocalSend, Peer, encode};
use crate::error::{CoreError, Result};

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
const CHUNK: usize = 256 * 1024;
const MAX_ANSWER: usize = 4 << 20;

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

/// Requests to one device, each on its own connection.
#[derive(Clone)]
struct Client {
    peer: Peer,
    tls: tokio_rustls::TlsConnector,
}

impl Client {
    fn new(local: &LocalSend, peer: &Peer) -> Result<Self> {
        Ok(Self {
            peer: peer.clone(),
            tls: local.identity.client_config(&peer.fingerprint)?.into(),
        })
    }

    async fn post(&self, path: &str, body: Body, length: u64) -> Result<Response<Incoming>> {
        let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(self.peer.addr))
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))?
            .map_err(CoreError::network)?;
        let name = rustls::pki_types::ServerName::IpAddress(self.peer.addr.ip().into());
        let io = timeout(CONNECT_TIMEOUT, self.tls.connect(name, tcp))
            .await
            .map_err(|_| CoreError::network("the device didn't answer"))?
            .map_err(CoreError::network)?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
            .await
            .map_err(CoreError::network)?;
        // Ends by itself once the request and its answer are done.
        n0_future::task::spawn(async move {
            let _ = conn.await;
        });
        let request = Request::post(path)
            .header(hyper::header::HOST, self.peer.addr.to_string())
            .header(hyper::header::CONTENT_LENGTH, length)
            .body(body)
            .map_err(CoreError::network)?;
        sender
            .send_request(request)
            .await
            .map_err(CoreError::network)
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
        let mut cancel = CancelOnDrop(Some((client.clone(), session)));
        let asking = {
            let client = client.clone();
            n0_future::task::spawn(async move {
                let response = client
                    .post_json(&format!("{API}/prepare-upload"), &prepare, CHOOSE_WAIT)
                    .await?;
                let accepted: Accepted = match response.status() {
                    StatusCode::OK => read_json(response).await?,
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
        let mut done = 0;
        for (i, file) in files.iter().enumerate() {
            let Some(token) = accepted.files.get(&i.to_string()) else {
                continue;
            };
            let sent = Arc::new(AtomicU64::new(0));
            let path = format!(
                "{API}/upload?sessionId={}&fileId={i}&token={}",
                encode(&accepted.session_id),
                encode(token)
            );
            let request = client.post(&path, file_body(store, file.hash, sent.clone()), file.size);
            tokio::pin!(request);
            let mut tick = tokio::time::interval(PROGRESS_EVERY);
            // A receiver that stops reading, or never answers, stalls here.
            let (mut seen, mut moved) = (0, tokio::time::Instant::now());
            let response = loop {
                tokio::select! {
                    r = &mut request => break r?,
                    _ = tick.tick() => {
                        let now = sent.load(Ordering::Relaxed);
                        if now != seen {
                            (seen, moved) = (now, tokio::time::Instant::now());
                        } else if moved.elapsed() >= IDLE {
                            return Err(CoreError::network("the device stopped receiving"));
                        }
                        step(Step::Progress { done: done + now, total });
                    }
                }
            };
            match response.status() {
                StatusCode::OK => {}
                StatusCode::UNPROCESSABLE_ENTITY => {
                    return Err(CoreError::network("a file arrived damaged on the device"));
                }
                StatusCode::FORBIDDEN | StatusCode::CONFLICT => {
                    return Err(CoreError::network("the device stopped the transfer"));
                }
                other => return Err(CoreError::network(format!("the device answered {other}"))),
            }
            done += file.size;
            step(Step::Progress { done, total });
        }
        cancel.0 = None;
        Ok(true)
    }
}

/// A file's bytes from the store, counting what has been read.
fn file_body(store: &Store, hash: Hash, sent: Arc<AtomicU64>) -> Body {
    let reader = store.reader(hash);
    let chunks = n0_future::stream::unfold(Some(reader), move |reader| {
        let sent = sent.clone();
        async move {
            let mut reader = reader?;
            let mut buf = vec![0; CHUNK];
            match reader.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    sent.fetch_add(n as u64, Ordering::Relaxed);
                    Some((Ok(Frame::data(Bytes::from(buf))), Some(reader)))
                }
                Err(e) => Some((Err(e), None)),
            }
        }
    });
    BodyExt::boxed_unsync(StreamBody::new(chunks))
}

/// Tells the device a send stopped half-way, unless defused: once its session
/// id arrives, if it hasn't yet.
struct CancelOnDrop(Option<(Client, oneshot::Receiver<String>)>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some((client, session)) = self.0.take() {
            n0_future::task::spawn(async move {
                // Declined or never answered: there's no session to cancel.
                let Ok(session) = session.await else { return };
                let path = format!("{API}/cancel?sessionId={}", encode(&session));
                let empty = Full::new(Bytes::new())
                    .map_err(|never| match never {})
                    .boxed_unsync();
                let _ = within(IDLE, client.post(&path, empty, 0)).await;
            });
        }
    }
}
