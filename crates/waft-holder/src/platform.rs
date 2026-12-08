//! The holder's `Platform`: no screen, a data folder, and the device key in a
//! file only the holder's user can read.

use std::io::Write;
use std::path::PathBuf;

use waft_core::{CoreError, Notification, Platform, Result};

fn failed(reason: impl ToString) -> CoreError {
    CoreError::Platform {
        reason: reason.to_string(),
    }
}

pub struct HolderPlatform {
    pub name: String,
    pub data_dir: PathBuf,
    /// Where held sends are, for the free space that caps the holding limit.
    pub held_dir: PathBuf,
}

impl HolderPlatform {
    fn secret_path(&self, name: &str) -> Result<PathBuf> {
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(failed(format!("bad secret name {name:?}")));
        }
        Ok(self.data_dir.join(format!("{name}.secret")))
    }
}

impl Platform for HolderPlatform {
    fn default_device_name(&self) -> String {
        self.name.clone()
    }

    fn headless(&self) -> bool {
        true
    }

    fn load_secret(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match std::fs::read(self.secret_path(name)?) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(failed(e)),
        }
    }

    fn store_secret(&self, name: &str, secret: &[u8]) -> Result<()> {
        let path = self.secret_path(name)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let write = || -> std::io::Result<()> {
            let mut file = options.open(&path)?;
            // `mode` applies only to a new file.
            #[cfg(unix)]
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            file.write_all(secret)?;
            file.sync_all()
        };
        write().map_err(|e| failed(format!("{}: {e}", path.display())))
    }

    fn notify(&self, notification: Notification) {
        log::info!("{notification:?}");
    }

    fn keep_alive(&self, _active: bool) {}

    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.data_dir.clone())
    }

    fn free_space(&self) -> Option<u64> {
        fs4::available_space(&self.held_dir).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_key_stays_in_a_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let platform = HolderPlatform {
            name: "H".into(),
            data_dir: dir.path().into(),
            held_dir: dir.path().into(),
        };
        assert_eq!(platform.load_secret("device-key").unwrap(), None);
        platform.store_secret("device-key", b"key").unwrap();
        assert_eq!(
            platform.load_secret("device-key").unwrap(),
            Some(b"key".to_vec())
        );
        assert!(platform.store_secret("../escape", b"x").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.path().join("device-key.secret");
            let mode = std::fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
