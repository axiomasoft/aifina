//! Fast deterministic domain tests for multi-mode FX revaluation, UE clauses, and USN spreads.

use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, RoundingMode, div_rounded};
use aifina_ledger::domain::coa::{BookScope, FxRevalMode, LegSide};
use aifina_ledger::domain::fx::{
    ContractFxRule, ContractUeCalculator, ConversionSide, ExchangeQuote, FxClauseMode,
    FxPolicySnapshot, FxRateResolver, MAX_GL_MINOR, MultimodeFxValuation, PositionNature,
    TaxSystemKind, UsnFxSpreadCalculator,
};

#[path = "fx_revaluation/fixed_rate.rs"]
mod fixed_rate;

type Res = Result<(), Box<dyn std::error::Error>>;

fn dt(s: &str) -> Result<BusinessDate, Box<dyn std::error::Error>> {
    Ok(BusinessDate::parse(s)?)
}
fn ccy(s: &str) -> Result<CurrencyCode, Box<dyn std::error::Error>> {
    Ok(CurrencyCode::parse(s)?)
}

fn policy(
    sys: TaxSystemKind,
    def: bool,
    end: Option<&str>,
    allow_exp: bool,
    mgmt: bool,
) -> Result<FxPolicySnapshot, Box<dyn std::error::Error>> {
    Ok(FxPolicySnapshot {
        tax_system: sys,
        tax_deferral_on_monetary_reval: def,
        tax_deferral_end_date: end.map(BusinessDate::parse).transpose()?,
        usn_fx_spread_expense_allowed: allow_exp,
        mgmt_reval_enabled: mgmt,
        fx_gain_account_code: "91.01".into(),
        fx_loss_account_code: "91.02".into(),
        oci_equity_account_code: "83.01".into(),
        fx_transit_account_code: "57.02".into(),
        mgmt_fx_gain_account_code: "7110".into(),
        mgmt_fx_loss_account_code: "7210".into(),
        mgmt_fx_transit_account_code: "1050".into(),
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    })
}

fn quote(
    from: &str,
    to: &str,
    d: &str,
    rate: i64,
    scale: i64,
    ef: u8,
    et: u8,
) -> Result<ExchangeQuote, Box<dyn std::error::Error>> {
    Ok(ExchangeQuote {
        rate_ref: "q".into(),
        currency_from: ccy(from)?,
        currency_to: ccy(to)?,
        rate_date: dt(d)?,
        rate_nano: rate,
        unit_scale: scale,
        e_fx: ef,
        e_func: et,
        source: "CBR".into(),
    })
}

#[test]
fn signed_half_up_exponents_scales_and_bounds() -> Res {
    assert_eq!(div_rounded(5, 2, RoundingMode::HalfUp)?, 3);
    assert_eq!(div_rounded(-5, 2, RoundingMode::HalfUp)?, -3);
    assert_eq!(
        FxRateResolver::convert_minor(100, 0, 2, 60_000_000_000, 100, RoundingMode::HalfUp)?,
        6_000
    );
    assert_eq!(
        FxRateResolver::convert_minor(1_000, 3, 2, 300_000_000_000, 1, RoundingMode::HalfUp)?,
        30_000
    );
    assert_eq!(
        FxRateResolver::convert_minor(10_000, 2, 2, 125_000_000_000, 10, RoundingMode::HalfUp)?,
        125_000
    );
    assert_eq!(
        FxRateResolver::convert_minor(
            1_000_000,
            2,
            2,
            65_000_000_000,
            1_000,
            RoundingMode::HalfUp
        )?,
        65_000
    );
    assert!(FxRateResolver::convert_minor(100, 2, 2, 0, 1, RoundingMode::HalfUp).is_err());
    assert!(
        FxRateResolver::convert_minor(100, 2, 2, 90_000_000_000, 5, RoundingMode::HalfUp).is_err()
    );
    assert!(
        FxRateResolver::convert_minor(MAX_GL_MINOR, 2, 2, 2_000_000_000, 1, RoundingMode::HalfUp)
            .is_err()
    );
    // 1:1 rate turns i64::MIN into an exact i64::MIN quotient; it must be a typed error, not an
    // `abs()` overflow panic.
    assert!(
        FxRateResolver::convert_minor(i64::MIN, 2, 2, 1_000_000_000, 1, RoundingMode::HalfUp)
            .is_err()
    );
    Ok(())
}

#[test]
fn fx_363fz_vector_ap_reverse_cutoff_and_mgmt() -> Res {
    let pol = policy(TaxSystemKind::Osno, true, Some("2029-12-31"), false, true)?;
    let (usd, rub) = (ccy("USD")?, ccy("RUB")?);
    let q95 = quote("USD", "RUB", "2026-03-31", 95_000_000_000, 1, 2, 2)?;
    let me = MultimodeFxValuation::evaluate_period_end(
        BookScope::Rsbu,
        FxRevalMode::MonetaryDeferredTax,
        Money::new(1_000_000, usd)?,
        90_000_000,
        90_000_000,
        &q95,
        dt("2026-03-31")?,
        &pol,
        None,
        false,
        RoundingMode::HalfUp,
    )?;
    assert_eq!(
        (
            me.delta_bu_minor,
            me.delta_nu_realized_minor,
            me.bu_tax_diff_code
        ),
        (5_000_000, 0, Some("TEMP_CARRYING_DIFF"))
    );
    assert_eq!(
        PositionNature::Asset.posting_sides(me.delta_bu_minor),
        (LegSide::Debit, true)
    );
    assert_eq!(
        PositionNature::Liability.posting_sides(me.delta_bu_minor),
        (LegSide::Credit, false)
    );

    let q92 = quote("USD", "RUB", "2026-04-10", 92_000_000_000, 1, 2, 2)?;
    let st = MultimodeFxValuation::evaluate_settlement(
        BookScope::Rsbu,
        FxRevalMode::MonetaryDeferredTax,
        Money::new(1_000_000, usd)?,
        Money::new(500_000, usd)?,
        Money::new(95_000_000, rub)?,
        Money::new(90_000_000, rub)?,
        &q92,
        dt("2026-04-10")?,
        &pol,
        None,
        None,
        RoundingMode::HalfUp,
    )?;
    assert_eq!(
        (
            st.delta_bu_minor,
            st.delta_nu_realized_minor,
            st.separate_bu_nu_entries
        ),
        (-3_000_000, 1_000_000, true)
    );
    assert_eq!(
        (
            st.new_bu_base_minor - st.settled_bu_minor,
            st.new_nu_base_minor - st.settled_nu_hist_minor
        ),
        (46_000_000, 45_000_000)
    );

    let eval_1k = |book, d: &str, pnu| -> Result<_, Box<dyn std::error::Error>> {
        Ok(MultimodeFxValuation::evaluate_period_end(
            book,
            FxRevalMode::MonetaryDeferredTax,
            Money::new(100_000, usd)?,
            9_000_000,
            pnu,
            &q95,
            dt(d)?,
            &pol,
            None,
            false,
            RoundingMode::HalfUp,
        )?)
    };
    let (last, next) = (
        eval_1k(BookScope::Rsbu, "2029-12-31", 9_000_000)?,
        eval_1k(BookScope::Rsbu, "2030-01-01", 9_000_000)?,
    );
    assert_eq!(
        (last.delta_nu_realized_minor, next.delta_nu_realized_minor),
        (0, 500_000)
    );
    let mgmt = eval_1k(BookScope::Mgmt, "2026-03-31", 0)?;
    assert_eq!(
        (mgmt.delta_bu_minor, mgmt.delta_nu_realized_minor),
        (500_000, 0)
    );
    Ok(())
}

#[test]
fn modes_ue_clauses_oci_non_monetary_and_usn_spreads() -> Res {
    let pol_osno = policy(TaxSystemKind::Osno, true, Some("2029-12-31"), false, false)?;
    let (usd, rub) = (ccy("USD")?, ccy("RUB")?);
    let q = quote("USD", "RUB", "2026-03-31", 95_000_000_000, 1, 2, 2)?;
    assert!(
        MultimodeFxValuation::evaluate_period_end(
            BookScope::Rsbu,
            FxRevalMode::NonMonetaryHistorical,
            Money::new(100_000, usd)?,
            9_000_000,
            9_000_000,
            &q,
            dt("2026-03-31")?,
            &pol_osno,
            None,
            true,
            RoundingMode::HalfUp,
        )
        .is_err()
    );
    let oci = MultimodeFxValuation::evaluate_period_end(
        BookScope::Rsbu,
        FxRevalMode::NetForeignInvestment,
        Money::new(100_000, usd)?,
        9_000_000,
        9_000_000,
        &q,
        dt("2026-03-31")?,
        &pol_osno,
        None,
        false,
        RoundingMode::HalfUp,
    )?;
    assert!(
        oci.use_oci_equity && oci.bu_pbu18_origin == "oci_83" && oci.delta_nu_realized_minor == 0
    );

    let cid = PrefixedUlid::generate("cnt")?;
    let mk_rule =
        |m, shift, bps, lo, hi, fix| -> Result<ContractFxRule, Box<dyn std::error::Error>> {
            Ok(ContractFxRule {
                id: None,
                contract_id: cid.clone(),
                clause_mode: m,
                rate_date_shift_days: shift,
                spread_bps: bps,
                corridor_min_nano: lo,
                corridor_max_nano: hi,
                fixed_rate_nano: fix,
                valid_from: dt("2026-01-01")?,
                valid_to: None,
            })
        };
    assert_eq!(
        ContractUeCalculator::quote_lookup_date(dt("2026-04-10")?, -2)?,
        dt("2026-04-08")?
    );
    assert_eq!(
        ContractUeCalculator::effective_rate_nano(
            &mk_rule(FxClauseMode::CbrPlusPct, 0, 200, None, None, None)?,
            Some(100_000_000_000)
        )?,
        102_000_000_000
    );
    assert_eq!(
        ContractUeCalculator::effective_rate_nano(
            &mk_rule(
                FxClauseMode::Corridor,
                0,
                0,
                Some(85_000_000_000),
                Some(92_000_000_000),
                None
            )?,
            Some(95_000_000_000)
        )?,
        92_000_000_000
    );
    let fixed = mk_rule(
        FxClauseMode::FixedRate,
        0,
        0,
        None,
        None,
        Some(89_000_000_000),
    )?;
    assert_eq!(
        MultimodeFxValuation::evaluate_period_end(
            BookScope::Rsbu,
            FxRevalMode::ContractDriven,
            Money::new(100_000, usd)?,
            8_900_000,
            8_900_000,
            &q,
            dt("2026-03-31")?,
            &pol_osno,
            Some(&fixed),
            false,
            RoundingMode::HalfUp
        )?
        .delta_bu_minor,
        0
    );
    let q_ue = quote("USD", "RUB", "2026-04-10", 92_333_333_333, 1, 2, 2)?;
    assert_eq!(
        ContractUeCalculator::convert_payment_to_ue(
            Money::new(9_233_334, rub)?,
            &q_ue,
            Some(Money::new(100_000, usd)?),
            true,
            RoundingMode::HalfUp
        )?
        .minor,
        100_000
    );

    let usn_allow = policy(TaxSystemKind::UsnIncomeExpense, false, None, true, false)?;
    let usn_deny = policy(TaxSystemKind::UsnIncomeExpense, false, None, false, false)?;
    let q90 = quote("USD", "RUB", "2026-03-10", 90_000_000_000, 1, 2, 2)?;
    let usd1k = Money::new(100_000, usd)?;
    for (side, bank, pol, sp, ki, ke, cat) in [
        (
            ConversionSide::BuyForeign,
            9_200_000,
            &usn_allow,
            -200_000,
            0,
            200_000,
            Some("FX_SPREAD_PP45"),
        ),
        (
            ConversionSide::BuyForeign,
            9_200_000,
            &usn_deny,
            -200_000,
            0,
            0,
            None,
        ),
        (
            ConversionSide::SellForeign,
            9_150_000,
            &usn_allow,
            150_000,
            150_000,
            0,
            None,
        ),
        (
            ConversionSide::SellForeign,
            9_000_000,
            &usn_allow,
            0,
            0,
            0,
            None,
        ),
    ] {
        let p = UsnFxSpreadCalculator::evaluate(
            side,
            usd1k,
            Money::new(bank, rub)?,
            &q90,
            pol,
            RoundingMode::HalfUp,
        )?;
        assert_eq!(
            (
                p.signed_spread_minor,
                p.kudir_income_minor,
                p.kudir_expense_minor,
                p.expense_category.as_deref()
            ),
            (sp, ki, ke, cat)
        );
    }

    // Verify UE CBR_PLUS_PCT applies spread once, interval splitting preserves earlier ranges,
    // and settlement valuation rejects functional-currency mismatches.
    let apr = ContractFxRule {
        id: Some(PrefixedUlid::generate("fxr")?),
        ..mk_rule(FxClauseMode::CbrPlusPct, 0, 200, None, None, None)?
    };
    let may = ContractFxRule {
        valid_from: dt("2026-05-01")?,
        ..mk_rule(FxClauseMode::CbrPlusPct, 0, 500, None, None, None)?
    };
    let (sup, slices) =
        ContractUeCalculator::split_overlapping_rules(std::slice::from_ref(&apr), &may);
    assert_eq!((sup.len(), slices.len()), (1, 1));
    assert_eq!(
        (
            slices[0].valid_from,
            slices[0].valid_to,
            slices[0].spread_bps
        ),
        (dt("2026-01-01")?, Some(dt("2026-05-01")?), 200)
    );
    let ue_me = MultimodeFxValuation::evaluate_period_end(
        BookScope::Rsbu,
        FxRevalMode::ContractDriven,
        Money::new(100_000, usd)?,
        9_000_000,
        9_000_000,
        &q90,
        dt("2026-03-31")?,
        &pol_osno,
        Some(&apr),
        false,
        RoundingMode::HalfUp,
    )?;
    assert_eq!(
        (
            ue_me.effective_rate_nano,
            ue_me.new_bu_base_minor,
            ue_me.delta_bu_minor
        ),
        (91_800_000_000, 9_180_000, 180_000)
    );
    let q_eur = quote("USD", "EUR", "2026-03-31", 920_000_000, 1, 2, 2)?;
    assert!(
        MultimodeFxValuation::evaluate_settlement(
            BookScope::Rsbu,
            FxRevalMode::MonetaryDeferredTax,
            Money::new(100_000, usd)?,
            Money::new(50_000, usd)?,
            Money::new(9_000_000, rub)?,
            Money::new(9_000_000, rub)?,
            &q_eur,
            dt("2026-03-31")?,
            &pol_osno,
            None,
            None,
            RoundingMode::HalfUp,
        )
        .is_err()
    );
    Ok(())
}
