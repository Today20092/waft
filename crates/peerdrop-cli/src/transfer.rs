//! The commands that start a transfer, and those that look after one that did
//! not end well.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdrop::link::{Link, Mode};
use peerdrop::nearby::{Nearby, Sighting};
use peerdrop::token::new_id;
use peerdrop::wire::{DeviceKind, ItemResult, Offer, Profile, Status};
use peerdrop::{
    Answer, Canceller, Error, Event, Events, FetchOptions, Folder, FolderDelivery, FolderOptions,
    Node, Outgoing, ReceiveReport, SendEnd, SendOptions, SendReport, Session, from_paths,
    from_reader, from_text,
};
use serde_json::json;

use crate::home::{self, Home, Kind, Record, Stamp, now_ms, read_link};
use crate::reply::{self, Exit, Reply, Result, send_end, wire_name};

/// The time one connection gets to come about.
const CONNECT: Duration = Duration::from_secs(30);

/// How long and how often to try. The same for every transfer.
#[derive(Debug, Clone, clap::Args)]
pub struct Trying {
    /// Give up after this long, for example 90s, 10m or 2h. What arrived is
    /// kept, and `retry` goes on from there
    #[arg(long, value_parser = crate::duration, default_value = "1h", value_name = "TIME")]
    pub timeout: Duration,
    /// How long the other person has to answer
    #[arg(long, value_parser = crate::duration, default_value = "5m", value_name = "TIME")]
    pub answer_timeout: Duration,
    /// How often to connect again when the connection breaks
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..=20))]
    pub attempts: u32,
    /// Print progress on stderr
    #[arg(long)]
    pub progress: bool,
}

#[derive(Debug, clap::Args)]
pub struct SendArgs {
    /// Files and folders to send
    #[arg(required_unless_present_any = ["text", "stdin"])]
    pub paths: Vec<PathBuf>,
    /// The file that holds the other peer's link, `-` to read the link from
    /// stdin, or the id of a peer `discover` found
    #[arg(long, value_name = "LINK_FILE")]
    pub to: String,
    /// Also send this short text
    #[arg(long)]
    pub text: Option<String>,
    /// Send what comes in on stdin, as a file with this name. It cannot be retried
    #[arg(long, value_name = "NAME", conflicts_with_all = ["paths", "text"])]
    pub stdin: Option<String>,
    /// Your own id for this transfer. The same id again goes on with it and
    /// never makes a second copy
    #[arg(long)]
    pub id: Option<String>,
    /// Use only the addresses in the link: no relay, no lookup
    #[arg(long)]
    pub local: bool,
    #[command(flatten)]
    pub trying: Trying,
}

#[derive(Debug, clap::Args)]
pub struct FetchArgs {
    /// The file that holds the share's link, or `-` to read the link from stdin
    #[arg(long, value_name = "LINK_FILE")]
    pub from: String,
    /// The folder to save into. It is made if it is not there
    #[arg(long, value_name = "FOLDER")]
    pub into: PathBuf,
    /// Your own id for this transfer. The same id again goes on with it and
    /// never makes a second copy
    #[arg(long)]
    pub id: Option<String>,
    /// Use only the addresses in the link: no relay, no lookup
    #[arg(long)]
    pub local: bool,
    #[command(flatten)]
    pub trying: Trying,
}

pub async fn send(home: &Home, args: SendArgs) -> Result<Reply> {
    if args.to == "-" && args.stdin.is_some() {
        let both = "stdin holds either the link or the content; put the link in a file";
        return Err(Reply::fail(Exit::Usage, "usage", both));
    }
    let link = read_link(&args.to)?;
    let once = match &args.stdin {
        Some(name) => {
            let stdin = from_reader(name, Box::pin(tokio::io::stdin()));
            Some(vec![stdin.map_err(nothing)?])
        }
        None => None,
    };
    let mut record = Record {
        id: args.id.clone().unwrap_or_else(new_id),
        kind: Kind::Send,
        link: link.expose(),
        local: args.local,
        key: home::new_key(),
        created_ms: now_ms(),
        files: Vec::new(),
        paths: absolute(&args.paths)?,
        text: args.text,
        into: None,
        delivery: None,
        outcome: None,
    };
    let _claim = home.claim(&record.id)?;
    if let Some(earlier) = home.load(&record.id)? {
        let same = earlier.kind == Kind::Send
            && earlier.paths == record.paths
            && earlier.text == record.text
            && Link::parse(&earlier.link).is_ok_and(|l| l.peer == link.peer);
        if !same || once.is_some() {
            return Err(in_use(&record.id));
        }
        // The link may be a newer one: only the peer has to be the same.
        let newer = record.link;
        record = earlier;
        record.link = newer;
    }
    let skipped = match &once {
        Some(_) => Vec::new(),
        None => collect(&record)?.1,
    };
    if record.files.is_empty() && once.is_none() {
        record.files = stamps(&collect(&record)?.0);
    }
    home.save(&record)?;
    let mut reply = run_send(home, record, once, &args.trying).await?;
    if !skipped.is_empty() {
        let skipped: Vec<_> = skipped.iter().map(|p| p.display().to_string()).collect();
        reply = reply.with("left_out", skipped);
    }
    Ok(reply)
}

pub async fn fetch(home: &Home, args: FetchArgs) -> Result<Reply> {
    let link = read_link(&args.from)?;
    if link.token.is_none() || link.mode != Mode::Pull {
        let wrong =
            "that link is not one to fetch from; ask for one made with `token create --share`";
        return Err(Reply::fail(Exit::Usage, "link_damaged", wrong));
    }
    let mut record = Record {
        id: args.id.clone().unwrap_or_else(new_id),
        kind: Kind::Fetch,
        link: link.expose(),
        local: args.local,
        key: home::new_key(),
        created_ms: now_ms(),
        files: Vec::new(),
        paths: Vec::new(),
        text: None,
        into: Some(std::path::absolute(&args.into)?),
        delivery: None,
        outcome: None,
    };
    let _claim = home.claim(&record.id)?;
    if let Some(earlier) = home.load(&record.id)? {
        let same = earlier.kind == Kind::Fetch
            && earlier.into == record.into
            && Link::parse(&earlier.link).is_ok_and(|l| l.peer == link.peer);
        if !same {
            return Err(in_use(&record.id));
        }
        let newer = record.link;
        record = earlier;
        record.link = newer;
    }
    home.save(&record)?;
    run_fetch(home, record, &args.trying).await
}

pub async fn retry(home: &Home, id: &str, trying: &Trying) -> Result<Reply> {
    let record = home.find(id)?;
    let _claim = home.claim(id)?;
    match record.kind {
        Kind::Fetch => run_fetch(home, record, trying).await,
        Kind::Send => {
            if record.files.is_empty() {
                let message = "this came from stdin and cannot be read again; \
                               send the content again as a new transfer if check says it did not arrive";
                let reply = Reply::fail(Exit::Failed, "not_repeatable", message);
                return Err(reply.next(format!("peerdrop check {id}")));
            }
            run_send(home, record, None, trying).await
        }
    }
}

/// Asks the receiver what became of a delivery, and sends nothing.
pub async fn check(home: &Home, id: &str) -> Result<Reply> {
    let mut record = home.find(id)?;
    let again = format!("peerdrop retry {id}");
    let reply = |exit, state: &str| Reply::new(exit, json!({ "id": id, "state": state }));
    if record.outcome.as_deref() == Some("arrived") {
        return Ok(reply(Exit::Ok, "arrived"));
    }
    let Ok(_claim) = home.claim(id) else {
        let running = reply(Exit::Unconfirmed, "running");
        return Ok(running.next(format!("peerdrop check {id}")));
    };
    if record.kind == Kind::Fetch {
        // This side is the receiver: it knows by itself.
        return Ok(reply(Exit::Partial, "not_arrived").next(again));
    }
    let peer = Peer::start(&record).await?;
    let mut session = peer.dial().await?;
    let answer = session.check(id).await?;
    session.close();
    peer.close().await;
    Ok(match answer {
        Answer::Ended(results) => {
            let all = named(&record, &results);
            let arrived = arrived(&results);
            if arrived {
                record.outcome = Some("arrived".into());
                home.save(&record)?;
                reply(Exit::Ok, "arrived").with("items", reply::items(&all))
            } else {
                let partial = reply(Exit::Partial, "partial");
                partial.with("items", reply::items(&all)).next(again)
            }
        }
        Answer::Active => {
            let active = reply(Exit::Unconfirmed, "active");
            active.next(format!("peerdrop check {id}"))
        }
        Answer::Unknown => reply(Exit::Unconfirmed, "unknown")
            .with(
                "message",
                "the peer has no finished delivery with this id; retry is safe",
            )
            .next(again),
    })
}

/// Stops a transfer of this program, in whatever process it runs.
pub async fn cancel(home: &Home, id: &str) -> Result<Reply> {
    let reply = |stopped: bool| Reply::ok(json!({ "id": id, "cancelled": stopped }));
    let known = home.load(id)?.is_some();
    if known && home.claim(id).is_ok() {
        return Ok(reply(false).with("message", "it was not running"));
    }
    home.say("cancel", id)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(home::POLL).await;
        let taken = !home.has_word("cancel", id);
        if taken && (!known || home.claim(id).is_ok()) {
            return Ok(reply(true));
        }
    }
    home.take_word("cancel", id)?;
    let none = format!("no running transfer has the id {id}");
    Err(Reply::fail(Exit::Failed, "not_found", none).next("peerdrop list"))
}

pub fn list(home: &Home, limit: usize) -> Result<Reply> {
    let all = home.records()?;
    let transfers: Vec<_> = all
        .iter()
        .take(limit)
        .map(|record| {
            let mut line = json!({
                "id": record.id,
                "kind": record.kind,
                "created_ms": record.created_ms,
                "outcome": record.outcome.as_deref().unwrap_or("unfinished"),
            });
            match &record.into {
                Some(into) => line["into"] = into.display().to_string().into(),
                None => line["files"] = record.files.len().into(),
            }
            line
        })
        .collect();
    let mut reply = Reply::ok(json!({ "transfers": transfers }));
    if all.len() > limit {
        let more = format!("peerdrop list --limit {}", all.len());
        reply = reply.with("more", all.len() - limit).next(more);
    }
    Ok(reply)
}

/// Who shows itself on this network.
pub async fn discover(home: &Home, time: Duration) -> Result<Reply> {
    let node = home::start(home.key()?, true, None).await?;
    let nearby = node.nearby(false)?;
    let mut found = std::collections::BTreeMap::new();
    let watch = async {
        use n0_future::StreamExt;
        let mut sightings = nearby.watch().await;
        while let Some(sighting) = sightings.next().await {
            match sighting {
                Sighting::Seen(link) => found.insert(link.peer.clone(), link),
                Sighting::Gone(peer) => found.remove(&peer),
            };
        }
    };
    let _ = tokio::time::timeout(time, watch).await;
    let mut peers = Vec::new();
    for (id, link) in found {
        let mut peer = json!({ "id": id });
        let probe = async {
            node.connect(&link, Duration::from_secs(3))
                .await?
                .probe()
                .await
        };
        if let Ok(Some(probed)) = probe.await {
            let profile = probed.profile.cleaned();
            // Chosen by the peer, so anyone can claim any name.
            peer["claims"] = json!({ "device_name": profile.device_name, "app": profile.app });
        }
        peers.push(peer);
    }
    node.close().await;
    Ok(Reply::ok(json!({ "peers": peers })))
}

/// This side's connection for one transfer: its own identity, so that two
/// transfers at once never look like one peer in two places.
struct Peer {
    node: Node,
    link: Link,
    _nearby: Option<Nearby>,
}

impl Peer {
    async fn start(record: &Record) -> Result<Self> {
        let node = home::start(home::parse_key(&record.key)?, record.local, None).await?;
        let link = Link::parse(&record.link)
            .map_err(|e| Reply::fail(Exit::Failed, "link_damaged", e.to_string()))?;
        // A bare id, as `discover` gives it, is looked up on this network.
        let nearby = if link.addrs.is_empty() {
            Some(node.nearby(false)?)
        } else {
            None
        };
        Ok(Self {
            node,
            link,
            _nearby: nearby,
        })
    }

    async fn dial(&self) -> std::result::Result<Session, Error> {
        let mut session = self.node.connect(&self.link, CONNECT).await?;
        session.greet(&profile("peerdrop")).await?;
        Ok(session)
    }

    async fn close(&self) {
        let _ = tokio::time::timeout(Duration::from_secs(3), self.node.close()).await;
    }
}

pub fn profile(name: &str) -> Profile {
    Profile {
        app: format!("peerdrop-cli/{}", env!("CARGO_PKG_VERSION")),
        device_name: name.to_owned(),
        device_kind: DeviceKind::Cli,
    }
}

async fn run_send(
    home: &Home,
    mut record: Record,
    mut once: Option<Vec<Outgoing>>,
    trying: &Trying,
) -> Result<Reply> {
    let id = record.id.clone();
    let canceller = Canceller::default();
    let attempts = if once.is_some() { 1 } else { trying.attempts };
    let mut items = || -> Result<Vec<Outgoing>> {
        if let Some(items) = once.take() {
            return Ok(items);
        }
        let (items, _) = collect(&record)?;
        if stamps(&items) != record.files {
            let changed = "a file changed, came or went since the first attempt; \
                           send it as a new transfer";
            return Err(Reply::fail(Exit::Conflict, "source_changed", changed)
                .with("id", id.as_str())
                .next("peerdrop send PATHS --to LINK_FILE"));
        }
        Ok(items)
    };
    let mut peer = None;
    let work = async {
        let mut attempt = 1;
        loop {
            let items = items()?;
            if peer.is_none() {
                peer = Some(Peer::start(&record).await?);
            }
            let peer = peer.as_ref().expect("just started");
            let options = SendOptions {
                delivery_id: Some(id.clone()),
                answer_within: trying.answer_timeout,
                cancel: canceller.token(),
                events: progress(trying.progress),
            };
            let sent = async {
                let session = peer.dial().await?;
                session.send(items, peer.link.token.as_ref(), options).await
            };
            let sent = sent.await;
            let broken = match &sent {
                Ok(report) => report.error.as_ref(),
                Err(error) => Some(error),
            };
            let again = broken.is_some_and(passes) && !canceller.token().is_cancelled();
            if !again || attempt == attempts {
                return Ok::<_, Reply>(sent);
            }
            eprintln!("the connection broke; attempt {} follows", attempt + 1);
            attempt += 1;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    };
    let sent = bounded(home, &id, &canceller, trying.timeout, work).await;
    if let Some(peer) = &peer {
        peer.close().await;
    }
    let reply = match sent? {
        None => timed_out(),
        Some(Err(error)) => error.into(),
        Some(Ok(report)) => sent_reply(report),
    };
    finish(home, &mut record, reply)
}

async fn run_fetch(home: &Home, mut record: Record, trying: &Trying) -> Result<Reply> {
    let id = record.id.clone();
    let into = record.into.clone().unwrap_or_default();
    let folder = Folder::open(&into, FolderOptions::default())?;
    let state = home.state()?;
    let canceller = Canceller::default();
    // What the offer said, for the record, and where its files went.
    let offered: Arc<Mutex<Option<(String, FolderDelivery)>>> = Arc::default();
    let peer = Peer::start(&record).await?;
    let work = async {
        let mut attempt = 1;
        loop {
            let options = FetchOptions {
                delivery_id: record.delivery.clone(),
                accept_new_delivery: false,
                cancel: canceller.token(),
                events: progress(trying.progress),
            };
            let (folder, offered_to, from) = (&folder, offered.clone(), &peer.link.peer);
            let record_now = &mut record;
            let choose = async move |offer: &Offer, items: Vec<peerdrop::wire::Item>| {
                let delivery = folder.delivery(from, offer.delivery());
                *lock(&offered_to) = Some((offer.delivery().to_owned(), delivery.clone()));
                // Kept before the first byte, so a crash loses nothing.
                record_now.delivery = Some(offer.delivery().to_owned());
                if home.save(record_now).is_err() {
                    return Err(peerdrop::wire::DeclineReason::Internal);
                }
                let to: Box<dyn peerdrop::Destination> = Box::new(delivery);
                Ok((items, to))
            };
            let got = async {
                let session = peer.dial().await?;
                let token = peer.link.token.as_ref();
                session.fetch(&state, token, options, choose).await
            };
            let got = got.await;
            let broken = match &got {
                Ok(report) if report.arrived() => None,
                Ok(report) => report.error.as_ref(),
                Err(error) => Some(error),
            };
            let again = broken.is_some_and(passes) && !canceller.token().is_cancelled();
            if !again || attempt == trying.attempts {
                return Ok::<_, Reply>(got);
            }
            eprintln!("the connection broke; attempt {} follows", attempt + 1);
            attempt += 1;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    };
    let got = bounded(home, &id, &canceller, trying.timeout, work).await;
    peer.close().await;
    let mut reply = match got? {
        None => timed_out(),
        Some(Err(error)) => error.into(),
        Some(Ok(report)) => received_reply(&report),
    };
    if let Some((_, delivery)) = &*lock(&offered) {
        reply = reply.with("saved", saved(delivery));
    }
    finish(
        home,
        &mut record,
        reply.with("into", into.display().to_string()),
    )
}

/// Runs `work` until it ends, someone cancels, or the time is up (`None`).
async fn bounded<T>(
    home: &Home,
    id: &str,
    canceller: &Canceller,
    within: Duration,
    work: impl Future<Output = Result<T>>,
) -> Result<Option<T>> {
    let watch = async {
        home.watch_cancel(id, canceller).await;
        // The transfer ends by itself then, and tells the other peer.
        std::future::pending::<()>().await;
    };
    tokio::select! {
        done = work => done.map(Some),
        () = watch => unreachable!("it waits for ever"),
        () = tokio::time::sleep(within) => Ok(None),
    }
}

/// Keeps the outcome, and says how to go on.
fn finish(home: &Home, record: &mut Record, reply: Reply) -> Result<Reply> {
    let id = &record.id;
    let outcome = match reply.exit {
        Exit::Ok => "arrived",
        _ => reply.reason().unwrap_or("failed"),
    };
    record.outcome = Some(outcome.to_owned());
    let reply = match reply.exit {
        Exit::Unconfirmed | Exit::Partial | Exit::Unreachable if record.repeatable() => {
            reply.next(format!("peerdrop retry {id}"))
        }
        Exit::Unconfirmed | Exit::Partial | Exit::Unreachable => {
            reply.next(format!("peerdrop check {id}"))
        }
        _ => reply,
    };
    let reply = reply.with("id", id.as_str());
    home.save(record)?;
    Ok(reply)
}

fn timed_out() -> Reply {
    let message = "the time given was up; what arrived is kept";
    Reply::fail(Exit::Unconfirmed, "timeout", message)
}

/// Whether trying again may help.
fn passes(error: &Error) -> bool {
    matches!(error, Error::Connection(_) | Error::Timeout)
}

pub fn sent_reply(report: SendReport) -> Reply {
    if let Some(reason) = report.declined {
        return reply::declined(reason);
    }
    let name = |sent: &peerdrop::Sent| sent.path.clone().unwrap_or_else(|| sent.id.clone());
    let all: Vec<_> = report
        .items
        .iter()
        .map(|sent| {
            let (status, why) = send_end(sent.end);
            (name(sent), status, why)
        })
        .collect();
    let items = reply::items(&all);
    let unconfirmed = report.items.iter().any(|i| i.end == SendEnd::Unconfirmed);
    let reply = if report.arrived() {
        Reply::ok(json!({ "state": "arrived" }))
    } else if report.cancelled {
        Reply::fail(Exit::Cancelled, "cancelled", "the transfer was cancelled")
    } else if unconfirmed {
        let message = "the bytes were sent, but the receiver did not say that it saved them";
        Reply::fail(Exit::Unconfirmed, "unconfirmed", message)
    } else if let Some(error) = report.error {
        error.into()
    } else {
        Reply::fail(Exit::Partial, "items_failed", "some items did not arrive")
    };
    reply.with("items", items)
}

pub fn received_reply(report: &ReceiveReport) -> Reply {
    let all: Vec<_> = report
        .items
        .iter()
        .map(|item| {
            let name = item.path.clone().unwrap_or_else(|| item.result.id.clone());
            let (status, why) = result_end(&item.result);
            (name, status, why)
        })
        .collect();
    let reply = if report.arrived() {
        Reply::ok(json!({ "state": "arrived" }))
    } else if report.cancelled {
        Reply::fail(Exit::Cancelled, "cancelled", "the transfer was cancelled")
    } else if let Some(error) = &report.error {
        error.clone().into()
    } else {
        Reply::fail(Exit::Partial, "items_failed", "some items did not arrive")
    };
    reply.with("items", reply::items(&all))
}

/// Where the files are now: a taken name gets a number, so it can differ.
pub fn saved(delivery: &FolderDelivery) -> Vec<String> {
    let saved = delivery.saved();
    let mut paths: Vec<_> = saved.values().map(|p| p.display().to_string()).collect();
    paths.sort();
    paths.truncate(50);
    paths
}

fn result_end(result: &ItemResult) -> (&'static str, Option<String>) {
    let status = match result.status {
        Status::Saved => "saved",
        Status::Received => "received",
        Status::Skipped => "skipped",
        Status::Cancelled => "cancelled",
        _ => "failed",
    };
    (status, result.reason.map(wire_name))
}

fn arrived(results: &[ItemResult]) -> bool {
    let fine = |r: &ItemResult| matches!(r.status, Status::Saved | Status::Received);
    !results.is_empty() && results.iter().all(fine)
}

/// The receiver names items by id; this side knows their paths.
fn named(record: &Record, results: &[ItemResult]) -> Vec<(String, &'static str, Option<String>)> {
    let paths: std::collections::HashMap<_, _> = collect(record)
        .map(|(items, _)| items)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|o| Some((o.item.id, o.item.path?)))
        .collect();
    let name = |id: &String| paths.get(id).unwrap_or(id).clone();
    let line = |result: &ItemResult| {
        let (status, why) = result_end(result);
        (name(&result.id), status, why)
    };
    results.iter().map(line).collect()
}

/// What a record sends, and what was left out of it.
fn collect(record: &Record) -> Result<(Vec<Outgoing>, Vec<PathBuf>)> {
    let mut items = Vec::new();
    let mut skipped = Vec::new();
    if !record.paths.is_empty() {
        let found = from_paths(&record.paths).map_err(nothing)?;
        (items, skipped) = (found.items, found.skipped);
    }
    if let Some(text) = &record.text {
        items.push(from_text(text)?);
    }
    Ok((items, skipped))
}

#[allow(clippy::needless_pass_by_value)]
fn nothing(error: std::io::Error) -> Reply {
    Reply::fail(Exit::Usage, "nothing_to_send", error.to_string())
}

fn in_use(id: &str) -> Reply {
    let message = format!("{id} is the id of a transfer with other content, peer or folder");
    Reply::fail(Exit::Conflict, "id_in_use", message).next("peerdrop list")
}

fn stamps(items: &[Outgoing]) -> Vec<Stamp> {
    let stamp = |o: &Outgoing| Stamp {
        path: o.item.path.clone().unwrap_or_default(),
        size: o.item.size,
        modified_ms: o.item.modified_ms,
    };
    items.iter().map(stamp).collect()
}

fn absolute(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let absolute = paths.iter().map(std::path::absolute);
    Ok(absolute.collect::<std::io::Result<_>>()?)
}

/// Progress on stderr, at most once in two seconds.
fn progress(wanted: bool) -> Events {
    if !wanted {
        return Events::default();
    }
    let last = Mutex::new(None::<Instant>);
    Events::new(move |event| match event {
        Event::Offered => eprintln!("offered; waiting for the answer"),
        Event::Accepted => eprintln!("accepted"),
        Event::AllSent => eprintln!("all bytes sent; waiting for the confirmation"),
        Event::Progress { done, total } => {
            let mut last = lock(&last);
            if last.is_none_or(|at| at.elapsed() > Duration::from_secs(2)) {
                *last = Some(Instant::now());
                let total = total.map_or("?".into(), |t: u64| t.to_string());
                eprintln!("{done} of {total} bytes");
            }
        }
    })
}

pub fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Record {
    fn repeatable(&self) -> bool {
        self.kind == Kind::Fetch || !self.files.is_empty()
    }
}
