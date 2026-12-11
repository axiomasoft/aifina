//! Pinned statutory policy, historical tax rates, and prior-year amendment records.
use super::invalid;
use crate::domain::settlement::TaxPeriodLockState;
use aifina_core::{
    BusinessDate, DocumentId, JournalEntryId, Money, PrefixedUlid, ProblemDetails, RationalRate,
    RoundingMode,
};
use serde::{Deserialize, Serialize};

/// Validate a 64-character hex digest (SHA-256).
pub fn require_sha256_hex(label: &str, digest: &str) -> Result<(), ProblemDetails> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(format!("{label} must be a 64-hex SHA-256 digest")));
    }
    Ok(())
}

/// Verified historical tax rate resolved from the persisted tax pack at a tax point date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PinnedTaxRate {
    /// Immutable rule version identifier from `tax_rule`.
    pub rule_version_id: PrefixedUlid,
    /// Exact rational rate `(rate_num, rate_den)`.
    pub rate: RationalRate,
    /// Explicit rounding mode from the rule row (never defaulted).
    pub rounding: RoundingMode,
    /// Verified content package digest (`regc_package.manifest_hash`).
    pub pack_sha256: String,
    /// Canonical JCS SHA-256 digest of the resolved rule snapshot.
    pub rule_snapshot_hash: String,
}

/// Account codes mapped by the organization's pinned chart-of-accounts profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatutoryAccountRoles {
    /// Operating expense account in the statutory book.
    pub operating_expense_code: String,
    /// Operating income account in the statutory book.
    pub operating_income_code: String,
    /// Other expense account for non-material / simplified prior-year corrections.
    pub pnl_expense_code: String,
    /// Other income account for non-material / simplified prior-year corrections.
    pub pnl_income_code: String,
    /// Opening-equity restatement account for material prior-year expense errors.
    pub equity_expense_code: String,
    /// Opening-equity restatement account for material prior-year income errors.
    pub equity_income_code: String,
    /// Input VAT account in the statutory book.
    pub vat_input_code: String,
    /// Output VAT account in the statutory book.
    pub vat_output_code: String,
    /// Supplier payable account in the statutory book.
    pub payable_code: String,
    /// Customer receivable account in the statutory book.
    pub receivable_code: String,
    /// Management operating expense account.
    pub mgmt_expense_code: String,
    /// Management operating income account.
    pub mgmt_income_code: String,
    /// Management supplier payable account.
    pub mgmt_payable_code: String,
    /// Management customer receivable account.
    pub mgmt_receivable_code: String,
    /// Management input VAT account.
    pub mgmt_vat_input_code: String,
    /// Management output VAT account.
    pub mgmt_vat_output_code: String,
}

impl StatutoryAccountRoles {
    /// Validate that every required role binding is non-empty.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let codes = [
            &self.operating_expense_code,
            &self.operating_income_code,
            &self.pnl_expense_code,
            &self.pnl_income_code,
            &self.equity_expense_code,
            &self.equity_income_code,
            &self.vat_input_code,
            &self.vat_output_code,
            &self.payable_code,
            &self.receivable_code,
            &self.mgmt_expense_code,
            &self.mgmt_income_code,
            &self.mgmt_payable_code,
            &self.mgmt_receivable_code,
            &self.mgmt_vat_input_code,
            &self.mgmt_vat_output_code,
        ];
        if codes.iter().any(|c| c.trim().is_empty()) {
            return Err(invalid("all statutory account role bindings are required"));
        }
        Ok(())
    }
}

/// Organization-pinned accounting and tax policy loaded inside the transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PinnedStatutoryPolicy {
    /// Inclusive materiality threshold (absolute net >= threshold is material).
    pub materiality: Money,
    /// Simplified accounting flag (SME treatment).
    pub simplified: bool,
    /// Calendar cutoff day in the month following the quarter for late VAT receipt.
    pub vat_receipt_cutoff_day: i8,
    /// Calendar years allowed for input VAT deduction.
    pub vat_deduction_years: i16,
    /// Calendar years allowed for overpayment claim.
    pub art54_claim_years: i16,
    /// Verified package digest pinned for this policy.
    pub pack_sha256: String,
    /// Canonical snapshot hash of this policy version.
    pub rule_snapshot_hash: String,
    /// Account codes mapped from the organization's CoA profile.
    pub roles: StatutoryAccountRoles,
}

impl PinnedStatutoryPolicy {
    /// Validate policy invariants before persistence or execution.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if self.materiality.minor < 0
            || !(1..=28).contains(&self.vat_receipt_cutoff_day)
            || self.vat_deduction_years <= 0
            || self.art54_claim_years <= 0
        {
            return Err(invalid("invalid pinned statutory policy parameters"));
        }
        require_sha256_hex("packSha256", &self.pack_sha256)?;
        require_sha256_hex("ruleSnapshotHash", &self.rule_snapshot_hash)?;
        self.roles.validate()
    }
}

/// Persisted tax base and payment evidence for one fiscal year.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FiscalYearTaxState {
    /// Four-digit calendar fiscal year.
    pub fiscal_year: i16,
    /// Taxable profit base in functional currency.
    pub profit_base: Money,
    /// Evidenced tax payment date for the overpayment window.
    pub paid_on: BusinessDate,
}

/// Snapshot of a tax period lock row read inside the active transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaxPeriodLockSnapshot {
    /// Lock status (`OPEN`, `DECLARATION_FILED`, `CAMERAL_CLOSED_SEALED`).
    pub state: TaxPeriodLockState,
    /// Monotonic lock epoch.
    pub lock_epoch: i64,
    /// Immutable filing unit identifier once filed.
    pub filing_unit_id: Option<PrefixedUlid>,
    /// Verified pack digest once filed.
    pub pack_sha256: Option<String>,
    /// Verified rule snapshot digest once filed.
    pub rule_snapshot_hash: Option<String>,
}

/// Immutable prior-year tax amendment delta persisted to `fin_tax_amended_delta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AmendedTaxDeltaRecord {
    /// Generated delta identifier (`tax_01J...`).
    pub id: PrefixedUlid,
    /// Source primary document identifier.
    pub source_document_id: DocumentId,
    /// Sealed statutory journal entry identifier.
    pub source_entry_id: JournalEntryId,
    /// Number of the statutory line whose tax basis is being amended.
    pub source_line_no: u16,
    /// Fiscal year of the underlying error.
    pub err_fiscal_year: i16,
    /// Detection posting period (`YYYY-MM`).
    pub detected_posting_period: String,
    /// Tax code (e.g. `PROFIT_TAX`).
    pub tax_code: String,
    /// Signed base delta in functional currency.
    pub base_delta: Money,
    /// Rational rate effective in the error year.
    pub err_year_rate: RationalRate,
    /// Basis points representation of the error-year rate.
    pub err_year_tax_rate_bps: i64,
    /// Signed tax delta computed at the error-year rate.
    pub tax_delta: Money,
    /// Comparative BFO restatement year when routed through equity.
    pub retro_bfo_restatement_year: Option<i16>,
    /// Verified pack digest.
    pub pack_sha256: String,
    /// Verified rule snapshot digest.
    pub rule_snapshot_hash: String,
    /// Commit timestamp in UTC milliseconds.
    pub created_at_ms: i64,
}

/// Pinned Chart-of-Accounts bindings for `MonthCloseDAG` (`Stage 0..11`), keyed by role name.
///
/// Resolved exclusively from the organization's CoA profile; caller overrides are rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MonthCloseAccountRoles {
    /// Required map `role_key -> postable account code` (e.g. `"admin_overhead" -> "26"`).
    pub bindings: std::collections::BTreeMap<String, String>,
}

/// Mandatory close role keys validated before first GL movement.
pub const REQUIRED_CLOSE_ROLES: [&str; 25] = [
    "fa_depreciation",
    "intangible_amort",
    "lease_interest",
    "prepaid_expense",
    "deferred_revenue",
    "vacation_reserve",
    "inventory",
    "doubtful_debt",
    "service_pool",
    "auxiliary_pool",
    "manufacturing_overhead",
    "main_production",
    "admin_overhead",
    "selling_expense",
    "revenue",
    "cogs",
    "selling_close",
    "admin_close",
    "sales_pnl_hub",
    "other_income",
    "other_expense",
    "other_pnl_hub",
    "profit_summary",
    "current_tax_expense",
    "deferred_tax_pnl",
];

/// Additional tax/equity/year-end close roles.
pub const EXTRA_CLOSE_ROLES: [&str; 13] = [
    "special_regime_pnl",
    "year_reformation_hub",
    "profit_tax_payable",
    "special_tax_payable",
    "vat_payable",
    "vat_input_pool",
    "deferred_tax_asset",
    "deferred_tax_liability",
    "deferred_tax_oci",
    "retained_earnings",
    "uncovered_loss",
    "cash_in_transit",
    "tax_norm_clearing",
];

impl MonthCloseAccountRoles {
    /// Looks up a pinned role code, failing closed if absent.
    pub fn code(&self, role: &str) -> Result<&str, ProblemDetails> {
        self.bindings
            .get(role)
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.missing_close_role",
                    format!("missing close account role `{role}`"),
                )
                .with_status(422)
            })
    }

    /// Returns all configured account codes for CoA verification.
    #[must_use]
    pub fn all_codes(&self) -> Vec<&str> {
        self.bindings.values().map(String::as_str).collect()
    }

    /// Validates that every mandatory close role binding is present and non-empty.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        for r in REQUIRED_CLOSE_ROLES.into_iter().chain(EXTRA_CLOSE_ROLES) {
            let _ = self.code(r)?;
        }
        Ok(())
    }

    /// Builds a role map from `(role, code)` pairs.
    #[must_use]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Self {
            bindings: pairs
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
        }
    }
}

/// Organization elections for missing denominators in quarterly VAT apportionment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VatFallbacks {
    /// Authorizes apportionment by revenue when the cost denominator is zero.
    #[serde(default)]
    pub revenue_proportion: bool,
    /// Authorizes capitalization of the shared pool when the revenue denominator is zero.
    #[serde(default)]
    pub capitalize_without_revenue: bool,
}

impl VatFallbacks {
    fn is_empty(&self) -> bool {
        !self.revenue_proportion && !self.capitalize_without_revenue
    }
}

const fn default_true() -> bool {
    true
}

/// Organization-level accounting policy elections persisted in `org_setting` (`ledger.month_close_policy`).
///
/// Rates, rounding, FSBU 10 cutover date, pack digests, and CoA roles are NEVER accepted from
/// callers here; they are resolved strictly from the verified tax pack and installed CoA profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrgClosePolicyElections {
    /// Whether direct costing is enabled prior to pack `force_period_cost_from`.
    #[serde(default)]
    pub direct_costing_enabled: bool,
    /// Pinned alternatives when quarterly VAT apportionment has no denominator.
    #[serde(default, skip_serializing_if = "VatFallbacks::is_empty")]
    pub vat_fallbacks: VatFallbacks,
    /// Maximum allowed business days for stale cash-in-transit items (`57.01`).
    pub transit_max_business_days: u16,
    /// Whether special simplified tax regime applies instead of general profit tax.
    #[serde(default)]
    pub special_tax_regime: bool,
    /// Optional explicit tax regime code binding (`tax_rule.regime_code`) for multi-pack disambiguation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_regime_code: Option<String>,
    /// Whether the Stage 6V Art. 170 5% de-minimis relief rule is elected by the organization.
    #[serde(default = "default_true")]
    pub vat_5pct_rule_enabled: bool,
    /// Whether fixed/intangible assets acquired in month 1 or 2 use monthly shipment proportion.
    #[serde(default = "default_true")]
    pub vat_os_monthly_proportion: bool,
}

impl OrgClosePolicyElections {
    /// Validates organization policy elections.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if self.transit_max_business_days == 0 {
            return Err(invalid("transitMaxBusinessDays must be >= 1"));
        }
        if self
            .tax_regime_code
            .as_deref()
            .is_some_and(|code| code.trim().is_empty())
        {
            return Err(invalid("taxRegimeCode must not be blank"));
        }
        Ok(())
    }
}

/// Resolved month-close policy snapshot assembled inside the TX from org elections,
/// verified `regc_package`/`tax_rule` pack, and installed CoA profile close roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PinnedMonthClosePolicy {
    /// Effective date from which admin overhead is forced to period cost (`FSBU 10`).
    pub force_period_cost_from: BusinessDate,
    /// Whether direct costing is enabled prior to `force_period_cost_from`.
    pub direct_costing_enabled: bool,
    /// Pinned alternatives when quarterly VAT apportionment has no denominator.
    #[serde(default, skip_serializing_if = "VatFallbacks::is_empty")]
    pub vat_fallbacks: VatFallbacks,
    /// Maximum allowed business days for stale cash-in-transit items (`57.01`).
    pub transit_max_business_days: u16,
    /// Exact rational threshold for separate-VAT de-minimis barrier (`5/100`).
    pub vat_barrier_threshold: RationalRate,
    /// Exact rational cap on prior-year tax loss carryforward (`50/100`).
    pub loss_carryforward_cap: RationalRate,
    /// Federal budget share of total profit tax rate.
    pub profit_tax_fb_rate: RationalRate,
    /// Regional budget share of total profit tax rate.
    pub profit_tax_rb_rate: RationalRate,
    /// Normative representation expense cap rate on YTD FOT (`4/100`).
    pub normative_fot_cap_rate: RationalRate,
    /// Normative advertising prize cap rate on YTD revenue (`1/100`).
    pub normative_rev_cap_rate: RationalRate,
    /// Explicit rounding mode for general profit tax, FX, doubtful debt, and PBU 18/02.
    pub rounding: RoundingMode,
    /// Explicit rounding mode for `LOSS_CARRYFORWARD_CAP` rule calculation.
    pub loss_carryforward_rounding: RoundingMode,
    /// Explicit rounding mode for `NORMATIVE_4PCT_FOT` ceiling calculation.
    pub normative_fot_rounding: RoundingMode,
    /// Explicit rounding mode for `NORMATIVE_1PCT_REV` ceiling calculation.
    pub normative_rev_rounding: RoundingMode,
    /// Whether special simplified tax regime applies instead of general profit tax.
    #[serde(default)]
    pub special_tax_regime: bool,
    /// Whether Stage 6V 5% de-minimis relief is enabled by the organization's pinned elections.
    #[serde(default = "default_true")]
    pub vat_5pct_rule_enabled: bool,
    /// Whether month 1/2 OS/NMA items use monthly shipment proportion in Stage 6V.
    #[serde(default = "default_true")]
    pub vat_os_monthly_proportion: bool,
    /// Verified content package SHA-256 hex digest.
    pub pack_sha256: String,
    /// Canonical JCS SHA-256 digest of this pinned policy snapshot.
    pub rule_snapshot_hash: String,
    /// Pinned month-close CoA account roles.
    pub roles: MonthCloseAccountRoles,
}

impl PinnedMonthClosePolicy {
    /// Validates every parameter, digest, and role binding before execution.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if self.transit_max_business_days == 0 {
            return Err(invalid("transitMaxBusinessDays must be >= 1"));
        }
        require_sha256_hex("packSha256", &self.pack_sha256)?;
        require_sha256_hex("ruleSnapshotHash", &self.rule_snapshot_hash)?;
        self.roles.validate()
    }
}
