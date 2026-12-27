//! The Mac's command-line tool (`docs/command-line.md`, ADR 0023): lists the
//! user's devices and contacts, and sends to one of them. It is Waft's own
//! program, `Waft.app/Contents/MacOS/waft`, started with a command: [`run`]
//! asks the Waft that is already running over a socket in its data folder, and
//! [`serve`] answers there, once the user let other apps send.

use std::cmp::Reverse;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use waft_core::wording::error_text;
use waft_core::{Contact, ContactKind, Core, HistoryEntry, ItemSource, Recipient, SendItem};

use crate::clipboard::{self, Copied, Refusal};
use crate::notification_text::clipboard_refusal;

const USAGE: &str = "\
Send files, text or the clipboard with Waft.

  waft devices [--json]
  waft send --to <device> [--json] <file or folder>...
  waft send --to <device> [--json] -             text from standard input
  waft send --to <device> [--json] --clipboard   what you last copied

Example: waft send --to \"Pixel 8\" photo.jpg
<device> is a name or id from `waft devices`.

Exit codes: 0 sending, 1 failed, 2 wrong command, 3 waiting until the device is
online, 4 turned off in Waft.
More: https://github.com/Today20092/waft/blob/main/docs/command-line.md
";

/// The longest request: a long text, or thousands of paths.
const MAX_REQUEST: u64 = 4 << 20;
/// How long after its start Waft may still be finding who is online.
const SETTLE: Duration = Duration::from_secs(5);
/// How long a Waft that wasn't running gets to start.
const START_WAIT: Duration = Duration::from_secs(20);

/// One line of JSON each way. Both ends are the same program, so this isn't a
/// public format; [`Reply`] is, as what `--json` prints.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Request {
    Devices,
    Send { to: String, what: What },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum What {
    Paths(Vec<PathBuf>),
    Text(String),
    Clipboard,
}

/// Other programs read this: add to it, but don't rename or remove
/// (`docs/command-line.md`).
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Reply {
    Devices(Vec<Device>),
    Sent(Sent),
    Error(Failure),
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    id: String,
    name: String,
    kind: ContactKind,
    online: bool,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sent {
    to: Device,
    /// It waits until the device is online.
    queued: bool,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Failure {
    code: Code,
    message: String,
    /// The devices meant: all with that name, or those with a name like it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    matches: Vec<Device>,
    /// Commands that help.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    next: Vec<Next>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Next {
    run: String,
    /// Runs as printed; otherwise a value needs filling in.
    ready: bool,
}

impl Failure {
    fn next(mut self, run: &str, ready: bool) -> Self {
        let run = run.into();
        self.next.push(Next { run, ready });
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Code {
    /// "Let other apps send with Waft" is off.
    TurnedOff,
    WrongCommand,
    NotRunning,
    UnknownDevice,
    /// Several devices have that name.
    SeveralDevices,
    MissingFile,
    NothingToSend,
    /// A password manager marked the clipboard as secret.
    Secret,
    Failed,
}

fn failure(code: Code, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
        matches: Vec::new(),
        next: Vec::new(),
    }
}

impl From<Contact> for Device {
    fn from(c: Contact) -> Self {
        Self {
            id: c.id.0,
            name: c.name,
            kind: c.kind,
            online: c.online,
        }
    }
}

// The app's side.

/// Answers the tool from now on. Only programs of this user can connect: the
/// socket is theirs alone.
pub fn serve(app: AppHandle, core: Arc<Core>, data_dir: &Path) {
    let copied_images = app.state::<clipboard::CopiedImages>().0.clone();
    let path = socket(data_dir);
    // Left by a Waft that was killed; a running one keeps this from starting.
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).and_then(|listener| {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    });
    let listener = match listener {
        Ok(listener) => listener,
        Err(err) => return log::warn!("the command-line tool can't reach Waft: {err}"),
    };
    let started = Instant::now();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (app, core, images) = (app.clone(), core.clone(), copied_images.clone());
            std::thread::spawn(move || {
                if let Err(err) = answer_one(stream, &app, &core, &images, started) {
                    log::info!("a command-line request ended early: {err}");
                }
            });
        }
    });
}

fn answer_one(
    mut stream: UnixStream,
    app: &AppHandle,
    core: &Core,
    images: &Path,
    started: Instant,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut line = String::new();
    BufReader::new((&stream).take(MAX_REQUEST)).read_line(&mut line)?;
    let clipboard = || {
        // AppKit's clipboard belongs to the main thread.
        let (tx, rx) = std::sync::mpsc::channel();
        let read = app.run_on_main_thread(move || {
            let _ = tx.send(clipboard::read());
        });
        read.ok()
            .and_then(|()| rx.recv().ok())
            .unwrap_or(Err(Refusal::Empty))
    };
    let reply = match serde_json::from_str(&line) {
        Ok(request) => tauri::async_runtime::block_on(async {
            settle(core, &request, started).await;
            answer(core, request, clipboard, images).await
        })
        .unwrap_or_else(Reply::Error),
        Err(_) => Reply::Error(failure(
            Code::WrongCommand,
            "Waft didn't understand that. Is the text or the list of files very long?",
        )),
    };
    let mut line = serde_json::to_vec(&reply)?;
    line.push(b'\n');
    stream.write_all(&line)
}

/// Waft just started knows nobody as online: gives those asked for a moment.
async fn settle(core: &Core, request: &Request, started: Instant) {
    let away = || {
        (core.contacts().iter()).any(|c| {
            let asked = match request {
                Request::Devices => !c.blocked,
                Request::Send { to, .. } => is(c, to),
            };
            asked && !c.online
        })
    };
    while core.settings().apps_may_send && started.elapsed() < SETTLE && away() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Whether `to` is this contact's id, or its name in any case.
fn is(contact: &Contact, to: &str) -> bool {
    contact.id.0 == to || contact.name.to_lowercase() == to.trim().to_lowercase()
}

async fn answer(
    core: &Core,
    request: Request,
    clipboard: impl FnOnce() -> Result<Copied, Refusal>,
    copied_images: &Path,
) -> Result<Reply, Failure> {
    if !core.settings().apps_may_send {
        return Err(failure(
            Code::TurnedOff,
            "Waft doesn't let other apps send. To allow it, open Waft, go to Settings > App access, and turn on “Let other apps send with Waft”.",
        ));
    }
    let contacts = people(core.contacts(), &core.history());
    let (to, what) = match request {
        Request::Devices => {
            return Ok(Reply::Devices(
                contacts.into_iter().map(Device::from).collect(),
            ));
        }
        Request::Send { to, what } => (find(contacts, &to)?, what),
    };
    let copied = match what {
        What::Paths(paths) => Copied::Files(paths),
        What::Text(text) => Copied::Text(text),
        What::Clipboard => clipboard().map_err(|why| {
            let code = match why {
                Refusal::Secret => Code::Secret,
                Refusal::Empty => Code::NothingToSend,
                Refusal::Blocked => Code::Failed,
            };
            failure(code, clipboard_refusal(why))
        })?,
    };
    if let Copied::Files(paths) = &copied
        && let Some(gone) = paths.iter().find(|p| !p.exists())
    {
        let message = format!("There is no {}.", gone.display());
        return Err(failure(Code::MissingFile, message));
    }
    let failed = |err| failure(Code::Failed, error_text(&err));
    let items = (clipboard::items(core, copied, copied_images).await).map_err(failed)?;
    if items.iter().all(is_blank) {
        return Err(failure(Code::NothingToSend, "There is nothing to send."));
    }
    let sent = core.send_announced(items, to.id.clone(), true).await;
    Ok(Reply::Sent(Sent {
        queued: sent.map_err(failed)?.transfer.is_none(),
        to: to.into(),
    }))
}

fn is_blank(item: &SendItem) -> bool {
    matches!(&item.source, ItemSource::Text { text } if text.trim().is_empty())
}

/// All of My devices, then the contacts last sent to, received from or added,
/// latest first.
fn people(mut contacts: Vec<Contact>, history: &[HistoryEntry]) -> Vec<Contact> {
    let last = |c: &Contact| {
        let me = Recipient::Contact { id: c.id.clone() };
        (history.iter().filter(|row| row.recipients.contains(&me)))
            .map(|row| row.finished_at_ms)
            .fold(c.paired_at_ms, u64::max)
    };
    contacts.retain(|c| !c.blocked);
    contacts.sort_by_cached_key(|c| match c.kind {
        ContactKind::MyDevice => (false, Reverse(0), c.name.to_lowercase()),
        _ => (true, Reverse(last(c)), String::new()),
    });
    contacts
}

/// The one contact with this id, or this name in any case.
fn find(contacts: Vec<Contact>, to: &str) -> Result<Contact, Failure> {
    if let Some(exact) = contacts.iter().find(|c| c.id.0 == to) {
        return Ok(exact.clone());
    }
    let (mut named, others): (Vec<_>, Vec<_>) = contacts.into_iter().partition(|c| is(c, to));
    if named.len() == 1 {
        return Ok(named.remove(0));
    }
    let mut err = if named.is_empty() {
        named = others.into_iter().filter(|c| like(&c.name, to)).collect();
        failure(
            Code::UnknownDevice,
            format!("You have no device or contact called “{to}”. `waft devices` lists them."),
        )
        .next("waft devices --json", true)
    } else {
        failure(
            Code::SeveralDevices,
            format!("Several are called “{to}”. Use an id from `waft devices --json` instead."),
        )
        .next("waft send --to <id from matches> <what to send>", false)
    };
    err.matches = named.into_iter().map(Device::from).collect();
    Err(err)
}

/// Whether a mistyped `to` could mean `name`: part of it, or two letters off.
fn like(name: &str, to: &str) -> bool {
    let (name, to) = (name.to_lowercase(), to.trim().to_lowercase());
    if to.chars().count() < 3 {
        return false;
    }
    if name.contains(&to) {
        return true;
    }
    // Edit distance, one row at a time.
    let to: Vec<char> = to.chars().collect();
    let mut row: Vec<usize> = (0..=to.len()).collect();
    for (i, a) in name.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &b) in to.iter().enumerate() {
            let cost = diagonal + usize::from(a != b);
            diagonal = row[j + 1];
            row[j + 1] = cost.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[to.len()] <= 2
}

// The tool's side.

/// Does what the arguments ask and returns the exit code, or `None` if they
/// aren't a command: then this is the app being opened.
pub fn run(args: &[String], data_dir: &Path) -> Option<i32> {
    let command = args.first()?;
    let mut options = args.iter().skip(1).take_while(|arg| *arg != "--");
    let asks_help = ["help", "--help", "-h"].contains(&command.as_str())
        || (["devices", "send"].contains(&command.as_str())
            && options.any(|arg| arg == "--help" || arg == "-h"));
    if asks_help {
        print!("{USAGE}");
        return Some(0);
    }
    if !["devices", "send"].contains(&command.as_str()) {
        return None;
    }
    let json = args.iter().any(|arg| arg == "--json");
    let reply = parse(args, std::io::stdin().lock())
        .and_then(|request| ask(&request, data_dir))
        .unwrap_or_else(Reply::Error);
    Some(say(&reply, json))
}

fn parse(args: &[String], stdin: impl Read) -> Result<Request, Failure> {
    let wrong = |why: &str| failure(Code::WrongCommand, format!("{why}\n\n{USAGE}"));
    let (mut to, mut clipboard, mut text, mut paths) = (None, false, false, Vec::new());
    let mut only_paths = false;
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            path if only_paths => paths.push(path),
            "--json" => {}
            "--" => only_paths = true,
            "--to" => to = Some(rest.next().ok_or_else(|| wrong("--to needs a device."))?),
            "--clipboard" => clipboard = true,
            "-" => text = true,
            option if option.starts_with('-') => {
                return Err(wrong(&format!("Waft doesn't know {option}.")));
            }
            path => paths.push(path),
        }
    }
    if args[0] == "devices" {
        return match (to, clipboard || text, paths.is_empty()) {
            (None, false, true) => Ok(Request::Devices),
            _ => Err(wrong("`waft devices` takes only --json.")),
        };
    }
    let to = to.ok_or_else(|| wrong("Say who it goes to, with --to."))?;
    let what = match (paths.is_empty(), text, clipboard) {
        (false, false, false) => {
            // The app has another working folder.
            let paths: std::io::Result<_> = paths.iter().map(std::path::absolute).collect();
            What::Paths(paths.map_err(|err| failure(Code::Failed, err.to_string()))?)
        }
        (true, true, false) => {
            let mut text = String::new();
            (stdin.take(MAX_REQUEST).read_to_string(&mut text))
                .map_err(|_| failure(Code::Failed, "Standard input isn't text."))?;
            What::Text(text)
        }
        (true, false, true) => What::Clipboard,
        (true, false, false) => return Err(wrong("Say what to send.")),
        _ => {
            return Err(wrong(
                "Send files, `-` or --clipboard, not several of them.",
            ));
        }
    };
    let to = to.clone();
    Ok(Request::Send { to, what })
}

/// Asks the running Waft, starting it in the menu bar if there is none.
fn ask(request: &Request, data_dir: &Path) -> Result<Reply, Failure> {
    let mut stream = match UnixStream::connect(socket(data_dir)) {
        Ok(stream) => stream,
        Err(_) => start(data_dir)?,
    };
    let lost = || match request {
        Request::Devices => failure(Code::NotRunning, "Waft closed before it answered.")
            .next("waft devices --json", true),
        // Running it again could send twice.
        Request::Send { .. } => failure(
            Code::NotRunning,
            "Waft closed before it answered. The send may have started: look in Waft's History before sending again.",
        ),
    };
    let mut line = serde_json::to_vec(request).unwrap_or_default();
    line.push(b'\n');
    // Refused as too long, it stops reading: its answer says so.
    let _ = stream.write_all(&line);
    let mut reply = String::new();
    // No time limit: a big file is read through before its send starts.
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|_| lost())?;
    serde_json::from_str(&reply).map_err(|_| lost())
}

fn start(data_dir: &Path) -> Result<UnixStream, Failure> {
    let failed = || failure(Code::NotRunning, "Waft isn't running, and didn't start.");
    // Through a link in a folder like /usr/local/bin, the app is where it points.
    let exe = std::env::current_exe().and_then(std::fs::canonicalize);
    let exe = exe.map_err(|_| failed())?;
    let bundle = (exe.ancestors())
        .find(|dir| dir.extension().is_some_and(|e| e == "app"))
        .ok_or_else(failed)?;
    let opened = std::process::Command::new("/usr/bin/open")
        .args(["-g", "-j"])
        .arg(bundle)
        .args(["--args", "--hidden"])
        .status();
    if !opened.is_ok_and(|status| status.success()) {
        return Err(failed());
    }
    let since = Instant::now();
    while since.elapsed() < START_WAIT {
        if let Ok(stream) = UnixStream::connect(socket(data_dir)) {
            return Ok(stream);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(failed())
}

fn socket(data_dir: &Path) -> PathBuf {
    data_dir.join("apps.sock")
}

/// Prints the answer and returns the exit code.
fn say(reply: &Reply, json: bool) -> i32 {
    // A closed pipe (`waft devices | head -1`) is no reason to panic.
    let mut out = std::io::stdout();
    if json {
        let _ = writeln!(out, "{}", serde_json::to_string(reply).unwrap_or_default());
    }
    match reply {
        Reply::Devices(devices) => {
            for d in devices.iter().filter(|_| !json) {
                let online = if d.online { "online" } else { "offline" };
                let _ = writeln!(out, "{}\t{online}", d.name);
            }
            0
        }
        Reply::Sent(Sent { to, queued }) => {
            if !json {
                let _ = match queued {
                    true => writeln!(out, "{} is offline. It goes once it's online.", to.name),
                    false => writeln!(out, "Sending to {}.", to.name),
                };
            }
            if *queued { 3 } else { 0 }
        }
        Reply::Error(Failure { code, message }) => {
            if !json {
                eprintln!("waft: {message}");
            }
            match code {
                Code::WrongCommand => 2,
                Code::TurnedOff => 4,
                _ => 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use waft_core::{MemoryStorage, Notification, Platform, Settings, SettingsPatch, Storage};

    use super::*;

    struct Quiet;

    impl Platform for Quiet {
        fn default_device_name(&self) -> String {
            "Mac".into()
        }
        fn load_secret(&self, _: &str) -> waft_core::Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn store_secret(&self, _: &str, _: &[u8]) -> waft_core::Result<()> {
            Ok(())
        }
        fn notify(&self, _: Notification) {}
        fn keep_alive(&self, _: bool) {}
    }

    /// A core with three contacts, all offline, two of them called Sam.
    async fn core() -> Core {
        let contact = |id: &str, name: &str, kind: &str| {
            serde_json::json!({
                "id": id, "name": name, "kind": kind, "blocked": false,
                "pairedAtMs": 1, "online": false,
            })
        };
        let storage = MemoryStorage::default();
        let contacts = serde_json::json!([
            contact(&"a".repeat(64), "Phone", "myDevice"),
            contact(&"b".repeat(64), "Sam", "person"),
            contact(&"c".repeat(64), "Sam", "person"),
        ]);
        storage.save("contacts", &contacts.to_string()).unwrap();
        Core::start(Arc::new(Quiet), Arc::new(storage))
            .await
            .unwrap()
    }

    async fn asked(core: &Core, request: Request) -> Result<Reply, Failure> {
        answer(core, request, || Err(Refusal::Secret), Path::new("")).await
    }

    fn send(to: &str, what: What) -> Request {
        let to = to.into();
        Request::Send { to, what }
    }

    fn code(reply: Result<Reply, Failure>) -> Code {
        reply.unwrap_err().code
    }

    #[tokio::test]
    async fn sends_only_when_allowed_and_only_to_contacts() {
        let core = core().await;
        assert!(!Settings::default().apps_may_send);
        let text = || What::Text("hi".into());
        assert_eq!(code(asked(&core, Request::Devices).await), Code::TurnedOff);
        assert_eq!(
            code(asked(&core, send("Phone", text())).await),
            Code::TurnedOff
        );
        assert!(core.outbox().is_empty());

        core.patch_settings(SettingsPatch {
            apps_may_send: Some(true),
            ..Default::default()
        })
        .unwrap();
        let Ok(Reply::Devices(devices)) = asked(&core, Request::Devices).await else {
            panic!("no list");
        };
        let names: Vec<_> = devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Phone", "Sam", "Sam"]);

        assert_eq!(
            code(asked(&core, send("Nobody", text())).await),
            Code::UnknownDevice
        );
        let several = asked(&core, send("sam", text())).await.unwrap_err();
        assert_eq!(several.code, Code::SeveralDevices);
        assert_eq!(several.matches.len(), 2);
        assert!(!several.next[0].ready);
        let typo = asked(&core, send("Phnoe", text())).await.unwrap_err();
        assert_eq!(typo.code, Code::UnknownDevice);
        assert_eq!(typo.matches.len(), 1);
        assert_eq!(typo.matches[0].name, "Phone");
        let gone = What::Paths(vec!["/no/such/file".into()]);
        assert_eq!(
            code(asked(&core, send("Phone", gone)).await),
            Code::MissingFile
        );
        assert_eq!(
            code(asked(&core, send("Phone", What::Text(" \n".into()))).await),
            Code::NothingToSend
        );
        assert_eq!(
            code(asked(&core, send("Phone", What::Clipboard)).await),
            Code::Secret
        );
        assert!(core.outbox().is_empty());

        // Offline: it waits.
        let Ok(Reply::Sent(sent)) = asked(&core, send("phone", text())).await else {
            panic!("not sent");
        };
        assert!(sent.queued && sent.to.name == "Phone");
        assert_eq!(core.outbox().len(), 1);
    }

    #[test]
    fn my_devices_come_first_then_the_latest_contacts() {
        let contact = |name: &str, kind: &str, paired_at_ms: u64, blocked: bool| {
            serde_json::from_value(serde_json::json!({
                "id": name, "name": name, "kind": kind, "blocked": blocked,
                "pairedAtMs": paired_at_ms, "online": false,
            }))
            .unwrap()
        };
        let received = serde_json::from_value(serde_json::json!({
            "id": "x", "direction": "receive", "items": [],
            "recipients": [{ "kind": "contact", "id": "old" }],
            "route": null, "outcome": { "kind": "completed" },
            "startedAtMs": 0, "finishedAtMs": 50,
        }))
        .unwrap();
        let contacts = vec![
            contact("old", "person", 1, false),
            contact("new", "person", 2, false),
            contact("phone", "myDevice", 0, false),
            contact("Laptop", "myDevice", 0, false),
            contact("blocked", "person", 100, true),
        ];
        let names: Vec<_> = (people(contacts, &[received]).into_iter())
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["Laptop", "phone", "old", "new"]);
    }

    #[test]
    fn reads_its_arguments() {
        let parse = |line: &str| {
            let args: Vec<String> = line.split(' ').map(String::from).collect();
            super::parse(&args, "typed".as_bytes())
        };
        assert_eq!(parse("devices --json"), Ok(Request::Devices));
        assert_eq!(
            parse("send --to Phone /a -- -b"),
            Ok(send(
                "Phone",
                What::Paths(vec![
                    "/a".into(),
                    std::env::current_dir().unwrap().join("-b")
                ])
            ))
        );
        assert_eq!(
            parse("send --to Phone -"),
            Ok(send("Phone", What::Text("typed".into())))
        );
        assert_eq!(
            parse("send --clipboard --to Phone"),
            Ok(send("Phone", What::Clipboard))
        );
        for wrong in [
            "devices x",
            "send /a",
            "send --to",
            "send --to Phone",
            "send --to Phone - /a",
            "send --to Phone --loud /a",
        ] {
            assert_eq!(parse(wrong).unwrap_err().code, Code::WrongCommand);
        }
    }

    /// What other programs read (`docs/command-line.md`).
    #[test]
    fn json_keeps_its_shape() {
        let device = || Device {
            id: "x".into(),
            name: "Phone".into(),
            kind: ContactKind::MyDevice,
            online: true,
        };
        let json = |reply| serde_json::to_string(&reply).unwrap();
        assert_eq!(
            json(Reply::Devices(vec![device()])),
            r#"{"devices":[{"id":"x","name":"Phone","kind":"myDevice","online":true}]}"#
        );
        assert_eq!(
            json(Reply::Sent(Sent {
                to: device(),
                queued: false
            })),
            r#"{"sent":{"to":{"id":"x","name":"Phone","kind":"myDevice","online":true},"queued":false}}"#
        );
        assert_eq!(
            json(Reply::Error(failure(Code::TurnedOff, "Off"))),
            r#"{"error":{"code":"turnedOff","message":"Off"}}"#
        );
        let mut full = failure(Code::UnknownDevice, "No").next("waft devices --json", true);
        full.matches = vec![device()];
        assert_eq!(
            json(Reply::Error(full)),
            r#"{"error":{"code":"unknownDevice","message":"No","matches":[{"id":"x","name":"Phone","kind":"myDevice","online":true}],"next":[{"run":"waft devices --json","ready":true}]}}"#
        );
    }
}
