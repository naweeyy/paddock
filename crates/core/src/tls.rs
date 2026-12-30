//! TLS with a self-signed agent certificate, pinned by its fingerprint.
//!
//! The agent creates a certificate on first start. The client learns its fingerprint
//! during PIN pairing (see [`crate::pair`]) and from then on accepts only that exact
//! certificate: no certificate authority is involved.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};

/// Name the client asks for in SNI; the certificate carries it as its SAN.
pub const SERVER_NAME: &str = "paddock-agent";

/// The agent's certificate and private key, DER-encoded.
pub struct AgentIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
}

impl AgentIdentity {
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.cert_der)
    }
}

// ring is deprecated in rustls for lacking post-quantum key exchange. We keep it on
// purpose: it builds on Windows without cmake/nasm (unlike aws-lc-rs), and this link
// never leaves the local network.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Fingerprint of a DER certificate: blake3, hex.
pub fn fingerprint(cert_der: &[u8]) -> String {
    blake3::hash(cert_der).to_hex().to_string()
}

/// Group a fingerprint for humans: `ab12 cd34 …` (first 16 bytes).
pub fn display_fingerprint(fp: &str) -> String {
    fp.as_bytes()
        .chunks(4)
        .take(8)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Load the identity stored in `dir`, creating it on first use.
pub fn load_or_create_identity(dir: &Path) -> anyhow::Result<AgentIdentity> {
    let cert_path = dir.join("agent-cert.der");
    let key_path = dir.join("agent-key.der");
    if cert_path.exists() && key_path.exists() {
        return Ok(AgentIdentity {
            cert_der: std::fs::read(&cert_path)?,
            key_der: std::fs::read(&key_path)?,
        });
    }
    std::fs::create_dir_all(dir)?;
    let ck = rcgen::generate_simple_self_signed(vec![SERVER_NAME.to_string()])
        .context("cannot generate the agent certificate")?;
    let id = AgentIdentity {
        cert_der: ck.cert.der().to_vec(),
        key_der: ck.signing_key.serialize_der(),
    };
    crate::fsutil::write_private(&key_path, &id.key_der)?;
    crate::fsutil::write_atomic(&cert_path, &id.cert_der)?;
    Ok(id)
}

/// TLS configuration of the agent.
pub fn server_config(id: &AgentIdentity) -> anyhow::Result<Arc<ServerConfig>> {
    let cfg = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(id.cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_der.clone())),
        )?;
    Ok(Arc::new(cfg))
}

/// How the client checks the agent certificate.
#[derive(Debug, Clone)]
pub enum CertPolicy {
    /// Accept only this fingerprint (after pairing).
    Pinned(String),
    /// Accept any certificate but record its fingerprint (during pairing only; the
    /// fingerprint is then authenticated by the PIN exchange).
    Record(Arc<Mutex<Option<String>>>),
}

#[derive(Debug)]
struct PinVerifier {
    policy: CertPolicy,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity.as_ref());
        match &self.policy {
            CertPolicy::Pinned(expected) => {
                if crate::pair::ct_eq(fp.as_bytes(), expected.as_bytes()) {
                    Ok(ServerCertVerified::assertion())
                } else {
                    Err(rustls::Error::General(format!(
                        "agent certificate changed (expected {}, got {}); pair again if you reinstalled the agent",
                        display_fingerprint(expected),
                        display_fingerprint(&fp)
                    )))
                }
            }
            CertPolicy::Record(slot) => {
                *slot.lock().unwrap() = Some(fp);
                Ok(ServerCertVerified::assertion())
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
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
        rustls::crypto::verify_tls13_signature(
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

/// TLS configuration of the client.
pub fn client_config(policy: CertPolicy) -> anyhow::Result<Arc<ClientConfig>> {
    let provider = provider();
    let cfg = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinVerifier { policy, provider }))
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

/// The SNI name as rustls wants it.
pub fn server_name() -> ServerName<'static> {
    ServerName::try_from(SERVER_NAME).expect("valid DNS name")
}
