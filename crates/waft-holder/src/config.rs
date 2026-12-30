//! The holder's settings: a TOML file `waft-holder init` writes with every
//! setting commented out at its default, each one overridden by its
//! environment variable (an env var beats the file).

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::relay::{self, RelayFor, RelaySettings};

/// Where the config file is when neither `--config` nor this says otherwise.
pub const CONFIG_ENV: &str = "WAFT_HOLDER_CONFIG";
pub const DEFAULT_NAME: &str = "Waft holder";
/// The core's own defaults, repeated for the template; a test keeps them equal.
pub const DEFAULT_LIMIT_GB: u64 = 10;
pub const DEFAULT_KEEP_DAYS: u32 = 7;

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
    relay_domain: Option<String>,
    relay_for: Option<String>,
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
    /// `None` runs no relay.
    pub relay: Option<RelaySettings>,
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
        let open_to = match env("WAFT_HOLDER_RELAY_FOR").or(file.relay_for).as_deref() {
            None | Some("my-devices") => RelayFor::MyDevices,
            Some("contacts") => RelayFor::Contacts,
            Some(other) => {
                return Err(format!(
                    "relay_for must be \"my-devices\" or \"contacts\", not {other:?}"
                ));
            }
        };
        let path = |key: &str, value: Option<PathBuf>| env(key).map(PathBuf::from).or(value);
        let cert = match (
            path("WAFT_HOLDER_RELAY_CERT", file.relay_cert),
            path("WAFT_HOLDER_RELAY_KEY", file.relay_key),
        ) {
            (Some(cert), Some(key)) => Some((cert, key)),
            (None, None) => None,
            _ => return Err("relay_cert and relay_key go together: set both or neither".into()),
        };
        let relay = env("WAFT_HOLDER_RELAY_DOMAIN")
            .or(file.relay_domain)
            .map(|domain| {
                relay::url(&domain).map(|_| RelaySettings {
                    domain,
                    open_to,
                    cert,
                })
            })
            .transpose()?;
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
            relay,
        })
    }
}

/// The file `init` writes: every setting at its default, commented out.
pub fn template(default_data: &Path) -> String {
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

# Run a relay, for when Waft's usual ones can't be reached: the name that points
# to this machine. Off until set. Read docs/holder-relay.md first.
# WAFT_HOLDER_RELAY_DOMAIN
# relay_domain = "relay.example.org"

# Who may use the relay: "my-devices", or "contacts" for them and your contacts.
# WAFT_HOLDER_RELAY_FOR
# relay_for = "my-devices"

# Your own certificate chain and key (PEM). Unset gets one from Let's Encrypt.
# WAFT_HOLDER_RELAY_CERT
# relay_cert = "/etc/ssl/relay.pem"
# WAFT_HOLDER_RELAY_KEY
# relay_key = "/etc/ssl/relay.key"
"#,
        data = default_data.display().to_string(),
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
            Some(RelaySettings {
                domain: "file.example.org".into(),
                open_to: RelayFor::Contacts,
                cert: Some(("/file/cert".into(), "/file/key".into())),
            })
        );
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
                relay: Some(RelaySettings {
                    domain: "env.example.org".into(),
                    open_to: RelayFor::MyDevices,
                    cert: Some(("/env/cert".into(), "/env/key".into())),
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
        assert!(load("relay_for = \"everyone\"", &[]).is_err());
        assert!(load("relay_domain = \"https://relay.example.org\"", &[]).is_err());
        assert!(load("relay_cert = \"/only/cert\"", &[]).is_err());
    }

    #[test]
    fn a_relay_is_for_my_devices_unless_opened() {
        let config = load("relay_domain = \"relay.example.org\"", &[]).unwrap();
        assert_eq!(
            config.relay,
            Some(RelaySettings {
                domain: "relay.example.org".into(),
                open_to: RelayFor::MyDevices,
                cert: None,
            })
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
