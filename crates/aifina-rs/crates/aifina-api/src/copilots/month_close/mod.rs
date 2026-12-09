//! Deterministic month-close checks and trial-balance previews.

pub use aifina_analytics::month_close::osv_before_after_simulator;
pub use aifina_analytics::month_close::{
    mc_predicates_01_to_15_gl_ar_ap, mc_predicates_27_to_36_fsbu_pbu18_flux,
    month_close_copilot_service,
};

pub mod mc_predicates_16_to_26_tax_pack_bridge;

#[cfg(test)]
mod tests {
    use super::{
        mc_predicates_01_to_15_gl_ar_ap::{LedgerControls, Reconciliation},
        mc_predicates_16_to_26_tax_pack_bridge::MonthCloseRules,
        mc_predicates_27_to_36_fsbu_pbu18_flux::StatementControls,
        month_close_copilot_service::MonthCloseSnapshot,
        osv_before_after_simulator::{TrialBalance, simulate},
    };
    use aifina_core::{BusinessDate, CurrencyCode, WireMoney, canonicalize_jcs_bytes};
    use aifina_ledger::domain::month_close::inputs::PrecheckFacts;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::{
        collections::BTreeMap,
        error::Error,
        io::{Cursor, Write},
    };
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn signed_pack(key: &SigningKey) -> Result<Vec<u8>, Box<dyn Error>> {
        let path = "rules/month_close_mc16_mc26_cel.json";
        let rules = include_bytes!(
            "../../../../../../../packs/ru/atcp/rules/month_close_mc16_mc26_cel.json"
        );
        let manifest = canonicalize_jcs_bytes(
            &json!({"contentPackVersion":2,"packId":"month-close","files":[
                {"path":path,"size_bytes":rules.len(),"sha256":hex::encode(Sha256::digest(rules))}
            ]}),
        )?;
        let signature = key.sign(&manifest).to_bytes();
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            (path, rules.as_slice()),
            ("manifest.jcs.json", &manifest),
            ("manifest.jcs.sig", &signature),
        ] {
            archive.start_file(name, SimpleFileOptions::default())?;
            archive.write_all(bytes)?;
        }
        Ok(archive.finish()?.into_inner())
    }

    #[test]
    fn copilot_mc_36_predicates_smoke() -> Result<(), Box<dyn Error>> {
        let key = aifina_testkit::license::test_signing_key();
        let bytes = signed_pack(&key)?;
        assert!(
            MonthCloseRules::from_signed_pack(
                &bytes,
                &SigningKey::from_bytes(&[63; 32]).verifying_key()
            )
            .is_err()
        );
        let rules = MonthCloseRules::from_signed_pack(&bytes, &key.verifying_key())?;
        let period = "2026-03";
        let tax_inputs = [
            "advance_deduction_due",
            "advance_tax_booked",
            "advance_tax_deducted",
            "advance_tax_due",
            "agent_tax_due",
            "agent_tax_withheld",
            "allocation_difference",
            "director_base_minor",
            "director_subject",
            "elected_band",
            "eligible_activity",
            "income_excluding_tax",
            "income_minor",
            "income_register_net",
            "ineligible_lot_expenses",
            "missing_shipment_refs",
            "obsolete_rate_shipments",
            "prohibited_input_credit",
            "purchase_book_difference",
            "qualifying_share_bps",
            "reduced_contributions",
            "sales_book_difference",
            "unapplied_deduction_due",
        ]
        .map(|key| (key.to_owned(), 0));
        let mut snapshot = MonthCloseSnapshot {
            tax: BTreeMap::from([("settlement".into(), BTreeMap::from(tax_inputs))]),
            ..Default::default()
        };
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
                .map(|f| f.rule_code.clone())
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
        assert!(snapshot.evaluate(period, &rules).is_err());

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
