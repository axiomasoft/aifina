//! Shared Dual-DB pack and regime policy assembler for `MonthCloseDAG`.
//!
//! Guarantees that PostgreSQL 19 and SQLite 3.54+ STRICT resolve every statutory month-close rule
//! from a single verified content package and applicable organization regime (never mixing rules
//! across competing packs or regimes), while preserving each rule's explicit [`RoundingMode`].

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, ProblemDetails, RationalRate, RoundingMode, jcs_sha256_hex};
use serde_json::Value;

use crate::domain::month_close::stages_tax::combine_rates;
use crate::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, OrgClosePolicyElections, PinnedMonthClosePolicy,
};

/// Mandatory statutory rule codes resolved for every month-close policy snapshot.
pub const REQUIRED_CLOSE_TAX_CODES: [&str; 8] = [
    "PROFIT_TAX",
    "PROFIT_TAX_FB",
    "PROFIT_TAX_RB",
    "VAT_170_BARRIER",
    "LOSS_CARRYFORWARD_CAP",
    "FSBU10_FORCE_PERIOD_COST",
    "NORMATIVE_4PCT_FOT",
    "NORMATIVE_1PCT_REV",
];

/// Organization-level binding to an installed verified tax pack and/or regime resolved from DB.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgPackBinding {
    /// Active installed or pinned package digest (`manifest_hash` / `content_sha256`).
    pub pack_sha256: Option<String>,
    /// Active filing-unit or organization-configured tax regime code.
    pub regime_code: Option<String>,
}

impl OrgPackBinding {
    /// Fills any unset fields from `core_organization.settings` JSON (`packSha256`, `taxRegimeCode`).
    pub fn apply_org_settings_fallback(&mut self, settings_raw: Option<&str>) {
        let Some(val) = settings_raw.and_then(|s| serde_json::from_str::<Value>(s).ok()) else {
            return;
        };
        if self.pack_sha256.is_none() {
            self.pack_sha256 = val["packSha256"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        if self.regime_code.is_none() {
            self.regime_code = val["taxRegimeCode"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
    }

    /// Extracts `packSha256` from `fin_statutory_policy_version.policy_jcs` when unset.
    pub fn apply_statutory_policy_jcs_fallback(&mut self, policy_jcs: Option<&str>) {
        if self.pack_sha256.is_some() {
            return;
        }
        if let Some(val) = policy_jcs.and_then(|s| serde_json::from_str::<Value>(s).ok()) {
            self.pack_sha256 = val["packSha256"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
    }
}

/// One candidate `tax_rule` joined with `regc_package` effective on `as_of` for `(org_id IS NULL OR org_id = $org)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackRuleCandidate {
    /// Rule ULID (`tax_...`).
    pub id: String,
    /// Statutory tax code (`PROFIT_TAX`, `NORMATIVE_4PCT_FOT`, ...).
    pub tax_code: String,
    /// Optional regime code on the rule (`None` means regime-independent within its package).
    pub regime_code: Option<String>,
    /// Effective start date (`YYYY-MM-DD`).
    pub valid_from: String,
    /// Rational rate numerator.
    pub rate_num: i64,
    /// Rational rate denominator (`> 0`).
    pub rate_den: i64,
    /// Explicit rounding mode string (`HALF_UP`, `HALF_EVEN`, `FLOOR`, `CEIL`, `WHOLE_UNIT_HALF_UP`).
    pub rounding_mode: String,
    /// Rule priority.
    pub priority: i64,
    /// Whether `tax_rule.org_id` is bound to this organization (`true`) vs global (`false`).
    pub is_org_scoped: bool,
    /// `regc_package.id`.
    pub content_package_id: String,
    /// `regc_package.manifest_hash`.
    pub pack_sha256: String,
}

fn err_422(code: &str, msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, msg.into()).with_status(422)
}

fn parse_rounding(raw: &str) -> Result<RoundingMode, ProblemDetails> {
    match raw {
        "HALF_UP" => Ok(RoundingMode::HalfUp),
        "HALF_EVEN" => Ok(RoundingMode::HalfEven),
        "FLOOR" => Ok(RoundingMode::Floor),
        "CEIL" => Ok(RoundingMode::Ceil),
        "WHOLE_UNIT_HALF_UP" => Ok(RoundingMode::WholeUnitHalfUp),
        o => Err(err_422(
            "aifina.ledger.invalid_tax_pack_rule",
            format!("unsupported rounding_mode `{o}`"),
        )),
    }
}

#[derive(Clone)]
struct ParsedRule<'a> {
    cand: &'a PackRuleCandidate,
    rate: RationalRate,
    rounding: RoundingMode,
}

/// Resolves a cohesive single-pack, single-regime [`PinnedMonthClosePolicy`] from candidate rules.
pub fn assemble_pinned_close_policy(
    as_of: BusinessDate,
    elections: OrgClosePolicyElections,
    roles: MonthCloseAccountRoles,
    binding: &OrgPackBinding,
    candidates: &[PackRuleCandidate],
) -> Result<PinnedMonthClosePolicy, ProblemDetails> {
    elections.validate()?;
    let target_pack = binding.pack_sha256.as_deref();
    let target_regime = binding
        .regime_code
        .as_deref()
        .or(elections.tax_regime_code.as_deref());

    let mut by_pkg: BTreeMap<(&str, &str), Vec<ParsedRule<'_>>> = BTreeMap::new();
    for c in candidates {
        if !REQUIRED_CLOSE_TAX_CODES.contains(&c.tax_code.as_str()) {
            continue;
        }
        if let Some(sha) = target_pack
            && c.pack_sha256 != sha
        {
            continue;
        }
        if let Some(reg) = target_regime
            && c.regime_code.as_deref().is_some_and(|r| r != reg)
        {
            continue;
        }
        let rate = RationalRate::new(c.rate_num, c.rate_den)
            .map_err(|e| err_422("aifina.ledger.invalid_tax_pack_rule", e.to_string()))?;
        let rounding = parse_rounding(&c.rounding_mode)?;
        by_pkg
            .entry((c.content_package_id.as_str(), c.pack_sha256.as_str()))
            .or_default()
            .push(ParsedRule {
                cand: c,
                rate,
                rounding,
            });
    }

    type RuleMap<'a> = BTreeMap<&'a str, ParsedRule<'a>>;
    let mut complete_bundles: Vec<(&str, Option<&str>, bool, RuleMap<'_>)> = Vec::new();
    let mut best_partial: Option<RuleMap<'_>> = None;

    for ((_pkg_id, pack_sha), pkg_rules) in &by_pkg {
        let mut regimes: BTreeSet<Option<&str>> = pkg_rules
            .iter()
            .filter_map(|r| r.cand.regime_code.as_deref().map(Some))
            .collect();
        if let Some(reg) = target_regime {
            regimes.insert(Some(reg));
        }
        if regimes.is_empty() {
            regimes.insert(None);
        }
        for reg_slice in regimes {
            let mut selected: RuleMap<'_> = BTreeMap::new();
            let mut slice_rules: Vec<&ParsedRule<'_>> = pkg_rules
                .iter()
                .filter(|r| match (reg_slice, r.cand.regime_code.as_deref()) {
                    (_, None) => true,
                    (Some(want), Some(have)) => want == have,
                    (None, Some(_)) => false,
                })
                .collect();
            slice_rules.sort_by(|a, b| {
                b.cand
                    .is_org_scoped
                    .cmp(&a.cand.is_org_scoped)
                    .then_with(|| {
                        b.cand
                            .regime_code
                            .is_some()
                            .cmp(&a.cand.regime_code.is_some())
                    })
                    .then_with(|| b.cand.priority.cmp(&a.cand.priority))
                    .then_with(|| b.cand.valid_from.cmp(&a.cand.valid_from))
                    .then_with(|| b.cand.id.cmp(&a.cand.id))
            });
            for r in slice_rules {
                selected
                    .entry(r.cand.tax_code.as_str())
                    .or_insert_with(|| r.clone());
            }
            if REQUIRED_CLOSE_TAX_CODES
                .iter()
                .all(|req| selected.contains_key(req))
            {
                let has_org = selected.values().any(|r| r.cand.is_org_scoped);
                complete_bundles.push((pack_sha, reg_slice, has_org, selected));
            } else if best_partial
                .as_ref()
                .is_none_or(|p| selected.len() > p.len())
            {
                best_partial = Some(selected);
            }
        }
    }

    if complete_bundles.iter().any(|b| b.2) {
        complete_bundles.retain(|b| b.2);
    }
    if complete_bundles.is_empty() {
        let missing = REQUIRED_CLOSE_TAX_CODES
            .into_iter()
            .find(|req| best_partial.as_ref().is_none_or(|m| !m.contains_key(req)))
            .unwrap_or(REQUIRED_CLOSE_TAX_CODES[0]);
        return Err(err_422(
            "aifina.ledger.missing_tax_pack_rule",
            format!("verified tax pack rule `{missing}` missing as of {as_of}"),
        ));
    }
    if complete_bundles.len() > 1 {
        return Err(err_422(
            "aifina.ledger.ambiguous_tax_pack",
            format!(
                "multiple verified tax packs/regimes ({}) match as of {as_of}; bind organization pack or taxRegimeCode",
                complete_bundles.len()
            ),
        ));
    }

    let (pack_sha, _reg, _has_org, rules) = complete_bundles.remove(0);
    let pt = &rules["PROFIT_TAX"];
    let fb = &rules["PROFIT_TAX_FB"];
    let rb = &rules["PROFIT_TAX_RB"];
    let sum_r = combine_rates(fb.rate, rb.rate)?;
    if i128::from(sum_r.num()) * i128::from(pt.rate.den())
        != i128::from(pt.rate.num()) * i128::from(sum_r.den())
    {
        return Err(err_422(
            "aifina.ledger.invalid_tax_pack_rule",
            "PROFIT_TAX_FB + PROFIT_TAX_RB != PROFIT_TAX in verified tax pack",
        ));
    }
    let fsbu10_from = BusinessDate::parse(&rules["FSBU10_FORCE_PERIOD_COST"].cand.valid_from)
        .map_err(|e| err_422("aifina.ledger.invalid_tax_pack_rule", e.to_string()))?;
    type RuleKey<'a> = (&'a str, &'a str, Option<&'a str>, &'a str);
    type RuleVal<'a> = (i64, i64, &'a str, &'a str);
    let snap_tuple: Vec<(RuleKey<'_>, RuleVal<'_>)> = rules
        .iter()
        .map(|(k, v)| {
            (
                (
                    *k,
                    v.cand.id.as_str(),
                    v.cand.regime_code.as_deref(),
                    v.cand.valid_from.as_str(),
                ),
                (
                    v.rate.num(),
                    v.rate.den(),
                    v.cand.rounding_mode.as_str(),
                    v.cand.pack_sha256.as_str(),
                ),
            )
        })
        .collect();
    let rule_snapshot_hash = jcs_sha256_hex(&(&snap_tuple, &elections, &roles.bindings))
        .map_err(|e| ProblemDetails::from_code("aifina.ledger.storage_error", e.to_string()))?;
    let pol = PinnedMonthClosePolicy {
        force_period_cost_from: fsbu10_from,
        direct_costing_enabled: elections.direct_costing_enabled,
        vat_fallbacks: elections.vat_fallbacks,
        transit_max_business_days: elections.transit_max_business_days,
        vat_barrier_threshold: rules["VAT_170_BARRIER"].rate,
        loss_carryforward_cap: rules["LOSS_CARRYFORWARD_CAP"].rate,
        profit_tax_fb_rate: fb.rate,
        profit_tax_rb_rate: rb.rate,
        normative_fot_cap_rate: rules["NORMATIVE_4PCT_FOT"].rate,
        normative_rev_cap_rate: rules["NORMATIVE_1PCT_REV"].rate,
        rounding: pt.rounding,
        loss_carryforward_rounding: rules["LOSS_CARRYFORWARD_CAP"].rounding,
        normative_fot_rounding: rules["NORMATIVE_4PCT_FOT"].rounding,
        normative_rev_rounding: rules["NORMATIVE_1PCT_REV"].rounding,
        special_tax_regime: elections.special_tax_regime,
        vat_5pct_rule_enabled: elections.vat_5pct_rule_enabled,
        vat_os_monthly_proportion: elections.vat_os_monthly_proportion,
        pack_sha256: pack_sha.to_owned(),
        rule_snapshot_hash,
        roles,
    };
    pol.validate()?;
    Ok(pol)
}

#[cfg(test)]
#[path = "policy_storage_tests.rs"]
mod tests;
