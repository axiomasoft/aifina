//! Fixed-rate payments replace the settled slice while preserving the carrying value left open.
use super::{
    BookScope, ContractFxRule, FxClauseMode, FxRevalMode, Money, MultimodeFxValuation,
    PrefixedUlid, Res, RoundingMode, TaxSystemKind, ccy, dt, policy, quote,
};

#[test]
fn allocated_payment_residual_preserves_remaining_book_and_tax_bases() -> Res {
    let date = dt("2026-04-12")?;
    let (usd, rub) = (ccy("USD")?, ccy("RUB")?);
    let market = quote("USD", "RUB", "2026-04-12", 97_000_000_000, 1, 2, 2)?;
    let rule = ContractFxRule {
        id: None,
        contract_id: PrefixedUlid::generate("cnt")?,
        clause_mode: FxClauseMode::FixedRate,
        fixed_rate_nano: Some(90_500_000_000),
        spread_bps: 0,
        rate_date_shift_days: 0,
        corridor_min_nano: None,
        corridor_max_nano: None,
        valid_from: date,
        valid_to: None,
    };
    for deferred in [true, false] {
        let policy = policy(
            TaxSystemKind::Osno,
            deferred,
            Some("2029-12-31"),
            false,
            true,
        )?;
        for (open, carrying, paid, expected_delta, remaining) in [
            (1, 91, 90, -1, 0),
            (1, 90, 91, 1, 0),
            (2, 181, 90, -1, 90),
            (1, 1, 0, -1, 0),
        ] {
            let plan = MultimodeFxValuation::evaluate_settlement(
                BookScope::Rsbu,
                FxRevalMode::ContractDriven,
                Money::new(open, usd)?,
                Money::new(1, usd)?,
                Money::new(carrying, rub)?,
                Money::new(carrying, rub)?,
                &market,
                date,
                &policy,
                Some(&rule),
                Some(Money::new(paid, rub)?),
                RoundingMode::HalfUp,
            )?;
            assert_eq!(plan.effective_rate_nano, 90_500_000_000);
            assert_eq!(
                (plan.delta_bu_minor, plan.delta_nu_realized_minor),
                (expected_delta, expected_delta)
            );
            assert_eq!(plan.settled_bu_minor, paid);
            assert_eq!(plan.new_bu_base_minor - plan.settled_bu_minor, remaining);
            assert_eq!(
                plan.new_nu_base_minor - plan.settled_nu_hist_minor,
                remaining
            );
            assert_eq!(
                plan.delta_nu_base_minor,
                if deferred { 0 } else { expected_delta }
            );
        }
    }
    Ok(())
}
