//! `waft-core` for the browser. Exposes [`WaftCore`] to JavaScript; the UI's wasm
//! adapter (`src/core/wasm-adapter.ts`) is its only caller. Values cross as plain
//! JS objects shaped like the generated TypeScript types in `src/core/bindings.ts`.
#![cfg(target_family = "wasm")]

use std::sync::Arc;

use js_sys::{Function, Promise};
use serde::Serialize;
use serde::de::DeserializeOwned;
use waft_core::{
    ContactId, ContactKind, Core, CoreError, Discoverability, Notification, Offer, OutboxId,
    Platform, ReceiveSink, Recipient, SendItem, SettingsPatch, Storage, TransferId,
};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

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

/// Browser platform adapter.
struct BrowserPlatform;

impl Platform for BrowserPlatform {
    fn default_device_name(&self) -> String {
        "Web browser".into()
    }

    // shortcut: the browser device key lives in localStorage, readable by any script
    // on this origin; move it to a non-extractable WebCrypto key in IndexedDB before
    // the web build ships.
    fn load_secret(&self, name: &str) -> waft_core::Result<Option<Vec<u8>>> {
        let Some(hex) = LocalStorage.load(&format!("secret-{name}"))? else {
            return Ok(None);
        };
        decode_hex(&hex)
            .map(Some)
            .ok_or_else(|| CoreError::Platform {
                reason: "stored secret is corrupt".into(),
            })
    }

    fn store_secret(&self, name: &str, secret: &[u8]) -> waft_core::Result<()> {
        let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        LocalStorage.save(&format!("secret-{name}"), &hex)
    }

    fn notify(&self, _notification: Notification) {
        // TODO(waft): the Notifications API, after the user grants permission.
    }

    fn keep_alive(&self, _active: bool) {
        // TODO(waft): a Screen Wake Lock while a transfer runs.
    }
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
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

#[wasm_bindgen]
pub struct WaftCore {
    core: Arc<Core>,
}

#[wasm_bindgen]
impl WaftCore {
    /// Starts the core. Call once per page.
    pub async fn start() -> Result<WaftCore, JsValue> {
        let core = Core::start(Arc::new(BrowserPlatform), Arc::new(LocalStorage))
            .await
            .map_err(|e| to_js(&e).unwrap_or_else(|e| e))?;
        Ok(WaftCore {
            core: Arc::new(core),
        })
    }

    /// Calls `listener` with every `CoreEvent`.
    pub fn subscribe(&self, listener: Function) {
        let mut rx = self.core.subscribe();
        wasm_bindgen_futures::spawn_local(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if let Ok(value) = to_js(&event) {
                            let _ = listener.call1(&JsValue::NULL, &value);
                        }
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    /// Runs one named command. `args` is an array matching the Tauri command's
    /// parameters, so both adapters share the generated `commands` signatures.
    pub fn call(&self, command: String, args: JsValue) -> Promise {
        let core = self.core.clone();
        future_to_promise(async move {
            let args: Vec<JsValue> = js_sys::Array::from(&args).iter().collect();
            let arg = |i: usize| args.get(i).cloned().unwrap_or(JsValue::UNDEFINED);
            match command.as_str() {
                "getSettings" => settle(Ok(core.settings())),
                "patchSettings" => settle(core.patch_settings(from_js::<SettingsPatch>(arg(0))?)),
                "myDevice" => settle(Ok(core.my_device())),
                "listContacts" => settle(Ok(core.contacts())),
                "pairByCode" => settle(core.pair_by_code(&from_js::<String>(arg(0))?).await),
                "pairByLink" => settle(core.pair_by_link(&from_js::<String>(arg(0))?).await),
                "createInviteLink" => settle(core.create_invite_link().await),
                "renameContact" => {
                    settle(core.rename_contact(
                        &from_js::<ContactId>(arg(0))?,
                        &from_js::<String>(arg(1))?,
                    ))
                }
                "setContactTrusted" => {
                    settle(core.set_contact_trusted(
                        &from_js::<ContactId>(arg(0))?,
                        from_js::<bool>(arg(1))?,
                    ))
                }
                "setContactKind" => settle(core.set_contact_kind(
                    &from_js::<ContactId>(arg(0))?,
                    from_js::<ContactKind>(arg(1))?,
                )),
                "setContactBlocked" => {
                    settle(core.set_contact_blocked(
                        &from_js::<ContactId>(arg(0))?,
                        from_js::<bool>(arg(1))?,
                    ))
                }
                "forgetContact" => settle(core.forget_contact(&from_js::<ContactId>(arg(0))?)),
                "listNearby" => settle(Ok(core.nearby())),
                "setDiscoverability" => {
                    settle(core.set_discoverability(from_js::<Discoverability>(arg(0))?))
                }
                "requestNearbyPair" => {
                    settle(core.request_nearby_pair(&from_js::<String>(arg(0))?).await)
                }
                "send" => settle(
                    core.send(
                        from_js::<Vec<SendItem>>(arg(0))?,
                        from_js::<Recipient>(arg(1))?,
                    )
                    .await,
                ),
                "receive" => settle(
                    core.receive(from_js::<Offer>(arg(0))?, from_js::<ReceiveSink>(arg(1))?)
                        .await,
                ),
                "cancelTransfer" => settle(core.cancel_transfer(&from_js::<TransferId>(arg(0))?)),
                "listOutbox" => settle(Ok(core.outbox())),
                "enqueueOutbox" => settle(core.enqueue(
                    from_js::<ContactId>(arg(0))?,
                    from_js::<Vec<SendItem>>(arg(1))?,
                )),
                "cancelOutbox" => settle(core.cancel_outbox(&from_js::<OutboxId>(arg(0))?)),
                "listHistory" => settle(Ok(core.history())),
                "clearHistory" => settle(core.clear_history()),
                other => settle::<()>(Err(CoreError::Unimplemented {
                    feature: format!("browser command {other}"),
                })),
            }
        })
    }
}
