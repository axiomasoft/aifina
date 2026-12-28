//! 3-Currency IAS 21 FX Engine: Two-Step `Remeasurement` → `Translation` & Per-Entity `CTA`.
//!
//! 1. **Step 1 (`Remeasurement`)**: Converts transaction / local-book currency to the entity's
//!    functional currency via checked `i128` arithmetic; differences flow to **P&L**.
//! 2. **Step 2 (`Translation`)**: Translates functional currency balances to group presentation
//!    currency (`Closing` for Assets/Liabilities, `AverageOrTx` for P&L, `Historical` for Equity);
//!    translation differences accumulate in **per-entity CTA** (`EntityCtaLedger`) for rollforward
//!    and full reclassification to P&L on subsidiary disposal.

use aifina_core::{
    CurrencyCode, CurrencyScale, FxRate, Money, OrgId, ProblemDetails, RoundingPolicy,
    convert_fx_i128,
};
use serde::{Deserialize, Serialize};

use super::fx_error;

/// Three-currency IAS 21 context for an entity inside a multi-currency holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyTriad {
    /// Original document / transaction currency.
    pub transaction_currency: CurrencyCode,
    /// Entity functional currency (primary economic environment).
    pub functional_currency: CurrencyCode,
    /// Holding consolidation presentation currency.
    pub presentation_currency: CurrencyCode,
}

/// IAS 21 two-step FX conversion stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Ias21Step {
    /// Step 1: Transaction / local currency -> functional currency (delta recognized in P&L).
    Remeasurement,
    /// Step 2: Functional currency -> presentation currency (delta accumulated in per-entity CTA).
    Translation,
}

/// IAS 21 translation rate category governing Step 2 translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Ias21RateKind {
    /// Period-end closing rate for balance-sheet assets and liabilities.
    Closing,
    /// Period average or transaction-date rate for P&L revenue and expenses.
    AverageOrTx,
    /// Historical rate for share capital and equity items.
    Historical,
}

/// Outcome of Step 1 remeasurement (transaction -> functional currency).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemeasurementOutcome {
    /// Re-measured carrying amount in functional currency.
    pub functional_amount: Money,
    /// Signed P&L remeasurement gain (`> 0`) or loss (`< 0`) vs prior functional carrying amount.
    pub pnl_delta: Money,
}

/// Outcome of Step 2 translation (functional -> presentation currency).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslationOutcome {
    /// Rate category applied.
    pub rate_kind: Ias21RateKind,
    /// Translated amount in group presentation currency.
    pub presentation_amount: Money,
    /// Signed CTA delta (`presentation_amount - prior_presentation_amount`) booked to entity OCI/CTA.
    pub cta_delta: Money,
}

/// Step 1 (IAS 21 Remeasurement): converts `transaction_amount` to `functional_currency` using
/// checked `i128` arithmetic and explicit `RoundingPolicy`, returning the P&L delta vs `prior_functional`.
pub fn remeasure_to_functional(
    transaction_amount: Money,
    transaction_scale: CurrencyScale,
    functional_currency: CurrencyCode,
    rate_tx_to_func: FxRate,
    policy: RoundingPolicy,
    prior_functional: Money,
) -> Result<RemeasurementOutcome, ProblemDetails> {
    if prior_functional.currency != functional_currency {
        return Err(fx_error(
            "aifina.ledger.currency_mismatch",
            "prior functional balance currency mismatch",
            422,
        ));
    }
    let new_minor_i128 = if transaction_amount.currency == functional_currency {
        i128::from(transaction_amount.minor)
    } else {
        convert_fx_i128(
            i128::from(transaction_amount.minor),
            transaction_scale,
            rate_tx_to_func,
            policy,
        )
        .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?
    };
    let new_minor = i64::try_from(new_minor_i128).map_err(|_| {
        fx_error(
            "aifina.ledger.fx_overflow",
            "functional minor overflow",
            422,
        )
    })?;
    let functional_amount = Money::new(new_minor, functional_currency)
        .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?;
    let pnl_delta = functional_amount
        .checked_sub(prior_functional)
        .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?;
    Ok(RemeasurementOutcome {
        functional_amount,
        pnl_delta,
    })
}

/// Step 2 (IAS 21 Translation): translates `functional_amount` to `presentation_currency` at the
/// appropriate [`Ias21RateKind`] rate, returning the per-entity CTA delta vs `prior_presentation`.
pub fn translate_to_presentation(
    functional_amount: Money,
    functional_scale: CurrencyScale,
    presentation_currency: CurrencyCode,
    rate_kind: Ias21RateKind,
    rate_func_to_pres: FxRate,
    policy: RoundingPolicy,
    prior_presentation: Money,
) -> Result<TranslationOutcome, ProblemDetails> {
    if prior_presentation.currency != presentation_currency {
        return Err(fx_error(
            "aifina.ledger.currency_mismatch",
            "prior presentation balance currency mismatch",
            422,
        ));
    }
    let pres_minor_i128 = if functional_amount.currency == presentation_currency {
        i128::from(functional_amount.minor)
    } else {
        convert_fx_i128(
            i128::from(functional_amount.minor),
            functional_scale,
            rate_func_to_pres,
            policy,
        )
        .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?
    };
    let pres_minor = i64::try_from(pres_minor_i128).map_err(|_| {
        fx_error(
            "aifina.ledger.fx_overflow",
            "presentation minor overflow",
            422,
        )
    })?;
    let presentation_amount = Money::new(pres_minor, presentation_currency)
        .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?;
    let cta_delta = presentation_amount
        .checked_sub(prior_presentation)
        .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?;
    Ok(TranslationOutcome {
        rate_kind,
        presentation_amount,
        cta_delta,
    })
}

/// Per-entity Cumulative Translation Adjustment (CTA) rollforward state (IAS 21.48).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityCtaLedger {
    /// Legal entity whose CTA reserve is tracked independently.
    pub entity_org_id: OrgId,
    /// Entity functional currency.
    pub functional_currency: CurrencyCode,
    /// Group presentation currency.
    pub presentation_currency: CurrencyCode,
    /// Current cumulative CTA balance in presentation currency.
    pub cumulative_cta: Money,
    /// True once the entity was disposed and its CTA was reclassified to P&L.
    pub disposed: bool,
}

impl EntityCtaLedger {
    /// Initializes a zero-balance per-entity CTA tracker.
    #[must_use]
    pub fn new(
        entity_org_id: OrgId,
        functional_currency: CurrencyCode,
        presentation_currency: CurrencyCode,
    ) -> Self {
        Self {
            entity_org_id,
            functional_currency,
            presentation_currency,
            cumulative_cta: Money::zero(presentation_currency),
            disposed: false,
        }
    }

    /// Applies a period translation delta to this entity's cumulative CTA reserve.
    pub fn record_translation_delta(&mut self, delta: Money) -> Result<Money, ProblemDetails> {
        if self.disposed {
            return Err(fx_error(
                "aifina.ledger.entity_disposed",
                "cannot post CTA delta to a disposed entity",
                409,
            ));
        }
        if delta.currency != self.presentation_currency {
            return Err(fx_error(
                "aifina.ledger.currency_mismatch",
                "CTA delta currency mismatch",
                422,
            ));
        }
        self.cumulative_cta = self
            .cumulative_cta
            .checked_add(delta)
            .map_err(|e| fx_error("aifina.ledger.fx_overflow", e.to_string(), 422))?;
        Ok(self.cumulative_cta)
    }

    /// Reclassifies the full cumulative CTA balance to P&L on subsidiary disposal (IAS 21.48),
    /// returning the exact reclassified amount and zeroing the remaining entity CTA.
    pub fn reclassify_on_disposal(&mut self) -> Result<Money, ProblemDetails> {
        if self.disposed {
            return Err(fx_error(
                "aifina.ledger.entity_disposed",
                "entity CTA already reclassified on disposal",
                409,
            ));
        }
        let reclassified = self.cumulative_cta;
        self.cumulative_cta = Money::zero(self.presentation_currency);
        self.disposed = true;
        Ok(reclassified)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::RoundingMode;

    #[test]
    fn executes_two_step_ias21_remeasurement_translation_and_entity_cta_disposal()
    -> Result<(), ProblemDetails> {
        let eur = CurrencyCode::EUR;
        let usd = CurrencyCode::USD;
        let aed = CurrencyCode::parse("AED").map_err(|e| fx_error("ccy", e.to_string(), 422))?;
        let triad = CurrencyTriad {
            transaction_currency: eur,
            functional_currency: usd,
            presentation_currency: aed,
        };
        let scale2 = CurrencyScale::Two;
        let policy = RoundingPolicy::new(RoundingMode::HalfUp, scale2);

        // Step 1: 1,000.00 EUR -> USD at 1.100000 (prior carrying = 1,080.00 USD -> +20.00 USD P&L)
        let tx_amt = Money::new(100_000, triad.transaction_currency)
            .map_err(|e| fx_error("m", e.to_string(), 422))?;
        let prior_func = Money::new(108_000, triad.functional_currency)
            .map_err(|e| fx_error("m", e.to_string(), 422))?;
        let eur_usd =
            FxRate::parse("1.100000").map_err(|e| fx_error("rate", e.to_string(), 422))?;
        let rem = remeasure_to_functional(
            tx_amt,
            scale2,
            triad.functional_currency,
            eur_usd,
            policy,
            prior_func,
        )?;
        assert_eq!(rem.functional_amount.minor, 110_000);
        assert_eq!(rem.pnl_delta.minor, 2_000);

        // Step 2: 1,100.00 USD -> AED at exact CBUAE 6-dec rate 3.672500 -> 4,039.75 AED
        let usd_aed =
            FxRate::parse("3.672500").map_err(|e| fx_error("rate", e.to_string(), 422))?;
        let prior_pres = Money::new(400_000, triad.presentation_currency)
            .map_err(|e| fx_error("m", e.to_string(), 422))?;
        let tr = translate_to_presentation(
            rem.functional_amount,
            scale2,
            triad.presentation_currency,
            Ias21RateKind::Closing,
            usd_aed,
            policy,
            prior_pres,
        )?;
        assert_eq!(tr.presentation_amount.minor, 403_975);
        assert_eq!(tr.cta_delta.minor, 3_975);

        let mut cta = EntityCtaLedger::new(
            OrgId::generate(),
            triad.functional_currency,
            triad.presentation_currency,
        );
        cta.record_translation_delta(tr.cta_delta)?;
        assert_eq!(cta.cumulative_cta.minor, 3_975);
        let pnl_reclass = cta.reclassify_on_disposal()?;
        assert_eq!(pnl_reclass.minor, 3_975);
        assert_eq!(cta.cumulative_cta.minor, 0);
        assert!(cta.record_translation_delta(tr.cta_delta).is_err());
        Ok(())
    }
}
