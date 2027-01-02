//! The Tauri shell: one typed command per [`Core`] method, one typed event for
//! every [`CoreEvent`]. No behaviour lives here.

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "macos", test))]
mod app_sends;
mod appearance;
mod autostart;
mod background;
#[cfg(target_os = "android")]
mod bluetooth;
#[cfg(target_os = "macos")]
mod cli;
#[cfg(target_os = "macos")]
mod clipboard;
mod crash;
mod external;
#[cfg(target_os = "macos")]
mod finder;
mod firewall;
mod hotspot;
#[cfg(target_os = "ios")]
mod ios;
mod log_share;
mod notification_text;
mod notifications;
mod panel;
mod permissions;
mod platform;
mod secrets;
mod shell_effects;
#[cfg(desktop)]
mod tray;
mod updater;
mod usage;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager, State};
use tauri_specta::{Builder, ErrorHandlingMode, Event, collect_commands, collect_events};
use waft_core::{
    AppToken, AppTokenLink, Contact, ContactId, ContactKind, Core, CoreError, CoreEvent,
    DeliveryCheck, Diagnostics, Discoverability, DropFolder, FileStorage, HandOver, HistoryEntry,
    Holding, InviteLink, MyDevice, NearbyDevice, NearbyUnavailable, NewAppToken, Offer,
    OutboxEntry, OutboxId, PairRequestId, PendingDropFile, Placed, Questions, ReceiveSink,
    Recipient, RequestLink, Retried, SendItem, Sent, Settings, SettingsPatch, TransferId,
    TransferStatus, UsageReport,
};

/// Waft Dev: built with `WAFT_DEV=1` (docs/android.md), a debug Android app beside the
/// real Waft, which updates only from a pasted test feed and never sends the daily count.
const WAFT_DEV: bool = matches!(option_env!("WAFT_DEV"), Some(v) if !v.is_empty());

type CoreState<'a> = State<'a, Arc<Core>>;
type Result<T> = std::result::Result<T, CoreError>;

/// Carries every core event to the UI.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct CoreUpdate(pub CoreEvent);

#[tauri::command]
fn get_settings(core: CoreState<'_>) -> Settings {
    core.settings()
}

#[tauri::command]
fn patch_settings(core: CoreState<'_>, patch: SettingsPatch) -> Result<Settings> {
    core.patch_settings(patch)
}

#[tauri::command]
fn my_device(core: CoreState<'_>) -> MyDevice {
    core.my_device()
}

#[tauri::command]
fn list_contacts(core: CoreState<'_>) -> Vec<Contact> {
    core.contacts()
}

#[tauri::command]
async fn pair_by_code(core: CoreState<'_>, code: String) -> Result<Contact> {
    core.pair_by_code(&code).await
}

#[tauri::command]
async fn pair_by_link(core: CoreState<'_>, link: String) -> Result<Contact> {
    core.pair_by_link(&link).await
}

#[tauri::command]
async fn create_invite_link(core: CoreState<'_>) -> Result<InviteLink> {
    core.create_invite_link().await
}

#[tauri::command]
async fn create_request_link(core: CoreState<'_>) -> Result<RequestLink> {
    core.create_request_link().await
}

#[tauri::command]
fn request_link(core: CoreState<'_>) -> Option<RequestLink> {
    core.request_link()
}

#[tauri::command]
fn stop_request_link(core: CoreState<'_>) {
    core.stop_request_link()
}

#[tauri::command]
fn rename_contact(core: CoreState<'_>, id: ContactId, name: String) -> Result<()> {
    core.rename_contact(&id, &name)
}

#[tauri::command]
fn clear_contact_nickname(core: CoreState<'_>, id: ContactId) -> Result<()> {
    core.clear_contact_nickname(&id)
}

#[tauri::command]
fn set_contact_save_dir(core: CoreState<'_>, id: ContactId, dir: Option<String>) -> Result<()> {
    core.set_contact_save_dir(&id, dir)
}

#[tauri::command]
fn set_contact_favorite(core: CoreState<'_>, id: ContactId, favorite: bool) -> Result<()> {
    core.set_contact_favorite(&id, favorite)
}

#[tauri::command]
fn set_contact_kind(core: CoreState<'_>, id: ContactId, kind: ContactKind) -> Result<()> {
    core.set_contact_kind(&id, kind)
}

#[tauri::command]
fn set_device_face(core: CoreState<'_>, id: ContactId, photo: String, face: String) -> Result<()> {
    core.set_device_face(&id, photo, face)
}

#[tauri::command]
fn set_contact_blocked(core: CoreState<'_>, id: ContactId, blocked: bool) -> Result<()> {
    core.set_contact_blocked(&id, blocked)
}

#[tauri::command]
fn forget_contact(core: CoreState<'_>, id: ContactId) -> Result<()> {
    core.forget_contact(&id)
}

#[tauri::command]
fn list_nearby(core: CoreState<'_>) -> Vec<NearbyDevice> {
    core.nearby()
}

#[tauri::command]
fn set_discoverability(core: CoreState<'_>, value: Discoverability) -> Result<Settings> {
    core.set_discoverability(value)
}

#[tauri::command]
async fn request_nearby_pair(core: CoreState<'_>, device_id: String) -> Result<()> {
    core.request_nearby_pair(&device_id).await
}

#[tauri::command]
async fn holding(core: CoreState<'_>) -> Result<Holding> {
    Ok(core.holding().await)
}

#[tauri::command]
async fn drop_held(core: CoreState<'_>, id: String, for_device: String) -> Result<()> {
    core.drop_held(id, for_device).await
}

/// Moves held sends to `dir` (`None`: the app's folder), then restarts to use
/// it; picking the folder already in use changes nothing. The restart passes
/// through `RunEvent::Exit`, which shuts the core down first.
#[tauri::command]
async fn move_held_dir(app: AppHandle, core: CoreState<'_>, dir: Option<String>) -> Result<()> {
    if core.move_held_dir(dir).await? {
        app.request_restart();
    }
    Ok(())
}

#[tauri::command]
async fn describe_paths(core: CoreState<'_>, paths: Vec<String>) -> Result<Vec<SendItem>> {
    core.describe_paths(paths).await
}

#[tauri::command]
async fn send(core: CoreState<'_>, items: Vec<SendItem>, to: Vec<Recipient>) -> Result<Sent> {
    core.send(items, to).await
}

#[tauri::command]
async fn receive(core: CoreState<'_>, offer: Offer, sink: ReceiveSink) -> Result<TransferId> {
    core.receive(offer, sink).await
}

#[tauri::command]
fn cancel_transfer(core: CoreState<'_>, id: TransferId) -> Result<()> {
    core.cancel_transfer(&id)
}

#[tauri::command]
fn list_transfers(core: CoreState<'_>) -> Vec<TransferStatus> {
    core.transfers()
}

#[tauri::command]
fn questions(core: CoreState<'_>) -> Questions {
    core.questions()
}

#[tauri::command]
fn list_outbox(core: CoreState<'_>) -> Vec<OutboxEntry> {
    core.outbox()
}

#[tauri::command]
fn cancel_outbox(core: CoreState<'_>, id: OutboxId) -> Result<()> {
    core.cancel_outbox(&id)
}

#[tauri::command]
fn hand_to_holder(core: CoreState<'_>, send: HandOver) -> Result<()> {
    core.hand_to_holder(send)
}

#[tauri::command]
async fn turn_on_holding(core: CoreState<'_>, device: ContactId) -> Result<()> {
    core.turn_on_holding(&device).await
}

#[tauri::command]
fn keep_outbox(core: CoreState<'_>, id: OutboxId) -> Result<()> {
    core.keep_outbox(&id)
}

#[tauri::command]
async fn create_app_token(core: CoreState<'_>, token: NewAppToken) -> Result<AppTokenLink> {
    core.create_app_token(token).await
}

#[tauri::command]
fn list_app_tokens(core: CoreState<'_>) -> Result<Vec<AppToken>> {
    core.app_tokens()
}

#[tauri::command]
fn revoke_app_token(core: CoreState<'_>, id: String) -> Result<()> {
    core.revoke_app_token(&id)
}

#[tauri::command]
fn list_drop_folders(core: CoreState<'_>) -> Vec<DropFolder> {
    core.drop_folders()
}

#[tauri::command]
fn add_drop_folder(core: CoreState<'_>, contact: ContactId, path: String) -> Result<DropFolder> {
    core.add_drop_folder(&contact, path)
}

#[tauri::command]
fn remove_drop_folder(core: CoreState<'_>, id: String) -> Result<()> {
    core.remove_drop_folder(&id)
}

#[tauri::command]
fn resume_drop_folder(core: CoreState<'_>, id: String) -> Result<()> {
    core.resume_drop_folder(&id)
}

#[tauri::command]
fn stop_drop_folder(core: CoreState<'_>, contact: ContactId, id: String) -> Result<()> {
    core.stop_drop_folder(&contact, &id)
}

#[tauri::command]
fn set_drop_folder_paused(core: CoreState<'_>, id: String, paused: bool) -> Result<()> {
    core.set_drop_folder_paused(&id, paused)
}

#[tauri::command]
fn list_drop_folder_pending(core: CoreState<'_>) -> Vec<PendingDropFile> {
    core.drop_folder_pending()
}

#[tauri::command]
fn unsend_drop_file(core: CoreState<'_>, folder: String, path: String) -> Result<()> {
    core.unsend_drop_file(&folder, &path)
}

#[tauri::command]
fn accept_offer_into(core: CoreState<'_>, id: TransferId, folder: String) -> Result<()> {
    core.accept_offer_into(&id, folder)
}

#[tauri::command]
fn respond_to_offer(core: CoreState<'_>, id: TransferId, accept: bool) -> Result<()> {
    core.respond_to_offer(&id, accept)
}

#[tauri::command]
fn undo_decline(core: CoreState<'_>, id: TransferId) -> Result<()> {
    core.undo_decline(&id)
}

#[tauri::command]
fn respond_to_pair_request(core: CoreState<'_>, id: PairRequestId, accept: bool) -> Result<()> {
    core.respond_to_pair_request(&id, accept)
}

#[tauri::command]
fn resolve_conflict(core: CoreState<'_>, transfer: TransferId, replace: bool) -> Result<()> {
    core.resolve_conflict(&transfer, replace)
}

#[tauri::command]
fn nearby_unavailable(core: CoreState<'_>) -> Option<NearbyUnavailable> {
    core.nearby_unavailable()
}

#[tauri::command]
async fn resend(core: CoreState<'_>, id: TransferId, to: Option<Vec<Recipient>>) -> Result<Sent> {
    core.resend(&id, to).await
}

#[tauri::command]
async fn retry_failed(
    core: CoreState<'_>,
    id: TransferId,
    to: Option<Vec<Recipient>>,
) -> Result<Vec<Retried>> {
    core.retry_failed(&id, to).await
}

#[tauri::command]
async fn check_delivery(
    core: CoreState<'_>,
    id: TransferId,
    to: Recipient,
) -> Result<DeliveryCheck> {
    core.check_delivery(&id, &to).await
}

#[tauri::command]
fn list_history(core: CoreState<'_>) -> Vec<HistoryEntry> {
    core.history()
}

#[tauri::command]
fn list_activity(core: CoreState<'_>) -> Vec<Placed> {
    core.activity()
}

#[tauri::command]
fn diagnostics(core: CoreState<'_>) -> Diagnostics {
    core.diagnostics()
}

#[tauri::command]
fn usage_preview(core: CoreState<'_>) -> UsageReport {
    core.usage_preview()
}

#[tauri::command]
fn clear_history(core: CoreState<'_>) -> Result<()> {
    core.clear_history()
}

#[tauri::command]
fn remove_history(core: CoreState<'_>, id: TransferId) {
    core.remove_history(&id)
}

#[tauri::command]
fn dismiss_attention(core: CoreState<'_>, id: TransferId) {
    core.dismiss_attention(&id)
}

// Shell: things only the OS can do.

fn shell_error(err: impl ToString) -> CoreError {
    CoreError::Platform {
        reason: err.to_string(),
    }
}

/// Opens the system file picker (`media`: photos and videos) and describes the
/// chosen files as items to send. Empty when the user cancels.
#[tauri::command]
async fn pick_files(app: AppHandle, core: CoreState<'_>, media: bool) -> Result<Vec<SendItem>> {
    // iOS too: the dialog plugin shows the photo picker for media and copies
    // what is picked into the app's Caches, so a later Outbox retry can read it.
    #[cfg(not(target_os = "android"))]
    {
        use tauri_plugin_dialog::DialogExt;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut dialog = app.dialog().file();
        if media {
            dialog = dialog.add_filter(
                "Photos and videos",
                &[
                    "jpg", "jpeg", "png", "gif", "webp", "heic", "avif", "mp4", "mov", "mkv",
                    "webm",
                ],
            );
        }
        dialog.pick_files(move |paths| {
            let _ = tx.send(paths);
        });
        let paths = rx.await.map_err(shell_error)?.unwrap_or_default();
        let paths = paths
            .into_iter()
            .map(|p| Ok(p.into_path().map_err(shell_error)?.display().to_string()))
            .collect::<Result<_>>()?;
        core.describe_paths(paths).await
    }
    #[cfg(target_os = "android")]
    {
        let _ = (app, core);
        tauri::async_runtime::spawn_blocking(move || android::pick_files(media))
            .await
            .map_err(shell_error)?
    }
}

/// Opens the system folder picker. A path on desktop, a SAF tree URI on
/// Android, and on iOS a copy in the app's Caches (to send; iOS receives
/// into the app's own folder, so the receive screen doesn't offer this).
#[tauri::command]
async fn pick_folder(app: AppHandle) -> Result<Option<String>> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.dialog().file().pick_folder(move |path| {
            let _ = tx.send(path);
        });
        Ok(rx.await.map_err(shell_error)?.map(|p| p.to_string()))
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        tauri::async_runtime::spawn_blocking(android::pick_directory)
            .await
            .map_err(shell_error)?
    }
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        tauri::async_runtime::spawn_blocking(ios::pick_folder)
            .await
            .map_err(shell_error)?
    }
}

/// Opens the phone's share sheet with `text` (a link to send someone, the log).
#[tauri::command]
async fn share_text(text: String) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        tauri::async_runtime::spawn_blocking(move || android::share_text(&text))
            .await
            .map_err(shell_error)?
    }
    // Elsewhere the page shares through the Web Share API, where there is one.
    #[cfg(not(target_os = "android"))]
    {
        let _ = text;
        Err(waft_core::CoreError::Unimplemented {
            feature: "sharing from here".into(),
        })
    }
}

/// Shows a received file or folder selected in the system file manager.
/// Android has no "reveal": it opens the file or folder, or the Downloads app.
/// iOS opens the Files app at it.
#[tauri::command]
async fn reveal_in_folder(app: AppHandle, path: String) -> Result<()> {
    #[cfg(desktop)]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener().reveal_item_in_dir(path).map_err(shell_error)
    }
    #[cfg(target_os = "android")]
    {
        let _ = app;
        tauri::async_runtime::spawn_blocking(move || android::open_received(&path))
            .await
            .map_err(shell_error)?
    }
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_opener::OpenerExt;
        // Files opens `shareddocuments://` URLs; the path must be in the app's
        // Documents, which Info.ios.plist shares.
        let url = tauri::Url::from_file_path(&path)
            .map_err(|()| shell_error(format!("not a path: {path}")))?
            .as_str()
            .replacen("file://", "shareddocuments://", 1);
        app.opener()
            .open_url(url, None::<&str>)
            .map_err(shell_error)
    }
}

/// Items dropped or shared since the last call, one entry per share. Call at
/// startup and on each `ExternalItemsWaiting` event.
#[tauri::command]
fn take_external_items() -> Vec<external::ExternalItems> {
    external::take()
}

/// Acknowledge a handled link, if any, and return the latest pending tap.
#[tauri::command]
fn take_external_link(handled: Option<u32>) -> Option<external::ExternalLink> {
    external::take_link(handled)
}

/// The command and event list. The wasm build mirrors these names in
/// `crates/waft-web/src/lib.rs`.
fn specta_builder() -> Builder<tauri::Wry> {
    Builder::new()
        .commands(collect_commands![
            get_settings,
            patch_settings,
            appearance::device_accent,
            my_device,
            list_contacts,
            pair_by_code,
            pair_by_link,
            create_invite_link,
            create_request_link,
            request_link,
            stop_request_link,
            rename_contact,
            clear_contact_nickname,
            set_contact_save_dir,
            set_contact_favorite,
            set_contact_kind,
            set_device_face,
            set_contact_blocked,
            forget_contact,
            list_nearby,
            set_discoverability,
            request_nearby_pair,
            describe_paths,
            holding,
            drop_held,
            move_held_dir,
            send,
            receive,
            cancel_transfer,
            list_transfers,
            questions,
            list_outbox,
            cancel_outbox,
            hand_to_holder,
            turn_on_holding,
            list_history,
            list_activity,
            clear_history,
            remove_history,
            dismiss_attention,
            diagnostics,
            usage_preview,
            respond_to_offer,
            undo_decline,
            respond_to_pair_request,
            resolve_conflict,
            nearby_unavailable,
            keep_outbox,
            create_app_token,
            list_app_tokens,
            revoke_app_token,
            list_drop_folders,
            add_drop_folder,
            remove_drop_folder,
            resume_drop_folder,
            stop_drop_folder,
            set_drop_folder_paused,
            list_drop_folder_pending,
            unsend_drop_file,
            accept_offer_into,
            resend,
            retry_failed,
            check_delivery,
            pick_files,
            pick_folder,
            reveal_in_folder,
            share_text,
            take_external_items,
            take_external_link,
            firewall::firewall_blocks_waft,
            firewall::allow_through_firewall,
            firewall::open_firewall_settings,
            permissions::permissions,
            permissions::ask_permission,
            panel::panel,
            hotspot::current_hotspot,
            hotspot::start_hotspot,
            hotspot::stop_hotspot,
            updater::check_for_update,
            updater::install_update,
            updater::test_feed,
            updater::set_test_feed,
            autostart::open_at_login,
            autostart::set_open_at_login,
            crash::pending_crash,
            crash::dismiss_crash,
            log_share::recent_log,
        ])
        .events(collect_events![
            CoreUpdate,
            external::ExternalItemsWaiting,
            external::ExternalLink,
            hotspot::HotspotStopped,
            updater::UpdateChanged
        ])
        // The browser build words notifications in the page.
        .typ::<waft_core::Notification>()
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
    // Specta leaves a space after union separators at line breaks.
    let generated = std::fs::read_to_string(path).expect("read exported bindings");
    let clean = generated
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(path, format!("{clean}\n")).expect("normalize exported bindings");
}

/// Logs to the console (logcat on Android) and to a file in the app's log
/// folder. The core logs through `tracing`, forwarded here by its `log` feature.
fn logging<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    use tauri_plugin_log::{RotationStrategy, Target, TargetKind};
    let ours = if cfg!(debug_assertions) {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    };
    tauri_plugin_log::Builder::new()
        .level(log::LevelFilter::Info)
        .level_for("waft_core", ours)
        .level_for("waft_lib", ours)
        // iroh enters a span on every packet; those lines say nothing.
        .level_for("tracing::span", log::LevelFilter::Off)
        // iroh and iroh-blobs log a line per packet or store op at Info, and
        // swarm-discovery warns on every mDNS send a VPN refuses: they flood
        // logcat and the log file.
        .level_for("iroh", log::LevelFilter::Warn)
        .level_for("iroh_blobs", log::LevelFilter::Warn)
        .level_for("swarm_discovery", log::LevelFilter::Error)
        .format(|out, message, record| {
            out.finish(format_args!(
                "{} {:<5} {}: {message}",
                tauri_plugin_log::TimezoneStrategy::UseLocal.get_now(),
                record.level(),
                record.target(),
            ))
        })
        .targets([
            Target::new(TargetKind::Stdout),
            Target::new(TargetKind::LogDir { file_name: None }),
        ])
        .max_file_size(4_000_000)
        .rotation_strategy(RotationStrategy::KeepOne)
        .build()
}

/// Names an event in the log. What is inside it stays out: file names, and
/// links that carry a token.
fn log_event(event: &waft_core::CoreEvent) {
    // Formatted inside the macro, so a release build skips the work.
    log::debug!(
        target: "waft_lib::events",
        "{}",
        format!("{event:?}").split('(').next().unwrap_or_default()
    );
}

/// Brings the window back from the tray or the taskbar. On Android a
/// notification tap already opens the activity.
fn show_main(app: &AppHandle) {
    #[cfg(desktop)]
    tray::show_window(app);
    #[cfg(mobile)]
    let _ = app;
}

/// Writes every panic, with a backtrace, to the log file as well as stderr.
fn log_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        log::error!("panic: {info}\n{backtrace}");
        previous(info);
    }));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(windows)]
    firewall::exit_if_helper();

    log_panics();
    crash::install();
    let builder = specta_builder();
    #[cfg(mobile)]
    let taps = notifications::listen();

    // `pnpm bench start` times a release build's cold start: it reports once the
    // page has loaded, then quits.
    let bench_start = std::env::var_os("WAFT_BENCH_START").is_some();
    // First thing, so a login launch doesn't flash an icon in the Dock.
    // `LSUIElement` would do it too, but then macOS never gives Waft the focus.
    // A relaunch after an update can repeat the argument; setup puts that right.
    #[cfg(target_os = "macos")]
    #[expect(clippy::disallowed_methods)]
    let login_launch = autostart::started_hidden(&std::env::args().collect::<Vec<_>>());
    #[cfg(target_os = "macos")]
    if login_launch {
        tray::leave_dock_early();
    }
    // Dev (and bench) only: a second instance with its own state and device key,
    // for testing two devices on one PC. It also skips the single-instance guard.
    let separate_dir = std::env::var_os("WAFT_DATA_DIR")
        .filter(|_| cfg!(debug_assertions) || bench_start)
        .map(std::path::PathBuf::from);
    let context = tauri::generate_context!();
    // The folder `app_data_dir` gives below, known before the app is built.
    #[cfg(desktop)]
    if let Some(dir) = separate_dir
        .clone()
        .or_else(|| Some(dirs::data_dir()?.join(&context.config().identifier)))
    {
        // `waft send …`: a command for the running Waft, not a launch.
        #[cfg(target_os = "macos")]
        #[expect(clippy::disallowed_methods)]
        if let Some(code) = cli::run(&std::env::args().skip(1).collect::<Vec<_>>(), &dir) {
            std::process::exit(code);
        }
        crash::set_dir(&dir);
    }
    // Desktop only: on Android the relative path is read-only and the export panics.
    #[cfg(all(debug_assertions, desktop))]
    export_bindings("../src/core/bindings.ts");
    // Its own WebView2 profile too: two instances can't share one folder.
    #[cfg(windows)]
    if let Some(dir) = &separate_dir
        && std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none()
    {
        // SAFETY: still single-threaded; nothing else reads the environment yet.
        unsafe { std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", dir.join("webview")) };
    }

    let app = tauri::Builder::default();
    #[cfg(desktop)]
    let app = match separate_dir {
        Some(_) => app,
        // A second launch focuses the running window instead, and hands over
        // what it was opened with ("Send with Waft" in Explorer).
        None => app.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            // A login launch while Waft already runs stays in the tray.
            if !autostart::started_hidden(&args) {
                tray::show_window(app);
            }
            external::open_paths(
                app,
                external::paths_from_args(args, std::path::Path::new(&cwd)),
            );
        })),
    };
    let app = app
        .plugin(logging())
        // Reads a copied pairing code or link so Add can offer it (the WebView's own clipboard read is unreliable).
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init());
    #[cfg(desktop)]
    let app = app
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(autostart::plugin());
    #[cfg(mobile)]
    let app = app.plugin(tauri_plugin_haptics::init());
    #[cfg(target_os = "android")]
    let app = app.plugin(android::init());
    #[cfg(target_os = "ios")]
    let app = app.plugin(ios::init());
    #[cfg_attr(not(target_os = "macos"), expect(unused_mut))]
    let mut app = app
        .invoke_handler(builder.invoke_handler())
        .on_page_load(move |_, payload| {
            if bench_start && payload.event() == tauri::webview::PageLoadEvent::Finished {
                println!("BENCH ready");
                std::process::exit(0);
            }
        })
        .setup(move |app| {
            builder.mount_events(app)?;
            // The window starts hidden (tauri.conf.json) and is shown only once
            // the core is managed, so the page never calls a command without it.
            // A login launch, or a relaunch after an update installed from the
            // tray, stays hidden.
            #[cfg(desktop)]
            let show_window;
            let separate = separate_dir.is_some();
            let data_dir = match separate_dir {
                Some(dir) => dir,
                None => app.path().app_data_dir()?,
            };
            #[cfg(desktop)]
            {
                let cache_dir = app
                    .path()
                    .app_cache_dir()
                    .unwrap_or_else(|_| data_dir.join("cache"));
                let updates = updater::Updates::load(
                    app.package_info().version.to_string(),
                    &data_dir,
                    cache_dir,
                );
                let args = updates.launch_args();
                show_window = !updates.start_hidden(autostart::started_hidden(&args));
                tray::in_dock(app.handle(), show_window);
                if let Ok(cwd) = std::env::current_dir() {
                    external::open_paths(app.handle(), external::paths_from_args(args, &cwd));
                }
                app.manage(updates);
            }
            #[cfg(target_os = "macos")]
            finder::init(app.handle());
            #[cfg(mobile)]
            crash::set_dir(&data_dir);
            let storage = Arc::new(FileStorage::new(data_dir.join("state"))?);
            #[cfg(target_os = "macos")]
            app.manage(clipboard::CopiedImages(data_dir.join("clipboard")));
            #[cfg(target_os = "macos")]
            let apps_dir = data_dir.clone();
            let platform = platform::AppPlatform::new(app.handle().clone(), data_dir, separate);
            // Before the core starts, so its first notifications keep their buttons.
            #[cfg(desktop)]
            let answers = Arc::new(std::sync::OnceLock::new());
            #[cfg(desktop)]
            notifications::answer_from_notifications(app.handle(), answers.clone());
            #[cfg(target_os = "android")]
            let saved = storage.clone();
            let core = match tauri::async_runtime::block_on(Core::start(platform.clone(), storage))
            {
                Ok(core) => Arc::new(core),
                // Say why before quitting, instead of vanishing (a refused keychain on
                // macOS, a Keystore that fails on Android).
                Err(err) => {
                    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
                    log::error!("could not start: {err}");
                    #[cfg(desktop)]
                    tray::in_dock(app.handle(), true);
                    // Never shown on a computer; a blank page stops it calling commands too.
                    if let Some(window) = app.get_webview_window("main")
                        && let Ok(blank) = "about:blank".parse()
                    {
                        let _ = window.navigate(blank);
                    }
                    let handle = app.handle().clone();
                    #[cfg(not(target_os = "android"))]
                    let quit = {
                        let handle = handle.clone();
                        move || handle.exit(1)
                    };
                    #[cfg(target_os = "android")]
                    let quit = android::quit;
                    // Without "platform failed:" before words written for the person.
                    let say = move |err| {
                        let message = match err {
                            CoreError::Platform { reason } => reason,
                            err => err.to_string(),
                        };
                        handle
                            .dialog()
                            .message(message)
                            .title("Waft couldn't start")
                            .kind(MessageDialogKind::Error)
                    };
                    #[cfg(target_os = "android")]
                    if platform.key_is_gone() {
                        let buttons = tauri_plugin_dialog::MessageDialogButtons::OkCancelCustom(
                            "Start as a new device".into(),
                            "Close".into(),
                        );
                        say(err).buttons(buttons).show(move |new_device| {
                            if new_device && let Err(err) = platform.start_over() {
                                say(err).show(move |_| quit());
                            } else {
                                quit();
                            }
                        });
                        return Ok(());
                    }
                    say(err).show(move |_| quit());
                    return Ok(());
                }
            };
            platform.set_presence(core.wants_presence());
            #[cfg(target_os = "macos")]
            clipboard::tidy_up(&core, &app.state::<clipboard::CopiedImages>().0);
            #[cfg(target_os = "android")]
            {
                let settings = core.settings();
                android::set_push(settings.wake_by_push, settings.notifications);
                // Reads every saved document: not before the first screen.
                std::thread::spawn(move || android::release_unused_access(&saved));
            }
            usage::spawn(core.clone());
            #[cfg(desktop)]
            updater::spawn(app.handle().clone(), core.clone());
            // CI's iOS job compares this across a relaunch (the key must persist).
            log::info!("started as device {}", core.my_device().id);
            // Debug builds: WAFT_OPEN=/me opens that screen first, so CI can
            // screenshot screens it can't tap its way to.
            #[cfg(debug_assertions)]
            if let (Ok(route), Some(window)) =
                (std::env::var("WAFT_OPEN"), app.get_webview_window("main"))
                && let Ok(url) = window.url().map(|base| base.join(&route))
                && let Ok(url) = url
            {
                let _ = window.navigate(url);
            }
            #[cfg(desktop)]
            let _ = answers.set(core.clone());

            #[cfg(target_os = "android")]
            android::set_share_targets(&core.contacts());
            shell_effects::spawn(core.clone(), platform.clone());
            let mut events = core.subscribe();
            let handle = app.handle().clone();
            let watched = core.clone();
            tauri::async_runtime::spawn(async move {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    match events.recv().await {
                        Ok(event) => {
                            log_event(&event);
                            let _ = CoreUpdate(event).emit(&handle);
                        }
                        // Skipped events may have changed state the UI shows: send it whole.
                        Err(RecvError::Lagged(_)) => {
                            for event in watched.snapshot() {
                                let _ = CoreUpdate(event).emit(&handle);
                            }
                        }
                        Err(RecvError::Closed) => break,
                    }
                }
            });
            #[cfg(desktop)]
            {
                #[cfg(target_os = "macos")]
                cli::serve(app.handle().clone(), core.clone(), &apps_dir);
                tray::init(app, core.clone(), !show_window);
                if let Some(window) = app.get_webview_window("main") {
                    let handle = app.handle().clone();
                    let core = core.clone();
                    let view = window.clone();
                    window.on_window_event(move |event| {
                        if let tauri::WindowEvent::Focused(focused) = event {
                            core.set_in_view(*focused && view.is_visible().unwrap_or(false));
                        }
                        if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop {
                            paths,
                            ..
                        }) = event
                        {
                            let paths = paths.clone();
                            tauri::async_runtime::spawn(external::offer_paths(
                                handle.clone(),
                                core.clone(),
                                paths,
                            ));
                        }
                    });
                }
            }
            #[cfg(target_os = "android")]
            {
                // The plugin calls `core.network_changed()`, delivers shares and push wakes.
                android::attach(app.handle().clone(), core.clone(), platform);
                android::set_theme(core.settings().theme);
                // The setup sheet asks for notifications and the local network.
            }
            #[cfg(target_os = "ios")]
            {
                // The plugin calls `core.network_changed()`.
                ios::attach(core.clone());
                ios::set_theme(core.settings().theme);
            }
            #[cfg(desktop)]
            let started = core.clone();
            #[cfg(mobile)]
            notifications::answer_mobile(app.handle().clone(), core.clone(), taps);
            app.manage(core);
            #[cfg(desktop)]
            {
                external::core_started(app.handle(), started);
                if show_window && let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                }
            }
            Ok(())
        })
        .build(context)
        .expect("error while building Waft");
    // Tauri would put it back in the Dock as the app finishes launching.
    #[cfg(target_os = "macos")]
    if login_launch {
        app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
    app.run(|_app, event| {
        // Quitting installs a ready update, without a relaunch (not the
        // restart an install itself asks for).
        #[cfg(desktop)]
        if let tauri::RunEvent::ExitRequested { code, .. } = &event
            && *code != Some(tauri::RESTART_EXIT_CODE)
        {
            updater::install_on_quit(_app);
        }
        if let tauri::RunEvent::Exit = event {
            // Quit, a restart (moving held sends, an update) or the last
            // window closing: peers see a clean disconnect, not a drop.
            #[cfg(desktop)]
            updater::stop_core(_app);
            crash::clean_exit();
        }
        // Swiped from Recents: the core stays, so this phone can still
        // receive. Android ends the process itself when nothing keeps it.
        #[cfg(target_os = "android")]
        if let tauri::RunEvent::ExitRequested {
            code: None, api, ..
        } = &event
            // Without a core there is nothing to keep, and the next open tries again.
            && _app.try_state::<Arc<Core>>().is_some()
        {
            api.prevent_exit();
        }
        // Opened again after that: Android made a new, blank Activity.
        #[cfg(target_os = "android")]
        if let tauri::RunEvent::ActivityRequested { activity_id, .. } = &event {
            let mut config = _app.config().app.windows[0].clone();
            // Its own label: the old window can still be closing.
            config.label = format!("main{activity_id}");
            let window = tauri::WebviewWindowBuilder::from_config(_app, &config)
                .and_then(|window| window.activity_id(*activity_id).build());
            if let Err(err) = window {
                log::error!("could not reopen the window: {err}");
            }
        }
        // macOS: the Dock icon opens the window after a login launch or a close to the tray.
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } = event
        {
            tray::show_window(_app);
        }
        // iOS: a waft:// link (Info.ios.plist registers the scheme).
        #[cfg(target_os = "ios")]
        if let tauri::RunEvent::Opened { urls } = &event {
            for url in urls.iter().filter(|url| url.scheme() == "waft") {
                // The host only: the fragment is an invite.
                log::info!(
                    "opened a waft://{} link (path {:?}, fragment {})",
                    url.host_str().unwrap_or(""),
                    url.path(),
                    url.fragment().is_some()
                );
                external::offer_link(Some(_app), url.to_string());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    struct Keep;

    impl log::Log for Keep {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            if record.target() == "waft_lib::events" {
                LOGGED.lock().unwrap().push(record.args().to_string());
            }
        }
        fn flush(&self) {}
    }

    #[test]
    fn an_event_is_logged_without_its_links_and_files() {
        log::set_logger(&Keep).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
        let event = serde_json::from_value(serde_json::json!({
            "kind": "transfers",
            "data": [{
                "id": "1", "direction": "send", "items": [], "recipients": [],
                "done": 0, "total": 0, "states": {}, "progress": {}, "routes": {},
                "link": "https://example.com/#a-secret-token",
                "cancelling": false, "results": {},
            }],
        }))
        .unwrap();
        assert!(format!("{event:?}").contains("a-secret-token"));
        super::log_event(&event);
        assert_eq!(*LOGGED.lock().unwrap(), ["Transfers"]);
    }
}
