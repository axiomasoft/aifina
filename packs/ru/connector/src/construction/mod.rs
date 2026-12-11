//! RU construction statutory policy loader (`packs/ru/release/construction_policy.json`).

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, ProblemDetails, RationalRate, RoundingMode};
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, PinnedMonthClosePolicy, VatFallbacks,
};
use aifina_tax::domain::pack::PackData;

use crate::bad_pack;

/// Jurisdiction-neutral construction domain types re-exported for store adapters.
pub use aifina_config_construction::domain;
/// RSBU posting plan builders for PBU 2/2008, KS-2/KS-3, retainage, and M-15 tolling.
pub mod posting;
#[cfg(test)]
mod smoke;

/// Dated RU construction policy loaded strictly from signed `PackData`.
#[derive(Debug, Clone)]
pub struct RuConstructionPolicy<'a> {
    accounts: &'a BTreeMap<String, String>,
    attrs: &'a BTreeMap<String, String>,
    /// Output VAT rate effective for the policy year (`22/100` in 2026, `20/100` in 2025).
    pub vat_rate: RationalRate,
    /// Prior-year VAT rate (`20/100`).
    pub prior_vat_rate: RationalRate,
    /// Combined corporate profit tax rate (`25/100`).
    pub profit_tax_rate: RationalRate,
    /// Federal profit tax share (`8/100`).
    pub profit_tax_fb_rate: RationalRate,
    /// Regional profit tax share (`17/100`).
    pub profit_tax_rb_rate: RationalRate,
    /// Explicit statutory rounding mode (`RoundingMode::HalfUp`).
    pub rounding: RoundingMode,
}

impl<'a> RuConstructionPolicy<'a> {
    /// Resolves dated RU construction rules from a parsed `.atcp` [`PackData`].
    pub fn from_pack(pack: &'a PackData, date: BusinessDate) -> Result<Self, ProblemDetails> {
        let yr = date.inner().year().to_string();
        let attrs = pack
            .catalog_attrs
            .get("construction_year")
            .and_then(|y| y.get(&yr))
            .ok_or_else(|| bad_pack(&yr))?;
        let num = |k: &str| -> Result<i64, ProblemDetails> {
            attrs
                .get(k)
                .ok_or_else(|| bad_pack(k))?
                .parse()
                .map_err(bad_pack)
        };
        let rt = |n, d| RationalRate::new(num(n)?, num(d)?).map_err(bad_pack);
        let rounding = match attrs.get("rounding").map(String::as_str) {
            Some("HALF_UP") => RoundingMode::HalfUp,
            _ => return Err(bad_pack("rounding")),
        };
        Ok(Self {
            accounts: &pack.accounts,
            attrs,
            vat_rate: rt("vat_rate_num", "vat_rate_den")?,
            prior_vat_rate: rt("prior_vat_rate_num", "prior_vat_rate_den")?,
            profit_tax_rate: rt("profit_tax_rate_num", "profit_tax_rate_den")?,
            profit_tax_fb_rate: rt("profit_tax_fb_num", "profit_tax_fb_den")?,
            profit_tax_rb_rate: rt("profit_tax_rb_num", "profit_tax_rb_den")?,
            rounding,
        })
    }

    /// Resolves a signed RSBU account code by logical role name.
    pub fn account(&self, role: &str) -> Result<&'a str, ProblemDetails> {
        let found = self.attrs.get(role).or_else(|| self.accounts.get(role));
        found.map(String::as_str).ok_or_else(|| bad_pack(role))
    }

    /// Resolves a signed KVO code by policy key (`kvo_shipment` or `kvo_ukd`).
    pub fn kvo(&self, key: &str) -> Result<&'a str, ProblemDetails> {
        self.attrs
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| bad_pack(key))
    }

    /// Builds a [`PinnedMonthClosePolicy`] for `Pbu18BalanceService`.
    pub fn pbu18_policy(&self, sha: &str) -> Result<PinnedMonthClosePolicy, ProblemDetails> {
        let z = RationalRate::new(0, 1).map_err(bad_pack)?;
        let keys = [
            "deferred_tax_pnl",
            "deferred_tax_oci",
            "retained_earnings",
            "uncovered_loss",
            "deferred_tax_asset",
            "deferred_tax_liability",
        ];
        let mut pairs = Vec::with_capacity(keys.len());
        for k in keys {
            pairs.push((k, self.account(k)?));
        }
        let r = self.rounding;
        Ok(PinnedMonthClosePolicy {
            force_period_cost_from: BusinessDate::parse("2026-01-01").map_err(bad_pack)?,
            direct_costing_enabled: false,
            vat_fallbacks: VatFallbacks::default(),
            transit_max_business_days: 5,
            vat_barrier_threshold: z,
            loss_carryforward_cap: z,
            profit_tax_fb_rate: self.profit_tax_fb_rate,
            profit_tax_rb_rate: self.profit_tax_rb_rate,
            normative_fot_cap_rate: z,
            normative_rev_cap_rate: z,
            rounding: r,
            loss_carryforward_rounding: r,
            normative_fot_rounding: r,
            normative_rev_rounding: r,
            special_tax_regime: false,
            vat_5pct_rule_enabled: false,
            vat_os_monthly_proportion: false,
            pack_sha256: sha.to_owned(),
            rule_snapshot_hash: sha.to_owned(),
            roles: MonthCloseAccountRoles::from_pairs(&pairs),
        })
    }
}
