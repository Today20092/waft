//! The Android half of the shell: registers `WaftPlugin.kt` (in
//! `gen/android/app/src/main/java/app/usewaft/android/`) and receives its
//! callbacks over JNI.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use jni::objects::{GlobalRef, JObject, JString};
use jni::{JNIEnv, JavaVM};
use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{AppHandle, Wry};
use waft_core::{ContactId, Core, CoreError, FileStorage, ItemSource, SendItem};

use crate::external::ExternalItems;
use crate::platform::AppPlatform;

/// `WaftPlugin` itself. Tauri's own calls go through an open Activity, and there
/// is none once Waft is swiped from Recents (tauri-apps/tauri#15671).
static PLUGIN: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();
type Reply = Result<String, String>;
type Callback = Box<dyn FnOnce(Reply) + Send>;
/// Commands `WaftPlugin` has yet to answer.
static CALLS: LazyLock<Mutex<HashMap<i64, Callback>>> = LazyLock::new(Mutex::default);
static CORE: OnceLock<Arc<Core>> = OnceLock::new();
static APP: OnceLock<AppHandle> = OnceLock::new();
static PLATFORM: OnceLock<Arc<AppPlatform>> = OnceLock::new();

pub fn init() -> TauriPlugin<Wry> {
    Builder::new("waft")
        .setup(|_app, api| {
            api.register_android_plugin("app.usewaft.android", "WaftPlugin")?;
            Ok(())
        })
        .build()
}

/// Hands the started core, app and platform to the JNI callbacks below.
pub fn attach(app: AppHandle, core: Arc<Core>, platform: Arc<AppPlatform>) {
    let _ = APP.set(app);
    let _ = PLATFORM.set(platform);
    let _ = CORE.set(core.clone());
    core.set_in_view(!STOPPED.load(Ordering::Relaxed));
    tell_backgrounded();
}

/// [`pause_if_uncovered`], off the calling (main) thread.
fn tell_backgrounded() {
    if let Some(platform) = PLATFORM.get() {
        tauri::async_runtime::spawn_blocking(|| pause_if_uncovered(platform));
    }
}

/// Sends pause only while Waft is off screen and its foreground service doesn't
/// carry them (#886): with it, Android keeps them going, and a paused send would
/// hold the service's locks for nothing. Called when either changes. Never on
/// the main thread: it waits for a plugin call that may need that thread.
pub fn pause_if_uncovered(platform: &AppPlatform) {
    // One at a time, so the last one tells the newest state.
    static TELLING: Mutex<()> = Mutex::new(());
    let _one = TELLING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(core) = CORE.get() {
        let uncovered = platform.transfer_uncovered();
        core.set_backgrounded(STOPPED.load(Ordering::SeqCst) && uncovered);
    }
}

/// Called by `WaftPlugin` as it is made.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeAttach(
    env: JNIEnv,
    this: JObject,
) {
    if let (Ok(vm), Ok(plugin)) = (env.get_java_vm(), env.new_global_ref(this)) {
        let _ = PLUGIN.set((vm, plugin));
    }
}

/// Calls a `WaftPlugin` function that takes strings and says yes or no. It answers at
/// once, also while the app is being set up.
pub fn ask(function: &str, args: &[&str]) -> waft_core::Result<bool> {
    let (vm, plugin) = PLUGIN
        .get()
        .ok_or_else(|| crate::shell_error("the Android plugin is not loaded"))?;
    let mut env = vm.attach_current_thread().map_err(crate::shell_error)?;
    let mut call = || {
        let args = args
            .iter()
            .map(|arg| env.new_string(arg))
            .collect::<Result<Vec<_>, _>>()?;
        let signature = format!("({})Z", "Ljava/lang/String;".repeat(args.len()));
        let args: Vec<_> = args.iter().map(Into::into).collect();
        env.call_method(plugin, function, signature, &args)?.z()
    };
    let answer = call();
    if answer.is_err() {
        let _ = env.exception_clear();
    }
    answer.map_err(crate::shell_error)
}

/// Closes Waft's window and ends its process. Tauri's exit aborts while a page is
/// open, which Android shows as a crash.
pub fn quit() {
    crate::crash::clean_exit();
    if let Err(err) = ask("quit", &[]) {
        log::error!("could not quit: {err}");
    }
}

/// Called by `WaftPlugin` with a command's answer, or why it failed.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeReply(
    mut env: JNIEnv,
    _this: JObject,
    id: jni::sys::jlong,
    ok: jni::sys::jboolean,
    data: JString,
) {
    let data = env.get_string(&data).map(String::from);
    let call = CALLS.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    if let Some(call) = call {
        call(match data {
            Ok(data) if ok != 0 => Ok(data),
            Ok(data) => Err(data),
            Err(err) => Err(err.to_string()),
        });
    }
}

/// Forget the reply if the caller goes away, e.g. a Bluetooth call timed out.
struct Pending(i64);

impl Drop for Pending {
    fn drop(&mut self) {
        CALLS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// Posts in call order, even when a cancelled request must be followed by a stop.
fn post(command: &str, args: impl Serialize, reply: Callback) -> waft_core::Result<Pending> {
    let error = |reason| CoreError::Platform { reason };
    let args = serde_json::to_string(&args).map_err(crate::shell_error)?;
    static NEXT: AtomicI64 = AtomicI64::new(0);
    let (vm, plugin) = PLUGIN
        .get()
        .ok_or_else(|| error("the Android plugin is not loaded".into()))?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let pending = Pending(id);
    CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, reply);
    let sent = vm.attach_current_thread().and_then(|mut env| {
        let command = env.new_string(command)?;
        let args = env.new_string(args)?;
        env.call_method(
            plugin,
            "run",
            "(JLjava/lang/String;Ljava/lang/String;)V",
            &[id.into(), (&command).into(), (&args).into()],
        )
        .map(drop)
    });
    sent.map_err(crate::shell_error)?;
    Ok(pending)
}

/// Drop handlers must queue cleanup before the next user of the radios.
/// Waiting for a reply could block the Android main thread.
pub(crate) fn post_cleanup(command: &str, args: impl Serialize) {
    if let Err(error) = post(command, args, Box::new(|_| {})) {
        log::warn!("couldn't post {command}: {error}");
    }
}

fn decode<T: serde::de::DeserializeOwned>(reply: Reply) -> waft_core::Result<T> {
    let data = reply.map_err(|reason| CoreError::Platform { reason })?;
    serde_json::from_str(&data).map_err(crate::shell_error)
}

pub(crate) fn call<T: serde::de::DeserializeOwned>(
    command: &str,
    args: impl Serialize,
) -> waft_core::Result<T> {
    let (tx, rx) = channel();
    let _pending = post(
        command,
        args,
        Box::new(move |reply| {
            let _ = tx.send(reply);
        }),
    )?;
    decode(rx.recv().map_err(crate::shell_error)?)
}

/// Like call, but a long-running radio call doesn't occupy a thread.
pub(crate) async fn call_async<T: serde::de::DeserializeOwned>(
    command: &str,
    args: impl Serialize,
) -> waft_core::Result<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _pending = post(
        command,
        args,
        Box::new(move |reply| {
            let _ = tx.send(reply);
        }),
    )?;
    decode(rx.await.map_err(crate::shell_error)?)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    active: bool,
    transfer: bool,
    steady: bool,
}

/// Starts, updates or stops the foreground service: `active` keeps the
/// endpoint reachable, `transfer` holds the wake and Wi-Fi locks, and
/// `steady` (`active` without a push wake) is remembered across an update.
/// False when Android refused it.
pub fn set_background_service(active: bool, transfer: bool, steady: bool) -> bool {
    let args = Active {
        active,
        transfer,
        steady,
    };
    match call::<serde_json::Value>("setBackgroundService", args) {
        Ok(_) => true,
        Err(err) => {
            eprintln!("waft: background service: {err}");
            false
        }
    }
}

#[derive(Serialize)]
struct ProgressArgs {
    redact: bool,
    title: String,
    body: String,
    done: u64,
    total: u64,
}

/// Shows the running transfers on the foreground service's notification, at
/// most once a second for `progress` alone, so someone who left the app sees
/// the send go on. A transfer starting or ending always shows at once: no
/// later progress might come to correct a skipped one.
pub fn show_progress(core: &Core, progress: bool, redact: bool) {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if progress && last.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            return;
        }
        *last = Some(Instant::now());
    }
    let Some(running) = core.running_summary() else {
        return;
    };
    let args = ProgressArgs {
        redact,
        title: waft_core::wording::progress_title(&running),
        body: waft_core::wording::progress_body(running.done, running.total),
        done: running.done,
        total: running.total,
    };
    if let Err(err) = call::<serde_json::Value>("setTransferProgress", args) {
        eprintln!("waft: transfer progress: {err}");
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeNotificationTap(
    mut env: JNIEnv,
    _this: JObject,
    action: JString,
) {
    if let Ok(action) = env.get_string(&action) {
        crate::notifications::tapped(action.into());
    }
}

pub fn notification(notice: crate::notifications::mobile::Notice) -> waft_core::Result<()> {
    call::<serde_json::Value>("updateNotification", notice).map(|_| ())
}

#[derive(Serialize)]
struct ThemeArgs {
    theme: &'static str,
}

/// Dark or light status and navigation bar icons, to match the app's theme
/// (Android follows only the system's on its own).
pub fn set_theme(theme: waft_core::Theme) {
    let theme = match theme {
        waft_core::Theme::Light => "light",
        waft_core::Theme::Dark => "dark",
        waft_core::Theme::System => "system",
    };
    if let Err(err) = call::<serde_json::Value>("setTheme", ThemeArgs { theme }) {
        eprintln!("waft: system bar theme: {err}");
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PickArgs {
    media: bool,
}

#[derive(Deserialize)]
struct Picked {
    items: Vec<SendItem>,
}

/// The system document picker, or the photo picker when `media` is set. The
/// items keep a persisted read grant, so an Outbox send can read them later.
pub fn pick_files(media: bool) -> waft_core::Result<Vec<SendItem>> {
    Ok(call::<Picked>("pickFiles", PickArgs { media })?.items)
}

#[derive(Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    pub tablet: bool,
}

/// The user-facing device name and whether the screen is tablet-sized.
pub fn device_info() -> waft_core::Result<DeviceInfo> {
    call("deviceInfo", ())
}

#[derive(Deserialize)]
struct PickedDirectory {
    uri: Option<String>,
}

#[derive(Deserialize)]
struct Installer {
    installer: Option<String>,
}

/// The package that installed Waft (Play, Obtainium, a browser), when
/// Android knows it. Waits on the plugin: call it off the async runtime.
pub fn installer() -> waft_core::Result<Option<String>> {
    Ok(call::<Installer>("installer", ())?.installer)
}

#[derive(Serialize)]
struct InstallApkArgs<'a> {
    path: &'a str,
}

/// What Android's installer answered: `installed`, `cancelled`, `denied` (no
/// permission to install apps) or `failed`, with Android's own message.
#[derive(Deserialize)]
pub struct Installed {
    pub outcome: String,
    pub message: Option<String>,
}

/// Hands a checked APK to Android's package installer, first asking for the
/// permission to install apps if Waft lacks it. Blocks until Android answers,
/// which can wait on the user: call it off the async runtime.
pub fn install_apk(path: &std::path::Path) -> waft_core::Result<Installed> {
    let path = path.to_string_lossy();
    call("installApk", InstallApkArgs { path: &path })
}

/// A SAF tree URI the app may write into, with a persisted grant.
pub fn pick_directory() -> waft_core::Result<Option<String>> {
    Ok(call::<PickedDirectory>("pickDirectory", ())?.uri)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateArgs<'a> {
    name: &'a str,
    tree_uri: Option<&'a str>,
    /// An unfinished file from an earlier receive to carry on, by URI.
    #[serde(skip_serializing_if = "Option::is_none")]
    kept: Option<&'a str>,
}

#[derive(Deserialize)]
struct Created {
    fd: i32,
    uri: String,
    /// The bytes a carried-on file already holds.
    #[serde(default)]
    held: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FinishArgs<'a> {
    uri: &'a str,
    name: &'a str,
    tree_uri: Option<&'a str>,
    keep: bool,
    /// Whether a file with this name may go; otherwise it's an error.
    replace: bool,
}

#[derive(Deserialize)]
struct Exists {
    exists: bool,
}

/// A received file opened for reading; no `fd` when there is none.
#[derive(Deserialize)]
struct Reading {
    fd: Option<i32>,
    #[serde(default)]
    uri: String,
    #[serde(default)]
    len: u64,
}

#[derive(Deserialize)]
struct Saved {
    uri: String,
}

/// What `download_dir()` returns on Android: received files go through
/// [`ReceivedFolder`] into MediaStore Downloads, which the core can't write.
pub const DOWNLOADS: &str = "content://media/external/downloads";

#[derive(Serialize)]
struct OpenArgs<'a> {
    uri: &'a str,
}

#[derive(Deserialize)]
struct Opened {
    fd: i32,
}

#[derive(Serialize)]
struct ShareTextArgs<'a> {
    text: &'a str,
}

/// Opens Android's share sheet with `text`.
pub fn share_text(text: &str) -> waft_core::Result<()> {
    call::<serde_json::Value>("shareText", ShareTextArgs { text }).map(|_| ())
}

/// Opens a content URI for reading. The plugin detaches the descriptor, so
/// the returned file owns it.
pub fn open_file(uri: &str) -> waft_core::Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    let Opened { fd } = call("openFile", OpenArgs { uri })?;
    // SAFETY: the plugin hands over a fresh descriptor nobody else closes.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Whether `uri` names a picked folder (a SAF tree) rather than one document.
pub fn is_tree(uri: &str) -> bool {
    uri.starts_with("content://") && uri.contains("/tree/") && !uri.contains("/document/")
}

/// A picked folder and the files inside it, named by their path under it
/// ("sub/a.jpg") and read through their own document URIs.
pub fn list_tree(uri: &str) -> waft_core::Result<waft_core::ItemData> {
    let mut files = call::<Picked>("listTree", OpenArgs { uri })?.items;
    // The plugin names each file from the folder down ("Trip/sub/a.jpg").
    let name = files
        .first()
        .and_then(|f| f.name.split_once('/'))
        .map(|(top, _)| top.to_owned())
        .ok_or_else(|| CoreError::InvalidInput {
            reason: "that folder has no files in it".into(),
        })?;
    let top = format!("{name}/");
    for file in &mut files {
        if let Some(rel) = file.name.strip_prefix(&top) {
            file.name = rel.to_owned();
        }
    }
    Ok(waft_core::ItemData::Folder { name, files })
}

/// Shows what a receive saved: a file or picked folder in whatever app views
/// it, and [`DOWNLOADS`] in the Downloads app.
pub fn open_received(uri: &str) -> waft_core::Result<()> {
    call::<serde_json::Value>("openReceived", OpenArgs { uri }).map(|_| ())
}

/// A receive into Downloads (MediaStore) or a folder from [`pick_directory`]
/// (a SAF tree), neither of which the core can write as a path. Each file is
/// written unfinished (pending in Downloads, `name.part` in a tree) through a
/// descriptor, so nothing is staged in app storage. `close` gives it its name,
/// replacing any file there, and `close_new` only when the name is free. A
/// receive cut off leaves its file unfinished for the next try to carry on.
pub struct ReceivedFolder {
    tree: Option<String>,
    open: Arc<std::sync::Mutex<Option<Open>>>,
}

struct Open {
    /// `None` once publishing it was tried, which closes it first.
    file: Option<std::fs::File>,
    uri: String,
    name: String,
}

impl ReceivedFolder {
    /// `folder` is [`DOWNLOADS`] or a tree URI.
    pub fn new(folder: &str) -> Self {
        Self {
            tree: (folder != DOWNLOADS).then(|| folder.to_owned()),
            open: Arc::default(),
        }
    }

    /// Publishes the open file under its name.
    fn publish(&self, replace: bool) -> waft_core::BoxFuture<waft_core::Result<Option<String>>> {
        self.blocking(move |tree, open| {
            // Still open when it isn't published, so `keep` or `abort` finds it.
            let file = open.as_mut().ok_or_else(not_open)?;
            let uri = finish(tree.as_deref(), file, true, replace)?;
            *open = None;
            Ok(Some(uri))
        })
    }

    /// Runs `work` off the async threads: plugin calls and writes block.
    fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(Option<String>, &mut Option<Open>) -> waft_core::Result<T> + Send + 'static,
    ) -> waft_core::BoxFuture<waft_core::Result<T>> {
        let (tree, open) = (self.tree.clone(), self.open.clone());
        Box::pin(async move {
            tauri::async_runtime::spawn_blocking(move || {
                work(tree, &mut open.lock().unwrap_or_else(|e| e.into_inner()))
            })
            .await
            .map_err(|e| CoreError::Platform {
                reason: e.to_string(),
            })?
        })
    }
}

/// Publishes the open file under its name, or deletes it. Returns its final URI.
/// With `replace`, a file already there goes.
fn finish(
    tree: Option<&str>,
    open: &mut Open,
    keep: bool,
    replace: bool,
) -> waft_core::Result<String> {
    let storage = |e: std::io::Error| CoreError::Storage {
        reason: e.to_string(),
    };
    if let (Some(file), true) = (&open.file, keep) {
        file.sync_all().map_err(storage)?;
    }
    open.file = None;
    let args = FinishArgs {
        uri: &open.uri,
        name: &open.name,
        tree_uri: tree,
        keep,
        replace,
    };
    Ok(call::<Saved>("finishReceived", args)?.uri)
}

fn not_open() -> CoreError {
    CoreError::InvalidInput {
        reason: "no file is open".into(),
    }
}

impl waft_core::FileSink for ReceivedFolder {
    fn exists(&self, path: String) -> waft_core::BoxFuture<waft_core::Result<bool>> {
        self.blocking(move |tree, _| {
            let args = CreateArgs {
                name: &path,
                tree_uri: tree.as_deref(),
                kept: None,
            };
            Ok(call::<Exists>("receivedExists", args)?.exists)
        })
    }

    fn existing(
        &self,
        path: String,
    ) -> waft_core::BoxFuture<waft_core::Result<Option<waft_core::Existing>>> {
        self.blocking(move |tree, _| {
            use std::os::fd::FromRawFd;
            let args = CreateArgs {
                name: &path,
                tree_uri: tree.as_deref(),
                kept: None,
            };
            let Reading { fd, uri, len } = call("readReceived", args)?;
            Ok(fd.map(|fd| {
                // SAFETY: the plugin hands over a fresh descriptor nobody else closes.
                let file = unsafe { std::fs::File::from_raw_fd(fd) };
                waft_core::Existing {
                    at: uri,
                    len,
                    modified: file.metadata().and_then(|m| m.modified()).ok(),
                    bytes: Box::new(file),
                }
            }))
        })
    }

    fn open(&self, path: String) -> waft_core::BoxFuture<waft_core::Result<()>> {
        let opened = self.resume(path, None);
        Box::pin(async move { opened.await.map(drop) })
    }

    fn write_chunk(&self, data: Vec<u8>) -> waft_core::BoxFuture<waft_core::Result<()>> {
        self.blocking(move |_, open| {
            use std::io::Write;
            let open = open.as_mut().ok_or_else(not_open)?;
            let file = open.file.as_mut().ok_or_else(not_open)?;
            file.write_all(&data).map_err(|e| CoreError::Storage {
                reason: e.to_string(),
            })
        })
    }

    fn close(&self) -> waft_core::BoxFuture<waft_core::Result<Option<String>>> {
        self.publish(true)
    }

    fn close_new(&self) -> waft_core::BoxFuture<waft_core::Result<Option<String>>> {
        self.publish(false)
    }

    fn rename(&self, path: String) -> waft_core::BoxFuture<waft_core::Result<()>> {
        self.blocking(move |_, open| {
            open.as_mut().ok_or_else(not_open)?.name = path;
            Ok(())
        })
    }

    fn abort(&self) -> waft_core::BoxFuture<waft_core::Result<()>> {
        self.blocking(move |tree, open| match open.take() {
            Some(mut open) => finish(tree.as_deref(), &mut open, false, false).map(|_| ()),
            None => Ok(()),
        })
    }

    fn finish(&self) -> waft_core::BoxFuture<waft_core::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn can_resume(&self) -> bool {
        true
    }

    fn resume(
        &self,
        path: String,
        kept: Option<String>,
    ) -> waft_core::BoxFuture<waft_core::Result<(u64, String)>> {
        self.blocking(move |tree, open| {
            use std::os::fd::FromRawFd;
            let args = CreateArgs {
                name: &path,
                tree_uri: tree.as_deref(),
                kept: kept.as_deref(),
            };
            let Created { fd, uri, held } = call("createReceived", args)?;
            // SAFETY: the plugin hands over a fresh descriptor nobody else closes.
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            *open = Some(Open {
                file: Some(file),
                uri: uri.clone(),
                name: path,
            });
            Ok((held, uri))
        })
    }

    fn keep(&self) -> waft_core::BoxFuture<waft_core::Result<()>> {
        // Left unpublished (pending, or `name.part`) for the next try.
        self.blocking(move |_, open| match open.take() {
            Some(Open {
                file: Some(file), ..
            }) => file.sync_all().map_err(|e| CoreError::Storage {
                reason: e.to_string(),
            }),
            _ => Ok(()),
        })
    }

    fn written(&self) -> waft_core::BoxFuture<waft_core::Result<Box<dyn std::io::Read + Send>>> {
        // The open descriptor only appends, so another one reads.
        self.blocking(|_, open| {
            let uri = &open.as_ref().ok_or_else(not_open)?.uri;
            Ok(Box::new(open_file(uri)?) as _)
        })
    }

    fn discard(&self, kept: String) -> waft_core::BoxFuture<waft_core::Result<()>> {
        self.blocking(move |tree, _| {
            let args = FinishArgs {
                uri: &kept,
                name: "",
                tree_uri: tree.as_deref(),
                keep: false,
                replace: false,
            };
            call::<Saved>("finishReceived", args).map(drop)
        })
    }
}

impl Drop for ReceivedFolder {
    /// A cancelled receive drops its target mid-file: delete what was written.
    fn drop(&mut self) {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut open) = open {
            let _ = finish(self.tree.as_deref(), &mut open, false, false);
        }
    }
}

/// Called by `WaftPlugin` when Android reports something new about its networks.
/// `network` is the one that new sockets use now, 0 without one.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeNetworkChanged(
    _env: JNIEnv,
    _this: JObject,
    network: jni::sys::jlong,
) {
    // Record reports in callback order, including those before the core is ready.
    static LAST_NETWORK: AtomicI64 = AtomicI64::new(0);
    let switched = crate::platform::network_switched(&LAST_NETWORK, network);
    if let Some(core) = CORE.get().cloned() {
        tauri::async_runtime::spawn(async move { core.network_reported(switched).await });
    }
}

/// Called by `WaftPlugin` with what another app shared to Waft: the files
/// as a JSON array of [`SendItem`]s, the text or link when it shared no
/// files (null otherwise), the contact id when the share picked one of my
/// devices in the share sheet (null otherwise), and how many files it can't read.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeItemsShared(
    mut env: JNIEnv,
    _this: JObject,
    json: JString,
    text: JString,
    to: JString,
    unreadable: jni::sys::jint,
) {
    let Ok(json) = env.get_string(&json) else {
        return;
    };
    let text = optional(&mut env, &text);
    let to = optional(&mut env, &to).map(ContactId);
    match serde_json::from_str::<Vec<SendItem>>(&String::from(json)) {
        Ok(mut items) => {
            items.extend(text.map(text_item));
            let unreadable = unreadable.max(0) as u32;
            crate::external::offer(
                APP.get(),
                ExternalItems {
                    items,
                    to,
                    unreadable,
                },
            );
        }
        Err(err) => eprintln!("waft: bad shared items: {err}"),
    }
}

/// A Java string that may be null.
fn optional(env: &mut JNIEnv, s: &JString) -> Option<String> {
    if s.is_null() {
        return None;
    }
    env.get_string(s).ok().map(String::from)
}

/// Shared text or a link (Chrome's Share), sent as a text file named like
/// pasted text (`useSender.addText`, #142).
fn text_item(text: String) -> SendItem {
    SendItem {
        name: "Text.txt".into(),
        size: text.len() as u64,
        files: None,
        source: ItemSource::Text { text },
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareTarget<'a> {
    id: &'a str,
    name: &'a str,
    photo: Option<&'a str>,
}

#[derive(Serialize)]
struct ShareTargets<'a> {
    targets: Vec<ShareTarget<'a>>,
}

/// Publishes my devices and favourites to Android's share sheet (Direct Share), so a share
/// can go straight to one. Called at start and whenever contacts change.
pub fn set_share_targets(contacts: &[waft_core::Contact]) {
    // My devices and favourite people; favourites rank first.
    let mut picked: Vec<_> = contacts
        .iter()
        .filter(|c| (c.kind == waft_core::ContactKind::MyDevice || c.favorite) && !c.blocked)
        .collect();
    picked.sort_by_key(|c| !c.favorite);
    let targets = picked
        .into_iter()
        .map(|c| ShareTarget {
            id: &c.id.0,
            name: &c.name,
            photo: c.photo.as_deref(),
        })
        .collect();
    let targets = ShareTargets { targets };
    // Presence changes fire Contacts on every connect; Android only needs the list when it changes.
    static LAST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let json = serde_json::to_string(&targets).ok();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if json.is_some() && *last == json {
        return;
    }
    match call::<serde_json::Value>("setShareTargets", targets) {
        Ok(_) => *last = json,
        Err(err) => eprintln!("waft: share targets: {err}"),
    }
}

#[derive(Serialize, Deserialize)]
struct Access {
    uris: Vec<String>,
}

/// Gives back the access to files and folders picked before this start that
/// nothing saved needs any more: Android keeps a few hundred an app, then drops
/// the oldest, which can be the save folder (#726).
pub fn release_unused_access(storage: &FileStorage) {
    let release = || -> waft_core::Result<()> {
        let old: Access = call("oldAccess", serde_json::json!({}))?;
        let uris = storage.unmentioned(old.uris)?;
        if !uris.is_empty() {
            call::<serde_json::Value>("releaseAccess", Access { uris })?;
        }
        Ok(())
    };
    if let Err(err) = release() {
        eprintln!("waft: unused file access: {err}");
    }
}

/// Tells Android which Direct Share targets a send went to, so it ranks them.
pub fn used_share_targets(recipients: &[waft_core::Recipient]) {
    let ids: Vec<&str> = recipients
        .iter()
        .filter_map(|to| match to {
            waft_core::Recipient::Contact { id } => Some(id.0.as_str()),
            _ => None,
        })
        .collect();
    if ids.is_empty() {
        return;
    }
    let args = serde_json::json!({ "ids": ids });
    if let Err(err) = call::<serde_json::Value>("usedShareTargets", args) {
        eprintln!("waft: share targets: {err}");
    }
}

/// Called by `WaftPlugin` with a `waft://` link another app opened.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeLinkOpened(
    mut env: JNIEnv,
    _this: JObject,
    url: JString,
) {
    if let Ok(url) = env.get_string(&url) {
        crate::external::offer_link(APP.get(), String::from(url));
    }
}

// An Android permission dialog pauses the activity but does not stop it.
static STOPPED: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_MainActivity_nativeBackgrounded(
    _env: JNIEnv,
    _this: JObject,
    stopped: jni::sys::jboolean,
) {
    STOPPED.store(stopped != 0, Ordering::SeqCst);
    if let Some(core) = CORE.get() {
        core.set_in_view(stopped == 0);
    }
    tell_backgrounded();
}

/// Called by `WaftPlugin` when the app comes on screen or leaves it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeForeground(
    _env: JNIEnv,
    _this: JObject,
    foreground: jni::sys::jboolean,
) {
    // A background-service start Android refused while away is allowed now.
    // Off this (main) thread: the plugin call waits for it.
    if foreground != 0
        && let Some(platform) = PLATFORM.get()
    {
        tauri::async_runtime::spawn_blocking(|| platform.update_background());
    }
    // Back on screen after a doze: refresh the network and redial contacts now,
    // so presence is current within a dial, not the next tick or a long backoff.
    if foreground != 0
        && let Some(core) = CORE.get().cloned()
    {
        tauri::async_runtime::spawn(async move { core.network_changed().await });
    }
    // A phone app stays open for days: an old update check is asked again.
    if foreground != 0
        && let Some(app) = APP.get()
    {
        tauri::async_runtime::spawn(crate::updater::foreground(app.clone()));
    }
}

/// Called by `PresenceService` when Android dropped its `dataSync` type while
/// the core asked for a transfer (Android 15's daily budget). Off the calling
/// (main) thread: an `update_background` holding the lock may be waiting on a
/// plugin call that needs that thread.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_PresenceService_nativeTransferDropped(
    _env: JNIEnv,
    _this: JObject,
) {
    if let Some(platform) = PLATFORM.get() {
        tauri::async_runtime::spawn_blocking(|| platform.transfer_dropped());
    }
}

/// As with nativeTransferDropped, never wait on the plugin from its main thread.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_PresenceService_nativePromotionRefused(
    _env: JNIEnv,
    _this: JObject,
) {
    if let Some(platform) = PLATFORM.get() {
        tauri::async_runtime::spawn_blocking(|| platform.promotion_refused());
    }
}

/// Called by `WaftPlugin` when Android or the user stopped the offline network.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeHotspotStopped(
    _env: JNIEnv,
    _this: JObject,
) {
    use tauri_specta::Event;
    if let Some(app) = APP.get() {
        let _ = crate::hotspot::HotspotStopped.emit(app);
    }
}

/// Whether a VPN routes the Wi-Fi's subnet (or everything) through itself,
/// from `WaftPlugin` on each network change.
static VPN_TAKES_LAN: AtomicBool = AtomicBool::new(false);

pub fn vpn_takes_lan() -> bool {
    VPN_TAKES_LAN.load(Ordering::Relaxed)
}

/// Called by `WaftPlugin` before it reports a network change.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WaftPlugin_nativeVpnTakesLan(
    _env: JNIEnv,
    _this: JObject,
    takes: jni::sys::jboolean,
) {
    VPN_TAKES_LAN.store(takes != 0, Ordering::Relaxed);
}

/// What Android allows now.
pub fn permissions() -> waft_core::Result<crate::permissions::Permissions> {
    call("permissions", ())
}

#[derive(Serialize)]
struct PermissionArgs {
    permission: crate::permissions::Permission,
}

/// The system dialog, or Android's settings page once the dialog can't show.
pub fn ask_permission(
    permission: crate::permissions::Permission,
) -> waft_core::Result<crate::permissions::Permissions> {
    call("askPermission", PermissionArgs { permission })
}

/// Reads the network the QR sheet can show without asking for permission.
pub fn current_hotspot() -> waft_core::Result<Option<crate::hotspot::Hotspot>> {
    call("currentHotspot", ())
}

/// Starts the offline network. Android shows its permission dialog first.
pub fn start_hotspot() -> waft_core::Result<crate::hotspot::Hotspot> {
    call("startHotspot", ())
}

pub fn stop_hotspot() -> waft_core::Result<()> {
    call::<serde_json::Value>("stopHotspot", ()).map(|_| ())
}

#[derive(Deserialize)]
struct PushId {
    id: Option<String>,
}

/// This phone's push ID (ADR 0016), or `None` without Google Play Services.
/// Kept once Kotlin answers: the ID never changes and Play Services rarely
/// come or go. A failed call (the plugin not loaded yet) is asked again.
pub fn push_id() -> Option<String> {
    static ID: OnceLock<Option<String>> = OnceLock::new();
    if let Some(id) = ID.get() {
        return id.clone();
    }
    match call::<PushId>("pushId", ()) {
        Ok(push) => ID.get_or_init(|| push.id).clone(),
        Err(err) => {
            log::warn!("push ID: {err}");
            None
        }
    }
}

#[derive(Serialize)]
struct PushArgs {
    enabled: bool,
    notifications: bool,
}

/// Registers this phone's push ID with api.usewaft.app (Wake by push on), or
/// unregisters it.
pub fn set_push(enabled: bool, notifications: bool) {
    if let Err(err) = call::<serde_json::Value>(
        "setPush",
        PushArgs {
            enabled,
            notifications,
        },
    ) {
        log::warn!("Wake by push: {err}");
    }
}

/// Called by `WakeService` when a push wake arrives while Waft's library is
/// loaded: the background service stays up a while and Contacts are dialled
/// again, so a waiting offer arrives. False tells it to show its plain
/// notification instead: the core hasn't started yet, or Android refused the
/// service (unless the core's notifications are off).
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_usewaft_android_WakeService_nativeWake(
    _env: JNIEnv,
    _this: JObject,
    window_ms: jni::sys::jlong,
) -> jni::sys::jboolean {
    let (Some(platform), Some(core)) = (PLATFORM.get(), CORE.get().cloned()) else {
        return 0;
    };
    let up = platform.hold_awake(std::time::Duration::from_millis(window_ms as u64));
    let quiet = !core.settings().notifications;
    tauri::async_runtime::spawn(async move { core.network_changed().await });
    (up || quiet).into()
}
