//! The device's secrets: in the OS keychain where it works, else in files in
//! the app data folder, and moved between the two once.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use keyring_core::{CredentialStore, Entry, Error as KeyringError};
use waft_core::{CoreError, DEVICE_KEY};

/// The keychain service every Waft secret is filed under.
const KEYCHAIN_SERVICE: &str = "app.usewaft";

/// Which OS's keychain rules apply (see [`SecretStore::load`]).
#[derive(Clone, Copy, PartialEq)]
enum Rules {
    /// The keychain prompts on every update: keep keys in files.
    MacOs,
    /// The Secret Service may be locked or refuse writes: fall back to files.
    Linux,
    /// The Keystore can fail for a moment, or lose its key for good.
    Android,
    Other,
}

impl Rules {
    const HOST: Self = if cfg!(target_os = "macos") {
        Self::MacOs
    } else if cfg!(target_os = "linux") {
        Self::Linux
    } else if cfg!(target_os = "android") {
        Self::Android
    } else {
        Self::Other
    };
}

pub struct SecretStore {
    /// Where secrets lived before the keychain. Read once to migrate, the
    /// fallback store on a Linux desktop with no Secret Service running, and
    /// the store on macOS (see `load`).
    legacy_dir: PathBuf,
    keychain: Option<Arc<CredentialStore>>,
    rules: Rules,
    /// Why Android's Keystore didn't open, if it didn't.
    broken: Option<BrokenKeystore>,
}

/// A Keystore that didn't open. Its file can still say which secrets it holds, so
/// a failure isn't taken for a first run (#906).
struct BrokenKeystore {
    why: String,
    /// Its key or its file is gone for good, and with it this device's key.
    gone: bool,
    holds: fn(&str) -> bool,
}

impl BrokenKeystore {
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    fn new(err: &KeyringError, holds: fn(&str) -> bool) -> Self {
        Self {
            why: err.to_string(),
            // The file is there without its key, or the key without its file, so this
            // is no first run. A call that failed is another error.
            gone: matches!(err, KeyringError::BadStoreFormat(_)),
            holds,
        }
    }
}

impl SecretStore {
    /// `separate` keeps secrets in `data_dir` instead of the keychain, so a
    /// second dev instance (`WAFT_DATA_DIR`) gets its own device key.
    pub fn new(data_dir: &Path, separate: bool) -> Self {
        let opened = if separate {
            Ok(None)
        } else {
            os_keychain().map(Some)
        };
        #[cfg(target_os = "android")]
        let broken = opened
            .as_ref()
            .err()
            .map(|err| BrokenKeystore::new(err, keystore_holds));
        #[cfg(not(target_os = "android"))]
        let broken = None;
        Self {
            broken,
            ..Self::with(data_dir, opened.unwrap_or_default(), Rules::HOST)
        }
    }

    fn with(data_dir: &Path, keychain: Option<Arc<CredentialStore>>, rules: Rules) -> Self {
        Self {
            legacy_dir: data_dir.join("secrets"),
            keychain,
            rules,
            broken: None,
        }
    }

    pub fn load(&self, name: &str) -> waft_core::Result<Option<Vec<u8>>> {
        let Some(keychain) = &self.keychain else {
            if self.in_keyring(name) {
                return Err(self.keyring_error("no keyring answered"));
            }
            if let Some(broken) = &self.broken
                && if broken.gone {
                    !self.device_in_file()
                } else {
                    (broken.holds)(name)
                }
            {
                return Err(keystore_error(&broken.why, broken.gone));
            }
            return self.read_legacy(name);
        };
        let entry =
            || Entry::new_in_store(keychain, KEYCHAIN_SERVICE, name).map_err(platform_error);
        // macOS ties keychain access to the code signature, and an ad-hoc-signed
        // build has a new one each release, so every update asked for the login
        // password. Keep the key in the data folder; move a keychain key there once.
        if self.rules == Rules::MacOs {
            if let Some(secret) = self.read_legacy(name)? {
                return Ok(Some(secret));
            }
            return match entry()?.get_secret() {
                Ok(secret) => {
                    self.write_legacy(name, &secret)?;
                    let _ = entry()?.delete_credential();
                    Ok(Some(secret))
                }
                Err(KeyringError::NoEntry) => Ok(None),
                // Usually Deny on the one-time prompt. The key stays in the
                // keychain, so the next launch asks again and keeps this identity.
                Err(err) => Err(platform_error(format!(
                    "macOS didn't let Waft read its device key ({err}). Open Waft again and choose Allow when macOS asks for your password."
                ))),
            };
        }
        match entry()?.get_secret() {
            Ok(secret) => {
                self.mark_in_keyring(name);
                // A second key an earlier Waft made while the Keystore failed (#906): once
                // the Keystore loses its key, it would pass for this device.
                if self.rules == Rules::Android {
                    let _ = std::fs::remove_file(self.legacy_path(name));
                }
                Ok(Some(secret))
            }
            // Also when it has no entry: KeePassXC says so while it is locked, and a
            // new key could replace the old one.
            Err(err) if self.in_keyring(name) => Err(self.keyring_error(err)),
            Err(KeyringError::NoEntry) => {
                // Migrate a key saved as a plain file by earlier builds, and delete
                // the file only once the keychain hands the same bytes back.
                let Some(secret) = self.read_legacy(name)? else {
                    return Ok(None);
                };
                self.store(name, &secret)?;
                if entry()?.get_secret().ok().as_deref() == Some(secret.as_slice()) {
                    let _ = std::fs::remove_file(self.legacy_path(name));
                } else {
                    // The file stays the key's home.
                    let _ = std::fs::remove_file(self.marker_path(name));
                }
                Ok(Some(secret))
            }
            // A Secret Service that is locked: use the key the file holds, and
            // never make a second identity when there is none.
            Err(err) => match self.read_legacy(name)? {
                Some(secret) if self.rules == Rules::Linux => {
                    eprintln!(
                        "waft: the OS keychain is unavailable ({err}); using the app data folder"
                    );
                    Ok(Some(secret))
                }
                _ if self.rules == Rules::Android => Err(keystore_error(err, false)),
                _ => Err(platform_error(err)),
            },
        }
    }

    pub fn store(&self, name: &str, secret: &[u8]) -> waft_core::Result<()> {
        let Some(keychain) = self
            .keychain
            .as_ref()
            .filter(|_| self.rules != Rules::MacOs)
        else {
            return self.write_legacy(name, secret);
        };
        let entry =
            Entry::new_in_store(keychain, KEYCHAIN_SERVICE, name).map_err(platform_error)?;
        match entry.set_secret(secret) {
            Ok(()) => {
                // The crate doesn't say when the file couldn't be written (a full disk).
                #[cfg(target_os = "android")]
                if !crate::android::ask("preferencesSaved", &[&keystore_config().filename])? {
                    return Err(platform_error(
                        "Waft couldn't save this device's key. Free some storage on your phone, then open Waft again.",
                    ));
                }
                self.mark_in_keyring(name);
                Ok(())
            }
            // A Secret Service can run and still refuse writes (no default
            // keyring). Only a key just made or migrated is stored, so the file loses nothing.
            Err(err) if self.rules == Rules::Linux => {
                eprintln!(
                    "waft: the OS keychain refused the key ({err}); keeping it in the app data folder"
                );
                self.write_legacy(name, secret)
            }
            Err(err) => Err(platform_error(err)),
        }
    }

    /// On Linux, a file that says the keyring has this secret: without it, a
    /// missing keyring looks like a first run (#899).
    fn marker_path(&self, name: &str) -> PathBuf {
        self.legacy_dir.join(format!("{name}.in-keyring"))
    }

    fn in_keyring(&self, name: &str) -> bool {
        self.marker_path(name).exists()
    }

    fn mark_in_keyring(&self, name: &str) {
        if self.rules != Rules::Linux || self.in_keyring(name) {
            return;
        }
        // The secret itself is safe, and the next good start tries again.
        if let Err(err) = self.write_private(&self.marker_path(name), b"") {
            log::warn!("couldn't note that the keyring has {name}: {err}");
        }
    }

    fn keyring_error(&self, why: impl std::fmt::Display) -> CoreError {
        platform_error(format!(
            "Waft can't get this device's key from your keyring ({why}). It makes no new key, because your contacts would then see a different device.\n\nStart or unlock your keyring (for example GNOME Keyring, KWallet or KeePassXC), then open Waft again.\n\nIf the key is gone for good, delete the files ending in .in-keyring in {} and open Waft again. This is then a new device, and you pair your contacts again.",
            self.legacy_dir.display()
        ))
    }

    /// Whether the Keystore lost this device's key for good, so that only
    /// [`Self::start_over`] gets Waft going again.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    pub fn key_is_gone(&self) -> bool {
        self.broken.as_ref().is_some_and(|broken| broken.gone) && !self.device_in_file()
    }

    /// Forgets the secrets the Keystore can't read any more: the next start makes a
    /// new device key.
    #[cfg(target_os = "android")]
    pub fn start_over(&self) -> waft_core::Result<()> {
        // Not the crate's `Store::delete`: it leaves a key whose file is lost.
        match crate::android::ask("forgetKeystore", &[&keystore_config().filename]) {
            Ok(true) => Ok(()),
            Ok(false) => Err(keystore_error("the old key is still there", false)),
            Err(err) => Err(keystore_error(err, false)),
        }
    }

    /// Whether the device key lives in a file. With a Keystore key that is gone, an
    /// earlier Waft made a new device there. Another secret's file says nothing: it
    /// can wait years to move into the Keystore.
    fn device_in_file(&self) -> bool {
        self.legacy_path(DEVICE_KEY).exists()
    }

    fn legacy_path(&self, name: &str) -> PathBuf {
        self.legacy_dir.join(format!("{name}.key"))
    }

    fn read_legacy(&self, name: &str) -> waft_core::Result<Option<Vec<u8>>> {
        match std::fs::read(self.legacy_path(name)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(platform_error(err)),
        }
    }

    /// Written beside the old key and renamed over it: a crash or a full disk
    /// must not leave a cut-off key, which would lose this device's identity.
    fn write_legacy(&self, name: &str, secret: &[u8]) -> waft_core::Result<()> {
        self.write_private(&self.legacy_path(name), secret)
    }

    fn write_private(&self, path: &Path, bytes: &[u8]) -> waft_core::Result<()> {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
        let tmp = path.with_extension("key.tmp");
        // Only this user may read the key: other accounts could impersonate the device.
        let mut dir = std::fs::DirBuilder::new();
        dir.recursive(true);
        #[cfg(unix)]
        dir.mode(0o700);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let write = || -> std::io::Result<()> {
            dir.create(&self.legacy_dir)?;
            let mut file = options.open(&tmp)?;
            // `mode` only applies to a new file.
            #[cfg(unix)]
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, path)?;
            // The rename itself survives a power cut once the folder is synced.
            #[cfg(unix)]
            std::fs::File::open(&self.legacy_dir)?.sync_all()?;
            Ok(())
        };
        write().map_err(platform_error)
    }
}

/// What a phone shows when Waft can't read its key.
fn keystore_error(why: impl std::fmt::Display, gone: bool) -> CoreError {
    platform_error(if gone {
        format!(
            "Android has lost this device's key ({why}), so Waft can't go on as the same device.\n\nRestart your phone and open Waft again first: the key may come back. If it doesn't, you can start as a new device. Your History and settings stay, but your contacts see a new device, so you pair with them again. Waft then closes: open it again."
        )
    } else {
        format!(
            "Android didn't let Waft read this device's key ({why}). Waft makes no new key, because your contacts would then see a different device.\n\nRestart your phone, then open Waft again.\n\nIf this keeps happening, clear Waft's storage in Android's settings. That deletes its contacts, History and settings, and Waft starts as a new device."
        )
    })
}

/// What `Store::new` opens in [`os_keychain`].
#[cfg(target_os = "android")]
fn keystore_config() -> android_native_keyring_store::by_store::store::StoreConfig {
    Default::default()
}

/// Whether the Keystore's file holds the secret `name`: asked without the Keystore,
/// which only decrypts it.
#[cfg(target_os = "android")]
fn keystore_holds(name: &str) -> bool {
    let config = keystore_config();
    let id = format!("{name}{}{KEYCHAIN_SERVICE}", config.divider);
    crate::android::ask("preferenceExists", &[&config.filename, &id]).unwrap_or_else(|err| {
        log::error!("couldn't ask what the Keystore holds: {err}");
        // Better no start than a second identity.
        true
    })
}

/// The OS keychain. It fails when the OS has none (a Linux desktop without a
/// Secret Service).
fn os_keychain() -> keyring_core::Result<Arc<CredentialStore>> {
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    // Tauri initialises ndk-context, which this store needs.
    #[cfg(target_os = "android")]
    let store = android_native_keyring_store::Store::new();
    // iOS has only the data protection keychain, kept per app.
    #[cfg(target_os = "ios")]
    let store = apple_native_keyring_store::protected::Store::new();

    match store {
        Ok(store) => {
            log::info!("secrets are in the OS keychain");
            Ok(store)
        }
        Err(err) => {
            eprintln!("waft: no OS keychain ({err}); keeping secrets in the app data folder");
            Err(err)
        }
    }
}

pub(crate) fn platform_error(err: impl ToString) -> CoreError {
    CoreError::Platform {
        reason: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring_core::mock;

    /// A folder of its own, deleted after the test.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("waft-secrets-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Fixture {
        dir: TempDir,
        keychain: Arc<CredentialStore>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                dir: TempDir::new(),
                keychain: mock::Store::new().unwrap(),
            }
        }

        fn store(&self, rules: Rules) -> SecretStore {
            SecretStore::with(self.dir.path(), Some(self.keychain.clone()), rules)
        }

        fn entry(&self) -> Entry {
            Entry::new_in_store(&self.keychain, KEYCHAIN_SERVICE, "device").unwrap()
        }

        /// The next keychain call on the entry fails with `err`.
        fn fail_next(&self, err: KeyringError) {
            let entry = self.entry();
            entry
                .as_any()
                .downcast_ref::<mock::Cred>()
                .unwrap()
                .set_error(err);
        }

        fn file(&self) -> PathBuf {
            self.dir.path().join("secrets").join("device.key")
        }

        fn write_file(&self, secret: &[u8]) {
            std::fs::create_dir_all(self.dir.path().join("secrets")).unwrap();
            std::fs::write(self.file(), secret).unwrap();
        }
    }

    fn locked() -> KeyringError {
        KeyringError::NoStorageAccess("locked".into())
    }

    #[test]
    fn without_a_keychain_secrets_live_in_files() {
        let dir = TempDir::new();
        let store = SecretStore::with(dir.path(), None, Rules::Other);
        assert_eq!(store.load("device").unwrap(), None);
        store.store("device", b"key").unwrap();
        assert_eq!(store.load("device").unwrap(), Some(b"key".to_vec()));
        assert!(dir.path().join("secrets/device.key").exists());
    }

    #[test]
    fn a_file_key_moves_into_the_keychain_once() {
        let f = Fixture::new();
        f.write_file(b"old");
        let store = f.store(Rules::Other);
        assert_eq!(store.load("device").unwrap(), Some(b"old".to_vec()));
        assert_eq!(f.entry().get_secret().unwrap(), b"old");
        assert!(!f.file().exists(), "file deleted once the keychain has it");
        assert_eq!(store.load("device").unwrap(), Some(b"old".to_vec()));
    }

    #[test]
    fn a_locked_keychain_on_linux_uses_the_file() {
        let f = Fixture::new();
        f.write_file(b"old");
        f.fail_next(locked());
        assert_eq!(
            f.store(Rules::Linux).load("device").unwrap(),
            Some(b"old".to_vec())
        );
        // Elsewhere, or with no file, it fails rather than make a new identity.
        f.fail_next(locked());
        assert!(f.store(Rules::Other).load("device").is_err());
        std::fs::remove_file(f.file()).unwrap();
        f.fail_next(locked());
        assert!(f.store(Rules::Linux).load("device").is_err());
    }

    #[test]
    fn a_refused_write_on_linux_goes_to_the_file() {
        let f = Fixture::new();
        f.fail_next(locked());
        f.store(Rules::Linux).store("device", b"new").unwrap();
        assert_eq!(std::fs::read(f.file()).unwrap(), b"new");
        f.fail_next(locked());
        assert!(f.store(Rules::Other).store("device", b"new").is_err());
    }

    /// Waft opened before the keyring, or without one (#899).
    #[test]
    fn a_key_in_a_missing_linux_keyring_is_not_replaced() {
        let new = Fixture::new();
        new.store(Rules::Linux).store("device", b"kc").unwrap();
        let moved = Fixture::new();
        moved.write_file(b"kc");
        moved.store(Rules::Linux).load("device").unwrap();
        assert!(!moved.file().exists());
        let found = Fixture::new();
        found.entry().set_secret(b"kc").unwrap();
        found.store(Rules::Linux).load("device").unwrap();
        for f in [new, moved, found] {
            // A second key, made by a version that didn't notice.
            f.write_file(b"other");
            let missing = SecretStore::with(f.dir.path(), None, Rules::Linux);
            let err = missing.load("device").unwrap_err().to_string();
            assert!(err.contains("keyring"), "{err}");
            assert_eq!(missing.load("another").unwrap(), None);
            f.fail_next(locked());
            assert!(f.store(Rules::Linux).load("device").is_err());
            // The keyring is back.
            let key = f.store(Rules::Linux).load("device").unwrap();
            assert_eq!(key, Some(b"kc".to_vec()));
        }
    }

    /// KeePassXC says "no entry" while it is locked, as an emptied keyring does.
    #[test]
    fn a_key_gone_from_a_linux_keyring_is_replaced_only_when_asked() {
        let f = Fixture::new();
        let store = f.store(Rules::Linux);
        store.store("device", b"kc").unwrap();
        f.entry().delete_credential().unwrap();
        let err = store.load("device").unwrap_err().to_string();
        let dir = f.dir.path().join("secrets");
        assert!(err.contains(&*dir.to_string_lossy()), "{err}");
        // What the message says to do.
        std::fs::remove_file(dir.join("device.in-keyring")).unwrap();
        assert_eq!(store.load("device").unwrap(), None);
        store.store("device", b"new").unwrap();
        assert_eq!(store.load("device").unwrap(), Some(b"new".to_vec()));
    }

    #[test]
    fn a_key_the_linux_keyring_refused_stays_in_use_without_it() {
        let f = Fixture::new();
        f.fail_next(locked());
        f.store(Rules::Linux).store("device", b"new").unwrap();
        let missing = SecretStore::with(f.dir.path(), None, Rules::Linux);
        assert_eq!(missing.load("device").unwrap(), Some(b"new".to_vec()));
    }

    #[test]
    fn other_systems_leave_no_marker() {
        let f = Fixture::new();
        let store = f.store(Rules::Other);
        store.store("device", b"kc").unwrap();
        store.load("device").unwrap();
        assert!(!f.dir.path().join("secrets").exists());
    }

    /// A phone whose Keystore holds "device" and doesn't open, because of `err`.
    fn broken_keystore(dir: &TempDir, err: KeyringError) -> SecretStore {
        SecretStore {
            broken: Some(BrokenKeystore::new(&err, |name| name == "device")),
            ..SecretStore::with(dir.path(), None, Rules::Android)
        }
    }

    fn key_missing() -> KeyringError {
        KeyringError::BadStoreFormat("Keystore key is missing".into())
    }

    #[test]
    fn a_keystore_that_fails_for_a_moment_makes_no_new_key() {
        let f = Fixture::new();
        let store = broken_keystore(&f.dir, KeyringError::PlatformFailure("busy".into()));
        let err = store.load("device").unwrap_err().to_string();
        assert!(err.contains("Restart your phone"), "{err}");
        assert!(!store.key_is_gone());
        // A second key, made by a version that didn't notice (#906).
        f.write_file(b"other");
        assert!(store.load("device").is_err());
        // It opens, and then fails to decrypt.
        f.entry().set_secret(b"kc").unwrap();
        f.fail_next(locked());
        let err = f.store(Rules::Android).load("device").unwrap_err();
        assert!(err.to_string().contains("Restart your phone"), "{err}");
        // It is back.
        let key = f.store(Rules::Android).load("device").unwrap();
        assert_eq!(key, Some(b"kc".to_vec()));
        // Lost for good later: the second key doesn't take over.
        assert!(broken_keystore(&f.dir, key_missing()).key_is_gone());
    }

    #[test]
    fn a_keystore_that_lost_its_key_asks_before_a_new_device() {
        let dir = TempDir::new();
        let store = broken_keystore(&dir, key_missing());
        // A LocalSend key that never moved into the Keystore is no new device.
        for localsend_in_file in [false, true] {
            if localsend_in_file {
                store.write_legacy("localsend-key", b"tls").unwrap();
            }
            // The Keystore's file may be what is lost, so what it holds doesn't count.
            let err = store.load(DEVICE_KEY).unwrap_err().to_string();
            assert!(err.contains("start as a new device"), "{err}");
            assert!(store.key_is_gone());
        }
    }

    /// An earlier Waft made a new key in a file by itself. That is the device now.
    #[test]
    fn a_new_device_made_after_the_keystore_lost_its_key_goes_on() {
        let dir = TempDir::new();
        let store = broken_keystore(&dir, key_missing());
        store.write_legacy(DEVICE_KEY, b"new").unwrap();
        assert_eq!(store.load(DEVICE_KEY).unwrap(), Some(b"new".to_vec()));
        assert!(!store.key_is_gone());
        // LocalSend turned on since: its key is made as on any device.
        assert_eq!(store.load("localsend-key").unwrap(), None);
    }

    #[test]
    fn a_first_run_without_a_keystore_keeps_its_key_in_a_file() {
        let dir = TempDir::new();
        let store = broken_keystore(&dir, locked());
        assert_eq!(store.load("first").unwrap(), None);
        store.store("first", b"key").unwrap();
        assert_eq!(store.load("first").unwrap(), Some(b"key".to_vec()));
    }

    #[test]
    fn macos_moves_a_keychain_key_into_a_file() {
        let f = Fixture::new();
        f.entry().set_secret(b"kc").unwrap();
        let store = f.store(Rules::MacOs);
        assert_eq!(store.load("device").unwrap(), Some(b"kc".to_vec()));
        assert_eq!(std::fs::read(f.file()).unwrap(), b"kc");
        assert!(matches!(f.entry().get_secret(), Err(KeyringError::NoEntry)));
        // New keys go to the file too.
        store.store("device", b"new").unwrap();
        assert_eq!(store.load("device").unwrap(), Some(b"new".to_vec()));
        assert!(matches!(f.entry().get_secret(), Err(KeyringError::NoEntry)));
    }

    #[test]
    fn a_denied_macos_keychain_read_keeps_the_key_there() {
        let f = Fixture::new();
        f.entry().set_secret(b"kc").unwrap();
        f.fail_next(locked());
        assert!(f.store(Rules::MacOs).load("device").is_err());
        assert!(!f.file().exists());
        assert_eq!(f.entry().get_secret().unwrap(), b"kc");
    }
}
