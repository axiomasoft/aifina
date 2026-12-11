//! UKEP GOST signing runtime implementing [`DocumentSigningPort`], [`SignatureUpgradePort`],
//! and [`SignatureRestampPort`] over certified [`CryptoProvider`] + WYSIWYS SAS confirmation.

use std::sync::Arc;

use aifina_core::{ActorId, OrgId, PrefixedUlid, ProblemDetails};
use aifina_crypto_gost::streebog_256;
use aifina_ports::{
    BoxFuture, CadesLevel, CmsSignature, CryptoProvider, DetachedSignatureArtifact,
    DocumentSigningPort, HumanActorProof, SignRequest, SignatureRestampPort,
    SignatureRestampRequest, SignatureUpgradePort, SignatureUpgradeRequest, SignatureUpgradeResult,
    SigningCertificateDescriptor, SigningIntentEnvelope,
};
use serde::{Deserialize, Serialize};

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.skzi.invalid_signing_request", detail.to_string())
        .with_status(422)
}

fn denied(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", detail.to_string()).with_status(403)
}

/// Public enrollment of an authorized organization UKEP signer (never contains a private key).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnrolledSigner {
    /// Owning organization ULID.
    pub org_id: OrgId,
    /// Authenticated human actor ULID.
    pub actor_id: ActorId,
    /// Human-readable X.509 subject common name.
    pub subject_cn: String,
    /// Principal INN associated with this signing certificate.
    pub principal_inn: String,
    /// Hex certificate thumbprint (SHA-1 or Streebog-256).
    pub cert_thumbprint: String,
    /// Public key algorithm OID (e.g. GOST R 34.10-2012 `1.2.643.7.1.1.1.1`).
    pub algorithm_oid: String,
    /// Certificate validity start (Unix epoch seconds).
    pub valid_from_epoch_seconds: i64,
    /// Certificate validity end (Unix epoch seconds).
    pub valid_to_epoch_seconds: i64,
    /// HR PII vault ID for representative mandate correlation.
    pub vault_id: PrefixedUlid,
    /// Whether this signer must attach a verified MChD `003` mandate.
    pub requires_mandate: bool,
}

/// Deployment SKZI signing configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkziRuntimeConfig {
    /// Enrolled organization signers.
    pub signers: Vec<EnrolledSigner>,
    /// Default RFC 3161 TSA server URL for `CAdES-X Long Type 1` / `CAdES-E-A` upgrades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tsa_url: Option<String>,
    /// Target signature level produced by [`DocumentSigningPort::sign_intent`] (default `CadesBes`).
    pub initial_cades_level: CadesLevel,
}

/// RU UKEP runtime implementing [`DocumentSigningPort`], [`SignatureUpgradePort`], and
/// [`SignatureRestampPort`].
pub struct UkepSigningRuntime {
    config: SkziRuntimeConfig,
    crypto: Arc<dyn CryptoProvider>,
    clock_epoch_seconds: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl UkepSigningRuntime {
    /// Constructs a runtime with an explicit injectable clock (deterministic in tests, UTC in prod).
    #[must_use]
    pub fn new(
        config: SkziRuntimeConfig,
        crypto: Arc<dyn CryptoProvider>,
        clock_epoch_seconds: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            config,
            crypto,
            clock_epoch_seconds,
        }
    }

    /// Constructs a runtime using the system UTC clock.
    #[must_use]
    pub fn with_system_clock(config: SkziRuntimeConfig, crypto: Arc<dyn CryptoProvider>) -> Self {
        Self::new(
            config,
            crypto,
            Arc::new(|| jiff::Timestamp::now().as_second()),
        )
    }

    /// Returns the enrolled signer descriptor matching `(org_id, actor_id, cert_thumbprint)`.
    pub fn find_signer(
        &self,
        org_id: &OrgId,
        actor_id: &ActorId,
        cert_thumbprint: &str,
    ) -> Result<&EnrolledSigner, ProblemDetails> {
        self.config
            .signers
            .iter()
            .find(|s| {
                s.org_id == *org_id
                    && s.actor_id == *actor_id
                    && s.cert_thumbprint.eq_ignore_ascii_case(cert_thumbprint)
            })
            .ok_or_else(|| denied("signer certificate is not enrolled for this org and actor"))
    }
}

impl DocumentSigningPort for UkepSigningRuntime {
    fn list_certificates<'a>(
        &'a self,
        org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<Vec<SigningCertificateDescriptor>, ProblemDetails>> {
        Box::pin(async move {
            let certs = self
                .config
                .signers
                .iter()
                .filter(|s| s.org_id == *org_id)
                .map(|s| SigningCertificateDescriptor {
                    thumbprint_hex: s.cert_thumbprint.clone(),
                    subject_cn: s.subject_cn.clone(),
                    subject_tax_id: Some(s.principal_inn.clone()),
                    algorithm_oid: s.algorithm_oid.clone(),
                    valid_from_epoch_seconds: s.valid_from_epoch_seconds,
                    valid_to_epoch_seconds: s.valid_to_epoch_seconds,
                })
                .collect();
            Ok(certs)
        })
    }

    fn sign_intent<'a>(
        &'a self,
        intent: &'a SigningIntentEnvelope,
        cert_thumbprint: &'a str,
        sas_confirmed: &'a str,
        proof: &'a HumanActorProof,
    ) -> BoxFuture<'a, Result<DetachedSignatureArtifact, ProblemDetails>> {
        Box::pin(async move {
            let now = (self.clock_epoch_seconds)();
            intent.validate(now)?;
            intent.verify_sas_confirmation(sas_confirmed)?;
            if proof.actor_user_id != intent.actor_id || !proof.is_valid_at(now) {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    "valid HumanActorProof matching intent actor is required",
                )
                .with_status(403));
            }
            let signer = self.find_signer(&intent.org_id, &intent.actor_id, cert_thumbprint)?;
            if now < signer.valid_from_epoch_seconds || now > signer.valid_to_epoch_seconds {
                return Err(invalid(
                    "enrolled signing certificate is outside validity window",
                ));
            }
            let digest = streebog_256(intent.canonical_payload_jcs.as_bytes());
            let sig = self.crypto.sign_detached(
                SignRequest {
                    doc_id: intent.metadata.document_id.clone(),
                    payload_digest_streebog256: digest,
                    cert_thumbprint_sha1: signer.cert_thumbprint.clone(),
                    target_level: self.config.initial_cades_level,
                    tsa_url: self.config.default_tsa_url.clone(),
                },
                proof,
            )?;
            if !sig.detached {
                return Err(invalid(
                    "402-FZ archival law requires detached CMS signatures",
                ));
            }
            Ok(DetachedSignatureArtifact {
                intent_id: intent.intent_id.clone(),
                signature: sig,
                signer_cert_thumbprint: signer.cert_thumbprint.clone(),
                signed_at_epoch_seconds: now,
            })
        })
    }
}

impl SignatureUpgradePort for UkepSigningRuntime {
    fn upgrade_bes_to_xlt1<'a>(
        &'a self,
        request: &'a SignatureUpgradeRequest,
    ) -> BoxFuture<'a, Result<SignatureUpgradeResult, ProblemDetails>> {
        Box::pin(async move {
            if !request.bes_signature.detached || request.bes_signature.der_bytes.is_empty() {
                return Err(invalid(
                    "detached non-empty CAdES-BES signature is required",
                ));
            }
            if request.original_payload_sha256_hex.len() != 64
                || !request
                    .original_payload_sha256_hex
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
            {
                return Err(invalid("original_payload_sha256_hex must be 64 hex chars"));
            }
            let upgraded = self
                .crypto
                .enhance_cades(&request.bes_signature, request.target_level)?;
            if !upgraded.detached {
                return Err(invalid("upgraded signature must remain detached"));
            }
            let meta = self.crypto.inspect_cms_metadata(&upgraded)?;
            let trusted_tsp_gen_time_ms = meta
                .t_sig_ms
                .ok_or_else(|| invalid("upgraded CAdES-XLT1 signature is missing TSP timestamp"))?;
            let min_tsa_cert_not_after_ms = meta
                .tsa_cert_not_after_ms
                .into_iter()
                .min()
                .ok_or_else(|| invalid("upgraded CAdES-XLT1 signature is missing TSA NotAfter"))?;
            if !meta.has_ocsp_response {
                return Err(invalid(
                    "CAdES-X Long Type 1 upgrade failed: OCSP revocation response not embedded",
                ));
            }
            Ok(SignatureUpgradeResult {
                upgraded_signature: upgraded,
                trusted_tsp_gen_time_ms,
                min_tsa_cert_not_after_ms,
                ocsp_embedded: true,
            })
        })
    }
}

impl SignatureRestampPort for UkepSigningRuntime {
    fn restamp_signature<'a>(
        &'a self,
        request: &'a SignatureRestampRequest,
    ) -> BoxFuture<'a, Result<CmsSignature, ProblemDetails>> {
        Box::pin(async move {
            if request.original_payload_bytes.is_empty() || !request.prior_signature.detached {
                return Err(invalid(
                    "original payload and detached prior signature are required",
                ));
            }
            let report = self
                .crypto
                .verify_detached(&request.original_payload_bytes, &request.prior_signature)?;
            if !report.valid || report.status_code != 0 {
                return Err(invalid(
                    "prior detached signature failed verification before CAdES-E-A restamp",
                ));
            }
            let restamped = self
                .crypto
                .enhance_cades(&request.prior_signature, CadesLevel::CadesEA)?;
            if !restamped.detached {
                return Err(invalid("restamped signature must remain detached"));
            }
            Ok(restamped)
        })
    }
}
