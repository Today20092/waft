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
use crate::platform::Storage;

const STORAGE_KEY: &str = "localsend-identity";

pub(super) struct Identity {
    cert: CertificateDer<'static>,
    /// PKCS#8 DER.
    key: Vec<u8>,
    pub(super) fingerprint: String,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    cert: String,
    key: String,
}

impl Identity {
    /// Loads the certificate from Storage, or creates and stores one. It never
    /// expires, so the fingerprint LocalSend devices remember stays valid.
    pub(super) fn load(storage: &dyn Storage) -> Result<Self> {
        let b64 = data_encoding::BASE64;
        let stored = storage
            .load(STORAGE_KEY)?
            .and_then(|json| serde_json::from_str::<Stored>(&json).ok())
            .and_then(|s| {
                Some((
                    b64.decode(s.cert.as_bytes()).ok()?,
                    b64.decode(s.key.as_bytes()).ok()?,
                ))
            });
        if let Some((cert, key)) = stored {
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
        let json = serde_json::to_string(&Stored {
            cert: b64.encode(&cert),
            key: b64.encode(&key),
        })
        .map_err(CoreError::storage)?;
        storage.save(STORAGE_KEY, &json)?;
        Ok(Self::new(cert, key))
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

    #[test]
    fn the_certificate_is_created_once_and_kept() {
        let storage = MemoryStorage::default();
        let first = Identity::load(&storage).unwrap();
        assert_eq!(first.fingerprint.len(), 64);
        assert_eq!(first.fingerprint, first.fingerprint.to_uppercase());
        let again = Identity::load(&storage).unwrap();
        assert_eq!(again.fingerprint, first.fingerprint);
        first.server_config().unwrap();
        first.client_config(&again.fingerprint).unwrap();
    }
}
