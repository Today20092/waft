//! The LocalSend TLS identity: a self-signed certificate whose SHA-256 is this
//! device's fingerprint. LocalSend devices have no authority to chain to, so
//! peers are checked by fingerprint instead of by name.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{CoreError, Result};
use crate::platform::{Platform, Storage};

const STORAGE_KEY: &str = "localsend-identity";
/// The private key's name in the OS secret store (#483).
const SECRET: &str = "localsend-key";

pub(super) struct Identity {
    cert: CertificateDer<'static>,
    /// PKCS#8 DER.
    key: Vec<u8>,
    pub(super) fingerprint: String,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    cert: String,
    /// The private key, kept here before #483; now in the OS secret store.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    key: String,
}

impl Identity {
    /// Loads the certificate from Storage and its private key from the OS
    /// secret store, or creates and stores both. It never expires, so the
    /// fingerprint LocalSend devices remember stays valid. A key Storage still
    /// holds moves to the secret store once (#483).
    pub(super) fn load(storage: &dyn Storage, secrets: &dyn Platform) -> Result<Self> {
        let b64 = data_encoding::BASE64;
        let stored = (storage.load(STORAGE_KEY)?)
            .and_then(|json| serde_json::from_str::<Stored>(&json).ok());
        let decode = |s: &str| b64.decode(s.as_bytes()).ok().filter(|b| !b.is_empty());
        let cert = stored.as_ref().and_then(|s| decode(&s.cert));
        let old_key = stored.as_ref().and_then(|s| decode(&s.key));
        let key = match (secrets.load_secret(SECRET)?, old_key.clone()) {
            (Some(key), _) => Some(key),
            (None, Some(key)) => {
                secrets.store_secret(SECRET, &key)?;
                Some(key)
            }
            (None, None) => None,
        };
        if let (Some(cert), Some(key)) = (cert, key) {
            if old_key.is_some() {
                save_cert(storage, &cert)?;
            }
            return Ok(Self::new(cert, key));
        }
        let key = rcgen::KeyPair::generate().map_err(CoreError::platform)?;
        let mut params =
            rcgen::CertificateParams::new(Vec::<String>::new()).map_err(CoreError::platform)?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, super::WAFT_MODEL);
        let cert = params.self_signed(&key).map_err(CoreError::platform)?;
        let (cert, key) = (cert.der().to_vec(), key.serialize_der());
        secrets.store_secret(SECRET, &key)?;
        save_cert(storage, &cert)?;
        Ok(Self::new(cert, key))
    }

    /// A new identity that is kept nowhere, for a test's other device.
    #[cfg(test)]
    pub(super) fn generate() -> Self {
        Self::load(
            &crate::platform::MemoryStorage::default(),
            &tests::Secrets::default(),
        )
        .unwrap()
    }

    fn new(cert: Vec<u8>, key: Vec<u8>) -> Self {
        Self {
            fingerprint: fingerprint_of(&cert),
            cert: CertificateDer::from(cert),
            key,
        }
    }

    fn key(&self) -> PrivateKeyDer<'static> {
        PrivatePkcs8KeyDer::from(self.key.clone()).into()
    }

    /// The server asks for a client certificate but doesn't require one: a
    /// LocalSend device in HTTPS mode presents its own, which proves its
    /// fingerprint; one in HTTP mode has none.
    pub(super) fn server_config(&self) -> Result<Arc<rustls::ServerConfig>> {
        let provider = provider();
        let config = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(CoreError::platform)?
            .with_client_cert_verifier(Arc::new(AnyCert(provider)))
            .with_single_cert(vec![self.cert.clone()], self.key())
            .map_err(CoreError::platform)?;
        Ok(Arc::new(config))
    }

    /// Presents this device's certificate (LocalSend servers require one) and
    /// accepts the server only if its certificate has `fingerprint`.
    pub(super) fn client_config(&self, fingerprint: &str) -> Result<Arc<rustls::ClientConfig>> {
        let provider = provider();
        let config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(CoreError::platform)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned {
                fingerprint: fingerprint.to_owned(),
                provider,
            }))
            .with_client_auth_cert(vec![self.cert.clone()], self.key())
            .map_err(CoreError::platform)?;
        Ok(Arc::new(config))
    }

    /// Like [`Identity::client_config`], without presenting a certificate: a
    /// sender whose fingerprint is only its word.
    #[cfg(test)]
    pub(super) fn anonymous_client_config(fingerprint: &str) -> Arc<rustls::ClientConfig> {
        let provider = provider();
        let config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned {
                fingerprint: fingerprint.to_owned(),
                provider,
            }))
            .with_no_client_auth();
        Arc::new(config)
    }
}

/// Uppercase hex SHA-256 of a DER certificate, as LocalSend writes fingerprints.
/// Keeps the certificate in Storage: it is public, unlike its key.
fn save_cert(storage: &dyn Storage, cert: &[u8]) -> Result<()> {
    let stored = Stored {
        cert: data_encoding::BASE64.encode(cert),
        key: String::new(),
    };
    let json = serde_json::to_string(&stored).map_err(CoreError::storage)?;
    storage.save(STORAGE_KEY, &json)
}

pub(super) fn fingerprint_of(cert: &[u8]) -> String {
    data_encoding::HEXUPPER.encode(&Sha256::digest(cert))
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Checks a server's certificate by fingerprint. The handshake still proves
/// the server holds the certificate's key.
#[derive(Debug)]
struct Pinned {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self
            .fingerprint
            .eq_ignore_ascii_case(&fingerprint_of(end_entity))
        {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "the device's certificate doesn't match its fingerprint".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Takes any client certificate whose key the client proves it holds; its
/// fingerprint then names the sender.
#[derive(Debug)]
struct AnyCert(Arc<CryptoProvider>);

impl ClientCertVerifier for AnyCert {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    /// An OS secret store in memory.
    #[derive(Default)]
    pub(super) struct Secrets(std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>);

    impl Platform for Secrets {
        fn data_dir(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn default_device_name(&self) -> String {
            "Test".into()
        }
        fn load_secret(&self, name: &str) -> Result<Option<Vec<u8>>> {
            Ok(crate::platform::lock(&self.0).get(name).cloned())
        }
        fn store_secret(&self, name: &str, secret: &[u8]) -> Result<()> {
            crate::platform::lock(&self.0).insert(name.into(), secret.to_vec());
            Ok(())
        }
        fn notify(&self, _: crate::platform::Notification) {}
        fn keep_alive(&self, _: bool) {}
    }

    #[test]
    fn the_certificate_is_created_once_and_kept() {
        let (storage, secrets) = (MemoryStorage::default(), Secrets::default());
        let first = Identity::load(&storage, &secrets).unwrap();
        assert_eq!(first.fingerprint.len(), 64);
        assert_eq!(first.fingerprint, first.fingerprint.to_uppercase());
        let again = Identity::load(&storage, &secrets).unwrap();
        assert_eq!(again.fingerprint, first.fingerprint);
        first.server_config().unwrap();
        first.client_config(&again.fingerprint).unwrap();
        // The key is in the secret store only (#483).
        assert!(!storage.load(STORAGE_KEY).unwrap().unwrap().contains("key"));
        assert_eq!(
            secrets.load_secret(SECRET).unwrap(),
            Some(first.key.clone())
        );
    }

    /// A key kept in Storage before #483 moves to the secret store, and
    /// Storage keeps only the certificate: the fingerprint stays the same.
    #[test]
    fn a_key_in_storage_moves_to_the_secret_store() {
        let (storage, secrets) = (MemoryStorage::default(), Secrets::default());
        let made = Identity::load(&storage, &Secrets::default()).unwrap();
        let b64 = data_encoding::BASE64;
        let old = Stored {
            cert: b64.encode(&made.cert),
            key: b64.encode(&made.key),
        };
        storage
            .save(STORAGE_KEY, &serde_json::to_string(&old).unwrap())
            .unwrap();
        let moved = Identity::load(&storage, &secrets).unwrap();
        assert_eq!(moved.fingerprint, made.fingerprint);
        assert_eq!(secrets.load_secret(SECRET).unwrap(), Some(made.key.clone()));
        assert!(!storage.load(STORAGE_KEY).unwrap().unwrap().contains("key"));
        let again = Identity::load(&storage, &secrets).unwrap();
        assert_eq!(again.fingerprint, made.fingerprint);
    }
}
