//! Core enums and error types for the 152-FZ PII Vault (`ADR-013`, `P2.5`).

use aifina_core::ProblemDetails;
use aifina_ports::RetentionKeyringError;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Canonical ISPDn identifier recorded in RKN Order 179 acts and journal extracts.
pub const ISPDN_IDENTIFIER: &str = "AiFina-ISPDn-v2";

/// Canonical destruction method string for RKN Order 179 evidence.
pub const CANONICAL_DESTRUCTION_METHOD: &str =
    "Cryptographic key destruction (XChaCha20-Poly1305 DEK zeroization) + blind index purge";

/// Subject classification in `pii_vault_subject.subject_category`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SubjectCategory {
    /// Employee (50/75y 125-FZ HR archive).
    Employee,
    /// Civil-law contractor (`ГПХ`, 402-FZ / NK 5y).
    GphContractor,
    /// Sole proprietor (`ИП`).
    SoleProprietor,
    /// Retail B2C client.
    B2cClient,
    /// Unhired job candidate (`CANDIDATE_30D`).
    Candidate,
    /// MChD / UKЭП signer.
    MchdSigner,
}

impl SubjectCategory {
    /// Database CHECK string literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Employee => "EMPLOYEE",
            Self::GphContractor => "GPH_CONTRACTOR",
            Self::SoleProprietor => "SOLE_PROPRIETOR",
            Self::B2cClient => "B2C_CLIENT",
            Self::Candidate => "CANDIDATE",
            Self::MchdSigner => "MCHD_SIGNER",
        }
    }
}

/// Lifecycle state of `pii_vault_subject.vault_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VaultStatus {
    /// Active subject: both `CORE_PII` and `OPERATIONAL_PII` accessible under `pii.subject.read`.
    Active,
    /// Consent revoked under legal hold: `OPT_OPERATIONAL_DEK` destroyed, `CORE_PII` archive-only.
    RestrictedLegalHold,
    /// Terminal state: all DEKs destroyed, ciphertexts NULL, 0 blind indexes, WORM act recorded.
    CryptoShredded,
}

impl VaultStatus {
    /// Database CHECK string literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::RestrictedLegalHold => "RESTRICTED_LEGAL_HOLD",
            Self::CryptoShredded => "CRYPTO_SHREDDED",
        }
    }
}

/// Statutory retention basis (`pii_vault_subject.max_retention_basis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RetentionBasis {
    /// 30 days for rejected candidate (152-FZ).
    Candidate30d,
    /// 3 years consent basis.
    PdnConsent3y,
    /// 5 years primary accounting & tax records (402-FZ / NK RF).
    Fz402Nk5y,
    /// 6 years insurance contributions (Rosarchiv Order 236).
    Pri236Ins6y,
    /// 15 years loss carryforward.
    NkLoss15y,
    /// Event-driven Art. 283 NK RF loss carryforward hold.
    Nk283LossCarryforward,
    /// Event-driven 5 years post fixed-asset exit hold.
    FixedAsset5yPostExit,
    /// Event-driven Art. 89 / 93 NK RF tax audit hold.
    TaxAuditArt8993Hold,
    /// 50 years HR archive (125-FZ Art. 22.1, post-2003).
    Fz125Hr50y,
    /// 75 years HR archive (125-FZ Art. 22.1, pre-2003).
    Fz125Hr75y,
}

impl RetentionBasis {
    /// Database CHECK string literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Candidate30d => "CANDIDATE_30D",
            Self::PdnConsent3y => "PDN_CONSENT_3Y",
            Self::Fz402Nk5y => "FZ402_NK_5Y",
            Self::Pri236Ins6y => "PRI236_INS_6Y",
            Self::NkLoss15y => "NK_LOSS_15Y",
            Self::Nk283LossCarryforward => "NK283_LOSS_CARRYFORWARD",
            Self::FixedAsset5yPostExit => "FIXED_ASSET_5Y_POST_EXIT",
            Self::TaxAuditArt8993Hold => "TAX_AUDIT_ART89_93_HOLD",
            Self::Fz125Hr50y => "FZ125_HR_50Y",
            Self::Fz125Hr75y => "FZ125_HR_75Y",
        }
    }

    /// Decodes a persisted retention basis using the same labels as the database writer.
    pub fn from_sql(label: &str) -> Result<Self, PiiVaultError> {
        [
            Self::Candidate30d,
            Self::PdnConsent3y,
            Self::Fz402Nk5y,
            Self::Pri236Ins6y,
            Self::NkLoss15y,
            Self::Nk283LossCarryforward,
            Self::FixedAsset5yPostExit,
            Self::TaxAuditArt8993Hold,
            Self::Fz125Hr50y,
            Self::Fz125Hr75y,
        ]
        .into_iter()
        .find(|basis| basis.as_sql() == label)
        .ok_or_else(|| {
            PiiVaultError::Storage("unknown pii_vault_subject.max_retention_basis".into())
        })
    }
}

/// Event-driven hold basis (`pii_vault_retention_hold.hold_basis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HoldBasis {
    /// Art. 283 NK RF loss carryforward.
    Nk283LossCarryforward,
    /// Fixed asset 5 years post-exit.
    FixedAsset5yPostExit,
    /// Art. 89 / 93 NK RF tax audit.
    TaxAuditArt8993Hold,
    /// Litigation / court hold (early release subject to `SOD-10`).
    LitigationHold,
}

impl HoldBasis {
    /// Database CHECK string literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Nk283LossCarryforward => "NK283_LOSS_CARRYFORWARD",
            Self::FixedAsset5yPostExit => "FIXED_ASSET_5Y_POST_EXIT",
            Self::TaxAuditArt8993Hold => "TAX_AUDIT_ART89_93_HOLD",
            Self::LitigationHold => "LITIGATION_HOLD",
        }
    }
}

/// Per-subject DEK slot (`pii_vault_key.key_slot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum KeySlot {
    /// Statutory core DEK protected by 402-FZ / 125-FZ / NK holds.
    CoreStatutoryDek,
    /// Operational DEK destroyed immediately upon 152-FZ consent withdrawal.
    OptOperationalDek,
}

impl KeySlot {
    /// Database CHECK string literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::CoreStatutoryDek => "CORE_STATUTORY_DEK",
            Self::OptOperationalDek => "OPT_OPERATIONAL_DEK",
        }
    }

    /// Corresponding payload cipher slot.
    #[must_use]
    pub const fn cipher_slot(self) -> CipherSlot {
        match self {
            Self::CoreStatutoryDek => CipherSlot::CorePii,
            Self::OptOperationalDek => CipherSlot::OperationalPii,
        }
    }
}

/// Payload container slot (`pii_vault_cipher.cipher_slot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CipherSlot {
    /// Statutory core PII payload (bound strictly to `CORE_STATUTORY_DEK`).
    CorePii,
    /// Operational PII payload (bound strictly to `OPT_OPERATIONAL_DEK`).
    OperationalPii,
}

impl CipherSlot {
    /// Database CHECK string literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::CorePii => "CORE_PII",
            Self::OperationalPii => "OPERATIONAL_PII",
        }
    }

    /// Required key slot for slot-to-payload binding.
    #[must_use]
    pub const fn required_key_slot(self) -> KeySlot {
        match self {
            Self::CorePii => KeySlot::CoreStatutoryDek,
            Self::OperationalPii => KeySlot::OptOperationalDek,
        }
    }
}

/// Destruction scope recorded in `pii_vault_destruction_act.destroyed_slot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DestructionSlot {
    /// Partial destruction of operational slot only (consent withdrawal under legal hold).
    OptOperationalDek,
    /// Complete destruction of all subject keys, ciphertexts, and blind indexes.
    AllSubjectKeys,
}

impl DestructionSlot {
    /// Database CHECK string literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::OptOperationalDek => "OPT_OPERATIONAL_DEK",
            Self::AllSubjectKeys => "ALL_SUBJECT_KEYS",
        }
    }
}

/// Statutory reason for destruction (`pii_vault_destruction_act.destruction_reason_code`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DestructionReasonCode {
    /// 152-FZ Art. 21(5) consent withdrawal.
    ConsentRevoked215,
    /// 152-FZ Art. 21(4) processing purpose achieved.
    PurposeAchieved214,
    /// Statutory retention period expired.
    RetentionExpired,
}

impl DestructionReasonCode {
    /// Database CHECK string literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::ConsentRevoked215 => "CONSENT_REVOKED_21_5",
            Self::PurposeAchieved214 => "PURPOSE_ACHIEVED_21_4",
            Self::RetentionExpired => "RETENTION_EXPIRED",
        }
    }
}

/// Allowed statutory purposes for reading `CORE_PII` of a `RESTRICTED_LEGAL_HOLD` subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StatutoryArchivePurpose {
    /// 6-NDFL tax filing.
    Ndfl6Report,
    /// EFS-1 SFR filing.
    Efs1Report,
    /// Response to FNS Art. 93 demand.
    FnsDemandArt93,
    /// Statutory HR archive inspection (125-FZ).
    Archive125FzInspection,
    /// Court / litigation evidentiary response.
    LitigationEvidence,
}

/// Domain errors for `aifina-org::pii_vault`.
#[derive(Debug, Error)]
pub enum PiiVaultError {
    /// Active 402-FZ / 125-FZ / NK RF / litigation hold blocks full destruction (`HTTP 423`).
    #[error("legal hold locked: {0}")]
    LegalHoldLocked(String),

    /// AI actor attempted a forbidden `pii.subject.shred` or restricted-subject read (`HTTP 403`).
    #[error("AI execution forbidden: {0}")]
    AiExecutionForbidden(String),

    /// Authorization or human MFA check failed (`HTTP 403`).
    #[error("access forbidden: {0}")]
    Forbidden(String),

    /// `SOD-10` violation (litigation hold lifter cannot shred the same subject, `HTTP 403`).
    #[error("SOD-10 violation: {0}")]
    Sod10Violation(String),

    /// Subject or key is fenced by an in-flight destruction operation (`HTTP 409`).
    #[error("subject slot fenced by pending destruction operation '{0}'")]
    DestructionPendingFence(String),

    /// Subject or key is already terminally shredded (`HTTP 409`).
    #[error("subject or key is already crypto-shredded: {0}")]
    AlreadyShredded(String),

    /// Cryptographic authentication, nonce, or AAD verification failure.
    #[error("cryptographic failure: {0}")]
    Crypto(String),

    /// External retention keyring error.
    #[error("external retention keyring error: {0}")]
    Keyring(#[from] RetentionKeyringError),

    /// Invalid blind-index input or checksum failure (`HTTP 422`).
    #[error("invalid PII identifier: {0}")]
    InvalidIdentifier(String),

    /// WORM history missing, tampered, or stale during restore/import replay (fail-closed!).
    #[error("unverifiable WORM destruction history (service remains closed): {0}")]
    WormHistoryUnverifiable(String),

    /// RKN Order 179 evidence verification failed.
    #[error("RKN-179 evidence verification failed: {0}")]
    EvidenceVerification(String),

    /// The subject is absent from the queried organization or restored snapshot.
    #[error("vault storage or audit failure: {0}")]
    SubjectNotFound(String),

    /// Audit read or storage backend failure (fail-closed).
    #[error("vault storage or audit failure: {0}")]
    Storage(String),

    /// Structured RFC 9457 ProblemDetails pass-through.
    #[error("{0:?}")]
    Problem(Box<ProblemDetails>),
}

impl PiiVaultError {
    /// Converts a [`PiiVaultError`] into a canonical RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn to_problem_details(&self) -> ProblemDetails {
        match self {
            Self::LegalHoldLocked(msg) => {
                aifina_core::problem_from_code("aifina.archive.legal_hold_locked", msg.clone())
            }
            Self::AiExecutionForbidden(msg) => {
                ProblemDetails::from_code("aifina.auth.ai_execution_forbidden", msg.clone())
            }
            Self::Forbidden(msg) => {
                ProblemDetails::from_code("aifina.auth.permission_denied", msg.clone())
            }
            Self::Sod10Violation(msg) => {
                ProblemDetails::from_code("aifina.auth.sod_conflict", msg.clone())
            }
            Self::DestructionPendingFence(op) => ProblemDetails::from_code(
                "aifina.idempotency.command_in_progress",
                format!("subject slot fenced while destruction operation {op} is pending"),
            ),
            Self::AlreadyShredded(msg) => {
                aifina_core::problem_from_code("aifina.archive.legal_hold_locked", msg.clone())
                    .with_status(409)
            }
            Self::InvalidIdentifier(msg) => {
                ProblemDetails::from_code("aifina.validation.invalid_payload", msg.clone())
            }
            Self::WormHistoryUnverifiable(msg) => {
                ProblemDetails::from_code("aifina.sys.fenced_reconciliation", msg.clone())
            }
            Self::Crypto(msg)
            | Self::EvidenceVerification(msg)
            | Self::Storage(msg)
            | Self::SubjectNotFound(msg) => {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", msg.clone())
            }
            Self::Keyring(err) => ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("external retention keyring denied key unwrap: {err}"),
            ),
            Self::Problem(prob) => (**prob).clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PiiVaultError, RetentionBasis};

    #[test]
    fn retention_basis_recognizes_only_persisted_labels() -> Result<(), PiiVaultError> {
        use RetentionBasis::*;
        for (label, expected) in [
            ("CANDIDATE_30D", Candidate30d),
            ("PDN_CONSENT_3Y", PdnConsent3y),
            ("FZ402_NK_5Y", Fz402Nk5y),
            ("PRI236_INS_6Y", Pri236Ins6y),
            ("NK_LOSS_15Y", NkLoss15y),
            ("NK283_LOSS_CARRYFORWARD", Nk283LossCarryforward),
            ("FIXED_ASSET_5Y_POST_EXIT", FixedAsset5yPostExit),
            ("TAX_AUDIT_ART89_93_HOLD", TaxAuditArt8993Hold),
            ("FZ125_HR_50Y", Fz125Hr50y),
            ("FZ125_HR_75Y", Fz125Hr75y),
        ] {
            assert_eq!(RetentionBasis::from_sql(label)?, expected);
            assert_eq!(expected.as_sql(), label);
        }
        assert!(matches!(
            RetentionBasis::from_sql("UNRECOGNIZED"),
            Err(PiiVaultError::Storage(_))
        ));
        Ok(())
    }
}
