//! The holder's `Platform`: no screen, a data folder, and the device key in a
//! file only the holder's user can read.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use waft_core::{CoreError, Notification, Platform, Result};

const WAKE_URL: &str = "https://api.usewaft.app/push/wake";

fn failed(reason: impl ToString) -> CoreError {
    CoreError::Platform {
        reason: reason.to_string(),
    }
}

/// Built on webpki roots and ring, as the desktop shell's client is.
fn client() -> std::result::Result<reqwest::Client, Box<dyn std::error::Error>> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .timeout(Duration::from_secs(30))
        .build()?)
}

/// Asks the API at `url` to wake the device behind `push_id`; failures are logged.
async fn post_wake(client: &reqwest::Client, url: &str, push_id: String) {
    let body = serde_json::json!({ "id": push_id });
    match client.post(url).json(&body).send().await {
        Ok(response) if response.status().is_success() => {}
        // 429 (woken in the last minute) and 404 (push turned off) are expected.
        Ok(response) => log::info!("push wake: {}", response.status()),
        Err(err) => log::warn!("push wake not sent: {err}"),
    }
}

pub struct HolderPlatform {
    pub invite: waft_core::HeadlessInvite,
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

    fn headless_invite(&self) -> waft_core::HeadlessInvite {
        self.invite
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
        // Written beside it and renamed over it, so a crash never leaves a
        // cut-off key that stops every later start.
        let tmp = path.with_extension("secret.tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let write = || -> std::io::Result<()> {
            let mut file = options.open(&tmp)?;
            // `mode` applies only to a new file.
            #[cfg(unix)]
            std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
            file.write_all(secret)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, &path)?;
            // The rename itself survives power loss once the folder is synced.
            #[cfg(unix)]
            std::fs::File::open(&self.data_dir)?.sync_all()?;
            Ok(())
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

    fn can_wake(&self) -> bool {
        true
    }

    fn wake(&self, push_id: String) {
        static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
        let Some(client) = CLIENT.get_or_init(|| client().ok()) else {
            log::warn!("push wake not sent: no HTTP client");
            return;
        };
        tokio::spawn(post_wake(client, WAKE_URL, push_id));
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
            invite: waft_core::HeadlessInvite::Closed,
            data_dir: dir.path().into(),
            held_dir: dir.path().into(),
        };
        assert_eq!(platform.load_secret("device-key").unwrap(), None);
        // A crash mid-write left a cut-off temporary file behind.
        std::fs::write(dir.path().join("device-key.secret.tmp"), b"").unwrap();
        platform.store_secret("device-key", b"key").unwrap();
        assert_eq!(
            platform.load_secret("device-key").unwrap(),
            Some(b"key".to_vec())
        );
        assert!(!dir.path().join("device-key.secret.tmp").exists());
        platform.store_secret("device-key", b"new key").unwrap();
        assert_eq!(
            platform.load_secret("device-key").unwrap(),
            Some(b"new key".to_vec())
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

    #[tokio::test]
    async fn a_wake_posts_the_push_id() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/push/wake", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            while !String::from_utf8_lossy(&request).contains(r#""id":"push-1""#) {
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0, "closed early");
                request.extend_from_slice(&buf[..n]);
            }
            socket
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8(request).unwrap()
        });
        post_wake(&client().unwrap(), &url, "push-1".into()).await;
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /push/wake "), "{request}");
    }
}
