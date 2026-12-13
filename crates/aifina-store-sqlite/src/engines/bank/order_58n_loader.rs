//! Typed payment rules from the canonical catalog supplied by the content pack.
use aifina_core::{
    BusinessDate, CurrencyCode, ProblemDetails, canonicalize_jcs_bytes, scan_json_strict,
};
use serde::{Deserialize, Serialize};

use crate::engines::bank::bic_key_515::{
    digits, valid_correspondent_account, valid_inn, valid_uin,
};

pub(crate) fn invalid(field: &str) -> ProblemDetails {
    aifina_core::problem_from_code("aifina.bank.payment_58n_invalid", field)
}

/// Payment form boxes retain leading zeroes on the wire.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetFields {
    /// Payer status.
    #[serde(rename = "101")]
    pub status: String,
    /// Payer registration code.
    #[serde(rename = "102")]
    pub payer_kpp: String,
    /// Budget classification.
    #[serde(rename = "104")]
    pub kbk: String,
    /// Municipality.
    #[serde(rename = "105")]
    pub municipality: String,
    /// Payment basis.
    #[serde(rename = "106")]
    pub basis: String,
    /// Tax period.
    #[serde(rename = "107")]
    pub period: String,
    /// Basis document number.
    #[serde(rename = "108")]
    pub document: String,
    /// Basis document date.
    #[serde(rename = "109")]
    pub date: String,
    /// Unique accrual identifier.
    #[serde(rename = "22")]
    pub uin: String,
    /// Payment purpose.
    #[serde(rename = "24")]
    pub purpose: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TreasuryPayee {
    pub(crate) account: String,
    pub(crate) bic: String,
    pub(crate) bank_account: String,
    pub(crate) inn: String,
    pub(crate) kpp: String,
    pub(crate) name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Enp {
    pub(crate) kind: String,
    pub(crate) fields: BudgetFields,
    pub(crate) ufk: TreasuryPayee,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SocialFund {
    administrator: String,
    payer_status: String,
}

/// Active pack rules. For a regional fund the destination is resolved separately.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaymentRules {
    #[serde(rename = "validFrom")]
    pub(crate) valid_from: BusinessDate,
    #[serde(rename = "validTo")]
    pub(crate) valid_to: Option<BusinessDate>,
    pub(crate) currency: CurrencyCode,
    pub(crate) enp: Enp,
    sfr: SocialFund,
    pub(crate) deprecated_payee_kpps: Vec<String>,
    pub(crate) vzs_marker: String,
}

impl PaymentRules {
    /// Decode the catalog entry from an already authenticated pack.
    pub fn from_catalog(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(|e| invalid(&e.to_string()))?;
        let mut value: serde_json::Value =
            serde_json::from_slice(bytes).map_err(|e| invalid(&e.to_string()))?;
        if canonicalize_jcs_bytes(&value).map_err(|e| invalid(&e.to_string()))? != bytes {
            return Err(invalid("noncanonical payment catalog"));
        }
        // Older catalogs predate explicit intervals and cover the initial 58n release.
        if let Some(obj) = value.as_object_mut() {
            obj.entry("validFrom")
                .or_insert_with(|| "2026-04-01".into());
        }
        let rules: Self = serde_json::from_value(value).map_err(|e| invalid(&e.to_string()))?;
        let ufk = &rules.enp.ufk;
        if rules.valid_to.is_some_and(|end| end <= rules.valid_from)
            || !valid_correspondent_account(&ufk.bic, &ufk.bank_account)
            || !digits(&ufk.account, 20)
            || !valid_inn(&ufk.inn)
            || !digits(&ufk.kpp, 9)
            || ufk.name.trim().is_empty()
            || rules.deprecated_payee_kpps.contains(&ufk.kpp)
            || !valid_uin(&rules.enp.fields.uin)
            || rules.vzs_marker.is_empty()
        {
            return Err(invalid("invalid payment catalog requisites"));
        }
        Ok(rules)
    }

    /// Select the payment entry from a pack whose manifest signature the caller verified.
    pub fn from_pack(
        archive: &aifina_parser_sandbox::atcp_archive::PackArchive,
    ) -> Result<Self, ProblemDetails> {
        let bytes = archive
            .files
            .get("catalogs/payment_58n_rules.json")
            .ok_or_else(|| invalid("missing payment catalog"))?;
        Self::from_catalog(bytes)
    }

    /// Load the catalog from the runtime pack asset directory.
    pub fn bundled() -> Result<Self, ProblemDetails> {
        let bytes = crate::engines::load_pack_asset("catalogs/payment_58n_rules.json")?;
        Self::from_catalog(&bytes)
    }

    /// Identify regional fund payments from the catalog's administrator and payer status.
    pub fn is_sfr_payment(&self, kbk: &str, payer_status: &str) -> bool {
        digits(kbk, 20)
            && kbk.starts_with(&self.sfr.administrator)
            && payer_status == self.sfr.payer_status
    }
}
