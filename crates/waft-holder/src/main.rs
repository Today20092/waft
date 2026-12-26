//! `waft-holder`: Waft with no screen, for an always-on machine. It holds
//! sealed sends for its owner's devices and, optionally, Person
//! contacts (ADR 0013). It pairs only through its own invite link;
//! the core refuses every other pairing on a headless platform.

mod config;
mod platform;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use waft_core::{ContactKind, Core, FileStorage, HeadlessInvite, SettingsPatch};

use crate::config::Config;
use crate::platform::HolderPlatform;

const USAGE: &str = "\
Usage: waft-holder [init | run | invite | contacts [remove <id>]] [--config <file>]

  init   Write the config file (if there is none) and print an invite link.
         Open it on your phone and confirm this holder as one of your devices.
         Stop a running holder first: both would use the same device key.
  run    Hold sends until stopped (the default).
  invite Print a friend link and run the holder. Requires allow_contacts.
         New friends stay on this holder. All Person contacts can use it.
  contacts              List Person contacts and their IDs.
  contacts remove <id>  Forget a Person and delete sends held for them.

Stop the running holder before using another command. Never share an init link.

The config file is $WAFT_HOLDER_CONFIG, or waft-holder.toml in the default data
folder. Every setting in it can be set by an environment variable instead.
";

/// How long `init` waits for the phone: the link's 10 minutes and a little
/// more to confirm the holder as one of My devices.
const PAIR_WAIT: Duration = Duration::from_secs(12 * 60);

#[tokio::main]
async fn main() -> ExitCode {
    match cli().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("waft-holder: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn cli() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut words = Vec::new();
    let mut config_path = std::env::var_os(config::CONFIG_ENV).map(PathBuf::from);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => config_path = Some(args.next().ok_or("--config needs a file")?.into()),
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            _ => words.push(arg),
        }
    }
    let words = words.iter().map(String::as_str).collect::<Vec<_>>();
    let command = words.as_slice();
    let default_data = config::default_data_dir();
    let config_path = config_path.unwrap_or_else(|| default_data.join("waft-holder.toml"));
    if command == ["init"] && config::write_if_missing(&config_path, &default_data)? {
        println!("Wrote the settings to {}", config_path.display());
    }
    let text = match std::fs::read_to_string(&config_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", config_path.display())),
    };
    let config = Config::load(&text, |key| std::env::var(key).ok(), &default_data)?;
    Logger::install(config.log_level);

    let invite = invite_policy(command, &config)?;
    let _lock = lock_data_dir(&config.data_dir)?;
    let core = start(&config, invite).await?;
    let result = match command {
        ["init"] => pair(&core).await,
        ["contacts"] => {
            for c in core
                .contacts()
                .iter()
                .filter(|c| c.kind == ContactKind::Person)
            {
                println!("{}\t{:?}", c.id.0, c.name);
            }
            Ok(())
        }
        ["contacts", "remove", id] => remove_contact(&core, id).await,
        _ => run(&core, invite).await,
    };
    core.shutdown().await;
    result
}

fn invite_policy(command: &[&str], config: &Config) -> Result<HeadlessInvite, String> {
    match command {
        ["init"] => Ok(HeadlessInvite::Owner),
        ["invite"] if config.allow_contacts => Ok(HeadlessInvite::Contacts {
            minutes: config.invite_minutes,
            reusable: config.invite_reusable,
        }),
        ["invite"] => Err("set allow_contacts = true before inviting friends".into()),
        [] | ["run"] | ["contacts"] | ["contacts", "remove", _] => Ok(HeadlessInvite::Closed),
        _ => Err(USAGE.into()),
    }
}

async fn remove_contact(core: &Core, id: &str) -> Result<(), String> {
    let contact = core
        .contacts()
        .into_iter()
        .find(|c| c.kind == ContactKind::Person && c.id.0 == id)
        .ok_or("unknown contact ID. Run `waft-holder contacts` to list friends")?;
    core.forget_contact(&contact.id)
        .map_err(|e| e.to_string())?;
    if core
        .holding()
        .await
        .items
        .iter()
        .any(|send| send.from_device == id || send.for_device == id)
    {
        return Err(
            "Contact removed, but some held sends remain. Check the storage and logs.".into(),
        );
    }
    println!("Removed {:?}", contact.name);
    Ok(())
}

async fn run(core: &Core, invite: HeadlessInvite) -> Result<(), String> {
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
    log::info!("holding sends as {:?}", core.my_device().name);
    stopped().await;
    Ok(())
}

/// Starts the core on the configured folders, with holding for My devices on.
async fn start(config: &Config, invite: HeadlessInvite) -> Result<Core, String> {
    let err = |e: waft_core::CoreError| e.to_string();
    let data_dir = absolute(&config.data_dir)?;
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
    let held_dir = config.held_dir.as_deref().map(absolute).transpose()?;
    let platform = Arc::new(HolderPlatform {
        invite,
        name: config.device_name.clone(),
        held_dir: held_dir.clone().unwrap_or_else(|| data_dir.clone()),
        data_dir: data_dir.clone(),
    });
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
    fn a_second_holder_on_the_same_data_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock_data_dir(dir.path()).unwrap();
        let err = lock_data_dir(dir.path()).unwrap_err();
        assert!(err.contains("another waft-holder is running"), "{err}");
        drop(first);
        lock_data_dir(dir.path()).unwrap();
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
