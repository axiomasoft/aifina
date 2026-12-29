//! Russian 152-FZ / RKN-179 profile implementation for [`erp_sdk_org::pii_vault`].

use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_ports::{BoxFuture, DocumentRenderPort, FileCustodyPort};
use ed25519_dalek::SigningKey;
use erp_sdk_org::pii_vault::{
    DestructionEvidenceBuilder, DestructionEvidenceInput, DestructionEvidenceMeta,
    PiiCryptoDomain, PiiVaultError, PiiVaultProfile, SubjectSchemaPolicy, ZeroizingPiiValue,
    find_entry_str, validate_core_pii_has_no_operational_fields_with_policy,
};
use zeroize::Zeroizing;
use erp_sdk_ports::{
    DocumentRenderPort as SdkDocumentRenderPort, PdfArtifact, PdfRenderRequest, TabularExportSpec,
};

use crate::pii_vault::blind_index::{BlindIndexFieldKind, canonicalize_field};
use crate::pii_vault::rkn179_act_builder::{
    Rkn179ActInput, Rkn179BuiltEvidence, Rkn179EntityDetails, Rkn179Signer,
    Rkn179SignerEvidenceMode, build_and_custody_rkn179_evidence,
};
use crate::pii_vault::types::{
    DestructionReasonCode, HoldBasis, ISPDN_IDENTIFIER, RetentionBasis, StatutoryArchivePurpose,
    SubjectCategory,
};

/// Strict allowlist of statutory keys permitted inside `CORE_PII` (`CORE_STATUTORY_DEK`).
pub const CORE_STATUTORY_ALLOWED_KEYS: &[&str] = &[
    "fio",
    "fullName",
    "lastName",
    "firstName",
    "middleName",
    "patronymic",
    "birthDate",
    "birthPlace",
    "citizenship",
    "taxResidency",
    "snils",
    "inn",
    "innFl",
    "passport",
    "passportSeries",
    "passportNumber",
    "passportIssuedBy",
    "passportIssuedAt",
    "identityDoc",
    "registrationAddress",
    "legalAddress",
    "statutoryBasis",
    "employmentRecord",
];

/// Operational/contact key tokens forbidden even inside nested objects of statutory `CORE_PII` fields.
pub const FORBIDDEN_NESTED_OPERATIONAL_TOKENS: &[&str] = &[
    "phone",
    "mobile",
    "telephone",
    "email",
    "mail",
    "telegram",
    "whatsapp",
    "viber",
    "messenger",
    "skype",
    "social",
    "contact",
    "note",
    "comment",
    "marketing",
    "preference",
    "consent",
    "cookie",
    "device",
    "ip",
    "address_opt",
];

/// Russian 152-FZ / 402-FZ / 125-FZ schema policy for partitioning person `piiPayload` bytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct RuSubjectSchemaPolicy;

impl SubjectSchemaPolicy for RuSubjectSchemaPolicy {
    type BlindIndexFieldKind = BlindIndexFieldKind;

    fn core_allowed_keys(&self) -> &[&str] {
        CORE_STATUTORY_ALLOWED_KEYS
    }

    fn forbidden_nested_operational_tokens(&self) -> &[&str] {
        FORBIDDEN_NESTED_OPERATIONAL_TOKENS
    }

    fn extract_blind_indexes(
        &self,
        core_entries: &[(Zeroizing<String>, ZeroizingPiiValue)],
        opt_entries: &[(Zeroizing<String>, ZeroizingPiiValue)],
    ) -> Vec<(Self::BlindIndexFieldKind, Zeroizing<String>)> {
        let mut out = Vec::new();
        let core_or_opt = |key: &str| {
            find_entry_str(core_entries, key)
                .or_else(|| find_entry_str(opt_entries, key))
                .map(|s| Zeroizing::new(s.to_owned()))
        };
        let opt = |key: &str| find_entry_str(opt_entries, key).map(|s| Zeroizing::new(s.to_owned()));
        if let Some(v) = core_or_opt("snils") {
            out.push((BlindIndexFieldKind::Snils11, v));
        }
        if let Some(v) = core_or_opt("inn").or_else(|| core_or_opt("innFl")) {
            out.push((BlindIndexFieldKind::InnFl12, v));
        }
        if let Some(v) = core_or_opt("passport") {
            out.push((BlindIndexFieldKind::PassportHash, v));
        }
        if let Some(v) = opt("phone").or_else(|| opt("mobilePhone")) {
            out.push((BlindIndexFieldKind::PhoneE164, v));
        }
        if let Some(v) = opt("email").or_else(|| opt("workEmail")) {
            out.push((BlindIndexFieldKind::EmailNorm, v));
        }
        out
    }
}

/// Singleton RU schema policy instance.
pub const RU_SUBJECT_SCHEMA_POLICY: RuSubjectSchemaPolicy = RuSubjectSchemaPolicy;

/// Concrete [`PiiVaultProfile`] binding the universal [`erp_sdk_org::pii_vault`] engine
/// to Russian 152-FZ / RKN-179 / 402-FZ / 125-FZ statutory semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Ru152FzProfile;

impl PiiVaultProfile for Ru152FzProfile {
    type SubjectCategory = SubjectCategory;
    type RetentionBasis = RetentionBasis;
    type HoldBasis = HoldBasis;
    type DestructionReasonCode = DestructionReasonCode;
    type ArchivePurpose = StatutoryArchivePurpose;
    type BlindIndexFieldKind = BlindIndexFieldKind;
    type Signer = Rkn179Signer;
    type BuiltEvidence = Rkn179BuiltEvidence;

    fn crypto_domain() -> PiiCryptoDomain {
        PiiCryptoDomain {
            wrap_aad_prefix: "aifina.pii.wrap.v1".to_owned(),
            index_key_info_prefix: "aifina.pii.bik.v1".to_owned(),
            external_slot_kek_info: "aifina.pii.external_slot_kek.v1".to_owned(),
            worm_history_format: "aifina.pii.worm_history.v1".to_owned(),
            retention_mandate_schema: "aifina.pii.scheduled_retention_mandate.v1".to_owned(),
        }
    }

    fn system_identifier() -> &'static str {
        ISPDN_IDENTIFIER
    }

    fn act_number_prefix() -> &'static str {
        "ACT-RKN179-"
    }

    fn problem_prefix() -> &'static str {
        "aifina"
    }

    fn blind_index_sql_label(kind: Self::BlindIndexFieldKind) -> &'static str {
        kind.as_sql()
    }

    fn canonicalize_blind_index(
        kind: Self::BlindIndexFieldKind,
        raw: &str,
    ) -> Result<String, PiiVaultError> {
        canonicalize_field(kind, raw)
    }

    fn is_litigation_hold(basis: Self::HoldBasis) -> bool {
        matches!(basis, HoldBasis::LitigationHold)
    }

    fn consent_revoked_reason() -> Self::DestructionReasonCode {
        DestructionReasonCode::ConsentRevoked215
    }

    fn retention_expired_reason() -> Self::DestructionReasonCode {
        DestructionReasonCode::RetentionExpired
    }

    fn validate_core_pii(core_bytes: &[u8]) -> Result<(), PiiVaultError> {
        validate_core_pii_has_no_operational_fields_with_policy(
            core_bytes,
            &RU_SUBJECT_SCHEMA_POLICY,
        )
    }

    fn extract_evidence_meta(evidence: &Self::BuiltEvidence) -> DestructionEvidenceMeta {
        DestructionEvidenceMeta {
            pdfa_blob_ref: evidence.pdfa_blob_ref.clone(),
            signature_blob_ref: evidence.signature_blob_ref.clone(),
            journal_extract_blob_ref: evidence.journal_extract_blob_ref.clone(),
            pdfa_sha256_hex: evidence.pdfa_sha256_hex.clone(),
            signature_sha256_hex: evidence.signature_sha256_hex.clone(),
            journal_extract_jcs: evidence.journal_extract_jcs.clone(),
            retain_act_until: evidence.retain_act_until.clone(),
        }
    }
}

/// Phase-3 [`DestructionEvidenceBuilder`] producing RKN Order No. 179 PDF/A-2u destruction acts.
pub struct Rkn179EvidenceBuilder {
    renderer: Arc<dyn DocumentRenderPort>,
    signing_key: SigningKey,
    operator: Rkn179EntityDetails,
    processor: Option<Rkn179EntityDetails>,
    signer_mode: Rkn179SignerEvidenceMode,
}

impl Rkn179EvidenceBuilder {
    /// Constructs a new RKN-179 evidence builder wrapping an AiFina [`DocumentRenderPort`].
    #[must_use]
    pub fn new(
        renderer: Arc<dyn DocumentRenderPort>,
        signing_key: SigningKey,
        operator: Rkn179EntityDetails,
        processor: Option<Rkn179EntityDetails>,
        signer_mode: Rkn179SignerEvidenceMode,
    ) -> Self {
        Self {
            renderer,
            signing_key,
            operator,
            processor,
            signer_mode,
        }
    }
}

impl DestructionEvidenceBuilder<Ru152FzProfile> for Rkn179EvidenceBuilder {
    fn build_and_custody<'a>(
        &'a self,
        input: &'a DestructionEvidenceInput<Ru152FzProfile>,
        _renderer: &'a dyn SdkDocumentRenderPort<String>,
        custody: &'a dyn FileCustodyPort,
    ) -> BoxFuture<'a, Result<Rkn179BuiltEvidence, PiiVaultError>> {
        Box::pin(async move {
            let rkn_input = Rkn179ActInput {
                org_id: input.org_id.clone(),
                operation_id: input.operation_id.clone(),
                act_number: input.act_number.clone(),
                subject_id: input.subject_id.clone(),
                destroyed_slot: input.destroyed_slot,
                destroyed_key_sha256: input.destroyed_key_sha256.clone(),
                reason_code: input.reason_code,
                destroyed_date_utc: input.destroyed_date_utc.clone(),
                destroyed_at_utc_iso: input.destroyed_at_utc_iso.clone(),
                journal_audit_record_id: input.journal_audit_record_id.clone(),
                operator: self.operator.clone(),
                processor: self.processor.clone(),
                signers: input.signers.clone(),
                signer_mode: self.signer_mode,
            };
            build_and_custody_rkn179_evidence(
                &rkn_input,
                self.renderer.as_ref(),
                custody,
                &self.signing_key,
            )
            .await
        })
    }
}

/// Minimal placeholder implementing `erp_sdk_ports::DocumentRenderPort<String>` for
/// [`erp_sdk_org::pii_vault::PiiVaultService`]; actual RKN-179 rendering always executes through
/// [`Rkn179EvidenceBuilder`] using the caller's `aifina_ports::DocumentRenderPort`.
pub(crate) struct UnusedSdkRenderer;

impl SdkDocumentRenderPort<String> for UnusedSdkRenderer {
    fn render_pdf<'a>(
        &'a self,
        _request: &'a PdfRenderRequest<String>,
    ) -> BoxFuture<'a, Result<PdfArtifact, ProblemDetails>> {
        Box::pin(async move {
            Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "RKN-179 rendering must go through Rkn179EvidenceBuilder",
            ))
        })
    }

    fn export_tabular_xlsx<'a>(
        &'a self,
        _spec: &'a TabularExportSpec,
        _rows: &'a [Vec<String>],
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async move {
            Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "tabular XLSX export unsupported on PII vault renderer bridge",
            ))
        })
    }
}
