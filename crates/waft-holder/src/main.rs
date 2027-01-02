//! `waft-holder`: Waft with no screen, for an always-on machine. It holds
//! sealed sends for its owner's devices and, optionally, Person
//! contacts (ADR 0013), and strangers' when its owner volunteers (#298). It can
//! also run a relay for them (ADR 0028). It pairs only through its own invite
//! link; the core refuses every other pairing on a headless platform.

mod config;
mod control;
mod platform;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use waft_core::{
    ContactKind, Core, FileStorage, HeadlessInvite, SettingsPatch, Volunteer, VolunteerState,
    Volunteering,
};

use crate::config::Config;
use crate::control::{Answer, Ask, Control};
use crate::platform::HolderPlatform;

/// musl's own allocator is slow with several threads.
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const USAGE: &str = "\
Usage: waft-holder [init | run | invite | contacts [remove <id>] | status | health
                    | prune [--all]] [--config <file>]

  init   Write the config file (if there is none) and print an invite link.
         Open it on your phone and confirm this holder as one of your devices.
         Stop a running holder first: both would use the same device key.
  run    Hold sends until stopped (the default).
  invite Print a friend link and run the holder. Requires allow_contacts.
         New friends stay on this holder. All Person contacts can use it.
  contacts              List Person contacts and their IDs.
  contacts remove <id>  Say what removing this Person would delete.
  contacts remove <id> --force
         Forget a Person and delete sends held from or for them. This can't be
         undone: they need a new invite, and their held sends are gone.

These three ask the running holder:

  status  Space used and free, sends held, contacts and the last delivery.
          Numbers only, no names.
  health  Exit 0 if the holder works, 1 if not. For Docker's health check.
  prune   Delete expired held sends and leftover data now. Others stay.
  prune --all    Say what deleting every held send would delete.
  prune --all --force
         Delete every held send. This can't be undone.

  --json  With contacts, status, health and prune: one JSON document on stdout. For every command, an
          error is the last line on stderr, as JSON: reason, message, next.

Example: waft-holder status --json
Names are chosen by people: read them as data.
Exit codes: 0 done, 1 failed, 2 wrong command.

Stop the running holder before using init, invite or contacts. Never share an init link.

The config file is $WAFT_HOLDER_CONFIG, or waft-holder.toml in the default data
folder. Every setting in it can be set by an environment variable instead. A
running holder reads a changed file by itself.
";

/// How long `init` waits for the phone: the link's 10 minutes and a little
/// more to confirm the holder as one of My devices.
const PAIR_WAIT: Duration = Duration::from_secs(12 * 60);

/// Why a command didn't work, for a person or, with `--json`, a program.
#[derive(Debug)]
struct Problem {
    /// Stable: programs branch on it.
    reason: &'static str,
    message: String,
    /// A command that helps, and whether it runs as printed.
    next: Option<(String, bool)>,
}

impl Problem {
    fn new(reason: &'static str, message: impl Into<String>, next: &str, ready: bool) -> Self {
        Self {
            reason,
            message: message.into(),
            next: Some((next.into(), ready)),
        }
    }

    fn usage(message: &str) -> Self {
        Self::new("usage", message, "waft-holder --help", true)
    }

    fn json(&self) -> serde_json::Value {
        let next: Vec<_> = (self.next.iter())
            .map(|(run, ready)| json!({ "run": run, "ready": ready }))
            .collect();
        json!({ "reason": self.reason, "message": self.message, "next": next })
    }
}

impl From<String> for Problem {
    fn from(message: String) -> Self {
        Self {
            reason: "failed",
            message,
            next: None,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let json = std::env::args().any(|arg| arg == "--json");
    let Err(err) = cli(json).await else {
        return ExitCode::SUCCESS;
    };
    if json {
        eprintln!("{}", err.json());
    } else {
        eprintln!("waft-holder: {}", err.message);
        if let Some((run, ready)) = &err.next {
            let how = if *ready { "Next" } else { "Next (fill in)" };
            eprintln!("{how}: {run}");
        }
    }
    ExitCode::from(if err.reason == "usage" { 2 } else { 1 })
}

async fn cli(json: bool) -> Result<(), Problem> {
    let mut args = std::env::args().skip(1);
    let mut words = Vec::new();
    let (mut force, mut all) = (false, false);
    let mut config_path = std::env::var_os(config::CONFIG_ENV).map(PathBuf::from);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                let file = args.next();
                let file = file.ok_or_else(|| Problem::usage("--config needs a file"))?;
                config_path = Some(file.into());
            }
            "--json" => {}
            "--force" => force = true,
            "--all" => all = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            option if option.starts_with('-') => {
                return Err(Problem::usage(&format!("unknown option {option}")));
            }
            _ => words.push(arg),
        }
    }
    let words = words.iter().map(String::as_str).collect::<Vec<_>>();
    let command = words.as_slice();
    if all && command != ["prune"] {
        return Err(Problem::usage("--all goes with prune"));
    }
    let default_data = config::default_data_dir();
    let config_path = config_path.unwrap_or_else(|| default_data.join("waft-holder.toml"));
    if command == ["init"] && config::write_if_missing(&config_path, &default_data)? {
        println!("Wrote the settings to {}", config_path.display());
    }
    let text = read_config(&config_path)?;
    let load = |text: &str| Config::load(text, |key| std::env::var(key).ok(), &default_data);
    let config = load(&text)?;
    Logger::install(config.log_level);

    let ask = match command {
        ["status" | "health"] => Some(Ask::Status),
        ["prune"] => Some(Ask::Prune { all, force }),
        _ => None,
    };
    if let Some(ask) = ask {
        let answer = control::ask(&config.data_dir, ask).await;
        println!("{}", told(answer, command == ["health"], json)?);
        return Ok(());
    }
    let invite = invite_policy(command, &config)?;
    let _lock = lock_data_dir(&config.data_dir)?;
    let core = Arc::new(start(&config, invite).await?);
    let result = match command {
        ["init"] => pair(&core).await.map_err(Problem::from),
        ["contacts"] => {
            let people = (core.contacts().into_iter())
                .filter(|c| c.kind == ContactKind::Person)
                .map(|c| (c.id.0, c.name));
            if json {
                let people: Vec<_> = people
                    .map(|(id, name)| json!({ "id": id, "name": name }))
                    .collect();
                println!("{}", json!({ "contacts": people }));
            } else {
                let mut people = people.peekable();
                if people.peek().is_none() {
                    eprintln!("No friends yet. Your own devices are not listed here.");
                }
                people.for_each(|(id, name)| println!("{id}\t{name:?}"));
            }
            Ok(())
        }
        ["contacts", "remove", id] => match remove_contact(&core, id, force).await {
            Ok(removed) if json => {
                println!("{}", json!({ "removed": removed }));
                Ok(())
            }
            Ok(removed) => {
                println!(
                    "Removed {:?} and {} held sends",
                    removed.name, removed.held_sends
                );
                Ok(())
            }
            Err(err) => Err(err),
        },
        _ => {
            let reload = reload(&core, &config, text, || read_config(&config_path), load);
            run(&core, invite, &config, reload)
                .await
                .map_err(Problem::from)
        }
    };
    core.shutdown().await;
    result
}

/// The config file's text; empty when there is none.
fn read_config(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// How often a running holder looks whether its config file changed.
const RELOAD: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// Applies the config file whenever it changes, for as long as it is awaited.
/// One that can't be read or used changes nothing: the last good one stays.
async fn reload(
    core: &Core,
    started: &Config,
    mut text: String,
    read: impl Fn() -> Result<String, String>,
    load: impl Fn(&str) -> Result<Config, String>,
) {
    loop {
        tokio::time::sleep(RELOAD).await;
        let Ok(new) = read() else { continue };
        if new == text {
            continue;
        }
        text = new;
        let applied = load(&text).and_then(|config| {
            apply(core, &config)?;
            Ok(config)
        });
        match applied {
            Ok(config) => {
                log::info!("the settings changed and are in use");
                if (&config.data_dir, &config.held_dir, config.log_level)
                    != (&started.data_dir, &started.held_dir, started.log_level)
                    || config.relay != started.relay
                {
                    log::warn!(
                        "a new data_dir, held_dir, log_level or relay setting needs a restart"
                    );
                }
            }
            Err(e) => log::error!("the changed settings aren't used: {e}"),
        }
    }
}

/// Puts the settings in force that need no restart: all of them, or none.
fn apply(core: &Core, config: &Config) -> Result<(), String> {
    let err = |e: waft_core::CoreError| e.to_string();
    let dir = config.volunteer.dir.as_deref().map(absolute).transpose()?;
    let before = core.settings();
    core.patch_settings(SettingsPatch {
        device_name: Some(config.device_name.clone()),
        hold_for_my_devices: Some(true),
        hold_for_contacts: Some(config.allow_contacts),
        hold_limit_bytes: config.hold_limit_gb.map(|gb| gb.saturating_mul(1 << 30)),
        hold_keep_days: config.hold_keep_days,
        hold_right_away: Some(config.hold_right_away),
        ..SettingsPatch::default()
    })
    .map_err(err)?;
    let set = core.set_volunteer(Volunteer {
        dir,
        ..config.volunteer.clone()
    });
    if set.is_err() {
        core.patch_settings(SettingsPatch {
            device_name: Some(before.device_name),
            hold_for_my_devices: Some(before.hold_for_my_devices),
            hold_for_contacts: Some(before.hold_for_contacts),
            hold_limit_bytes: Some(before.hold_limit_bytes),
            hold_keep_days: Some(before.hold_keep_days),
            hold_right_away: Some(before.hold_right_away),
            ..SettingsPatch::default()
        })
        .map_err(err)?;
    }
    set.map_err(err)
}

/// What strangers use, for a person to read; nothing with volunteer mode off.
fn volunteering(now: &Volunteering) -> String {
    let state = match now.state {
        VolunteerState::Off => return String::new(),
        VolunteerState::Paused => "paused, no new sends",
        VolunteerState::OutsideHours => "outside its hours, no new sends",
        VolunteerState::FolderMissing => "its folder is missing, no new sends",
        VolunteerState::DataCapReached => "data cap reached, no new sends",
        VolunteerState::Full => "full, no new sends",
        VolunteerState::Taking => "taking sends",
    };
    let mb = |bytes: u64| bytes.div_ceil(1_000_000);
    format!(
        "\nVolunteering:  {state}\n  Held sends:  {} of {}\n  Space used:  {} of {} MB\n  \
         Data today:  {} of {} MB\n  This month:  {} of {} MB\n  \
         Senders:     {} of {} today\n  Transfers:   {} of {} now",
        now.held_sends,
        now.max_sends,
        mb(now.used_bytes),
        now.limit_bytes / 1_000_000,
        mb(now.day_bytes),
        now.day_limit_bytes / 1_000_000,
        mb(now.month_bytes),
        now.month_limit_bytes / 1_000_000,
        now.senders_today,
        now.senders_per_day,
        now.transfers,
        now.max_transfers,
    )
}

/// What to print for the running holder's answer.
fn told(answer: Option<Answer>, health: bool, json: bool) -> Result<String, Problem> {
    let mb = |bytes: u64| bytes / 1_000_000;
    match answer {
        None => Err(Problem::new(
            "not_running",
            "no running holder answers here. If it runs in a container, use this command inside it (docker exec)",
            "waft-holder run",
            true,
        )),
        Some(Answer::Status(status)) if health => {
            if status.held_folder_missing {
                return Err(Problem {
                    reason: "held_folder_missing",
                    message:
                        "the held sends folder is missing (an unplugged drive?): holding is paused"
                            .into(),
                    next: None,
                });
            }
            Ok(if json {
                json!({ "healthy": true }).to_string()
            } else {
                "healthy".into()
            })
        }
        Some(Answer::Status(status)) if json => Ok(json!(status).to_string()),
        Some(Answer::Status(status)) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let last = status.last_delivery_ms.map_or("never".into(), |at| {
                format!("{} min ago", now.saturating_sub(at) / 60_000)
            });
            let free = status
                .free_bytes
                .map_or("unknown".into(), |free| format!("{} MB", mb(free)));
            let missing = match status.held_folder_missing {
                true => "\nHolding is paused: the held sends folder is missing",
                false => "",
            };
            Ok(format!(
                "Held sends:    {}\nSpace used:    {} of {} MB\nDisk free:     {free}\n\
                 Contacts:      {} of my devices, {} people\nLast delivery: {last}{missing}{}",
                status.held_sends,
                status.used_bytes.div_ceil(1_000_000), // so a small send doesn't read as 0
                mb(status.limit_bytes),
                status.contacts.my_devices,
                status.contacts.people,
                volunteering(&status.volunteer),
            ))
        }
        Some(Answer::Pruned(pruned)) if json => Ok(json!({ "pruned": pruned }).to_string()),
        Some(Answer::Pruned(pruned)) => Ok(format!(
            "Deleted {} held sends ({} bytes) and {} leftover folders",
            pruned.sends, pruned.bytes, pruned.leftovers
        )),
        Some(Answer::NotConfirmed { sends, bytes }) => Err(Problem::new(
            "not_confirmed",
            format!(
                "nothing was deleted. This would delete all {sends} held sends and any still arriving ({bytes} bytes), and can't be undone"
            ),
            "waft-holder prune --all --force",
            true,
        )),
        Some(Answer::Failed(message)) => Err(message.into()),
    }
}

fn invite_policy(command: &[&str], config: &Config) -> Result<HeadlessInvite, Problem> {
    match command {
        ["init"] => Ok(HeadlessInvite::Owner),
        ["invite"] if config.allow_contacts => Ok(HeadlessInvite::Contacts {
            minutes: config.invite_minutes,
            reusable: config.invite_reusable,
        }),
        ["invite"] => Err(Problem::new(
            "contacts_not_allowed",
            "set allow_contacts = true before inviting friends",
            "WAFT_HOLDER_ALLOW_CONTACTS=true waft-holder invite",
            true,
        )),
        [] | ["run"] | ["contacts"] | ["contacts", "remove", _] => Ok(HeadlessInvite::Closed),
        _ => Err(Problem::usage(&format!(
            "unknown command: {}",
            command.join(" ")
        ))),
    }
}

/// Who was removed, and what went with them.
#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Removed {
    id: String,
    name: String,
    held_sends: usize,
    held_bytes: u64,
}

/// Without `force` it only says what would go: held sends can't be got back.
async fn remove_contact(core: &Core, id: &str, force: bool) -> Result<Removed, Problem> {
    let people: Vec<_> = (core.contacts().into_iter())
        .filter(|c| c.kind == ContactKind::Person)
        .collect();
    let Some(contact) = people.iter().find(|c| c.id.0 == id) else {
        // An id cut short is the likely slip: they are long.
        let mut near = people
            .iter()
            .filter(|c| !id.is_empty() && c.id.0.starts_with(id));
        return Err(match (near.next(), near.next()) {
            (Some(c), None) => Problem::new(
                "unknown_contact",
                format!("unknown contact ID. {:?} has the ID {}", c.name, c.id.0),
                &format!("waft-holder contacts remove {}", c.id.0),
                true,
            ),
            _ => Problem::new(
                "unknown_contact",
                "unknown contact ID",
                "waft-holder contacts",
                true,
            ),
        });
    };
    let held = core.holding().await.items;
    let theirs = |send: &&waft_core::HeldSend| send.from_device == id || send.for_device == id;
    let removed = Removed {
        id: id.into(),
        name: contact.name.clone(),
        held_sends: held.iter().filter(theirs).count(),
        held_bytes: held.iter().filter(theirs).map(|send| send.size).sum(),
    };
    if !force {
        return Err(Problem::new(
            "not_confirmed",
            format!(
                "nothing was removed. This would forget {:?} and delete {} held sends ({} bytes), and can't be undone",
                removed.name, removed.held_sends, removed.held_bytes
            ),
            &format!("waft-holder contacts remove {id} --force"),
            true,
        ));
    }
    core.forget_contact(&contact.id)
        .map_err(|e| e.to_string())?;
    if core.holding().await.items.iter().any(|send| theirs(&send)) {
        return Err(Problem::from(String::from(
            "Contact removed, but some held sends remain. Check the storage and logs.",
        )));
    }
    log::info!("removed contact {id} and {} held sends", removed.held_sends);
    Ok(removed)
}

async fn run(
    core: &Arc<Core>,
    invite: HeadlessInvite,
    config: &Config,
    reload: impl Future<Output = ()>,
) -> Result<(), String> {
    let mut relay = match &config.relay {
        Some(relay) => {
            let running = core.start_relay(relay).await.map_err(|e| e.to_string())?;
            log::info!(
                "relay running at https://{}: add it in Waft, under Settings, Advanced",
                relay.domain
            );
            Some(running)
        }
        None => None,
    };
    if let HeadlessInvite::Contacts { minutes, reusable } = invite {
        let link = core.create_invite_link().await.map_err(|e| e.to_string())?;
        let uses = if reusable { "reusable" } else { "single use" };
        println!("All Person contacts can use this holder, including synced contacts.");
        println!(
            "Friend link ({uses}, valid for {minutes} min while running):\n\n  {}\n",
            link.url
        );
    } else if core.contacts().is_empty() {
        log::warn!("no devices yet: run `waft-holder init` to pair your phone");
    }
    let control = Control::open(&platform(config, invite)?).await?;
    log::info!("holding sends as {:?}", core.my_device().name);
    let relay_ended = async {
        match &mut relay {
            Some(relay) => relay.run().await,
            None => std::future::pending().await,
        }
    };
    let ended = tokio::select! {
        () = stopped() => Ok(()),
        () = control.serve(core.clone()) => Ok(()),
        () = reload => Ok(()),
        () = relay_ended => Err("the relay stopped by itself".into()),
    };
    if let Some(relay) = relay {
        relay.stop().await;
    }
    ended
}

fn platform(config: &Config, invite: HeadlessInvite) -> Result<HolderPlatform, String> {
    let data_dir = absolute(&config.data_dir)?;
    let held_dir = config.held_dir.as_deref().map(absolute).transpose()?;
    Ok(HolderPlatform {
        invite,
        name: config.device_name.clone(),
        held_dir: held_dir.unwrap_or_else(|| data_dir.clone()),
        data_dir,
    })
}

/// Starts the core on the configured folders, with holding for My devices on.
async fn start(config: &Config, invite: HeadlessInvite) -> Result<Core, String> {
    let err = |e: waft_core::CoreError| e.to_string();
    let data_dir = absolute(&config.data_dir)?;
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
    let held_dir = config.held_dir.as_deref().map(absolute).transpose()?;
    let platform = Arc::new(platform(config, invite)?);
    let storage = Arc::new(FileStorage::new(&data_dir).map_err(err)?);
    let mut core = Core::start(platform.clone(), storage.clone())
        .await
        .map_err(err)?;
    let held_path = held_dir.clone();
    let held_dir = held_dir.map(|d| d.to_string_lossy().into_owned());
    if core.settings().held_dir != held_dir {
        // Only a newly chosen folder is made: a known one that is missing is
        // an unplugged drive, and the core waits for it to come back.
        if let Some(dir) = &held_path {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        log::info!("moving held sends to {held_dir:?}");
        core.move_held_dir(held_dir).await.map_err(err)?;
        // The store opens in its folder at start, as the desktop app restarts.
        core.shutdown().await;
        drop(core);
        core = Core::start(platform, storage).await.map_err(err)?;
    } else if let Some(dir) = held_path.filter(|d| !d.is_dir()) {
        log::warn!(
            "the held sends folder {} is missing (an unplugged drive?): \
             holding pauses until it is back",
            dir.display()
        );
    }
    apply(&core, config)?;
    Ok(core)
}

/// Keeps a second holder off the same data folder while the returned file is
/// open: both would write the same settings and store.
fn lock_data_dir(data_dir: &Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
    let path = data_dir.join("waft-holder.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "another waft-holder is running with {}: stop it first",
            data_dir.display()
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
    }
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Prints an invite link and waits until its device joins My devices.
async fn pair(core: &Core) -> Result<(), String> {
    let mine = |core: &Core| -> HashSet<_> {
        core.contacts()
            .into_iter()
            .filter(|c| c.kind == ContactKind::MyDevice)
            .map(|c| c.id)
            .collect()
    };
    let before = mine(core);
    let invite = core.create_invite_link().await.map_err(|e| e.to_string())?;
    println!(
        "\nOpen this link on your phone, then confirm {:?} as one of your devices:\n\n  {}\n\n\
         It works once, within 10 minutes.\n",
        core.my_device().name,
        invite.url
    );
    let joined = async {
        loop {
            if let Some(id) = mine(core).difference(&before).next() {
                let name = core.contacts().into_iter().find(|c| &c.id == id);
                return name.map(|c| c.name).unwrap_or_default();
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    tokio::select! {
        joined = tokio::time::timeout(PAIR_WAIT, joined) => match joined {
            Ok(name) => {
                println!("Holding sends for {name:?}. Start the holder with `waft-holder run`.");
                Ok(())
            }
            Err(_) => Err("no device joined in time: run `waft-holder init` again".into()),
        },
        () = stopped() => Err("stopped before a device joined".into()),
    }
}

/// Ctrl-C, or SIGTERM from systemd or Docker.
async fn stopped() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Log lines to stderr. Below warn, only Waft's own lines show unless the level
/// is debug or trace: iroh says a lot at info.
struct Logger(log::LevelFilter);

impl Logger {
    fn install(level: log::LevelFilter) {
        let logger = Box::leak(Box::new(Self(level)));
        if log::set_logger(logger).is_ok() {
            log::set_max_level(level);
        }
    }
}

impl log::Log for Logger {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        meta.level() <= self.0
            && (meta.level() <= log::Level::Warn
                || self.0 >= log::LevelFilter::Debug
                || meta.target().starts_with("waft"))
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!(
                "{:<5} {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friend_invites_require_opt_in_and_never_change_owner_setup() {
        let mut config = Config::load("", |_| None, Path::new("data")).unwrap();
        assert!(invite_policy(&["invite"], &config).is_err());
        config.allow_contacts = true;
        config.invite_reusable = true;
        config.invite_minutes = 45;
        assert_eq!(
            invite_policy(&["invite"], &config).unwrap(),
            HeadlessInvite::Contacts {
                minutes: 45,
                reusable: true
            }
        );
        assert_eq!(
            invite_policy(&["init"], &config).unwrap(),
            HeadlessInvite::Owner
        );
        assert_eq!(
            invite_policy(&["run"], &config).unwrap(),
            HeadlessInvite::Closed
        );
        assert!(invite_policy(&["contacts", "remove"], &config).is_err());
    }

    #[test]
    fn errors_keep_their_shape() {
        let config = Config::load("", |_| None, Path::new("data")).unwrap();
        let err = invite_policy(&["invite"], &config).unwrap_err();
        assert_eq!(
            err.json(),
            json!({
                "reason": "contacts_not_allowed",
                "message": "set allow_contacts = true before inviting friends",
                "next": [{
                    "run": "WAFT_HOLDER_ALLOW_CONTACTS=true waft-holder invite",
                    "ready": true,
                }],
            })
        );
        let err = invite_policy(&["contcts"], &config).unwrap_err();
        assert_eq!(err.reason, "usage");
        let refused = Answer::NotConfirmed { sends: 2, bytes: 9 };
        let err = told(Some(refused), false, true).unwrap_err().json();
        assert_eq!(err["reason"], "not_confirmed");
        assert_eq!(err["next"][0]["run"], "waft-holder prune --all --force");
        let err = told(None, true, true).unwrap_err();
        assert_eq!(err.reason, "not_running");
        let pruned = Answer::Pruned(waft_core::Pruned {
            sends: 2,
            bytes: 9,
            leftovers: 1,
        });
        assert_eq!(
            told(Some(pruned), false, true).unwrap(),
            r#"{"pruned":{"bytes":9,"leftovers":1,"sends":2}}"#
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn removes_a_contact_only_with_force() {
        let id = "b".repeat(64);
        let storage = waft_core::MemoryStorage::default();
        let contacts = json!([{
            "id": id, "name": "Sam", "kind": "person", "blocked": false,
            "pairedAtMs": 1, "online": false,
        }]);
        waft_core::Storage::save(&storage, "contacts", &contacts.to_string()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let platform = HolderPlatform {
            invite: HeadlessInvite::Closed,
            name: "Holder".into(),
            held_dir: dir.path().into(),
            data_dir: dir.path().into(),
        };
        let core = Core::start(Arc::new(platform), Arc::new(storage))
            .await
            .unwrap();
        let refused = remove_contact(&core, &id, false).await.unwrap_err();
        assert_eq!(refused.reason, "not_confirmed");
        let near = remove_contact(&core, "bbbb", true).await.unwrap_err();
        assert!(near.next.unwrap().0.ends_with(&id));
        assert_eq!(core.contacts().len(), 1);

        let removed = remove_contact(&core, &id, true).await.unwrap();
        assert_eq!((removed.name.as_str(), removed.held_sends), ("Sam", 0));
        assert!(core.contacts().is_empty());
        core.shutdown().await;
    }

    #[test]
    fn a_second_holder_on_the_same_data_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock_data_dir(dir.path()).unwrap();
        let err = lock_data_dir(dir.path()).unwrap_err();
        assert!(err.contains("another waft-holder is running"), "{err}");
        drop(first);
        lock_data_dir(dir.path()).unwrap();
    }

    /// Changed limits apply to the running holder; a broken file changes none.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_changed_config_file_applies_without_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("waft-holder.toml");
        let data = dir.path().join("data");
        let load = |text: &str| Config::load(text, |_| None, &data);
        let core = start(&load("").unwrap(), HeadlessInvite::Closed)
            .await
            .unwrap();
        assert_eq!(core.volunteering().state, VolunteerState::Off);
        let started = load("").unwrap();
        let changes = async {
            let until = |max: u32| {
                let core = &core;
                async move {
                    while core.volunteering().max_sends != max {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            };
            std::fs::write(&path, "volunteer = true\nvolunteer_max_sends = 3").unwrap();
            until(3).await;
            assert_ne!(core.volunteering().state, VolunteerState::Off);
            std::fs::write(&path, "volunteer = true\nvolunteer_max_sends = lots").unwrap();
            tokio::time::sleep(RELOAD * 2).await;
            assert_eq!(core.volunteering().max_sends, 3);
            std::fs::write(&path, "volunteer_max_sends = 4\nhold_keep_days = 2").unwrap();
            until(4).await;
            assert_eq!(core.volunteering().state, VolunteerState::Off);
            assert_eq!(core.settings().hold_keep_days, 2);
            // A folder can't be made inside a file: nothing of this applies.
            let text = format!(
                "hold_keep_days = 5\nvolunteer = true\nvolunteer_dir = '{}'",
                path.join("no").display()
            );
            std::fs::write(&path, text).unwrap();
            tokio::time::sleep(RELOAD * 2).await;
            assert_eq!(core.volunteering().state, VolunteerState::Off);
            assert_eq!(core.settings().hold_keep_days, 2);
        };
        let reload = reload(&core, &started, String::new(), || read_config(&path), load);
        tokio::select! {
            () = reload => unreachable!(),
            done = tokio::time::timeout(Duration::from_secs(30), changes) => done.unwrap(),
        }
        core.shutdown().await;
    }

    #[test]
    fn status_shows_volunteering_only_when_on() {
        let mut now = Volunteering {
            state: VolunteerState::Off,
            held_sends: 2,
            max_sends: 100,
            used_bytes: 1,
            limit_bytes: 5_000_000,
            day_bytes: 0,
            day_limit_bytes: 6_000_000,
            month_bytes: 2_000_000,
            month_limit_bytes: 7_000_000,
            senders_today: 1,
            senders_per_day: 50,
            transfers: 0,
            max_transfers: 4,
        };
        assert_eq!(volunteering(&now), "");
        now.state = VolunteerState::Full;
        let text = volunteering(&now);
        assert!(text.contains("full, no new sends"));
        assert!(text.contains("Space used:  1 of 5 MB"));
        assert!(text.contains("This month:  2 of 7 MB"));
    }

    /// A chosen held folder is made once; gone later (an unplugged drive), it
    /// stays gone rather than filling the system disk. Strangers never see it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_missing_held_folder_is_not_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let held = dir.path().join("drive").join("held");
        let config = Config {
            data_dir: dir.path().join("data"),
            held_dir: Some(held.clone()),
            hold_limit_gb: None,
            hold_keep_days: None,
            device_name: "Holder".into(),
            log_level: log::LevelFilter::Off,
            hold_right_away: false,
            allow_contacts: false,
            invite_reusable: false,
            invite_minutes: 10,
            volunteer: Volunteer::default(),
            relay: None,
        };
        let core = start(&config, HeadlessInvite::Closed).await.unwrap();
        assert!(held.is_dir());
        let settings = core.settings();
        assert_eq!(
            settings.discoverability,
            waft_core::Discoverability::ContactsOnly
        );
        assert!(!settings.auto_accept_from_my_devices);
        core.shutdown().await;
        drop(core);

        std::fs::remove_dir_all(dir.path().join("drive")).unwrap();
        let core = start(&config, HeadlessInvite::Closed).await.unwrap();
        assert!(!held.exists());
        assert_eq!(
            core.settings().held_dir,
            Some(absolute(&held).unwrap().to_string_lossy().into_owned())
        );
        core.shutdown().await;
    }
}
