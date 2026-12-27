//! `waft-core` for the browser. Exposes [`WaftCore`] to JavaScript; the UI's wasm
//! adapter (`src/core/wasm-adapter.ts`) is its only caller. Values cross as plain
//! JS objects shaped like the generated TypeScript types in `src/core/bindings.ts`.
#![cfg(target_family = "wasm")]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use js_sys::{Function, Promise};
use serde::Serialize;
use serde::de::DeserializeOwned;
use waft_core::{
    BoxFuture, ContactId, ContactKind, Core, CoreError, CoreEvent, DeviceKind, Discoverability,
    FileSink, ItemData, ItemSource, NewAppToken, Notification, Offer, OutboxId, PairRequestId,
    Platform, ReceiveSink, Recipient, SendItem, SettingsPatch, Storage, TransferId, wording,
};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise};

/// Browser storage adapter: `localStorage`, one key per document.
struct LocalStorage;

const PREFIX: &str = "waft:";

fn local_storage() -> waft_core::Result<web_sys::Storage> {
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .ok_or_else(|| CoreError::Storage {
            reason: "this browser has no localStorage".into(),
        })
}

impl Storage for LocalStorage {
    fn load(&self, key: &str) -> waft_core::Result<Option<String>> {
        local_storage()?
            .get_item(&format!("{PREFIX}{key}"))
            .map_err(|_| CoreError::Storage {
                reason: "localStorage read failed".into(),
            })
    }

    fn save(&self, key: &str, value: &str) -> waft_core::Result<()> {
        local_storage()?
            .set_item(&format!("{PREFIX}{key}"), value)
            .map_err(|_| CoreError::Storage {
                reason: "localStorage is full or blocked".into(),
            })
    }
}

/// Browser platform adapter. Secrets and device services live in JavaScript
/// (`src/core/browser-host.ts`): secrets are encrypted with a non-extractable
/// WebCrypto key in IndexedDB. IndexedDB is async and [`Platform`] is not, so the
/// host decrypts every secret before [`WaftCore::start`] and this adapter keeps
/// them in memory; writes go back to the host, which persists them in the background.
struct BrowserPlatform {
    secrets: Mutex<HashMap<String, Vec<u8>>>,
}

thread_local! {
    // wasm32 runs on one thread, and `JsValue` isn't `Send`, so the host object
    // lives here rather than in the `Send + Sync` platform.
    static HOST: RefCell<JsValue> = const { RefCell::new(JsValue::UNDEFINED) };
}

/// Calls `host[method](...args)`, ignoring a missing method. Best effort by design:
/// the host logs its own failures.
fn call_host(method: &str, args: &[JsValue]) {
    HOST.with(|host| {
        let host = host.borrow();
        let Ok(f) = js_sys::Reflect::get(&host, &JsValue::from_str(method)) else {
            return;
        };
        let Some(f) = f.dyn_ref::<Function>() else {
            return;
        };
        let _ = f.apply(&host, &args.iter().collect::<js_sys::Array>());
    });
}

impl Platform for BrowserPlatform {
    fn default_device_name(&self) -> String {
        "Web browser".into()
    }

    fn device_kind(&self) -> DeviceKind {
        DeviceKind::Browser
    }

    fn load_secret(&self, name: &str) -> waft_core::Result<Option<Vec<u8>>> {
        Ok(lock(&self.secrets).get(name).cloned())
    }

    fn store_secret(&self, name: &str, secret: &[u8]) -> waft_core::Result<()> {
        lock(&self.secrets).insert(name.to_owned(), secret.to_vec());
        call_host(
            "storeSecret",
            &[
                JsValue::from_str(name),
                js_sys::Uint8Array::from(secret).into(),
            ],
        );
        Ok(())
    }

    fn notify(&self, notification: Notification) {
        /// What the page shows for it (`Notice` in `src/core/browser-host.ts`).
        #[derive(Serialize)]
        struct Notice {
            tag: String,
            tap: String,
            title: String,
            body: String,
        }
        let (tag, tap) = wording::destination(&notification);
        let (title, body) = wording::text(&notification);
        let notice = Notice {
            tag,
            tap,
            title,
            body,
        };
        if let (Ok(note), Ok(notice)) = (to_js(&notification), to_js(&notice)) {
            call_host("notify", &[note, notice]);
        }
    }

    fn keep_alive(&self, active: bool) {
        call_host("keepAlive", &[JsValue::from_bool(active)]);
    }

    fn read_item(&self, source: ItemSource) -> BoxFuture<waft_core::Result<ItemData>> {
        Box::pin(async move {
            let ItemSource::Browser { handle } = source else {
                return Err(CoreError::Unimplemented {
                    feature: "sending files by path in the browser".into(),
                });
            };
            let file = call_js(&host(), "openFile", &[handle.into()]).await?;
            if file.is_undefined() {
                return Err(CoreError::NotFound {
                    what: "that file (pick it again)".into(),
                });
            }
            // A picked folder: `{ name, files }`, its files under their own handles.
            let get = |k: &str| js_sys::Reflect::get(&file, &k.into()).unwrap_or_default();
            if js_sys::Array::is_array(&get("files")) {
                return Ok(ItemData::Folder {
                    name: get("name").as_string().unwrap_or_default(),
                    files: serde_wasm_bindgen::from_value(get("files")).map_err(|e| {
                        CoreError::InvalidInput {
                            reason: e.to_string(),
                        }
                    })?,
                });
            }
            let size = js_sys::Reflect::get(&file, &"size".into())
                .ok()
                .and_then(|s| s.as_f64())
                .unwrap_or(0.0) as u64;
            let reader = call_js(&file, "stream", &[]).await?;
            let reader = call_js(&reader, "getReader", &[]).await?;
            let (tx, chunks) = tokio::sync::mpsc::channel(4);
            // Pulls one chunk per free slot, so the file is never read ahead.
            wasm_bindgen_futures::spawn_local(async move {
                loop {
                    let chunk = match call_js(&reader, "read", &[]).await {
                        Ok(step) => {
                            let get = |k: &str| js_sys::Reflect::get(&step, &k.into());
                            if get("done").is_ok_and(|d| d.is_truthy()) {
                                return;
                            }
                            match get("value") {
                                Ok(v) => Ok(js_sys::Uint8Array::new(&v).to_vec()),
                                Err(_) => Err(std::io::Error::other("unreadable chunk")),
                            }
                        }
                        Err(e) => Err(std::io::Error::other(e.to_string())),
                    };
                    let failed = chunk.is_err();
                    if tx.send(chunk).await.is_err() || failed {
                        let _ = call_js(&reader, "cancel", &[]).await;
                        return;
                    }
                }
            });
            Ok(ItemData::Chunks { size, chunks })
        })
    }

    /// Every receive lands on the page: its picked folder, or a download.
    fn receive_sink(
        &self,
        _folder: Option<String>,
        files: usize,
    ) -> BoxFuture<waft_core::Result<Option<Box<dyn FileSink>>>> {
        Box::pin(async move {
            let sink = call_js(&host(), "createSink", &[JsValue::from(files as u32)]).await?;
            let id = NEXT_SINK.with(|n| {
                let id = n.get();
                n.set(id.wrapping_add(1));
                id
            });
            SINKS.with(|s| s.borrow_mut().insert(id, sink));
            Ok(Some(Box::new(BrowserSink(id)) as Box<dyn FileSink>))
        })
    }
}

thread_local! {
    // The page's sink objects, by `BrowserSink` id; `JsValue` isn't `Send`.
    static SINKS: RefCell<HashMap<u32, JsValue>> = RefCell::new(HashMap::new());
    static NEXT_SINK: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// A receive's destination on the page (`BrowserSink` in `src/lib/browser-save.ts`).
struct BrowserSink(u32);

impl BrowserSink {
    fn js(&self) -> JsValue {
        SINKS.with(|s| {
            s.borrow()
                .get(&self.0)
                .cloned()
                .unwrap_or(JsValue::UNDEFINED)
        })
    }
}

impl Drop for BrowserSink {
    fn drop(&mut self) {
        SINKS.with(|s| s.borrow_mut().remove(&self.0));
    }
}

impl FileSink for BrowserSink {
    fn exists(&self, path: String) -> BoxFuture<waft_core::Result<bool>> {
        let sink = self.js();
        Box::pin(async move { Ok(call_js(&sink, "exists", &[path.into()]).await?.is_truthy()) })
    }

    fn open(&self, path: String) -> BoxFuture<waft_core::Result<()>> {
        let sink = self.js();
        Box::pin(async move {
            call_js(&sink, "open", &[path.into()])
                .await
                .map(|_| ())
                .map_err(unsaved)
        })
    }

    fn write_chunk(&self, data: Vec<u8>) -> BoxFuture<waft_core::Result<()>> {
        let sink = self.js();
        Box::pin(async move {
            let bytes = js_sys::Uint8Array::from(data.as_slice());
            call_js(&sink, "write", &[bytes.into()])
                .await
                .map(|_| ())
                .map_err(unsaved)
        })
    }

    fn close(&self) -> BoxFuture<waft_core::Result<Option<String>>> {
        let sink = self.js();
        // `landed` says where the whole receive went.
        Box::pin(async move {
            call_js(&sink, "close", &[])
                .await
                .map(|_| None)
                .map_err(unsaved)
        })
    }

    fn abort(&self) -> BoxFuture<waft_core::Result<()>> {
        let sink = self.js();
        Box::pin(async move { call_js(&sink, "abort", &[]).await.map(|_| ()) })
    }

    fn finish(&self) -> BoxFuture<waft_core::Result<()>> {
        let sink = self.js();
        Box::pin(async move {
            call_js(&sink, "finish", &[])
                .await
                .map(|_| ())
                .map_err(unsaved)
        })
    }

    fn landed(&self, id: &TransferId) -> BoxFuture<Option<String>> {
        let (sink, id) = (self.js(), JsValue::from_str(&id.0));
        Box::pin(async move { call_js(&sink, "landed", &[id]).await.ok()?.as_string() })
    }
}

/// A page that couldn't write the files: the UI words it as a failed save.
fn unsaved(error: CoreError) -> CoreError {
    match error {
        CoreError::Platform { reason } => CoreError::Storage { reason },
        other => other,
    }
}

fn host() -> JsValue {
    HOST.with(|host| host.borrow().clone())
}

/// Calls `target[method](...args)` and awaits the result if it's a promise.
async fn call_js(target: &JsValue, method: &str, args: &[JsValue]) -> waft_core::Result<JsValue> {
    let js_error = |e: JsValue| CoreError::Platform {
        reason: e
            .as_string()
            .or_else(|| {
                e.dyn_ref::<js_sys::Error>()
                    .map(|e| String::from(e.message()))
            })
            .unwrap_or_else(|| format!("{method} failed")),
    };
    let f = js_sys::Reflect::get(target, &JsValue::from_str(method))
        .ok()
        .and_then(|f| f.dyn_into::<Function>().ok())
        .ok_or_else(|| CoreError::Platform {
            reason: format!("the page has no {method}"),
        })?;
    let value = f
        .apply(target, &args.iter().collect::<js_sys::Array>())
        .map_err(js_error)?;
    JsFuture::from(Promise::resolve(&value))
        .await
        .map_err(js_error)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Reads `host.secrets`, a `{ name: Uint8Array }` object.
fn host_secrets(host: &JsValue) -> HashMap<String, Vec<u8>> {
    let Ok(secrets) = js_sys::Reflect::get(host, &JsValue::from_str("secrets")) else {
        return HashMap::new();
    };
    let Some(secrets) = secrets.dyn_ref::<js_sys::Object>() else {
        return HashMap::new();
    };
    js_sys::Object::entries(secrets)
        .iter()
        .filter_map(|entry| {
            let entry = js_sys::Array::from(&entry);
            let name = entry.get(0).as_string()?;
            let bytes = entry.get(1).dyn_into::<js_sys::Uint8Array>().ok()?;
            Some((name, bytes.to_vec()))
        })
        .collect()
}

fn to_js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

fn from_js<T: DeserializeOwned>(value: JsValue) -> Result<T, JsValue> {
    serde_wasm_bindgen::from_value(value).map_err(|e| {
        to_js(&CoreError::InvalidInput {
            reason: e.to_string(),
        })
        .unwrap_or_else(|e| e)
    })
}

/// Turns a core result into what the TS adapter expects: resolve with the value,
/// reject with a serialized `CoreError`.
fn settle<T: Serialize>(result: waft_core::Result<T>) -> Result<JsValue, JsValue> {
    match result {
        Ok(value) => to_js(&value),
        Err(error) => Err(to_js(&error)?),
    }
}

/// Tells the core when the browser comes back online (Wi-Fi back, a laptop
/// waking), so contacts reconnect now instead of after their backoff. The
/// browser fires `online` once per change: nothing to debounce.
fn reconnect_when_online(core: &Arc<Core>) {
    let core = Arc::downgrade(core);
    let online = Closure::<dyn FnMut()>::new(move || {
        if let Some(core) = core.upgrade() {
            wasm_bindgen_futures::spawn_local(async move { core.network_changed().await });
        }
    });
    if let Some(window) = web_sys::window() {
        let _ = window.add_event_listener_with_callback("online", online.as_ref().unchecked_ref());
    }
    // It listens for the page's lifetime.
    online.forget();
}

#[wasm_bindgen]
pub struct WaftCore {
    core: Arc<Core>,
}

#[wasm_bindgen]
impl WaftCore {
    /// Starts the core. Call once per page. `host` carries the decrypted
    /// `secrets` and the `storeSecret`, `notify` and `keepAlive` functions.
    pub async fn start(host: JsValue) -> Result<WaftCore, JsValue> {
        let platform = BrowserPlatform {
            secrets: Mutex::new(host_secrets(&host)),
        };
        HOST.with(|slot| *slot.borrow_mut() = host);
        // shortcut: without localStorage (blocked by the browser) nothing survives a
        // reload; add an IndexedDB adapter if that shows up in reports.
        let storage: Arc<dyn Storage> = match local_storage() {
            Ok(_) => Arc::new(LocalStorage),
            Err(_) => Arc::new(waft_core::MemoryStorage::default()),
        };
        let core = Core::start(Arc::new(platform), storage)
            .await
            .map_err(|e| to_js(&e).unwrap_or_else(|e| e))?;
        let core = Arc::new(core);
        reconnect_when_online(&core);
        Ok(WaftCore { core })
    }

    /// Whether the page is on screen and in front: notifications show only
    /// while it isn't.
    pub fn set_in_view(&self, in_view: bool) {
        self.core.set_in_view(in_view);
    }

    /// Calls `listener` with every `CoreEvent`.
    pub fn subscribe(&self, listener: Function) {
        let mut rx = self.core.subscribe();
        let core = self.core.clone();
        wasm_bindgen_futures::spawn_local(async move {
            use tokio::sync::broadcast::error::RecvError;
            let send = |event: &CoreEvent| {
                if let Ok(value) = to_js(event) {
                    let _ = listener.call1(&JsValue::NULL, &value);
                }
            };
            loop {
                match rx.recv().await {
                    Ok(event) => send(&event),
                    // Skipped events may have changed state the page shows: send it whole.
                    Err(RecvError::Lagged(_)) => core.snapshot().iter().for_each(send),
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    /// Runs one command by its Tauri name with the same named arguments, so the
    /// generated `commands` call it exactly as they call the shell.
    pub fn call(&self, command: String, args: JsValue) -> Promise {
        let core = self.core.clone();
        future_to_promise(async move {
            let arg = |name: &str| js_sys::Reflect::get(&args, &name.into()).unwrap_or_default();
            match command.as_str() {
                "get_settings" => settle(Ok(core.settings())),
                "patch_settings" => {
                    settle(core.patch_settings(from_js::<SettingsPatch>(arg("patch"))?))
                }
                "my_device" => settle(Ok(core.my_device())),
                "list_contacts" => settle(Ok(core.contacts())),
                "pair_by_code" => settle(core.pair_by_code(&from_js::<String>(arg("code"))?).await),
                "pair_by_link" => settle(core.pair_by_link(&from_js::<String>(arg("link"))?).await),
                "create_invite_link" => settle(core.create_invite_link().await),
                "create_request_link" => settle(core.create_request_link().await),
                "request_link" => settle(Ok(core.request_link())),
                "stop_request_link" => {
                    core.stop_request_link();
                    settle(Ok(()))
                }
                "rename_contact" => settle(core.rename_contact(
                    &from_js::<ContactId>(arg("id"))?,
                    &from_js::<String>(arg("name"))?,
                )),
                "clear_contact_nickname" => {
                    settle(core.clear_contact_nickname(&from_js::<ContactId>(arg("id"))?))
                }
                "set_contact_save_dir" => settle(core.set_contact_save_dir(
                    &from_js::<ContactId>(arg("id"))?,
                    from_js::<Option<String>>(arg("dir"))?,
                )),
                "set_contact_favorite" => settle(core.set_contact_favorite(
                    &from_js::<ContactId>(arg("id"))?,
                    from_js::<bool>(arg("favorite"))?,
                )),
                "set_contact_kind" => settle(core.set_contact_kind(
                    &from_js::<ContactId>(arg("id"))?,
                    from_js::<ContactKind>(arg("kind"))?,
                )),
                "set_device_face" => settle(core.set_device_face(
                    &from_js::<ContactId>(arg("id"))?,
                    from_js::<String>(arg("photo"))?,
                    from_js::<String>(arg("face"))?,
                )),
                "set_contact_blocked" => settle(core.set_contact_blocked(
                    &from_js::<ContactId>(arg("id"))?,
                    from_js::<bool>(arg("blocked"))?,
                )),
                "forget_contact" => settle(core.forget_contact(&from_js::<ContactId>(arg("id"))?)),
                "list_nearby" => settle(Ok(core.nearby())),
                "set_discoverability" => {
                    settle(core.set_discoverability(from_js::<Discoverability>(arg("value"))?))
                }
                "request_nearby_pair" => settle(
                    core.request_nearby_pair(&from_js::<String>(arg("deviceId"))?)
                        .await,
                ),
                // The page describes its own `File`s; paths error here.
                "holding" => settle(Ok(core.holding().await)),
                "drop_held" => settle(
                    core.drop_held(
                        from_js::<String>(arg("id"))?,
                        from_js::<String>(arg("forDevice"))?,
                    )
                    .await,
                ),
                "move_held_dir" => settle(
                    core.move_held_dir(from_js::<Option<String>>(arg("dir"))?)
                        .await,
                ),
                "describe_paths" => settle(
                    core.describe_paths(from_js::<Vec<String>>(arg("paths"))?)
                        .await,
                ),
                "send" => settle(
                    core.send(
                        from_js::<Vec<SendItem>>(arg("items"))?,
                        from_js::<Vec<Recipient>>(arg("to"))?,
                    )
                    .await,
                ),
                "receive" => settle(
                    core.receive(
                        from_js::<Offer>(arg("offer"))?,
                        from_js::<ReceiveSink>(arg("sink"))?,
                    )
                    .await,
                ),
                "cancel_transfer" => {
                    settle(core.cancel_transfer(&from_js::<TransferId>(arg("id"))?))
                }
                "list_transfers" => settle(Ok(core.transfers())),
                "questions" => settle(Ok(core.questions())),
                "list_outbox" => settle(Ok(core.outbox())),
                "cancel_outbox" => settle(core.cancel_outbox(&from_js::<OutboxId>(arg("id"))?)),
                "keep_outbox" => settle(core.keep_outbox(&from_js::<OutboxId>(arg("id"))?)),
                "hand_to_holder" => {
                    settle(core.hand_to_holder(from_js::<waft_core::HandOver>(arg("send"))?))
                }
                "turn_on_holding" => settle(
                    core.turn_on_holding(&from_js::<ContactId>(arg("device"))?)
                        .await,
                ),
                "create_app_token" => settle(
                    core.create_app_token(from_js::<NewAppToken>(arg("token"))?)
                        .await,
                ),
                "list_app_tokens" => settle(core.app_tokens()),
                "revoke_app_token" => settle(core.revoke_app_token(&from_js::<String>(arg("id"))?)),
                "list_drop_folders" => settle(Ok(core.drop_folders())),
                "add_drop_folder" => settle(core.add_drop_folder(
                    &from_js::<ContactId>(arg("contact"))?,
                    from_js::<String>(arg("path"))?,
                )),
                "remove_drop_folder" => {
                    settle(core.remove_drop_folder(&from_js::<String>(arg("id"))?))
                }
                "resume_drop_folder" => {
                    settle(core.resume_drop_folder(&from_js::<String>(arg("id"))?))
                }
                "stop_drop_folder" => settle(core.stop_drop_folder(
                    &from_js::<ContactId>(arg("contact"))?,
                    &from_js::<String>(arg("id"))?,
                )),
                "set_drop_folder_paused" => settle(core.set_drop_folder_paused(
                    &from_js::<String>(arg("id"))?,
                    from_js::<bool>(arg("paused"))?,
                )),
                "list_drop_folder_pending" => settle(Ok(core.drop_folder_pending())),
                "unsend_drop_file" => settle(core.unsend_drop_file(
                    &from_js::<String>(arg("folder"))?,
                    &from_js::<String>(arg("path"))?,
                )),
                "accept_offer_into" => settle(core.accept_offer_into(
                    &from_js::<TransferId>(arg("id"))?,
                    from_js::<String>(arg("folder"))?,
                )),
                "list_history" => settle(Ok(core.history())),
                "list_activity" => settle(Ok(core.activity())),
                "clear_history" => settle(core.clear_history()),
                "remove_history" => {
                    core.remove_history(&from_js::<TransferId>(arg("id"))?);
                    settle(Ok(()))
                }
                "dismiss_attention" => {
                    core.dismiss_attention(&from_js::<TransferId>(arg("id"))?);
                    settle(Ok(()))
                }
                "diagnostics" => settle(Ok(core.diagnostics())),
                "usage_preview" => settle(Ok(core.usage_preview())),
                "resend" => settle(
                    core.resend(
                        &from_js::<TransferId>(arg("id"))?,
                        from_js::<Option<Vec<Recipient>>>(arg("to"))?,
                    )
                    .await,
                ),
                "retry_failed" => settle(
                    core.retry_failed(
                        &from_js::<TransferId>(arg("id"))?,
                        from_js::<Option<Vec<Recipient>>>(arg("to"))?,
                    )
                    .await,
                ),
                "check_delivery" => settle(
                    core.check_delivery(
                        &from_js::<TransferId>(arg("id"))?,
                        &from_js::<Recipient>(arg("to"))?,
                    )
                    .await,
                ),
                "respond_to_offer" => settle(core.respond_to_offer(
                    &from_js::<TransferId>(arg("id"))?,
                    from_js::<bool>(arg("accept"))?,
                )),
                "undo_decline" => settle(core.undo_decline(&from_js::<TransferId>(arg("id"))?)),
                "respond_to_pair_request" => settle(core.respond_to_pair_request(
                    &from_js::<PairRequestId>(arg("id"))?,
                    from_js::<bool>(arg("accept"))?,
                )),
                "resolve_conflict" => settle(core.resolve_conflict(
                    &from_js::<TransferId>(arg("transfer"))?,
                    from_js::<bool>(arg("replace"))?,
                )),
                "nearby_unavailable" => settle(Ok(core.nearby_unavailable())),
                other => settle::<()>(Err(CoreError::Unimplemented {
                    feature: format!("browser command {other}"),
                })),
            }
        })
    }
}
