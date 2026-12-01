//! The Tauri shell: one typed command per [`Core`] method, one typed event for
//! every [`CoreEvent`]. No behaviour lives here.

mod platform;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{Manager, State};
use tauri_specta::{Builder, ErrorHandlingMode, Event, collect_commands, collect_events};
use waft_core::{
    Contact, ContactId, ContactKind, Core, CoreError, CoreEvent, Discoverability, FileStorage,
    HistoryEntry, InviteLink, MyDevice, NearbyDevice, Offer, OutboxEntry, OutboxId, ReceiveSink,
    Recipient, SendItem, Settings, SettingsPatch, TransferId,
};

type CoreState<'a> = State<'a, Arc<Core>>;
type Result<T> = std::result::Result<T, CoreError>;

/// Carries every core event to the UI.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct CoreUpdate(pub CoreEvent);

#[tauri::command]
#[specta::specta]
fn get_settings(core: CoreState<'_>) -> Settings {
    core.settings()
}

#[tauri::command]
#[specta::specta]
fn patch_settings(core: CoreState<'_>, patch: SettingsPatch) -> Result<Settings> {
    core.patch_settings(patch)
}

#[tauri::command]
#[specta::specta]
fn my_device(core: CoreState<'_>) -> MyDevice {
    core.my_device()
}

#[tauri::command]
#[specta::specta]
fn list_contacts(core: CoreState<'_>) -> Vec<Contact> {
    core.contacts()
}

#[tauri::command]
#[specta::specta]
async fn pair_by_code(core: CoreState<'_>, code: String) -> Result<Contact> {
    core.pair_by_code(&code).await
}

#[tauri::command]
#[specta::specta]
async fn pair_by_link(core: CoreState<'_>, link: String) -> Result<Contact> {
    core.pair_by_link(&link).await
}

#[tauri::command]
#[specta::specta]
async fn create_invite_link(core: CoreState<'_>) -> Result<InviteLink> {
    core.create_invite_link().await
}

#[tauri::command]
#[specta::specta]
fn rename_contact(core: CoreState<'_>, id: ContactId, name: String) -> Result<()> {
    core.rename_contact(&id, &name)
}

#[tauri::command]
#[specta::specta]
fn set_contact_trusted(core: CoreState<'_>, id: ContactId, trusted: bool) -> Result<()> {
    core.set_contact_trusted(&id, trusted)
}

#[tauri::command]
#[specta::specta]
fn set_contact_kind(core: CoreState<'_>, id: ContactId, kind: ContactKind) -> Result<()> {
    core.set_contact_kind(&id, kind)
}

#[tauri::command]
#[specta::specta]
fn set_contact_blocked(core: CoreState<'_>, id: ContactId, blocked: bool) -> Result<()> {
    core.set_contact_blocked(&id, blocked)
}

#[tauri::command]
#[specta::specta]
fn forget_contact(core: CoreState<'_>, id: ContactId) -> Result<()> {
    core.forget_contact(&id)
}

#[tauri::command]
#[specta::specta]
fn list_nearby(core: CoreState<'_>) -> Vec<NearbyDevice> {
    core.nearby()
}

#[tauri::command]
#[specta::specta]
fn set_discoverability(core: CoreState<'_>, value: Discoverability) -> Result<Settings> {
    core.set_discoverability(value)
}

#[tauri::command]
#[specta::specta]
async fn request_nearby_pair(core: CoreState<'_>, device_id: String) -> Result<()> {
    core.request_nearby_pair(&device_id).await
}

#[tauri::command]
#[specta::specta]
async fn send(core: CoreState<'_>, items: Vec<SendItem>, to: Recipient) -> Result<TransferId> {
    core.send(items, to).await
}

#[tauri::command]
#[specta::specta]
async fn receive(core: CoreState<'_>, offer: Offer, sink: ReceiveSink) -> Result<TransferId> {
    core.receive(offer, sink).await
}

#[tauri::command]
#[specta::specta]
fn cancel_transfer(core: CoreState<'_>, id: TransferId) -> Result<()> {
    core.cancel_transfer(&id)
}

#[tauri::command]
#[specta::specta]
fn list_outbox(core: CoreState<'_>) -> Vec<OutboxEntry> {
    core.outbox()
}

#[tauri::command]
#[specta::specta]
fn enqueue_outbox(
    core: CoreState<'_>,
    contact: ContactId,
    items: Vec<SendItem>,
) -> Result<OutboxEntry> {
    core.enqueue(contact, items)
}

#[tauri::command]
#[specta::specta]
fn cancel_outbox(core: CoreState<'_>, id: OutboxId) -> Result<()> {
    core.cancel_outbox(&id)
}

#[tauri::command]
#[specta::specta]
fn list_history(core: CoreState<'_>) -> Vec<HistoryEntry> {
    core.history()
}

#[tauri::command]
#[specta::specta]
fn clear_history(core: CoreState<'_>) -> Result<()> {
    core.clear_history()
}

/// The command and event list. The wasm build mirrors these names in
/// `crates/waft-web/src/lib.rs`.
fn specta_builder() -> Builder<tauri::Wry> {
    Builder::new()
        .commands(collect_commands![
            get_settings,
            patch_settings,
            my_device,
            list_contacts,
            pair_by_code,
            pair_by_link,
            create_invite_link,
            rename_contact,
            set_contact_trusted,
            set_contact_kind,
            set_contact_blocked,
            forget_contact,
            list_nearby,
            set_discoverability,
            request_nearby_pair,
            send,
            receive,
            cancel_transfer,
            list_outbox,
            enqueue_outbox,
            cancel_outbox,
            list_history,
            clear_history,
        ])
        .events(collect_events![CoreUpdate])
        .error_handling(ErrorHandlingMode::Result)
        // Byte counts stay far below 2^53.
        .dangerously_cast_bigints_to_number()
}

/// Writes the generated TypeScript bindings the UI imports.
pub fn export_bindings(path: &str) {
    specta_builder()
        .export(
            specta_typescript::Typescript::default()
                .header("// Generated by src-tauri (tauri-specta). Do not edit.\n"),
            path,
        )
        .expect("bindings export");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = specta_builder();

    #[cfg(debug_assertions)]
    export_bindings("../src/core/bindings.ts");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            builder.mount_events(app);
            let data_dir = app.path().app_data_dir()?;
            let storage = Arc::new(FileStorage::new(data_dir.join("state"))?);
            let platform = Arc::new(platform::AppPlatform::new(data_dir));
            let core = Arc::new(tauri::async_runtime::block_on(Core::start(
                platform, storage,
            ))?);

            let mut events = core.subscribe();
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    match events.recv().await {
                        Ok(event) => {
                            let _ = CoreUpdate(event).emit(&handle);
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            });
            // TODO(waft): on Android, call `core.network_changed()` from a
            // ConnectivityManager callback (needs a small Kotlin plugin).
            app.manage(core);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Waft");
}
