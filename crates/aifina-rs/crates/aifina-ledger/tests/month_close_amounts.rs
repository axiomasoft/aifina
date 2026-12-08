//! Monetary schedule boundaries and overflow handling through the close domain.

#[path = "support/month_close_policy.rs"]
mod close_policy;

use aifina_core::{CurrencyCode, Money, WireMoney, canonicalize_jcs_string};
use aifina_ledger::domain::month_close::inputs::{AvcoTrueUpInput, Vat170Input};
use aifina_ledger::domain::month_close::stages_ops::plan_stage_1d_avco_true_up;
use aifina_ledger::domain::month_close::stages_tax::plan_stage_6v_vat_proportion;
use aifina_ledger::ports::month_close::MonthCloseInputs;
use serde_json::json;

#[test]
fn aggregate_range_and_currency_are_exact_in_schedule_amounts() -> Result<(), String> {
    for value in [i64::MIN, 9_007_199_254_740_993_i64, i64::MAX] {
        let wire = WireMoney::new(value, CurrencyCode::RUB);
        assert!(Money::try_from(wire).is_err());
        let data = json!({"precheck":{"trialBalanceImbalanceMinor":wire}});
        let inputs: MonthCloseInputs = serde_json::from_value(data).map_err(|e| e.to_string())?;
        let canonical = canonicalize_jcs_string(&inputs).map_err(|e| e.to_string())?;
        assert!(canonical.contains(&format!(r#""currency":"RUB","minor":"{value}""#)));
        let persisted: MonthCloseInputs =
            serde_json::from_str(&canonical).map_err(|e| e.to_string())?;
        assert_eq!(
            persisted
                .into_minor_units(CurrencyCode::RUB)
                .map_err(|e| e.detail)?
                .precheck
                .trial_balance_imbalance_minor,
            value
        );
    }
    for value in [
        json!(null),
        json!("1"),
        json!(1),
        json!({"minor":1,"currency":"RUB"}),
        json!({"minor":"-0","currency":"RUB"}),
        json!({"minor":"01","currency":"RUB"}),
        json!({"minor":"0","currency":"RUB","value":0}),
    ] {
        assert!(
            serde_json::from_value::<MonthCloseInputs>(
                json!({"availableLossCarryforwardMinor":value})
            )
            .is_err()
        );
    }
    let foreign = json!({"minor":"0","currency":"USD"});
    for schedule in [
        json!({"availableLossCarryforwardMinor":foreign}),
        json!({"precheck":{"unclosedArAdvances":{"customer":foreign}}}),
        json!({"costAllocation":{"targets":[{"targetKey":"order","revenueWeight":"1","directLaborWeight":"0","directMaterialWeight":"0","direct20NuMinor":foreign}]}}),
    ] {
        let data: MonthCloseInputs = serde_json::from_value(schedule).map_err(|e| e.to_string())?;
        let err = data
            .into_minor_units(CurrencyCode::RUB)
            .err()
            .ok_or("accepted mismatched currency")?;
        assert_eq!(err.code, "aifina.ledger.currency_mismatch");
    }
    Ok(())
}

#[test]
fn unrepresentable_posting_or_sum_returns_an_accounting_error() -> Result<(), String> {
    let policy = close_policy::policy();
    let cur = CurrencyCode::RUB;
    let avco = AvcoTrueUpInput {
        bu_delta_minor: i64::MIN,
        nu_delta_minor: 0,
    };
    let err = plan_stage_1d_avco_true_up(&avco, &policy.roles, cur)
        .err()
        .ok_or("accepted overflowing movement")?;
    assert_eq!(err.code, "aifina.ledger.overflow");
    let vat = Vat170Input {
        taxable_only_vat_minor: i64::MAX,
        mixed_pool_vat_minor: 1,
        total_aggregate_cost_minor: 1,
        ..Vat170Input::default()
    };
    let err = plan_stage_6v_vat_proportion("2026-Q1", &vat, &policy, cur)
        .err()
        .ok_or("accepted overflowing VAT sum")?;
    assert_eq!(err.code, "aifina.ledger.overflow");
    Ok(())
}
