//! The holder's settings: a TOML file `waft-holder init` writes with every
//! setting commented out at its default, each one overridden by its
//! environment variable (an env var beats the file).

use std::path::{Path, PathBuf};

use serde::Deserialize;
use waft_core::{RelayConfig, RelayFor, Volunteer};

/// Where the config file is when neither `--config` nor this says otherwise.
pub const CONFIG_ENV: &str = "WAFT_HOLDER_CONFIG";
pub const DEFAULT_NAME: &str = "Waft holder";
/// The core's own defaults, repeated for the template; a test keeps them equal.
pub const DEFAULT_LIMIT_GB: u64 = 10;
pub const DEFAULT_KEEP_DAYS: u32 = 7;
const DEFAULT_RELAY_MONTH_GB: u64 = 100;

const GB: u64 = 1 << 30;
const MB: u64 = 1 << 20;

/// The file as written; every key is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    data_dir: Option<PathBuf>,
    held_dir: Option<PathBuf>,
    hold_limit_gb: Option<u64>,
    hold_keep_days: Option<u32>,
    device_name: Option<String>,
    log_level: Option<String>,
    hold_right_away: Option<bool>,
    allow_contacts: Option<bool>,
    invite_reusable: Option<bool>,
    invite_minutes: Option<u32>,
    volunteer: Option<bool>,
    volunteer_pause: Option<bool>,
    volunteer_dir: Option<PathBuf>,
    volunteer_limit_gb: Option<u64>,
    volunteer_max_send_mb: Option<u64>,
    volunteer_sender_limit_mb: Option<u64>,
    volunteer_max_sends: Option<u64>,
    volunteer_keep_hours: Option<u64>,
    volunteer_day_gb: Option<u64>,
    volunteer_month_gb: Option<u64>,
    volunteer_cap_pauses_deliveries: Option<bool>,
    volunteer_upload_mb_per_second: Option<u64>,
    volunteer_download_mb_per_second: Option<u64>,
    volunteer_senders_per_day: Option<u64>,
    volunteer_sends_per_sender: Option<u64>,
    volunteer_sender_day_mb: Option<u64>,
    volunteer_transfers: Option<u64>,
    volunteer_hours: Option<String>,
    volunteer_allow: Option<Vec<String>>,
    volunteer_refuse: Option<Vec<String>>,
    relay_domain: Option<String>,
    relay_for: Option<String>,
    relay_month_gb: Option<u64>,
    relay_cert: Option<PathBuf>,
    relay_key: Option<PathBuf>,
}

/// The settings in force: file, then env, then defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub data_dir: PathBuf,
    /// `None` keeps held sends in the data folder.
    pub held_dir: Option<PathBuf>,
    /// `None` keeps the core's current limit (10 GB to start).
    pub hold_limit_gb: Option<u64>,
    /// `None` keeps the core's current keep time (7 days to start).
    pub hold_keep_days: Option<u32>,
    pub device_name: String,
    pub log_level: log::LevelFilter,
    /// Takes sends at once, not after the sender's wait for a wake.
    pub hold_right_away: bool,
    pub allow_contacts: bool,
    pub invite_reusable: bool,
    pub invite_minutes: u32,
    /// What strangers get: nothing unless it is on.
    pub volunteer: Volunteer,
    /// `None` runs no relay.
    pub relay: Option<RelayConfig>,
}

/// `22-6`: from the first hour up to the second.
fn hours(text: &str) -> Option<(u8, u8)> {
    let (from, to) = text.split_once('-')?;
    let (from, to) = (from.trim().parse().ok()?, to.trim().parse().ok()?);
    (from < 24 && to <= 24 && from != to).then_some((from, to))
}

fn device_ids(key: &str, ids: Vec<String>) -> Result<Vec<String>, String> {
    (ids.into_iter())
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .map(|id| {
            let whole = id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit());
            whole
                .then_some(id.clone())
                .ok_or_else(|| format!("{key}: {id:?} is not a device ID of 64 characters"))
        })
        .collect()
}

/// `$HOME/.local/share/waft-holder`, or `waft-holder` here without a home.
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("HOME").map_or_else(
        || PathBuf::from("waft-holder"),
        |home| PathBuf::from(home).join(".local/share/waft-holder"),
    )
}

impl Config {
    /// Reads `text` (the config file, empty when there is none), with `env`
    /// looking up environment variables.
    pub fn load(
        text: &str,
        env: impl Fn(&str) -> Option<String>,
        default_data: &Path,
    ) -> Result<Self, String> {
        let file: File = toml::from_str(text).map_err(|e| format!("config file: {e}"))?;
        let env = |key: &str| env(key).filter(|v| !v.trim().is_empty());
        let number = |key: &str| {
            env(key)
                .map(|v| {
                    v.trim()
                        .parse()
                        .map_err(|_| format!("{key} must be a whole number, not {v:?}"))
                })
                .transpose()
        };
        let boolean = |key: &str, value: Option<bool>| {
            env(key)
                .map(|v| {
                    v.trim()
                        .parse()
                        .map_err(|_| format!("{key} must be true or false, not {v:?}"))
                })
                .unwrap_or_else(|| Ok(value.unwrap_or(false)))
        };
        let minutes = number("WAFT_HOLDER_INVITE_MINUTES")?
            .or(file.invite_minutes.map(u64::from))
            .unwrap_or(10);
        let invite_minutes = u32::try_from(minutes)
            .ok()
            .filter(|v| *v > 0)
            .ok_or("invite_minutes must be between 1 and 4294967295")?;
        // At least 1: a limit is never switched off by a 0.
        let limit = |name: &str, file: Option<u64>, unit: u64, default: u64| {
            let key = format!("WAFT_HOLDER_{}", name.to_uppercase());
            let value: Option<u64> = number(&key)?.or(file);
            match value {
                Some(0) => Err(format!("{name} must be at least 1")),
                Some(v) => Ok(v.saturating_mul(unit)),
                None => Ok(default),
            }
        };
        let count = |name: &str, file: Option<u64>, default: u32| {
            limit(name, file, 1, default.into()).map(|v| u32::try_from(v).unwrap_or(u32::MAX))
        };
        let ids = |name: &str, file: Option<Vec<String>>| {
            let env = env(&format!("WAFT_HOLDER_{}", name.to_uppercase()));
            let ids = env.map(|v| v.split(',').map(str::to_owned).collect());
            device_ids(name, ids.or(file).unwrap_or_default())
        };
        let open = env("WAFT_HOLDER_VOLUNTEER_HOURS").or(file.volunteer_hours);
        let usual = Volunteer::default();
        let volunteer = Volunteer {
            on: boolean("WAFT_HOLDER_VOLUNTEER", file.volunteer)?,
            paused: boolean("WAFT_HOLDER_VOLUNTEER_PAUSE", file.volunteer_pause)?,
            dir: env("WAFT_HOLDER_VOLUNTEER_DIR")
                .map(PathBuf::from)
                .or(file.volunteer_dir),
            limit_bytes: limit(
                "volunteer_limit_gb",
                file.volunteer_limit_gb,
                GB,
                usual.limit_bytes,
            )?,
            max_send_bytes: limit(
                "volunteer_max_send_mb",
                file.volunteer_max_send_mb,
                MB,
                usual.max_send_bytes,
            )?,
            sender_bytes: limit(
                "volunteer_sender_limit_mb",
                file.volunteer_sender_limit_mb,
                MB,
                usual.sender_bytes,
            )?,
            max_sends: count(
                "volunteer_max_sends",
                file.volunteer_max_sends,
                usual.max_sends,
            )?,
            keep_hours: count(
                "volunteer_keep_hours",
                file.volunteer_keep_hours,
                usual.keep_hours,
            )?,
            day_bytes: limit(
                "volunteer_day_gb",
                file.volunteer_day_gb,
                GB,
                usual.day_bytes,
            )?,
            month_bytes: limit(
                "volunteer_month_gb",
                file.volunteer_month_gb,
                GB,
                usual.month_bytes,
            )?,
            cap_pauses_deliveries: boolean(
                "WAFT_HOLDER_VOLUNTEER_CAP_PAUSES_DELIVERIES",
                file.volunteer_cap_pauses_deliveries,
            )?,
            upload_rate: limit(
                "volunteer_upload_mb_per_second",
                file.volunteer_upload_mb_per_second,
                MB,
                usual.upload_rate,
            )?,
            download_rate: limit(
                "volunteer_download_mb_per_second",
                file.volunteer_download_mb_per_second,
                MB,
                usual.download_rate,
            )?,
            senders_per_day: count(
                "volunteer_senders_per_day",
                file.volunteer_senders_per_day,
                usual.senders_per_day,
            )?,
            sender_sends_per_day: count(
                "volunteer_sends_per_sender",
                file.volunteer_sends_per_sender,
                usual.sender_sends_per_day,
            )?,
            sender_bytes_per_day: limit(
                "volunteer_sender_day_mb",
                file.volunteer_sender_day_mb,
                MB,
                usual.sender_bytes_per_day,
            )?,
            transfers: count(
                "volunteer_transfers",
                file.volunteer_transfers,
                usual.transfers,
            )?,
            hours: open
                .map(|v| {
                    hours(&v).ok_or_else(|| {
                        format!("volunteer_hours must be two hours such as 22-6, not {v:?}")
                    })
                })
                .transpose()?,
            allowed: ids("volunteer_allow", file.volunteer_allow)?,
            refused: ids("volunteer_refuse", file.volunteer_refuse)?,
        };
        let open_to = match env("WAFT_HOLDER_RELAY_FOR").or(file.relay_for).as_deref() {
            None | Some("my-devices") => RelayFor::MyDevices,
            Some("contacts") => RelayFor::Contacts,
            Some(other) => {
                return Err(format!(
                    "relay_for must be \"my-devices\" or \"contacts\", not {other:?}"
                ));
            }
        };
        let path = |key: &str, file: Option<PathBuf>| env(key).map(PathBuf::from).or(file);
        let cert = match (
            path("WAFT_HOLDER_RELAY_CERT", file.relay_cert),
            path("WAFT_HOLDER_RELAY_KEY", file.relay_key),
        ) {
            (Some(cert), Some(key)) => Some((cert, key)),
            (None, None) => None,
            _ => return Err("relay_cert and relay_key go together: set both or neither".into()),
        };
        let month_bytes = limit(
            "relay_month_gb",
            file.relay_month_gb,
            GB,
            DEFAULT_RELAY_MONTH_GB * GB,
        )?;
        let relay = env("WAFT_HOLDER_RELAY_DOMAIN")
            .or(file.relay_domain)
            .map(|domain| RelayConfig {
                domain,
                open_to,
                cert,
                month_bytes,
            });
        if let Some(relay) = &relay {
            relay.url().map_err(|e| format!("relay_domain: {e}"))?;
        }
        let level = env("WAFT_HOLDER_LOG")
            .or(file.log_level)
            .unwrap_or_else(|| "info".into());
        Ok(Self {
            data_dir: env("WAFT_HOLDER_DATA_DIR")
                .map(PathBuf::from)
                .or(file.data_dir)
                .unwrap_or_else(|| default_data.to_path_buf()),
            held_dir: env("WAFT_HOLDER_HELD_DIR")
                .map(PathBuf::from)
                .or(file.held_dir),
            hold_limit_gb: number("WAFT_HOLDER_HOLD_LIMIT_GB")?.or(file.hold_limit_gb),
            hold_keep_days: number("WAFT_HOLDER_HOLD_KEEP_DAYS")?
                .map(|d: u64| u32::try_from(d).unwrap_or(u32::MAX))
                .or(file.hold_keep_days),
            device_name: env("WAFT_HOLDER_DEVICE_NAME")
                .or(file.device_name)
                .unwrap_or_else(|| DEFAULT_NAME.into()),
            log_level: level.trim().parse().map_err(|_| {
                format!("log level must be error, warn, info, debug or trace, not {level:?}")
            })?,
            hold_right_away: boolean("WAFT_HOLDER_HOLD_RIGHT_AWAY", file.hold_right_away)?,
            allow_contacts: boolean("WAFT_HOLDER_ALLOW_CONTACTS", file.allow_contacts)?,
            invite_reusable: boolean("WAFT_HOLDER_INVITE_REUSABLE", file.invite_reusable)?,
            invite_minutes,
            volunteer,
            relay,
        })
    }
}

/// The file `init` writes: every setting at its default, commented out.
pub fn template(default_data: &Path) -> String {
    let usual = Volunteer::default();
    format!(
        r#"# waft-holder settings. Each line shows the default: remove the # to change it.
# An environment variable, named above each setting, beats this file.

# Where the device key, contacts and holder state live.
# WAFT_HOLDER_DATA_DIR
# data_dir = {data:?}

# Where held sends are stored. Unset keeps them in the data folder.
# WAFT_HOLDER_HELD_DIR
# held_dir = "/srv/waft-held"

# How much space holding may use, in GB: at least 1, at most the free disk space.
# WAFT_HOLDER_HOLD_LIMIT_GB
# hold_limit_gb = {DEFAULT_LIMIT_GB}

# How many days a held send is kept before it expires and is deleted: 1 to 30.
# WAFT_HOLDER_HOLD_KEEP_DAYS
# hold_keep_days = {DEFAULT_KEEP_DAYS}

# The name your devices show for this holder.
# WAFT_HOLDER_DEVICE_NAME
# device_name = "{DEFAULT_NAME}"

# How much to log: error, warn, info, debug or trace.
# WAFT_HOLDER_LOG
# log_level = "info"

# Take sends at once, rather than after the sender gives a phone it woke a
# while to answer.
# WAFT_HOLDER_HOLD_RIGHT_AWAY
# hold_right_away = false

# Allow "waft-holder invite" and hold for Person contacts.
# WAFT_HOLDER_ALLOW_CONTACTS
# allow_contacts = false

# Friend links only. Anyone with a reusable link can pair until it expires.
# WAFT_HOLDER_INVITE_REUSABLE
# invite_reusable = false
# WAFT_HOLDER_INVITE_MINUTES
# invite_minutes = 10

# Volunteer mode: also hold sends for strangers, so theirs get through too. You
# can't read what they leave here. Strangers never use the room above, and
# nothing of yours is dropped for them. Read docs/headless-holder.md first.
# WAFT_HOLDER_VOLUNTEER
# volunteer = false

# Take nothing new from strangers, but deliver what is held.
# WAFT_HOLDER_VOLUNTEER_PAUSE
# volunteer_pause = false

# Where strangers' sends are stored. Unset keeps them with the others.
# WAFT_HOLDER_VOLUNTEER_DIR
# volunteer_dir = "/srv/waft-strangers"

# Space for all strangers together, the largest single send, the space one
# sender may take, and how many sends are held at once.
# WAFT_HOLDER_VOLUNTEER_LIMIT_GB
# volunteer_limit_gb = {limit}
# WAFT_HOLDER_VOLUNTEER_MAX_SEND_MB
# volunteer_max_send_mb = {max_send}
# WAFT_HOLDER_VOLUNTEER_SENDER_LIMIT_MB
# volunteer_sender_limit_mb = {sender}
# WAFT_HOLDER_VOLUNTEER_MAX_SENDS
# volunteer_max_sends = {max_sends}

# How many hours a stranger's send is kept: at most 720.
# WAFT_HOLDER_VOLUNTEER_KEEP_HOURS
# volunteer_keep_hours = {keep}

# Data for strangers, in and out together, for each day and month in UTC. At
# the cap it takes no new sends, but deliveries go on and can pass it. Set the
# last one to true to hold them back too, such as when your data costs money.
# WAFT_HOLDER_VOLUNTEER_DAY_GB
# volunteer_day_gb = {day}
# WAFT_HOLDER_VOLUNTEER_MONTH_GB
# volunteer_month_gb = {month}
# WAFT_HOLDER_VOLUNTEER_CAP_PAUSES_DELIVERIES
# volunteer_cap_pauses_deliveries = false

# Speed for all strangers together, in MB (not Mbit) a second.
# WAFT_HOLDER_VOLUNTEER_UPLOAD_MB_PER_SECOND
# volunteer_upload_mb_per_second = {upload}
# WAFT_HOLDER_VOLUNTEER_DOWNLOAD_MB_PER_SECOND
# volunteer_download_mb_per_second = {download}

# Different senders a day, the sends and data of each one a day, and transfers
# at the same time. A new identity costs a sender nothing, so the limits for one
# sender only slow a determined one: the space and data above protect you.
# WAFT_HOLDER_VOLUNTEER_SENDERS_PER_DAY
# volunteer_senders_per_day = {senders}
# WAFT_HOLDER_VOLUNTEER_SENDS_PER_SENDER
# volunteer_sends_per_sender = {sends}
# WAFT_HOLDER_VOLUNTEER_SENDER_DAY_MB
# volunteer_sender_day_mb = {sender_day}
# WAFT_HOLDER_VOLUNTEER_TRANSFERS
# volunteer_transfers = {transfers}

# The hours, in UTC, it takes strangers' sends: from the first up to the second.
# "22-6" goes past midnight. Unset: all day.
# WAFT_HOLDER_VOLUNTEER_HOURS
# volunteer_hours = "22-6"

# Device IDs free of the hours and the limits for people, and device IDs it
# never holds from or for. In a variable, put commas between them.
# WAFT_HOLDER_VOLUNTEER_ALLOW
# volunteer_allow = []
# WAFT_HOLDER_VOLUNTEER_REFUSE
# volunteer_refuse = []

# Run a relay for your devices, for when Waft's usual ones can't be reached: the
# name that leads to this machine. Unset: no relay. Read docs/holder-relay.md first.
# WAFT_HOLDER_RELAY_DOMAIN
# relay_domain = "relay.example.org"

# Who may use the relay: "my-devices", or "contacts" for those and your contacts.
# WAFT_HOLDER_RELAY_FOR
# relay_for = "my-devices"

# Data for the relay in a month (UTC), in and out together. Then it closes until
# the next month. What strangers send before they are refused counts too.
# WAFT_HOLDER_RELAY_MONTH_GB
# relay_month_gb = {DEFAULT_RELAY_MONTH_GB}

# Your own certificate chain and its key (PEM). Unset gets one from Let's Encrypt.
# WAFT_HOLDER_RELAY_CERT
# relay_cert = "/etc/ssl/relay.pem"
# WAFT_HOLDER_RELAY_KEY
# relay_key = "/etc/ssl/relay.key"
"#,
        data = default_data.display().to_string(),
        limit = usual.limit_bytes / GB,
        max_send = usual.max_send_bytes / MB,
        sender = usual.sender_bytes / MB,
        max_sends = usual.max_sends,
        keep = usual.keep_hours,
        day = usual.day_bytes / GB,
        month = usual.month_bytes / GB,
        upload = usual.upload_rate / MB,
        download = usual.download_rate / MB,
        senders = usual.senders_per_day,
        sends = usual.sender_sends_per_day,
        sender_day = usual.sender_bytes_per_day / MB,
        transfers = usual.transfers,
    )
}

/// Writes the template to `path` unless a config is there already; true if written.
pub fn write_if_missing(path: &Path, default_data: &Path) -> Result<bool, String> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, template(default_data)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const FILE: &str = r#"
data_dir = "/file/data"
held_dir = "/file/held"
hold_limit_gb = 20
hold_keep_days = 3
device_name = "File name"
log_level = "warn"
hold_right_away = true
allow_contacts = true
invite_reusable = true
invite_minutes = 45
relay_domain = "file.example.org"
relay_for = "contacts"
relay_month_gb = 5
relay_cert = "/file/cert"
relay_key = "/file/key"
"#;

    fn load(text: &str, env: &[(&str, &str)]) -> Result<Config, String> {
        let env: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        Config::load(text, |k| env.get(k).cloned(), Path::new("/default"))
    }

    #[test]
    fn the_template_is_every_default() {
        let config = load(&template(Path::new("/default")), &[]).unwrap();
        assert_eq!(
            config,
            Config {
                data_dir: "/default".into(),
                held_dir: None,
                hold_limit_gb: None,
                hold_keep_days: None,
                device_name: DEFAULT_NAME.into(),
                log_level: log::LevelFilter::Info,
                hold_right_away: false,
                allow_contacts: false,
                invite_reusable: false,
                invite_minutes: 10,
                volunteer: Volunteer::default(),
                relay: None,
            }
        );
        let core = waft_core::Settings::default();
        assert_eq!(core.hold_limit_bytes, DEFAULT_LIMIT_GB << 30);
        assert_eq!(core.hold_keep_days, DEFAULT_KEEP_DAYS);
        // Uncommented, each default line still parses.
        let uncommented = template(Path::new("/default")).replace("# data_dir", "data_dir");
        assert!(load(&uncommented, &[]).is_ok());
    }

    #[test]
    fn the_file_sets_each_setting() {
        let config = load(FILE, &[]).unwrap();
        assert_eq!(config.data_dir, PathBuf::from("/file/data"));
        assert_eq!(config.held_dir, Some("/file/held".into()));
        assert_eq!(config.hold_limit_gb, Some(20));
        assert_eq!(config.hold_keep_days, Some(3));
        assert_eq!(config.device_name, "File name");
        assert_eq!(config.log_level, log::LevelFilter::Warn);
        assert!(config.hold_right_away);
        assert!(config.allow_contacts && config.invite_reusable);
        assert_eq!(config.invite_minutes, 45);
        assert_eq!(
            config.relay,
            Some(RelayConfig {
                domain: "file.example.org".into(),
                open_to: RelayFor::Contacts,
                cert: Some(("/file/cert".into(), "/file/key".into())),
                month_bytes: 5 * GB,
            })
        );
    }

    #[test]
    fn a_relay_is_for_my_devices_unless_opened() {
        let domain = "relay_domain = \"relay.example.org\"";
        let usual = RelayConfig {
            domain: "relay.example.org".into(),
            open_to: RelayFor::MyDevices,
            cert: None,
            month_bytes: 100 * GB,
        };
        assert_eq!(load(domain, &[]).unwrap().relay, Some(usual.clone()));
        // The template shows the same defaults.
        let shown: String = (template(Path::new("/default")).lines())
            .filter_map(|l| l.strip_prefix("# "))
            .filter(|l| l.starts_with("relay_for =") || l.starts_with("relay_month_gb ="))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(shown.lines().count(), 2);
        let shown = load(&format!("{shown}{domain}"), &[]).unwrap();
        assert_eq!(shown.relay, Some(usual));
        for bad in [
            "relay_for = \"everyone\"",
            "relay_month_gb = 0",
            "relay_domain = \"https://relay.example.org\"",
            "relay_cert = \"/only/cert\"",
        ] {
            assert!(load(bad, &[]).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_env_var_beats_the_file_for_each_setting() {
        let env = [
            ("WAFT_HOLDER_DATA_DIR", "/env/data"),
            ("WAFT_HOLDER_HELD_DIR", "/env/held"),
            ("WAFT_HOLDER_HOLD_LIMIT_GB", "40"),
            ("WAFT_HOLDER_HOLD_KEEP_DAYS", "14"),
            ("WAFT_HOLDER_DEVICE_NAME", "Env name"),
            ("WAFT_HOLDER_LOG", "debug"),
            ("WAFT_HOLDER_HOLD_RIGHT_AWAY", "false"),
            ("WAFT_HOLDER_ALLOW_CONTACTS", "false"),
            ("WAFT_HOLDER_INVITE_REUSABLE", "false"),
            ("WAFT_HOLDER_INVITE_MINUTES", "10"),
            ("WAFT_HOLDER_RELAY_DOMAIN", "env.example.org"),
            ("WAFT_HOLDER_RELAY_FOR", "my-devices"),
            ("WAFT_HOLDER_RELAY_MONTH_GB", "6"),
            ("WAFT_HOLDER_RELAY_CERT", "/env/cert"),
            ("WAFT_HOLDER_RELAY_KEY", "/env/key"),
        ];
        let config = load(FILE, &env).unwrap();
        assert_eq!(
            config,
            Config {
                data_dir: "/env/data".into(),
                held_dir: Some("/env/held".into()),
                hold_limit_gb: Some(40),
                hold_keep_days: Some(14),
                device_name: "Env name".into(),
                log_level: log::LevelFilter::Debug,
                hold_right_away: false,
                allow_contacts: false,
                invite_reusable: false,
                invite_minutes: 10,
                volunteer: Volunteer::default(),
                relay: Some(RelayConfig {
                    domain: "env.example.org".into(),
                    open_to: RelayFor::MyDevices,
                    cert: Some(("/env/cert".into(), "/env/key".into())),
                    month_bytes: 6 * GB,
                }),
            }
        );
        // The template names every one of them.
        let text = template(Path::new("/default"));
        for (key, _) in env {
            assert!(text.contains(key), "{key}");
        }
        // An empty variable is unset, as `docker run -e X=` leaves it.
        assert_eq!(
            load(FILE, &[("WAFT_HOLDER_DEVICE_NAME", " ")])
                .unwrap()
                .device_name,
            "File name"
        );
    }

    #[test]
    fn each_volunteer_setting_comes_from_the_file_or_the_env() {
        let id = |c: char| c.to_string().repeat(64);
        let file = format!(
            r#"
volunteer = true
volunteer_pause = true
volunteer_dir = "/strangers"
volunteer_limit_gb = 2
volunteer_max_send_mb = 3
volunteer_sender_limit_mb = 4
volunteer_max_sends = 5
volunteer_keep_hours = 6
volunteer_day_gb = 7
volunteer_month_gb = 8
volunteer_cap_pauses_deliveries = true
volunteer_upload_mb_per_second = 9
volunteer_download_mb_per_second = 10
volunteer_senders_per_day = 11
volunteer_sends_per_sender = 12
volunteer_sender_day_mb = 13
volunteer_transfers = 14
volunteer_hours = "22-6"
volunteer_allow = ["{}"]
volunteer_refuse = ["{}"]
"#,
            id('a'),
            id('b')
        );
        let set = Volunteer {
            on: true,
            paused: true,
            dir: Some("/strangers".into()),
            limit_bytes: 2 * GB,
            max_send_bytes: 3 * MB,
            sender_bytes: 4 * MB,
            max_sends: 5,
            keep_hours: 6,
            day_bytes: 7 * GB,
            month_bytes: 8 * GB,
            cap_pauses_deliveries: true,
            upload_rate: 9 * MB,
            download_rate: 10 * MB,
            senders_per_day: 11,
            sender_sends_per_day: 12,
            sender_bytes_per_day: 13 * MB,
            transfers: 14,
            hours: Some((22, 6)),
            allowed: vec![id('a')],
            refused: vec![id('b')],
        };
        assert_eq!(load(&file, &[]).unwrap().volunteer, set);

        // The same through the environment, over a file that says otherwise.
        let env: Vec<(String, String)> = (file.lines().filter_map(|l| l.split_once(" = ")))
            .map(|(key, value)| {
                let key = format!("WAFT_HOLDER_{}", key.to_uppercase());
                (key, value.replace(['"', '[', ']'], ""))
            })
            .collect();
        assert_eq!(env.len(), 20);
        let borrowed: Vec<_> = (env.iter())
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let other = "volunteer = false\nvolunteer_limit_gb = 99\nvolunteer_hours = \"1-2\"";
        assert_eq!(load(other, &borrowed).unwrap().volunteer, set);
        let text = template(Path::new("/default"));
        for (key, _) in &env {
            assert!(text.contains(&format!("# {key}\n")), "{key}");
        }
        // Each default the template shows is the one in force.
        let shown: String = (text.lines())
            .filter(|l| !l.contains("_dir =") && !l.contains("volunteer_hours"))
            .filter_map(|l| {
                l.strip_prefix("# volunteer")
                    .map(|l| format!("volunteer{l}\n"))
            })
            .filter(|l| l.contains(" = "))
            .collect();
        assert_eq!(shown.lines().count(), 18);
        assert_eq!(load(&shown, &[]).unwrap().volunteer, Volunteer::default());

        for bad in [
            "volunteer_limit_gb = 0",
            "volunteer_hours = \"6-6\"",
            "volunteer_hours = \"24-3\"",
            "volunteer_hours = \"late\"",
            "volunteer_refuse = [\"abc\"]",
        ] {
            assert!(load(bad, &[]).is_err(), "{bad}");
        }
    }

    #[test]
    fn bad_values_and_unknown_keys_are_refused() {
        assert!(load(FILE, &[("WAFT_HOLDER_HOLD_LIMIT_GB", "lots")]).is_err());
        assert!(load(FILE, &[("WAFT_HOLDER_LOG", "loud")]).is_err());
        assert!(load("invite_minutes = 0", &[]).is_err());
        assert!(load(FILE, &[("WAFT_HOLDER_ALLOW_CONTACTS", "yes")]).is_err());
        assert!(load(FILE, &[("WAFT_HOLDER_HOLD_RIGHT_AWAY", "yes")]).is_err());
        assert!(
            load("hold_limit = 5", &[]).is_err(),
            "a typo is not ignored"
        );
    }

    #[test]
    fn init_keeps_an_existing_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/waft-holder.toml");
        assert!(write_if_missing(&path, Path::new("/default")).unwrap());
        std::fs::write(&path, "device_name = \"Mine\"").unwrap();
        assert!(!write_if_missing(&path, Path::new("/default")).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "device_name = \"Mine\""
        );
    }
}
