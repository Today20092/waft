//! Desktop and Android adapters for the core's [`Platform`] seam.

use std::path::PathBuf;

use waft_core::{CoreError, Notification, Platform};

pub struct AppPlatform {
    secrets_dir: PathBuf,
}

impl AppPlatform {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            secrets_dir: data_dir.join("secrets"),
        }
    }

    fn secret_path(&self, name: &str) -> PathBuf {
        self.secrets_dir.join(format!("{name}.key"))
    }
}

fn platform_error(err: std::io::Error) -> CoreError {
    CoreError::Platform {
        reason: err.to_string(),
    }
}

impl Platform for AppPlatform {
    fn default_device_name(&self) -> String {
        // TODO(waft): the user-facing device name (Windows: GetComputerNameEx,
        // Android: Settings.Global DEVICE_NAME through a plugin).
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| {
                if cfg!(target_os = "android") {
                    "Android phone".into()
                } else {
                    "My computer".into()
                }
            })
    }

    // shortcut: the device key is a plain file in the app's data folder; move it to
    // the OS keychain (Windows Credential Manager, Android Keystore) before release.
    fn load_secret(&self, name: &str) -> waft_core::Result<Option<Vec<u8>>> {
        match std::fs::read(self.secret_path(name)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(platform_error(err)),
        }
    }

    fn store_secret(&self, name: &str, secret: &[u8]) -> waft_core::Result<()> {
        std::fs::create_dir_all(&self.secrets_dir).map_err(platform_error)?;
        std::fs::write(self.secret_path(name), secret).map_err(platform_error)
    }

    fn notify(&self, _notification: Notification) {
        // TODO(waft): tauri-plugin-notification.
    }

    fn keep_alive(&self, _active: bool) {
        // TODO(waft): Android foreground service while a transfer runs.
    }
}
