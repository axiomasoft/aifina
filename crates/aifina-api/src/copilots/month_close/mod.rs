//! Deterministic month-close checks and trial-balance previews.

pub use aifina_analytics::month_close::osv_before_after_simulator;
pub use aifina_analytics::month_close::{
    mc_predicates_01_to_15_gl_ar_ap, mc_predicates_27_to_36_fsbu_pbu18_flux,
    month_close_copilot_service,
};

pub mod mc_predicates_16_to_26_tax_pack_bridge;

#[cfg(test)]
#[path = "../../../tests/support/month_close_controls.rs"]
mod fixtures;

#[cfg(test)]
mod tests {
    use super::{
        fixtures::{RULES, clean_snapshot, signed_pack},
        mc_predicates_01_to_15_gl_ar_ap::{LedgerControls, Reconciliation},
        mc_predicates_16_to_26_tax_pack_bridge::MonthCloseRules,
        mc_predicates_27_to_36_fsbu_pbu18_flux::StatementControls,
        osv_before_after_simulator::{TrialBalance, simulate},
    };
    use aifina_core::{BusinessDate, CurrencyCode, WireMoney};
    use aifina_ledger::domain::month_close::inputs::PrecheckFacts;
    use ed25519_dalek::SigningKey;
    use std::{collections::BTreeMap, error::Error};

    #[test]
    fn copilot_mc_36_predicates_smoke() -> Result<(), Box<dyn Error>> {
        let key = aifina_testkit::license::test_signing_key();
        let bytes = signed_pack(&key, RULES, RULES)?;
        assert_eq!(
            MonthCloseRules::from_signed_pack(
                &bytes,
                &SigningKey::from_bytes(&[63; 32]).verifying_key()
            )
            .err()
            .ok_or("wrong key accepted")?
            .code,
            "aifina.copilot.invalid_month_close_rules"
        );
        let rules = MonthCloseRules::from_signed_pack(&bytes, &key.verifying_key())?;
        let period = "2026-03";
        let mut snapshot = clean_snapshot();
        let clean = snapshot.evaluate(period, &rules)?;
        assert!(clean.passed && clean.findings.is_empty());
        assert_eq!(clean.checks_evaluated, 36);
        let mismatch = Reconciliation {
            ledger_minor: 13,
            control_minor: 10,
        };
        snapshot.precheck = PrecheckFacts {
            negative_disallowed_balances: BTreeMap::from([("stock".into(), -1)]),
            unclosed_ar_advances: BTreeMap::from([("ar".into(), 1)]),
            unclosed_ap_advances: BTreeMap::from([("ap".into(), 1)]),
            trial_balance_imbalance_minor: 1,
            bank_51_gap_refs: vec!["gap".into()],
            open_transit_5701: vec![("transfer".into(), BusinessDate::parse("2026-03-20")?)],
            missing_fx_quote_currencies: vec![CurrencyCode::EUR],
            ..Default::default()
        };
        snapshot.ledger = LedgerControls {
            inverted_liabilities: 1,
            acquiring_age_days: 6,
            unmapped_lines: 1,
            open_items: mismatch,
            payroll: mismatch,
            doubtful_debt: mismatch,
            supplier_advance_days: 61,
            overdue_staff_advances: 1,
            debt_age_days: 1096,
            ..Default::default()
        };
        snapshot.statements = StatementControls {
            missing_depreciation: 1,
            incomplete_leases: 1,
            commissioned_capex_days: 31,
            missing_accruals: 1,
            open_cost_accounts: 1,
            open_result_accounts: 1,
            identity_residual_minor: -2,
            bridge_residual_minor: 1,
            pnl_lines: vec![mismatch],
            ..Default::default()
        };
        let inputs = snapshot
            .tax
            .get_mut("settlement")
            .ok_or("missing fixture")?;
        for key in [
            "advance_tax_due",
            "advance_deduction_due",
            "unapplied_deduction_due",
            "prohibited_input_credit",
            "sales_book_difference",
            "obsolete_rate_shipments",
            "ineligible_lot_expenses",
            "income_excluding_tax",
            "director_subject",
            "reduced_contributions",
            "agent_tax_due",
        ] {
            inputs.insert(key.into(), 1);
        }
        inputs.insert("income_minor".into(), 2_000_000_001);
        let report = snapshot.evaluate(period, &rules)?;
        assert!(!report.passed);
        assert_eq!(
            report
                .findings
                .iter()
                .map(|f| f.rule_code.as_str())
                .collect::<Vec<_>>(),
            (1..=36).map(|i| format!("MC-{i:02}")).collect::<Vec<_>>()
        );
        snapshot.precheck.bank_51_gap_refs.push("another".into());
        let canonical = snapshot.evaluate(period, &rules)?.to_jcs()?;
        snapshot.precheck.bank_51_gap_refs.reverse();
        assert_eq!(canonical, snapshot.evaluate(period, &rules)?.to_jcs()?);

        snapshot
            .precheck
            .unclosed_ar_advances
            .insert("settlement".into(), 1);
        let deduplicated = snapshot.evaluate(period, &rules)?;
        assert!(!deduplicated.findings.iter().any(|f| f.rule_code == "MC-17"));
        snapshot
            .tax
            .get_mut("settlement")
            .ok_or("missing fixture")?
            .insert("missing_shipment_refs".into(), 1);
        assert!(
            snapshot
                .evaluate(period, &rules)?
                .findings
                .iter()
                .any(|f| f.rule_code == "MC-17")
        );
        snapshot
            .tax
            .get_mut("settlement")
            .ok_or("missing fixture")?
            .remove("director_base_minor");
        assert_eq!(
            snapshot
                .evaluate(period, &rules)
                .err()
                .ok_or("missing error")?
                .code,
            "aifina.copilot.invalid_month_close_rules"
        );

        let base = TrialBalance {
            currency: CurrencyCode::EUR,
            rows: BTreeMap::new(),
        };
        let preview = simulate(
            &base,
            [("cost", "cash", WireMoney::new(200, CurrencyCode::EUR))],
        )?;
        assert_eq!(preview.balance("cash").closing_minor()?, -200);
        assert_eq!(preview.balance("cost").closing_minor()?, 200);
        assert!(base.rows.is_empty());
        Ok(())
    }
}
