//! The holder's settings: a TOML file `waft-holder init` writes with every
//! setting commented out at its default, each one overridden by its
//! environment variable (an env var beats the file).

use std::path::{Path, PathBuf};

use serde::Deserialize;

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
            hold_right_away: env("WAFT_HOLDER_HOLD_RIGHT_AWAY")
                .map(|v| {
                    v.trim().parse().map_err(|_| {
                        format!("WAFT_HOLDER_HOLD_RIGHT_AWAY must be true or false, not {v:?}")
                    })
                })
                .transpose()?
                .or(file.hold_right_away)
                .unwrap_or(false),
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
