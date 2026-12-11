//! Contractual UE rate calculation (`CBR_SPOT`, `CBR_PLUS_PCT`, `CORRIDOR`, `FIXED_RATE`).

use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails, RoundingMode, div_rounded};

use super::{
    ContractFxRule, ExchangeQuote, FxClauseMode, FxRateResolver, MAX_GL_MINOR, RATE_NANO_SCALE,
    fx_error, pow10_i128,
};

/// Pure calculator for contractual FX/UE exchange rates and UE payment inverse conversion.
pub struct ContractUeCalculator;

impl ContractUeCalculator {
    /// Shifts `eval_date` by `rate_date_shift_days` prior to quote lookup.
    pub fn quote_lookup_date(
        eval_date: BusinessDate,
        shift_days: i16,
    ) -> Result<BusinessDate, ProblemDetails> {
        eval_date
            .checked_add_days(i32::from(shift_days))
            .map_err(|e| fx_error("aifina.ledger.invalid_date", e.to_string(), 422))
    }

    /// Computes effective `rate_nano` for `rule` given optional official `base_rate_nano`.
    pub fn effective_rate_nano(
        rule: &ContractFxRule,
        base_rate_nano: Option<i64>,
    ) -> Result<i64, ProblemDetails> {
        rule.validate()?;
        let base = || {
            base_rate_nano.filter(|&r| r > 0).ok_or_else(|| {
                fx_error(
                    "aifina.ledger.missing_exchange_rate",
                    "missing official quote",
                    422,
                )
            })
        };
        let eff = match rule.clause_mode {
            FxClauseMode::None | FxClauseMode::CbrSpot => base()?,
            FxClauseMode::FixedRate => rule.fixed_rate_nano.unwrap_or(0),
            FxClauseMode::CbrPlusPct => {
                let mult = 10_000_i128 + i128::from(rule.spread_bps);
                let num = i128::from(base()?)
                    .checked_mul(mult)
                    .ok_or_else(|| fx_error("aifina.ledger.fx_overflow", "spread overflow", 422))?;
                let q = div_rounded(num, 10_000, RoundingMode::HalfUp)
                    .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?;
                i64::try_from(q)
                    .map_err(|_| fx_error("aifina.ledger.fx_overflow", "rate overflow", 422))?
            }
            FxClauseMode::Corridor => {
                let lo = rule.corridor_min_nano.unwrap_or(0);
                let hi = rule.corridor_max_nano.unwrap_or(0);
                base()?.clamp(lo, hi)
            }
        };
        if eff <= 0 {
            return Err(fx_error(
                "aifina.ledger.invalid_exchange_rate",
                "effective rate must be > 0",
                422,
            ));
        }
        Ok(eff)
    }

    /// Converts a functional-currency payment into UE minor units; absorbs 1-minor rounding tail on final payment.
    pub fn convert_payment_to_ue(
        payment_func: Money,
        quote: &ExchangeQuote,
        open_ue: Option<Money>,
        is_final_payment: bool,
        rounding: RoundingMode,
    ) -> Result<Money, ProblemDetails> {
        FxRateResolver::validate_quote(
            quote.e_fx,
            quote.e_func,
            quote.rate_nano,
            quote.unit_scale,
        )?;
        if payment_func.currency != quote.currency_to || payment_func.minor <= 0 {
            return Err(fx_error(
                "aifina.ledger.invalid_amount",
                "UE payment currency/amount invalid",
                422,
            ));
        }
        let num = i128::from(payment_func.minor)
            .checked_mul(i128::from(quote.unit_scale))
            .and_then(|v| v.checked_mul(RATE_NANO_SCALE))
            .and_then(|v| v.checked_mul(pow10_i128(quote.e_fx)))
            .ok_or_else(|| {
                fx_error(
                    "aifina.ledger.fx_overflow",
                    "UE inverse numerator overflow",
                    422,
                )
            })?;
        let den = i128::from(quote.rate_nano)
            .checked_mul(pow10_i128(quote.e_func))
            .ok_or_else(|| {
                fx_error(
                    "aifina.ledger.fx_overflow",
                    "UE inverse denominator overflow",
                    422,
                )
            })?;
        let q = div_rounded(num, den, rounding)
            .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?;
        let mut ue = i64::try_from(q)
            .map_err(|_| fx_error("aifina.ledger.fx_overflow", "UE minor overflow", 422))?;
        if is_final_payment && let Some(open) = open_ue {
            let expected = FxRateResolver::convert_minor(
                open.minor,
                quote.e_fx,
                quote.e_func,
                quote.rate_nano,
                quote.unit_scale,
                rounding,
            )?;
            if (payment_func.minor - expected).abs() <= 1 && (ue - open.minor).abs() <= 1 {
                ue = open.minor;
            }
        }
        if ue <= 0 || ue > MAX_GL_MINOR {
            return Err(fx_error(
                "aifina.ledger.invalid_amount",
                "computed UE minor out of bounds",
                422,
            ));
        }
        Money::new(ue, quote.currency_from)
            .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))
    }

    /// Computes which active `existing` rules overlap `incoming` and returns
    /// `(ids_to_supersede, surviving_split_slices)` preserving non-overlapping earlier/later intervals.
    #[must_use]
    pub fn split_overlapping_rules(
        existing: &[ContractFxRule],
        incoming: &ContractFxRule,
    ) -> (Vec<PrefixedUlid>, Vec<ContractFxRule>) {
        let mut superseded_ids = Vec::new();
        let mut slices = Vec::new();
        for rule in existing {
            let overlaps = rule.valid_to.is_none_or(|et| incoming.valid_from < et)
                && incoming.valid_to.is_none_or(|nt| rule.valid_from < nt);
            if !overlaps {
                continue;
            }
            if let Some(id) = &rule.id {
                superseded_ids.push(id.clone());
            }
            if rule.valid_from < incoming.valid_from {
                slices.push(ContractFxRule {
                    id: None,
                    valid_from: rule.valid_from,
                    valid_to: Some(incoming.valid_from),
                    ..rule.clone()
                });
            }
            if let Some(nt) = incoming.valid_to
                && rule.valid_to.is_none_or(|et| nt < et)
            {
                slices.push(ContractFxRule {
                    id: None,
                    valid_from: nt,
                    valid_to: rule.valid_to,
                    ..rule.clone()
                });
            }
        }
        (superseded_ids, slices)
    }
}
