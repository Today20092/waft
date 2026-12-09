//! `waft-holder`: Waft with no screen, for an always-on machine. It holds
//! sealed sends for its owner's My devices exactly like a desktop with "Hold
//! for my devices" on (ADR 0013). It pairs only through its own invite link;
//! the core refuses every other pairing on a headless platform.

mod config;
mod platform;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use waft_core::{ContactKind, Core, FileStorage, SettingsPatch};

use crate::config::Config;
use crate::platform::HolderPlatform;

const USAGE: &str = "\
Usage: waft-holder [init | run] [--config <file>]

  init   Write the config file (if there is none) and print an invite link.
         Open it on your phone and confirm this holder as one of your devices.
         Stop a running holder first: both would use the same device key.
  run    Hold sends for your devices until stopped (the default).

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
    let mut init = None;
    let mut config_path = std::env::var_os(config::CONFIG_ENV).map(PathBuf::from);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "init" if init.is_none() => init = Some(true),
            "run" if init.is_none() => init = Some(false),
            "--config" => config_path = Some(args.next().ok_or("--config needs a file")?.into()),
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            other => return Err(format!("unknown argument {other:?}\n\n{USAGE}")),
        }
    }
    let init = init.unwrap_or(false);
    let default_data = config::default_data_dir();
    let config_path = config_path.unwrap_or_else(|| default_data.join("waft-holder.toml"));
    if init && config::write_if_missing(&config_path, &default_data)? {
        println!("Wrote the settings to {}", config_path.display());
    }
    let text = match std::fs::read_to_string(&config_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", config_path.display())),
    };
    let config = Config::load(&text, |key| std::env::var(key).ok(), &default_data)?;
    Logger::install(config.log_level);

    let core = start(&config).await?;
    let result = if init {
        pair(&core).await
    } else {
        if !core
            .contacts()
            .iter()
            .any(|c| c.kind == ContactKind::MyDevice)
        {
            log::warn!("no devices yet: run `waft-holder init` to pair your phone");
        }
        log::info!(
            "holding sends for my devices as {:?} ({})",
            core.my_device().name,
            config.data_dir.display()
        );
        stopped().await;
        Ok(())
    };
    core.shutdown().await;
    result
}

/// Starts the core on the configured folders, with holding for My devices on.
async fn start(config: &Config) -> Result<Core, String> {
    let err = |e: waft_core::CoreError| e.to_string();
    let data_dir = absolute(&config.data_dir)?;
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
    let held_dir = config.held_dir.as_deref().map(absolute).transpose()?;
    if let Some(dir) = &held_dir {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let platform = Arc::new(HolderPlatform {
        name: config.device_name.clone(),
        held_dir: held_dir.clone().unwrap_or_else(|| data_dir.clone()),
        data_dir: data_dir.clone(),
    });
    let storage = Arc::new(FileStorage::new(&data_dir).map_err(err)?);
    let mut core = Core::start(platform.clone(), storage.clone())
        .await
        .map_err(err)?;
    let held_dir = held_dir.map(|d| d.to_string_lossy().into_owned());
    if core.settings().held_dir != held_dir {
        log::info!("moving held sends to {held_dir:?}");
        core.move_held_dir(held_dir).await.map_err(err)?;
        // The store opens in its folder at start, as the desktop app restarts.
        core.shutdown().await;
        drop(core);
        core = Core::start(platform, storage).await.map_err(err)?;
    }
    core.patch_settings(SettingsPatch {
        device_name: Some(config.device_name.clone()),
        hold_for_my_devices: Some(true),
        hold_limit_bytes: config.hold_limit_gb.map(|gb| gb.saturating_mul(1 << 30)),
        hold_keep_days: config.hold_keep_days,
        hold_right_away: Some(config.hold_right_away),
        ..SettingsPatch::default()
    })
    .map_err(err)?;
    Ok(core)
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
