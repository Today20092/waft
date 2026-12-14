//! The phone's radios for a Peer link (ADR 0022), through `BluetoothLink.kt`.
//! The core decides; this only carries its calls there and the radios' reports
//! back.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

use jni::JNIEnv;
use jni::objects::{JByteArray, JObject, JString};
use jni::sys::jlong;
use serde::{Deserialize, Serialize};
use tauri::async_runtime::{JoinHandle, spawn, spawn_blocking};
use tokio::sync::{mpsc, oneshot, watch};
use waft_core::{BoxFuture, CoreError, HostedWifi, PeerLink, PeerLinkEvent, Result, WifiNetwork};

use crate::android::{call, call_async};

static EVENTS: OnceLock<mpsc::Sender<PeerLinkEvent>> = OnceLock::new();
/// The calls the core is answering, by `BluetoothLink`'s id.
static ANSWERING: LazyLock<Mutex<HashMap<i64, JoinHandle<()>>>> = LazyLock::new(Mutex::default);

/// Runs `with` on the calls being answered.
fn answering<T>(with: impl FnOnce(&mut HashMap<i64, JoinHandle<()>>) -> T) -> T {
    with(&mut ANSWERING.lock().unwrap_or_else(|e| e.into_inner()))
}

pub struct PhoneRadios {
    /// What the radios should show. Plugin calls wait for the main thread,
    /// which may be the one asking, so a task passes on the newest value.
    hint: watch::Sender<Option<[u8; 8]>>,
}

#[derive(Serialize)]
struct Visible {
    visible: bool,
    hint: Option<String>,
}

#[derive(Serialize)]
struct CallArgs {
    id: u64,
    peer: String,
    request: String,
}

#[derive(Deserialize)]
struct Answered {
    answer: String,
}

#[derive(Serialize)]
struct AnswerArgs {
    id: i64,
    /// `None` hangs up.
    answer: Option<String>,
}

#[derive(Serialize)]
struct HangUpArgs {
    id: u64,
}

#[derive(Serialize)]
struct PhotoArgs {
    photo: String,
}

#[derive(Deserialize)]
struct Thumbnail {
    photo: Option<String>,
}

fn encode(bytes: &[u8]) -> String {
    data_encoding::BASE64.encode(bytes)
}

fn decode(text: &str) -> Result<Vec<u8>> {
    (data_encoding::BASE64.decode(text.as_bytes())).map_err(crate::shell_error)
}

impl PhoneRadios {
    pub fn new() -> Self {
        let (hint, mut hints) = watch::channel(None);
        spawn(async move {
            while hints.changed().await.is_ok() {
                let hint: Option<[u8; 8]> = *hints.borrow_and_update();
                let args = Visible {
                    visible: hint.is_some(),
                    hint: hint.map(|hint| encode(&hint)),
                };
                let told =
                    spawn_blocking(|| call::<serde_json::Value>("setBluetoothVisible", args));
                if let Ok(Err(err)) = told.await {
                    log::warn!("bluetooth: {err}");
                }
            }
        });
        Self { hint }
    }
}

/// Hangs up when the core stops waiting for an answer.
struct HangUp(Option<u64>);

impl Drop for HangUp {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            spawn_blocking(move || call::<serde_json::Value>("hangUpBluetooth", HangUpArgs { id }));
        }
    }
}

// TODO(waft): host and join Wi-Fi (#575).
fn no_wifi_yet<T: Send + 'static>() -> BoxFuture<Result<T>> {
    Box::pin(async {
        Err(CoreError::Unimplemented {
            feature: "sending to a phone found over Bluetooth".into(),
        })
    })
}

impl PeerLink for PhoneRadios {
    fn start(&self, events: mpsc::Sender<PeerLinkEvent>) {
        let _ = EVENTS.set(events);
    }

    fn set_visible(&self, hint: Option<[u8; 8]>) {
        self.hint.send_replace(hint);
    }

    fn call(&self, peer: String, request: Vec<u8>) -> BoxFuture<Result<Vec<u8>>> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Box::pin(async move {
            let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
            let args = CallArgs {
                id,
                peer,
                request: encode(&request),
            };
            let mut hang_up = HangUp(Some(id));
            let answered = call_async::<Answered>("callBluetooth", args).await;
            hang_up.0 = None;
            decode(&answered?.answer)
        })
    }

    fn thumbnail(&self, photo: Vec<u8>) -> BoxFuture<Option<Vec<u8>>> {
        Box::pin(async move {
            let args = PhotoArgs {
                photo: encode(&photo),
            };
            let made = call_async::<Thumbnail>("makeThumbnail", args).await;
            decode(&made.ok()?.photo?).ok()
        })
    }

    fn host(&self) -> BoxFuture<Result<HostedWifi>> {
        no_wifi_yet()
    }

    fn stop_hosting(&self) {}

    fn join(&self, _wifi: WifiNetwork) -> BoxFuture<Result<()>> {
        no_wifi_yet()
    }

    fn leave(&self) {}
}

/// Called by `WaftPlugin` when a phone with Waft is heard.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeBluetoothSeen(
    mut env: JNIEnv,
    _this: JObject,
    peer: JString,
    hint: JByteArray,
) {
    let Ok(peer) = env.get_string(&peer).map(String::from) else {
        return;
    };
    let hint = if hint.is_null() {
        None
    } else {
        let bytes = env.convert_byte_array(&hint).ok();
        bytes.and_then(|bytes| bytes.try_into().ok())
    };
    if let Some(events) = EVENTS.get() {
        // Full: it is heard again in a few seconds.
        let _ = events.try_send(PeerLinkEvent::Seen { peer, hint });
    }
}

/// Called by `WaftPlugin` with another phone's request.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeBluetoothCalled(
    mut env: JNIEnv,
    _this: JObject,
    id: jlong,
    peer: JString,
    request: JByteArray,
) {
    let peer = env.get_string(&peer).map(String::from);
    let (Ok(peer), Ok(request)) = (peer, env.convert_byte_array(&request)) else {
        return;
    };
    let (answer, answered) = oneshot::channel::<Vec<u8>>();
    // Held while it starts, so it can't end before it is listed.
    answering(|calls| {
        let task = spawn(async move {
            let args = AnswerArgs {
                id,
                answer: answered.await.ok().map(|answer| encode(&answer)),
            };
            answering(|calls| calls.remove(&id));
            let told = call_async::<serde_json::Value>("answerBluetooth", args).await;
            if let Err(err) = told {
                log::warn!("bluetooth: {err}");
            }
        });
        calls.insert(id, task);
    });
    let event = PeerLinkEvent::Called {
        peer,
        request,
        answer,
    };
    // Not taken: `answer` is dropped, which hangs up.
    if let Some(events) = EVENTS.get() {
        let _ = events.try_send(event);
    }
}

/// Called by `WaftPlugin` when a caller hung up before its answer.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeBluetoothCallerGone(
    _env: JNIEnv,
    _this: JObject,
    id: jlong,
) {
    if let Some(task) = answering(|calls| calls.remove(&id)) {
        // Drops the receiving end, which tells the core.
        task.abort();
    }
}
