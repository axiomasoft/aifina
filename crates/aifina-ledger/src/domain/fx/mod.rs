//! Jurisdiction-agnostic multi-mode FX revaluation, UE clauses, and conversion spread domain.

mod contract_rate;
mod conversion_spread;
pub mod ias21;
mod valuation;

pub use contract_rate::ContractUeCalculator;
pub use conversion_spread::{ConversionSide, ConversionSpreadPlan, UsnFxSpreadCalculator};
pub use ias21::{
    CurrencyTriad, EntityCtaLedger, Ias21RateKind, Ias21Step, RemeasurementOutcome,
    TranslationOutcome, remeasure_to_functional, translate_to_presentation,
};
pub use valuation::{MultimodeFxValuation, PositionNature, RevalPlan};

use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, RoundingMode, div_rounded,
};
use serde::{Deserialize, Serialize};

/// Maximum magnitude permitted for GL minor amounts (`|minor| <= 10^15 - 1`).
pub const MAX_GL_MINOR: i64 = 999_999_999_999_999;

/// Rate scale (`10^9`).
pub const RATE_NANO_SCALE: i128 = 1_000_000_000;

/// Legal unit scale denominators for exchange quotes (`1`, `10`, `100`, `1000`).
pub const ALLOWED_UNIT_SCALES: [i64; 4] = [1, 10, 100, 1_000];

/// Tax system governing tax-book revaluation and conversion spread treatment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaxSystemKind {
    /// General corporate tax (OSNO).
    Osno,
    /// Simplified tax — income only.
    UsnIncome,
    /// Simplified tax — income minus expenses.
    UsnIncomeExpense,
}

/// Contractual FX clause mode on `fin_contract_fx_rule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FxClauseMode {
    /// No contractual FX clause.
    None,
    /// Official central-bank spot quote.
    CbrSpot,
    /// Spot quote plus basis-point spread (`spread_bps / 10_000`).
    CbrPlusPct,
    /// Spot quote clamped into `[corridor_min_nano, corridor_max_nano]`.
    Corridor,
    /// Fixed contractual `fixed_rate_nano` (zero subsequent revaluation).
    FixedRate,
}

impl FxClauseMode {
    /// Canonical wire/SQL token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::CbrSpot => "CBR_SPOT",
            Self::CbrPlusPct => "CBR_PLUS_PCT",
            Self::Corridor => "CORRIDOR",
            Self::FixedRate => "FIXED_RATE",
        }
    }

    /// Parses canonical wire/SQL token.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "NONE" => Ok(Self::None),
            "CBR_SPOT" => Ok(Self::CbrSpot),
            "CBR_PLUS_PCT" => Ok(Self::CbrPlusPct),
            "CORRIDOR" => Ok(Self::Corridor),
            "FIXED_RATE" => Ok(Self::FixedRate),
            other => Err(fx_error(
                "aifina.ledger.invalid_fx_clause",
                format!("unknown `{other}`"),
                422,
            )),
        }
    }
}

/// Revaluation event trigger recorded in `fin_fx_revaluation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FxRevalTrigger {
    /// Prior to monetary/UE settlement clearing.
    TxSettlement,
    /// Spot account operation revaluation.
    AccountOperation,
    /// Month-end Stage 2 close run.
    MonthEndStage2,
}

impl FxRevalTrigger {
    /// Canonical SQL/wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TxSettlement => "TX_SETTLEMENT",
            Self::AccountOperation => "ACCOUNT_OPERATION",
            Self::MonthEndStage2 => "MONTH_END_STAGE2",
        }
    }

    /// Parses canonical SQL/wire token.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "TX_SETTLEMENT" => Ok(Self::TxSettlement),
            "ACCOUNT_OPERATION" => Ok(Self::AccountOperation),
            "MONTH_END_STAGE2" => Ok(Self::MonthEndStage2),
            other => Err(fx_error(
                "aifina.ledger.invalid_reval_trigger",
                format!("unknown `{other}`"),
                422,
            )),
        }
    }
}

/// Pinned org FX policy snapshot (jurisdiction-agnostic: all dates/flags come from pack data).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxPolicySnapshot {
    /// Active tax system.
    pub tax_system: TaxSystemKind,
    /// Defer tax-book FX revaluation until settlement while `eval_date <= tax_deferral_end_date`.
    pub tax_deferral_on_monetary_reval: bool,
    /// Inclusive cutoff date for tax-book deferral (`None` = no date limit).
    pub tax_deferral_end_date: Option<BusinessDate>,
    /// Allow deductible negative conversion spread under `UsnIncomeExpense`.
    pub usn_fx_spread_expense_allowed: bool,
    /// Enable management-book FX revaluation.
    pub mgmt_reval_enabled: bool,
    /// Statutory FX gain account code (e.g. `91.01`).
    pub fx_gain_account_code: String,
    /// Statutory FX loss account code (e.g. `91.02`).
    pub fx_loss_account_code: String,
    /// Statutory OCI equity account code for `NetForeignInvestment` (e.g. `83.01`).
    pub oci_equity_account_code: String,
    /// Statutory FX conversion transit code (e.g. `57.02`).
    pub fx_transit_account_code: String,
    /// Management FX gain account code.
    pub mgmt_fx_gain_account_code: String,
    /// Management FX loss account code.
    pub mgmt_fx_loss_account_code: String,
    /// Management FX transit account code.
    pub mgmt_fx_transit_account_code: String,
    /// 64-hex SHA-256 of active `.atcp` rule pack.
    pub pack_sha256: String,
    /// 64-hex SHA-256 of pinned policy rule snapshot.
    pub rule_snapshot_hash: String,
}

impl FxPolicySnapshot {
    /// Validates hashes and non-empty account bindings.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let codes = [
            &self.fx_gain_account_code,
            &self.fx_loss_account_code,
            &self.oci_equity_account_code,
            &self.fx_transit_account_code,
            &self.mgmt_fx_gain_account_code,
            &self.mgmt_fx_loss_account_code,
            &self.mgmt_fx_transit_account_code,
        ];
        if codes.iter().any(|c| c.trim().is_empty()) {
            return Err(fx_error(
                "aifina.ledger.invalid_fx_policy",
                "empty FX account code",
                422,
            ));
        }
        if self.pack_sha256.len() != 64 || self.rule_snapshot_hash.len() != 64 {
            return Err(fx_error(
                "aifina.ledger.invalid_fx_policy",
                "policy hashes must be 64-hex",
                422,
            ));
        }
        Ok(())
    }

    /// True if tax-book monetary FX revaluation is deferred on `eval_date`
    /// (`tax_deferral_end_date = None` explicitly disables deferral).
    #[must_use]
    pub fn is_nu_deferred_on(&self, eval_date: BusinessDate) -> bool {
        self.tax_system == TaxSystemKind::Osno
            && self.tax_deferral_on_monetary_reval
            && self
                .tax_deferral_end_date
                .is_some_and(|end| eval_date <= end)
    }
}

/// Versioned contractual FX/UE clause (`fin_contract_fx_rule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContractFxRule {
    /// Optional persisted rule ID.
    #[serde(default)]
    pub id: Option<PrefixedUlid>,
    /// Target contract ID.
    pub contract_id: PrefixedUlid,
    /// Contractual clause mode.
    pub clause_mode: FxClauseMode,
    /// Calendar day shift applied before quote lookup (`-365..=365`).
    #[serde(default)]
    pub rate_date_shift_days: i16,
    /// Basis-point spread for `CbrPlusPct` (`> -10_000`).
    #[serde(default)]
    pub spread_bps: i32,
    /// Corridor lower bound (`rate_nano`) for `Corridor`.
    #[serde(default)]
    pub corridor_min_nano: Option<i64>,
    /// Corridor upper bound (`rate_nano`) for `Corridor`.
    #[serde(default)]
    pub corridor_max_nano: Option<i64>,
    /// Fixed contractual `rate_nano` for `FixedRate`.
    #[serde(default)]
    pub fixed_rate_nano: Option<i64>,
    /// Effective start date (inclusive).
    pub valid_from: BusinessDate,
    /// Optional exclusive end date.
    #[serde(default)]
    pub valid_to: Option<BusinessDate>,
}

impl ContractFxRule {
    /// Validates contractual FX clause invariants.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if !(-365..=365).contains(&self.rate_date_shift_days) || self.spread_bps <= -10_000 {
            return Err(fx_error(
                "aifina.ledger.invalid_fx_clause",
                "invalid shift or spread_bps",
                422,
            ));
        }
        if self.valid_to.is_some_and(|vt| vt <= self.valid_from) {
            return Err(fx_error(
                "aifina.ledger.invalid_fx_clause",
                "valid_to must exceed valid_from",
                422,
            ));
        }
        match self.clause_mode {
            FxClauseMode::FixedRate => {
                if self.fixed_rate_nano.is_none_or(|r| r <= 0)
                    || self.corridor_min_nano.is_some()
                    || self.corridor_max_nano.is_some()
                {
                    return Err(fx_error(
                        "aifina.ledger.invalid_fx_clause",
                        "FIXED_RATE requires positive fixed_rate_nano",
                        422,
                    ));
                }
            }
            FxClauseMode::Corridor => match (self.corridor_min_nano, self.corridor_max_nano) {
                (Some(lo), Some(hi)) if lo > 0 && hi >= lo && self.fixed_rate_nano.is_none() => {}
                _ => {
                    return Err(fx_error(
                        "aifina.ledger.invalid_fx_clause",
                        "invalid CORRIDOR bounds",
                        422,
                    ));
                }
            },
            _ => {
                if self.fixed_rate_nano.is_some()
                    || self.corridor_min_nano.is_some()
                    || self.corridor_max_nano.is_some()
                {
                    return Err(fx_error(
                        "aifina.ledger.invalid_fx_clause",
                        "unexpected fixed/corridor bounds",
                        422,
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Pinned exchange rate quote resolved from `ref_exchange_rate` + `ref_currency`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeQuote {
    /// Reference quote ID or fixed contract token.
    pub rate_ref: String,
    /// Foreign / base quote currency.
    pub currency_from: CurrencyCode,
    /// Functional / target quote currency.
    pub currency_to: CurrencyCode,
    /// Calendar date of the resolved quote.
    pub rate_date: BusinessDate,
    /// Rate scaled by `10^9` per `unit_scale` units of `currency_from`.
    pub rate_nano: i64,
    /// Quote nominal (`1`, `10`, `100`, or `1000`).
    pub unit_scale: i64,
    /// Foreign minor-unit exponent (`0..=4`).
    pub e_fx: u8,
    /// Functional minor-unit exponent (`0..=4`).
    pub e_func: u8,
    /// Quote source tag (e.g. `CBR`).
    pub source: String,
}

/// Pure zero-float rational exchange rate resolver (`i128` + explicit `RoundingMode`).
pub struct FxRateResolver;

impl FxRateResolver {
    /// Validates exponents, `rate_nano > 0`, and `unit_scale`.
    pub fn validate_quote(
        e_fx: u8,
        e_func: u8,
        rate_nano: i64,
        unit_scale: i64,
    ) -> Result<(), ProblemDetails> {
        if e_fx > 4 || e_func > 4 || rate_nano <= 0 || !ALLOWED_UNIT_SCALES.contains(&unit_scale) {
            return Err(fx_error(
                "aifina.ledger.invalid_exchange_rate",
                "invalid rate, scale, or exponent",
                422,
            ));
        }
        Ok(())
    }

    /// Converts signed foreign minor units to functional minor units via checked `i128`.
    pub fn convert_minor(
        foreign_minor: i64,
        e_fx: u8,
        e_func: u8,
        rate_nano: i64,
        unit_scale: i64,
        rounding: RoundingMode,
    ) -> Result<i64, ProblemDetails> {
        Self::validate_quote(e_fx, e_func, rate_nano, unit_scale)?;
        if foreign_minor == 0 {
            return Ok(0);
        }
        let num = i128::from(foreign_minor)
            .checked_mul(i128::from(rate_nano))
            .and_then(|v| v.checked_mul(pow10_i128(e_func)))
            .ok_or_else(|| fx_error("aifina.ledger.fx_overflow", "FX numerator overflow", 422))?;
        let den = i128::from(unit_scale)
            .checked_mul(RATE_NANO_SCALE)
            .and_then(|v| v.checked_mul(pow10_i128(e_fx)))
            .ok_or_else(|| fx_error("aifina.ledger.fx_overflow", "FX denominator overflow", 422))?;
        let q = div_rounded(num, den, rounding)
            .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?;
        let minor = i64::try_from(q)
            .map_err(|_| fx_error("aifina.ledger.fx_overflow", "FX result exceeds i64", 422))?;
        // `unsigned_abs`: `i64::MIN.abs()` overflows and panics under `overflow-checks`.
        if minor.unsigned_abs() > MAX_GL_MINOR.unsigned_abs() {
            return Err(fx_error(
                "aifina.ledger.fx_overflow",
                "FX result exceeds GL minor bound",
                422,
            ));
        }
        Ok(minor)
    }

    /// Converts a typed foreign [`Money`] value to functional [`Money`].
    pub fn convert_money_to_base(
        foreign: Money,
        quote: &ExchangeQuote,
        rounding: RoundingMode,
    ) -> Result<Money, ProblemDetails> {
        if foreign.currency != quote.currency_from {
            return Err(fx_error(
                "aifina.ledger.currency_mismatch",
                "foreign money currency mismatch",
                422,
            ));
        }
        let minor = Self::convert_minor(
            foreign.minor,
            quote.e_fx,
            quote.e_func,
            quote.rate_nano,
            quote.unit_scale,
            rounding,
        )?;
        Money::new(minor, quote.currency_to)
            .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))
    }
}

#[must_use]
pub(crate) fn pow10_i128(exp: u8) -> i128 {
    10_i128.pow(u32::from(exp))
}

/// Converts [`BusinessDate`] to UTC midnight epoch ms (`ref_exchange_rate.rate_date`).
pub fn date_to_epoch_ms(d: BusinessDate) -> Result<i64, ProblemDetails> {
    d.to_utc_midnight_ms()
        .map_err(|e| fx_error("aifina.ledger.invalid_date", e.to_string(), 422))
}

/// Converts UTC epoch ms from `ref_exchange_rate.rate_date` to [`BusinessDate`].
pub fn epoch_ms_to_date(ms: i64) -> Result<BusinessDate, ProblemDetails> {
    BusinessDate::from_utc_ms(ms)
        .map_err(|e| fx_error("aifina.ledger.invalid_date", e.to_string(), 422))
}

/// Constructs a typed FX `ProblemDetails` error with HTTP status.
pub fn fx_error(code: &'static str, detail: impl Into<String>, status: u16) -> ProblemDetails {
    ProblemDetails::from_code(code, detail).with_status(status)
}

/// Generates a prefixed ULID mapping generation failure to `ProblemDetails`.
pub fn gen_fx_id(prefix: &str) -> Result<PrefixedUlid, ProblemDetails> {
    PrefixedUlid::generate(prefix)
        .map_err(|e| fx_error("aifina.ledger.id_error", e.to_string(), 500))
}
