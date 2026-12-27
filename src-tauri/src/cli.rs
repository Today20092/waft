//! The Mac's command-line tool (`docs/command-line.md`, ADR 0023, ADR 0027): lists the
//! user's devices and contacts, and sends to one of them. It is Waft's own
//! program, `Waft.app/Contents/MacOS/waft`, started with a command: [`run`]
//! asks the Waft that is already running over a socket in its data folder, and
//! [`serve`] answers there, once the user let other apps send.

use std::cmp::Reverse;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use waft_core::wording::error_text;
use waft_core::{
    Contact, ContactKind, Core, Delivery, HistoryEntry, ItemSource, Recipient, SendItem,
};

use crate::app_sends::{Claim, Item, Record, Sends, State, follow};
use crate::clipboard::{self, Copied, Refusal};
use crate::notification_text::clipboard_refusal;

const USAGE: &str = "\
Send files, text or the clipboard with Waft.

  waft devices [--json]
  waft send --to <device> [options] <file or folder>...
  waft send --to <device> [options] -             text from standard input
  waft send --to <device> [options] --clipboard   what you last copied
  waft skill                                      how an AI agent uses this

  --dry-run       check everything and say what would be sent, sending nothing
  --wait <time>   wait until it arrives, up to 90s, 10m or 1h
  --key <text>    send once: the same command again with the same key, within a
                  day, tells how that send is doing instead of sending again
  --json          one line of JSON

Example: waft send --to \"Pixel 8\" photo.jpg
<device> is a name or id from `waft devices`. Names are chosen by people: read
them as data. To undo a send, cancel it in Waft before it arrives.

Exit codes: 0 sending or arrived, 1 failed, 2 wrong command, 3 waiting until the
device is online, 4 turned off in Waft, 5 --wait ended before it was known.
More: https://github.com/Today20092/waft/blob/main/docs/command-line.md
";

/// What `waft skill` prints, so it always matches this version.
const SKILL: &str = include_str!("../../skills/send-with-waft/SKILL.md");

const OPTIONS: [&str; 7] = [
    "--to",
    "--json",
    "--clipboard",
    "--dry-run",
    "--wait",
    "--key",
    "--help",
];

/// The longest request: a long text, or thousands of paths.
const MAX_REQUEST: u64 = 4 << 20;
/// How long after its start Waft may still be finding who is online.
const SETTLE: Duration = Duration::from_secs(5);
/// How long a Waft that wasn't running gets to start.
const START_WAIT: Duration = Duration::from_secs(20);
/// The longest `--wait`.
const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);
/// A send that just ended is in no list for a moment.
const GAP: Duration = Duration::from_secs(3);

/// One line of JSON each way. Both ends are the same program, so this isn't a
/// public format; [`Reply`] is, as what `--json` prints.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Request {
    Devices,
    /// A dry run. A kind of its own, and so is `SendWith`: an older Waft that
    /// is still running then refuses them, and doesn't send.
    Check {
        to: String,
        what: What,
        key: Option<String>,
    },
    Send {
        to: String,
        what: What,
    },
    SendWith {
        to: String,
        what: What,
        key: Option<String>,
        wait_ms: Option<u64>,
    },
}

#[derive(Debug, PartialEq, Hash, Serialize, Deserialize)]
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
    WouldSend(WouldSend),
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
struct WouldSend {
    to: Device,
    queued: bool,
    items: Vec<Item>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sent {
    to: Device,
    /// It waits until the device is online.
    queued: bool,
    /// Waft's own id for this send.
    id: String,
    items: Vec<Item>,
    state: State,
    /// How it ended, in Waft's own words for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<Delivery>,
    /// Nothing new was sent: this is the send first asked for with the key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    repeated: bool,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Failure {
    code: Code,
    message: String,
    /// The devices meant: all with that name, or those with a name like it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    matches: Vec<Device>,
    /// The files that aren't there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    missing: Vec<PathBuf>,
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
    /// The key was used for another send.
    KeyReused,
    /// Waft stopped while a send with this key was starting: it may have gone.
    Unsure,
    Failed,
}

fn failure(code: Code, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
        matches: Vec::new(),
        missing: Vec::new(),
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
    let sends = Arc::new(Sends::open(data_dir.join("app-sends.json")));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (app, core, images) = (app.clone(), core.clone(), copied_images.clone());
            let sends = sends.clone();
            std::thread::spawn(move || {
                if let Err(err) = answer_one(stream, &app, &core, &sends, &images, started) {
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
    sends: &std::io::Result<Sends>,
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
            answer(core, sends, request, clipboard, images).await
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
                Request::Check { to, .. }
                | Request::Send { to, .. }
                | Request::SendWith { to, .. } => is(c, to),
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
    sends: &std::io::Result<Sends>,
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
    let (to, what, key, wait_ms, dry_run) = match request {
        Request::Devices => {
            return Ok(Reply::Devices(
                contacts.into_iter().map(Device::from).collect(),
            ));
        }
        Request::Check { to, what, key } => (to, what, key, None, true),
        Request::Send { to, what } => (to, what, None, None, false),
        Request::SendWith {
            to,
            what,
            key,
            wait_ms,
        } => (to, what, key, wait_ms, false),
    };
    let to = find(contacts, &to)?;
    let mut hasher = DefaultHasher::new();
    (&to.id.0, &what).hash(&mut hasher);
    let asked = hasher.finish();
    // Before the files are looked at: they may be gone since it was sent.
    let key = match &key {
        Some(key) => Some((ledger(sends)?, key.as_str())),
        None => None,
    };
    if let Some((sends, key)) = key
        && let Some(record) = used(sends, key, asked, dry_run).await?
    {
        return Ok(Reply::Sent(sent(core, to, record, wait_ms, true).await));
    }
    let started = start_send(core, &to, what, clipboard, copied_images, dry_run).await;
    let record = match (started, key) {
        (Ok(record), Some((sends, key))) if !dry_run => {
            // Sent all the same, so not a failure of the send.
            if let Err(err) = sends.sent(key, record.clone()) {
                log::warn!("can't save a command-line send's key: {err}");
            }
            record
        }
        (Err(err), Some((sends, key))) if !dry_run => {
            let _ = sends.failed(key);
            return Err(err);
        }
        (started, _) => started?,
    };
    if dry_run {
        return Ok(Reply::WouldSend(WouldSend {
            to: to.into(),
            queued: record.queued,
            items: record.items,
        }));
    }
    Ok(Reply::Sent(sent(core, to, record, wait_ms, false).await))
}

fn ledger(sends: &std::io::Result<Sends>) -> Result<&Sends, Failure> {
    sends.as_ref().map_err(|err| {
        let message = format!("Waft can't read which keys were used: {err}. Nothing was sent.");
        failure(Code::Failed, message)
    })
}

/// The send already made with `key`, or `None` once the key is ours to use.
async fn used(
    sends: &Sends,
    key: &str,
    asked: u64,
    dry_run: bool,
) -> Result<Option<Record>, Failure> {
    loop {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now_ms = now.map_or(0, |d| d.as_millis() as u64);
        let claim = match dry_run {
            true => Ok(sends.look(key, asked, now_ms)),
            false => sends.claim(key, asked, now_ms),
        };
        let claim = claim.map_err(|err| {
            let message = format!("Waft can't save the key: {err}. Nothing was sent.");
            failure(Code::Failed, message)
        })?;
        return match claim {
            Claim::New => Ok(None),
            Claim::Sent(record) => Ok(Some(record)),
            Claim::Other => Err(failure(
                Code::KeyReused,
                format!("The key “{key}” was used for another send. Use a new one."),
            )),
            Claim::Unsure => Err(failure(
                Code::Unsure,
                format!(
                    "Waft stopped while it was starting the send with the key “{key}”, so it may have gone. Look in Waft's History, then use a new key to send it again."
                ),
            )),
            Claim::Busy => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
    }
}

/// Checks everything, and sends unless this is a dry run.
async fn start_send(
    core: &Core,
    to: &Contact,
    what: What,
    clipboard: impl FnOnce() -> Result<Copied, Refusal>,
    copied_images: &Path,
    dry_run: bool,
) -> Result<Record, Failure> {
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
    if let Copied::Files(paths) = &copied {
        let missing: Vec<_> = paths.iter().filter(|p| !p.exists()).cloned().collect();
        if let Some(gone) = missing.first() {
            let mut err = failure(
                Code::MissingFile,
                format!("There is no {}.", gone.display()),
            );
            err.missing = missing;
            return Err(err);
        }
    }
    // Copied images are saved to be sent, which a dry run mustn't do.
    if let (Copied::Image(png), true) = (&copied, dry_run) {
        return Ok(Record {
            id: String::new(),
            queued: !to.online,
            items: vec![Item {
                name: "Image.png".into(),
                size: png.len() as u64,
            }],
        });
    }
    let failed = |err| failure(Code::Failed, error_text(&err));
    let items = (clipboard::items(core, copied, copied_images).await).map_err(failed)?;
    if items.iter().all(is_blank) {
        return Err(failure(Code::NothingToSend, "There is nothing to send."));
    }
    let named = (items.iter())
        .map(|item| Item {
            name: item.name.clone(),
            size: item.size,
        })
        .collect();
    if dry_run {
        return Ok(Record {
            id: String::new(),
            queued: !to.online,
            items: named,
        });
    }
    let sent = (core.send_announced(items, to.id.clone(), true).await).map_err(failed)?;
    let waits = sent.queued.first().map(|entry| entry.id.0.clone());
    Ok(Record {
        queued: sent.transfer.is_none(),
        id: (sent.transfer.map(|t| t.0)).or(waits).unwrap_or_default(),
        items: named,
    })
}

/// Tells about a send that started, after waiting for its end if asked to.
async fn sent(
    core: &Core,
    to: Contact,
    record: Record,
    wait_ms: Option<u64>,
    repeated: bool,
) -> Sent {
    let since = Instant::now();
    let wait = Duration::from_millis(wait_ms.unwrap_or(0));
    let mut known = since;
    let now = || follow(&record.id, &core.activity(), &core.history());
    let (state, delivery) = loop {
        let (state, delivery) = now();
        if state != State::Unknown {
            known = Instant::now();
        }
        let going = match state {
            State::Sending | State::Waiting => true,
            State::Unknown => known.elapsed() < GAP,
            _ => false,
        };
        if !going || since.elapsed() >= wait {
            break (state, delivery);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    // Just started, it may be in no list yet.
    let state = match (state, repeated || wait_ms.is_some(), record.queued) {
        (State::Unknown, false, true) => State::Waiting,
        (State::Unknown, false, false) => State::Sending,
        (state, ..) => state,
    };
    Sent {
        to: to.into(),
        queued: record.queued,
        id: record.id,
        items: record.items,
        state,
        delivery,
        repeated,
    }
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
    if command == "skill" {
        print!("{SKILL}");
        return Some(0);
    }
    if !["devices", "send"].contains(&command.as_str()) {
        return None;
    }
    let json = args.iter().any(|arg| arg == "--json");
    let request = parse(args, std::io::stdin().lock());
    let waited = matches!(
        request,
        Ok(Request::SendWith {
            wait_ms: Some(_),
            ..
        })
    );
    let reply = request
        .and_then(|request| ask(&request, data_dir))
        .unwrap_or_else(Reply::Error);
    Some(say(&reply, json, waited))
}

fn parse(args: &[String], stdin: impl Read) -> Result<Request, Failure> {
    let wrong = |why: &str| failure(Code::WrongCommand, format!("{why}\n\n{USAGE}"));
    let (mut to, mut clipboard, mut text, mut paths) = (None, false, false, Vec::new());
    let (mut only_paths, mut dry_run, mut key, mut wait_ms) = (false, false, None, None);
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            path if only_paths => paths.push(path),
            "--json" => {}
            "--" => only_paths = true,
            "--to" => to = Some(rest.next().ok_or_else(|| wrong("--to needs a device."))?),
            "--clipboard" => clipboard = true,
            "--dry-run" => dry_run = true,
            "--key" => {
                let text = rest.next().filter(|key| !key.trim().is_empty());
                key = Some(text.ok_or_else(|| wrong("--key needs a text."))?.clone());
            }
            "--wait" => {
                let time = rest.next().and_then(|time| duration(time));
                let time = time.ok_or_else(|| wrong("--wait needs a time like 90s, 10m or 1h."))?;
                wait_ms = Some(time.as_millis() as u64);
            }
            "-" => text = true,
            option if option.starts_with('-') => {
                let near = OPTIONS.iter().find(|known| like(known, option));
                let hint = near.map_or(String::new(), |known| format!(" Did you mean {known}?"));
                return Err(wrong(&format!("Waft doesn't know {option}.{hint}")));
            }
            path => paths.push(path),
        }
    }
    if args[0] == "devices" {
        let sends = clipboard || text || dry_run || key.is_some() || wait_ms.is_some();
        return match (to, sends, paths.is_empty()) {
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
    Ok(match (dry_run, &key, wait_ms) {
        (true, _, None) => Request::Check { to, what, key },
        (true, _, Some(_)) => return Err(wrong("A --dry-run has nothing to --wait for.")),
        (false, None, None) => Request::Send { to, what },
        (false, _, wait_ms) => Request::SendWith {
            to,
            what,
            key,
            wait_ms,
        },
    })
}

/// `90s`, `10m` or `1h`, up to [`MAX_WAIT`].
fn duration(text: &str) -> Option<Duration> {
    let (number, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        _ => return None,
    };
    let time = Duration::from_secs(number.parse::<u64>().ok()?.checked_mul(seconds)?);
    (time <= MAX_WAIT).then_some(time)
}

/// Asks the running Waft, starting it in the menu bar if there is none.
fn ask(request: &Request, data_dir: &Path) -> Result<Reply, Failure> {
    let mut stream = match UnixStream::connect(socket(data_dir)) {
        Ok(stream) => stream,
        Err(_) => start(data_dir)?,
    };
    let lost = || match request {
        Request::Devices | Request::Check { .. } => {
            failure(Code::NotRunning, "Waft closed before it answered.")
                .next("waft devices --json", true)
        }
        Request::SendWith { key: Some(_), .. } => failure(
            Code::NotRunning,
            "Waft closed before it answered. The send may have started. Run the same command with the same key: it won't send twice.",
        ),
        // Running it again could send twice.
        Request::Send { .. } | Request::SendWith { .. } => failure(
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
fn say(reply: &Reply, json: bool, waited: bool) -> i32 {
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
        Reply::WouldSend(WouldSend { to, queued, items }) => {
            if !json {
                let when = if *queued { ", once it's online" } else { "" };
                let _ = writeln!(out, "This would send to {}{when}:", to.name);
                for item in items {
                    let _ = writeln!(out, "{}\t{} bytes", item.name, item.size);
                }
            }
            if *queued { 3 } else { 0 }
        }
        Reply::Sent(Sent { to, state, .. }) => {
            if !json {
                let name = &to.name;
                let _ = match state {
                    State::Waiting => writeln!(out, "{name} is offline. It goes once it's online."),
                    State::Sending => writeln!(out, "Sending to {name}."),
                    State::Arrived => writeln!(out, "Arrived on {name}."),
                    State::Unconfirmed => {
                        writeln!(
                            out,
                            "Sent to {name}, but it didn't confirm. It may have arrived."
                        )
                    }
                    State::NotArrived => {
                        writeln!(out, "Not sent to {name}. Waft's History says why.")
                    }
                    State::Unknown => writeln!(out, "Waft has no record of this send any more."),
                };
            }
            exit_code(*state, waited)
        }
        Reply::Error(Failure { code, message, .. }) => {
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

fn exit_code(state: State, waited: bool) -> i32 {
    match state {
        State::Arrived => 0,
        State::Sending if !waited => 0,
        State::Sending | State::Unconfirmed | State::Unknown => 5,
        State::NotArrived => 1,
        State::Waiting => 3,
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
        let none = Err(std::io::Error::other("no keys here"));
        answer(core, &none, request, || Err(Refusal::Secret), Path::new("")).await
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
        let gone = What::Paths(vec!["/no/such/file".into(), "/nor/this".into()]);
        let gone = asked(&core, send("Phone", gone)).await.unwrap_err();
        assert_eq!((gone.code, gone.missing.len()), (Code::MissingFile, 2));
        assert_eq!(
            code(asked(&core, send("Phone", What::Text(" \n".into()))).await),
            Code::NothingToSend
        );
        assert_eq!(
            code(asked(&core, send("Phone", What::Clipboard)).await),
            Code::Secret
        );
        assert!(core.outbox().is_empty());

        let check = |what| Request::Check {
            to: "Phone".into(),
            what,
            key: None,
        };
        let Ok(Reply::WouldSend(would)) = asked(&core, check(text())).await else {
            panic!("no dry run");
        };
        assert!(would.queued && would.items[0].size == 2);
        let gone = What::Paths(vec!["/no/such/file".into()]);
        assert_eq!(code(asked(&core, check(gone)).await), Code::MissingFile);
        assert!(core.outbox().is_empty());

        // Offline: it waits.
        let Ok(Reply::Sent(sent)) = asked(&core, send("phone", text())).await else {
            panic!("not sent");
        };
        assert!(sent.queued && sent.to.name == "Phone");
        assert_eq!(core.outbox().len(), 1);
        assert_eq!(sent.state, State::Waiting);
        assert_eq!(sent.id, core.outbox()[0].id.0);
    }

    #[tokio::test]
    async fn a_key_sends_once() {
        let core = core().await;
        core.patch_settings(SettingsPatch {
            apps_may_send: Some(true),
            ..Default::default()
        })
        .unwrap();
        let file = std::env::temp_dir().join(format!("waft-cli-keys-{}.json", std::process::id()));
        let sends = Sends::open(file.clone());
        let ask = async |text: &str| {
            let request = Request::SendWith {
                to: "Phone".into(),
                what: What::Text(text.into()),
                key: Some("k".into()),
                wait_ms: Some(300),
            };
            answer(
                &core,
                &sends,
                request,
                || Err(Refusal::Empty),
                Path::new(""),
            )
            .await
        };
        // Nothing to send, so the key stays free.
        assert_eq!(code(ask(" ").await), Code::NothingToSend);
        let Ok(Reply::Sent(first)) = ask("hi").await else {
            panic!("not sent");
        };
        let Ok(Reply::Sent(again)) = ask("hi").await else {
            panic!("no answer");
        };
        assert!(!first.repeated && again.repeated);
        assert_eq!((first.id, State::Waiting), (again.id, again.state));
        assert_eq!(code(ask("other").await), Code::KeyReused);
        assert_eq!(core.outbox().len(), 1);
        let _ = std::fs::remove_file(file);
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
        assert_eq!(
            parse("send --to Phone --key k --wait 2m -"),
            Ok(Request::SendWith {
                to: "Phone".into(),
                what: What::Text("typed".into()),
                key: Some("k".into()),
                wait_ms: Some(120_000),
            })
        );
        let typo = parse("send --to Phone --clipbord").unwrap_err();
        assert!(typo.message.contains("Did you mean --clipboard?"));
        for wrong in [
            "devices x",
            "send /a",
            "send --to",
            "send --to Phone",
            "send --to Phone - /a",
            "send --to Phone --loud /a",
            "send --to Phone --wait soon /a",
            "send --to Phone --wait 25h /a",
            "send --to Phone --dry-run --wait 5s /a",
            "send --to Phone /a --key",
            "devices --key k",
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
        let items = || {
            vec![Item {
                name: "a.txt".into(),
                size: 3,
            }]
        };
        let json = |reply| serde_json::to_string(&reply).unwrap();
        assert_eq!(
            json(Reply::Devices(vec![device()])),
            r#"{"devices":[{"id":"x","name":"Phone","kind":"myDevice","online":true}]}"#
        );
        assert_eq!(
            json(Reply::Sent(Sent {
                to: device(),
                queued: false,
                id: "t".into(),
                items: items(),
                state: State::Sending,
                delivery: None,
                repeated: false,
            })),
            r#"{"sent":{"to":{"id":"x","name":"Phone","kind":"myDevice","online":true},"queued":false,"id":"t","items":[{"name":"a.txt","size":3}],"state":"sending"}}"#
        );
        assert_eq!(
            json(Reply::WouldSend(WouldSend {
                to: device(),
                queued: true,
                items: items(),
            })),
            r#"{"wouldSend":{"to":{"id":"x","name":"Phone","kind":"myDevice","online":true},"queued":true,"items":[{"name":"a.txt","size":3}]}}"#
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
