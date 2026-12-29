//! Russian 152-FZ statutory enum types paired with universal [`erp_sdk_org::pii_vault::types`].

use serde::{Deserialize, Serialize};

pub use erp_sdk_org::pii_vault::types::{
    CipherSlot, DEFAULT_DESTRUCTION_METHOD as CANONICAL_DESTRUCTION_METHOD, DestructionSlot,
    KeySlot, PiiVaultError, VaultStatus,
};

/// Canonical ISPDn identifier recorded in RKN Order 179 acts and journal extracts.
pub const ISPDN_IDENTIFIER: &str = "AiFina-ISPDn-v2";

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
