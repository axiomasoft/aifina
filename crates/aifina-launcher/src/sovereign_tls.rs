//! Sovereign TLS readiness over `rustls-platform-verifier` (OS native trust store +
//! optional enterprise/sovereign CA DER roots, strict TLS 1.2/1.3, zero invalid-cert bypass).

#![forbid(unsafe_code)]

use std::sync::Arc;

use rustls::ClientConfig;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::CertificateDer;
use rustls_platform_verifier::Verifier;
use thiserror::Error;

/// Errors returned while constructing or probing sovereign TLS client verification.
#[derive(Debug, Error)]
pub enum SovereignTlsError {
    /// Failed to initialize OS platform certificate verifier.
    #[error("platform TLS verifier initialization failed: {0}")]
    VerifierInit(String),
    /// Invalid or empty sovereign root certificate DER payload.
    #[error("invalid sovereign CA root certificate: {0}")]
    InvalidRootCert(String),
}

/// Declarative sovereign TLS readiness report returned by [`probe_sovereign_tls_readiness`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SovereignTlsReadiness {
    /// Whether `rustls-platform-verifier` initialized cleanly against the host OS trust store.
    pub platform_verifier_ready: bool,
    /// Number of additional enterprise/sovereign DER roots appended to the OS trust store.
    pub extra_sovereign_roots: usize,
    /// Always `false` — invalid certificate bypass is structurally impossible in this module.
    pub danger_accept_invalid_certs: bool,
    /// Active cryptographic provider label (`"rustls-aws-lc-rs"`).
    pub crypto_provider: String,
}

/// Configuration for building a sovereign TLS [`ClientConfig`].
#[derive(Debug, Clone, Default)]
pub struct SovereignTlsConfig {
    /// Optional additional sovereign or corporate root CAs in DER format.
    pub extra_root_certs_der: Vec<Vec<u8>>,
}

/// Builds a hardened `rustls::ClientConfig` backed by `rustls-platform-verifier` (OS trust store)
/// plus any explicitly configured sovereign root certificates.
pub fn build_sovereign_tls_client_config(
    config: &SovereignTlsConfig,
) -> Result<ClientConfig, SovereignTlsError> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let verifier = if config.extra_root_certs_der.is_empty() {
        Verifier::new(Arc::clone(&provider))
            .map_err(|e| SovereignTlsError::VerifierInit(e.to_string()))?
    } else {
        let mut extras = Vec::with_capacity(config.extra_root_certs_der.len());
        for (idx, der) in config.extra_root_certs_der.iter().enumerate() {
            if der.is_empty() {
                return Err(SovereignTlsError::InvalidRootCert(format!(
                    "extra root DER #{idx} is empty"
                )));
            }
            extras.push(CertificateDer::from(der.clone()));
        }
        Verifier::new_with_extra_roots(extras, Arc::clone(&provider))
            .map_err(|e| SovereignTlsError::VerifierInit(e.to_string()))?
    };

    let client_cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| SovereignTlsError::VerifierInit(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(client_cfg)
}

/// Probes host OS trust-store readiness using `rustls-platform-verifier`.
pub fn probe_sovereign_tls_readiness(
    config: &SovereignTlsConfig,
) -> Result<SovereignTlsReadiness, SovereignTlsError> {
    let _cfg = build_sovereign_tls_client_config(config)?;
    Ok(SovereignTlsReadiness {
        platform_verifier_ready: true,
        extra_sovereign_roots: config.extra_root_certs_der.len(),
        danger_accept_invalid_certs: false,
        crypto_provider: "rustls-aws-lc-rs".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_verifier_readiness_initializes_without_cert_bypass()
    -> Result<(), Box<dyn std::error::Error>> {
        let readiness = probe_sovereign_tls_readiness(&SovereignTlsConfig::default())?;
        assert!(readiness.platform_verifier_ready);
        assert!(!readiness.danger_accept_invalid_certs);
        assert_eq!(readiness.extra_sovereign_roots, 0);
        assert_eq!(readiness.crypto_provider, "rustls-aws-lc-rs");

        let empty_der = SovereignTlsConfig {
            extra_root_certs_der: vec![Vec::new()],
        };
        assert!(matches!(
            build_sovereign_tls_client_config(&empty_der),
            Err(SovereignTlsError::InvalidRootCert(_))
        ));
        Ok(())
    }
}
