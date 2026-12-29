//! Holding VGO policy loaded from signed `.atcp` (`holding_policy.json`).

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, RationalRate, RoundingMode};
use aifina_sdk::aifina_sdk_tax_core::domain::pack::{Archive, PackData};

use crate::domain::HoldingAccountMap;

pub(crate) fn bad_pack(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_pack_data", detail.to_string()).with_status(422)
}

/// Typed RU holding VGO policy parsed from `PackData::catalog_attrs["holding_policy"]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuHoldingPolicy {
    /// Complete RU VGO account role mapping (`91.02.VGO_VAT`, `41.VGO_URP`, `45.VGO_URP`, `83.CTA`, etc.).
    pub accounts: HoldingAccountMap,
    /// OSNO standard VAT rate (`22/100`).
    pub osno_vat_rate: RationalRate,
    /// USN 5% VAT rate (`5/100`).
    pub usn_vat_5_rate: RationalRate,
    /// USN 7% VAT rate (`7/100`).
    pub usn_vat_7_rate: RationalRate,
    /// Default art. 170 p. 4 deductible share (`60/100`).
    pub art170_p4_default_deductible: RationalRate,
    /// Explicit rounding mode for VAT / tax rules.
    pub tax_rounding: RoundingMode,
    /// Explicit rounding mode for IAS 21 translation (`83.CTA`).
    pub ias21_cta_rounding: RoundingMode,
    /// Explicit rounding mode for NCI attribution (`99.NCI` / `84.NCI`).
    pub nci_rounding: RoundingMode,
}

fn req<'a>(sec: &'a BTreeMap<String, String>, key: &str) -> Result<&'a str, ProblemDetails> {
    sec.get(key)
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| bad_pack(format!("missing holding_policy key `{key}`")))
}

fn parse_rate(raw: &str) -> Result<RationalRate, ProblemDetails> {
    let (n, d) = raw
        .split_once('/')
        .ok_or_else(|| bad_pack(format!("invalid rate `{raw}`")))?;
    RationalRate::new(n.parse().map_err(bad_pack)?, d.parse().map_err(bad_pack)?).map_err(bad_pack)
}

fn parse_rounding(raw: &str) -> Result<RoundingMode, ProblemDetails> {
    match raw {
        "HALF_UP" => Ok(RoundingMode::HalfUp),
        "HALF_EVEN" => Ok(RoundingMode::HalfEven),
        "FLOOR" => Ok(RoundingMode::Floor),
        "CEIL" => Ok(RoundingMode::Ceil),
        "WHOLE_UNIT_HALF_UP" => Ok(RoundingMode::WholeUnitHalfUp),
        other => Err(bad_pack(format!("unknown rounding `{other}`"))),
    }
}

impl RuHoldingPolicy {
    /// Parses [`RuHoldingPolicy`] directly from a verified [`Archive`].
    pub fn from_archive(archive: &Archive) -> Result<Self, ProblemDetails> {
        let (_, pack) = archive.parse()?;
        Self::from_pack_data(&pack)
    }

    /// Parses [`RuHoldingPolicy`] from `PackData::catalog_attrs["holding_policy"]`.
    pub fn from_pack_data(pack: &PackData) -> Result<Self, ProblemDetails> {
        let grp = pack
            .catalog_attrs
            .get("holding_policy")
            .ok_or_else(|| bad_pack("missing holding_policy"))?;
        let acc = grp
            .get("accounts")
            .ok_or_else(|| bad_pack("missing holding_policy.accounts"))?;
        let reg = grp
            .get("regimes")
            .ok_or_else(|| bad_pack("missing holding_policy.regimes"))?;
        let rnd = grp
            .get("rounding")
            .ok_or_else(|| bad_pack("missing holding_policy.rounding"))?;
        Ok(Self {
            accounts: HoldingAccountMap::from_str_map(acc)?,
            osno_vat_rate: parse_rate(req(reg, "osno_vat_rate")?)?,
            usn_vat_5_rate: parse_rate(req(reg, "usn_vat_5_rate")?)?,
            usn_vat_7_rate: parse_rate(req(reg, "usn_vat_7_rate")?)?,
            art170_p4_default_deductible: parse_rate(req(reg, "art170_p4_default_deductible")?)?,
            tax_rounding: parse_rounding(req(rnd, "tax_rounding")?)?,
            ias21_cta_rounding: parse_rounding(req(rnd, "ias21_cta_rounding")?)?,
            nci_rounding: parse_rounding(req(rnd, "nci_rounding")?)?,
        })
    }
}
