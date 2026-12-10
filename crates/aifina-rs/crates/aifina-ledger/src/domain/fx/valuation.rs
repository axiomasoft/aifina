//! Pure 5-mode FX valuation engine (`MonetarySpot`, `MonetaryDeferredTax`, `ContractDriven`,
//! `NetForeignInvestment`, `NonMonetaryHistorical`, `None`).

use aifina_core::{BusinessDate, Money, ProblemDetails, RoundingMode};

use crate::domain::coa::{BookScope, FxRevalMode, LegSide};
use crate::domain::settlement::{FxSettlementMode, OpenItemKind, TelescopicVatAllocator};

use super::{
    ContractFxRule, ContractUeCalculator, ExchangeQuote, FxClauseMode, FxPolicySnapshot,
    FxRateResolver, TaxSystemKind, fx_error,
};

/// Asset vs liability polarity determining gain/loss posting direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PositionNature {
    /// Receivable / cash asset: rising base value = gain (`Dr Pos / Cr Gain`).
    Asset,
    /// Payable / loan liability: rising base value = loss (`Dr Loss / Cr Pos`).
    Liability,
}

impl PositionNature {
    /// Classifies an open item for gain and loss postings.
    pub(crate) const fn for_open_item(kind: OpenItemKind) -> Self {
        match kind {
            OpenItemKind::ArInvoice
            | OpenItemKind::ApAdvance
            | OpenItemKind::ApDebitMemo
            | OpenItemKind::ApOverpayment => Self::Asset,
            OpenItemKind::ApBill
            | OpenItemKind::ArAdvance
            | OpenItemKind::ArCreditMemo
            | OpenItemKind::ArOverpayment => Self::Liability,
        }
    }

    /// Returns `(position_side, counterpart_is_gain)` for a signed base `delta`.
    #[must_use]
    pub const fn posting_sides(self, delta: i64) -> (LegSide, bool) {
        match (self, delta >= 0) {
            (Self::Asset, true) => (LegSide::Debit, true),
            (Self::Asset, false) => (LegSide::Credit, false),
            (Self::Liability, true) => (LegSide::Credit, false),
            (Self::Liability, false) => (LegSide::Debit, true),
        }
    }
}

/// Pure calculated valuation outcome before posting or storage mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevalPlan {
    /// Effective `rate_nano` applied.
    pub effective_rate_nano: i64,
    /// Book base before revaluation.
    pub prev_bu_base_minor: i64,
    /// Book base after revaluation (before settlement subtraction).
    pub new_bu_base_minor: i64,
    /// Signed BU revaluation delta (`new_bu - prev_bu`).
    pub delta_bu_minor: i64,
    /// Tax base before revaluation.
    pub prev_nu_base_minor: i64,
    /// Tax base after revaluation (`prev_nu` under deferred NU).
    pub new_nu_base_minor: i64,
    /// Signed update to `open_nu_base_minor`.
    pub delta_nu_base_minor: i64,
    /// Historical tax base slice cleared during settlement.
    pub settled_nu_hist_minor: i64,
    /// Book base slice cleared during settlement.
    pub settled_bu_minor: i64,
    /// Signed realized tax FX delta posted to tax book.
    pub delta_nu_realized_minor: i64,
    /// Optional PBU 18 temporary-difference tag on BU leg.
    pub bu_tax_diff_code: Option<&'static str>,
    /// PBU 18 origin (`"oci_83"` or `"pnl_99"`).
    pub bu_pbu18_origin: &'static str,
    /// True when counterparty is OCI equity (`83.01`).
    pub use_oci_equity: bool,
    /// True when BU and NU require separate journal entries.
    pub separate_bu_nu_entries: bool,
}

impl RevalPlan {
    fn noop(rate_nano: i64, prev_bu: i64, prev_nu: i64) -> Self {
        Self {
            effective_rate_nano: rate_nano,
            prev_bu_base_minor: prev_bu,
            new_bu_base_minor: prev_bu,
            delta_bu_minor: 0,
            prev_nu_base_minor: prev_nu,
            new_nu_base_minor: prev_nu,
            delta_nu_base_minor: 0,
            settled_nu_hist_minor: 0,
            settled_bu_minor: 0,
            delta_nu_realized_minor: 0,
            bu_tax_diff_code: None,
            bu_pbu18_origin: "pnl_99",
            use_oci_equity: false,
            separate_bu_nu_entries: false,
        }
    }
}

/// Pure single-source calculator shared across live, replay, month-end, and settlement paths.
pub struct MultimodeFxValuation;

impl MultimodeFxValuation {
    /// Resolves the valuation mode of an open item under its contract and account policy.
    pub(crate) fn open_item_mode(
        account: FxRevalMode,
        settlement: FxSettlementMode,
        clause: FxClauseMode,
    ) -> FxRevalMode {
        if settlement == FxSettlementMode::UeContractRate {
            FxRevalMode::ContractDriven
        } else if account == FxRevalMode::ContractDriven && clause == FxClauseMode::None {
            FxRevalMode::None
        } else {
            account
        }
    }

    /// Resolves effective quote applying any contractual FX clause.
    pub fn effective_quote(
        base_quote: &ExchangeQuote,
        contract_rule: Option<&ContractFxRule>,
    ) -> Result<ExchangeQuote, ProblemDetails> {
        FxRateResolver::validate_quote(
            base_quote.e_fx,
            base_quote.e_func,
            base_quote.rate_nano,
            base_quote.unit_scale,
        )?;
        let Some(rule) = contract_rule else {
            return Ok(base_quote.clone());
        };
        let mut q = base_quote.clone();
        q.rate_nano = ContractUeCalculator::effective_rate_nano(rule, Some(base_quote.rate_nano))?;
        Ok(q)
    }

    /// Evaluates month-end Stage 2 or spot account revaluation.
    #[expect(
        clippy::too_many_arguments,
        reason = "pure period-end valuation inputs"
    )]
    pub fn evaluate_period_end(
        book: BookScope,
        mode: FxRevalMode,
        open_foreign: Money,
        prev_bu: i64,
        prev_nu: i64,
        quote: &ExchangeQuote,
        eval_date: BusinessDate,
        policy: &FxPolicySnapshot,
        contract_rule: Option<&ContractFxRule>,
        forced: bool,
        rounding: RoundingMode,
    ) -> Result<RevalPlan, ProblemDetails> {
        policy.validate()?;
        if open_foreign.currency == quote.currency_to || mode == FxRevalMode::None {
            return Ok(RevalPlan::noop(quote.rate_nano, prev_bu, prev_nu));
        }
        if mode == FxRevalMode::NonMonetaryHistorical {
            return if forced {
                Err(fx_error(
                    "aifina.ledger.non_monetary_reval_forbidden",
                    "ERR_NON_MONETARY_REVAL_FORBIDDEN",
                    422,
                ))
            } else {
                Ok(RevalPlan::noop(quote.rate_nano, prev_bu, prev_nu))
            };
        }
        if mode == FxRevalMode::ContractDriven
            && contract_rule.is_some_and(|r| r.clause_mode == FxClauseMode::FixedRate)
        {
            return Ok(RevalPlan::noop(quote.rate_nano, prev_bu, prev_nu));
        }
        let eff = Self::effective_quote(quote, contract_rule)?;
        let target = FxRateResolver::convert_money_to_base(open_foreign, &eff, rounding)?.minor;
        let delta_bu = sub_i64(target, prev_bu)?;
        if book == BookScope::Mgmt {
            if !policy.mgmt_reval_enabled {
                return Ok(RevalPlan::noop(eff.rate_nano, prev_bu, prev_nu));
            }
            return Ok(RevalPlan {
                effective_rate_nano: eff.rate_nano,
                prev_bu_base_minor: prev_bu,
                new_bu_base_minor: target,
                delta_bu_minor: delta_bu,
                prev_nu_base_minor: 0,
                new_nu_base_minor: 0,
                delta_nu_base_minor: 0,
                settled_nu_hist_minor: 0,
                settled_bu_minor: 0,
                delta_nu_realized_minor: 0,
                bu_tax_diff_code: None,
                bu_pbu18_origin: "pnl_99",
                use_oci_equity: false,
                separate_bu_nu_entries: false,
            });
        }
        if mode == FxRevalMode::NetForeignInvestment {
            return Ok(RevalPlan {
                effective_rate_nano: eff.rate_nano,
                prev_bu_base_minor: prev_bu,
                new_bu_base_minor: target,
                delta_bu_minor: delta_bu,
                prev_nu_base_minor: prev_nu,
                new_nu_base_minor: prev_nu,
                delta_nu_base_minor: 0,
                settled_nu_hist_minor: 0,
                settled_bu_minor: 0,
                delta_nu_realized_minor: 0,
                bu_tax_diff_code: None,
                bu_pbu18_origin: "oci_83",
                use_oci_equity: true,
                separate_bu_nu_entries: false,
            });
        }
        let is_osno = policy.tax_system == TaxSystemKind::Osno;
        let is_deferred = matches!(
            mode,
            FxRevalMode::MonetaryDeferredTax | FxRevalMode::ContractDriven
        ) && policy.is_nu_deferred_on(eval_date);
        let (new_nu, delta_nu_base, delta_nu_real, td, sep) = if !is_osno {
            (prev_nu, 0, 0, None, false)
        } else if is_deferred {
            (
                prev_nu,
                0,
                0,
                (delta_bu != 0).then_some("TEMP_CARRYING_DIFF"),
                false,
            )
        } else {
            let d_nu = sub_i64(target, prev_nu)?;
            (
                target,
                d_nu,
                d_nu,
                (d_nu != delta_bu).then_some("TEMP_CARRYING_DIFF"),
                d_nu != delta_bu,
            )
        };
        Ok(RevalPlan {
            effective_rate_nano: eff.rate_nano,
            prev_bu_base_minor: prev_bu,
            new_bu_base_minor: target,
            delta_bu_minor: delta_bu,
            prev_nu_base_minor: prev_nu,
            new_nu_base_minor: new_nu,
            delta_nu_base_minor: delta_nu_base,
            settled_nu_hist_minor: 0,
            settled_bu_minor: 0,
            delta_nu_realized_minor: delta_nu_real,
            bu_tax_diff_code: td,
            bu_pbu18_origin: "pnl_99",
            use_oci_equity: false,
            separate_bu_nu_entries: sep,
        })
    }

    /// Evaluates pre-clearing revaluation on a monetary/UE open item (`TX_SETTLEMENT`).
    #[expect(
        clippy::too_many_arguments,
        reason = "pure settlement valuation inputs"
    )]
    pub fn evaluate_settlement(
        book: BookScope,
        mode: FxRevalMode,
        open_foreign: Money,
        pay_foreign: Money,
        open_bu_base: Money,
        open_nu_base: Money,
        quote: &ExchangeQuote,
        eval_date: BusinessDate,
        policy: &FxPolicySnapshot,
        contract_rule: Option<&ContractFxRule>,
        settled_payment_override: Option<Money>,
        rounding: RoundingMode,
    ) -> Result<RevalPlan, ProblemDetails> {
        policy.validate()?;
        if open_foreign.minor <= 0
            || pay_foreign.minor <= 0
            || pay_foreign.minor > open_foreign.minor
            || pay_foreign.currency != open_foreign.currency
        {
            return Err(fx_error(
                "aifina.ledger.invalid_amount",
                "invalid settlement FX amounts",
                422,
            ));
        }
        if open_bu_base.currency != quote.currency_to || open_nu_base.currency != quote.currency_to
        {
            return Err(fx_error(
                "aifina.ledger.functional_currency_mismatch",
                "open item base currency differs from valuation target currency",
                422,
            ));
        }
        if settled_payment_override
            .is_some_and(|ov| ov.currency != quote.currency_to || ov.minor < 0)
        {
            return Err(fx_error(
                "aifina.ledger.currency_mismatch",
                "settlement payment override currency or sign invalid",
                422,
            ));
        }
        let fixed = mode == FxRevalMode::ContractDriven
            && contract_rule.is_some_and(|r| r.clause_mode == FxClauseMode::FixedRate);
        if open_foreign.currency == quote.currency_to
            || matches!(mode, FxRevalMode::None | FxRevalMode::NonMonetaryHistorical)
            || (fixed && settled_payment_override.is_none())
        {
            let bu_s = TelescopicVatAllocator::allocate_measure_slice(
                pay_foreign,
                open_foreign,
                open_bu_base,
                rounding,
            )?
            .minor;
            let nu_s = TelescopicVatAllocator::allocate_measure_slice(
                pay_foreign,
                open_foreign,
                open_nu_base,
                rounding,
            )?
            .minor;
            let mut p = RevalPlan::noop(quote.rate_nano, open_bu_base.minor, open_nu_base.minor);
            p.settled_bu_minor = bu_s;
            p.settled_nu_hist_minor = nu_s;
            return Ok(p);
        }
        let eff = Self::effective_quote(quote, contract_rule)?;
        let is_full = pay_foreign.minor == open_foreign.minor;
        // A combined payment can round differently from separately recognized fixed-rate
        // invoices. Replace just the cleared slice with its share of the actual payment.
        let mut full_target = match settled_payment_override {
            Some(paid) if is_full => paid.minor,
            Some(paid) if fixed => {
                let historical = TelescopicVatAllocator::allocate_measure_slice(
                    pay_foreign,
                    open_foreign,
                    open_bu_base,
                    rounding,
                )?;
                replace_cleared_slice(open_bu_base, historical, paid)?
            }
            _ => FxRateResolver::convert_money_to_base(open_foreign, &eff, rounding)?.minor,
        };
        let pay_val = if is_full {
            full_target
        } else if let Some(ov) = settled_payment_override {
            ov.minor
        } else {
            FxRateResolver::convert_money_to_base(pay_foreign, &eff, rounding)?.minor
        };
        if !is_full && full_target < pay_val {
            full_target = pay_val;
        }
        let delta_bu = sub_i64(full_target, open_bu_base.minor)?;
        let nu_slice = TelescopicVatAllocator::allocate_measure_slice(
            pay_foreign,
            open_foreign,
            open_nu_base,
            rounding,
        )?;
        let nu_hist_slice = nu_slice.minor;
        let is_osno = book == BookScope::Rsbu && policy.tax_system == TaxSystemKind::Osno;
        let is_deferred = matches!(
            mode,
            FxRevalMode::MonetaryDeferredTax | FxRevalMode::ContractDriven
        ) && policy.is_nu_deferred_on(eval_date);
        let (new_nu, delta_nu_base, settled_nu, delta_nu_real, td, sep) = if !is_osno {
            (open_nu_base.minor, 0, nu_hist_slice, 0, None, false)
        } else if is_deferred {
            let d_real = sub_i64(pay_val, nu_hist_slice)?;
            (
                open_nu_base.minor,
                0,
                nu_hist_slice,
                d_real,
                (delta_bu != 0).then_some("TEMP_CARRYING_DIFF"),
                delta_bu != d_real,
            )
        } else {
            let nu_target = if let Some(paid) = settled_payment_override.filter(|_| fixed) {
                replace_cleared_slice(open_nu_base, nu_slice, paid)?
            } else {
                full_target
            };
            let d_nu = sub_i64(nu_target, open_nu_base.minor)?;
            (
                nu_target,
                d_nu,
                pay_val,
                d_nu,
                (d_nu != delta_bu).then_some("TEMP_CARRYING_DIFF"),
                d_nu != delta_bu,
            )
        };
        Ok(RevalPlan {
            effective_rate_nano: eff.rate_nano,
            prev_bu_base_minor: open_bu_base.minor,
            new_bu_base_minor: full_target,
            delta_bu_minor: delta_bu,
            prev_nu_base_minor: open_nu_base.minor,
            new_nu_base_minor: new_nu,
            delta_nu_base_minor: delta_nu_base,
            settled_nu_hist_minor: settled_nu,
            settled_bu_minor: pay_val,
            delta_nu_realized_minor: delta_nu_real,
            bu_tax_diff_code: td,
            bu_pbu18_origin: "pnl_99",
            use_oci_equity: false,
            separate_bu_nu_entries: sep,
        })
    }
}

fn replace_cleared_slice(
    open: Money,
    historical: Money,
    paid: Money,
) -> Result<i64, ProblemDetails> {
    open.checked_sub(historical)
        .and_then(|remaining| remaining.checked_add(paid))
        .map(|amount| amount.minor)
        .map_err(|error| fx_error("aifina.ledger.fx_overflow", error.to_string(), 422))
}

fn sub_i64(a: i64, b: i64) -> Result<i64, ProblemDetails> {
    a.checked_sub(b)
        .ok_or_else(|| fx_error("aifina.ledger.fx_overflow", "i64 subtraction overflow", 422))
}
