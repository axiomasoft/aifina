use super::*;
use aifina_core::RoundingMode;

fn signed_credit(invoice_ref: &str, date: &str, seq: u32, amount: &str) -> ValidatedFact {
    signed(3, amount, |w| {
        w["aggregateRef"] = json!(format!("test-credit-{seq}"));
        w["cursorSeq"] = json!(seq.to_string());
        w["originalFactRef"] = json!(invoice_ref);
        w["economicDate"] = json!(date);
        w["occurredAt"] = json!(format!("{date}T14:00:00Z"));
        w["taxContext"]["vatRateCode"] = json!("VAT_22");
        let identity = json!({
            "aggregateRef": w["aggregateRef"], "environment": w["environment"],
            "factType": w["factType"], "installationRef": w["installationRef"],
            "revision": w["revision"], "sellerRef": w["sellerRef"],
        });
        w["sourceFactRef"] = json!(format!("sha256:{}", jcs_sha256_hex(&identity).unwrap()));
    })
}

#[test]
fn sequential_credits_exhaust_posted_vat_and_reverse_only_recognized_revenue() {
    let invoice = signed(2, "0.04", |w| {
        w["servicePeriod"] = json!({"startDate":"2026-04-01","endDate":"2026-06-30"});
        w["settledAdvanceRefs"] = json!([]);
    });
    for (date, recognized) in [("2026-04-06", 0), ("2026-05-01", 1)] {
        let mut tx = Snapshot::new(&invoice, rule("VAT_22", 22, 122));
        let issued = tx.plan(&invoice);
        assert_journal(&issued, &[("62.01", "98.01", 4), ("98.01", "68.02", 1)]);
        assert_vat(&issued, EntryKind::TaxOutput, "01", 1);
        let mut balance = issued.invoice_balance.unwrap();
        assert_eq!(
            (&balance.invoice_ref, balance.gross, balance.vat),
            (&issued.source_fact_ref, money(4), money(1))
        );
        let mut pending = issued.schedule;
        assert_eq!(pending.len(), 3);
        for row in &pending {
            assert_eq!(row.rsbu.amount, money(1));
            assert_eq!(row.rsbu, row.nu);
            assert_eq!(row.rsbu, row.mgmt);
        }
        pending.retain(|row| row.date > day(date));
        tx.state.posting_date = day(date);
        tx.state.vat.pinned.rounding = RoundingMode::HalfEven;
        for (seq, vat, gross_left, pending_left) in
            [(10405, 1, 2, 2 - recognized), (10406, 0, 0, 0)]
        {
            let note = signed_credit(&issued.source_fact_ref, date, seq, "0.02");
            tx.insert_original(
                &note,
                OriginalEffect::Invoice {
                    vat: issued.vat_rule.clone(),
                    balance,
                    pending_recognition: Some(
                        pending.iter().map(|r| (r.date, r.rsbu.amount)).collect(),
                    ),
                    period: issued.target_period.clone(),
                },
            );
            if gross_left == 0 {
                let excessive = signed_credit(&issued.source_fact_ref, date, 10407, "0.03");
                assert!(
                    matches!(project(&excessive, &tx), Err(ProjectionError::Ledger(error))
                    if error.code == "aifina.ledger.invalid_telescopic_slice")
                );
            }
            let plan = tx.plan(&note);
            let journal: &[(&str, &str, i64)] = if gross_left == 2 {
                &[("62.01", "98.01", -2), ("98.01", "68.02", -1)]
            } else if recognized == 1 {
                &[("98.01", "90.01.1", -1), ("62.01", "98.01", -2)]
            } else {
                &[("62.01", "98.01", -2)]
            };
            assert_journal(&plan, journal);
            assert_vat(&plan, EntryKind::TaxInput, "18", vat);
            tx.receipts.insert(
                (tx.scope.org_id.clone(), plan.source_fact_ref.clone()),
                AppliedReceipt::from(&plan),
            );
            balance = plan.invoice_balance.unwrap();
            assert_eq!(balance, invoice_balance(&note, gross_left, 0));
            let reduction = plan.schedule_reduction.unwrap();
            assert_eq!(reduction.invoice_ref, issued.source_fact_ref);
            for (date, amount) in reduction.installments {
                let row = pending.iter_mut().find(|row| row.date == date).unwrap();
                for book in [&mut row.rsbu, &mut row.nu, &mut row.mgmt] {
                    book.amount = book.amount.checked_sub(amount).unwrap();
                    assert!(book.amount.minor >= 0);
                }
            }
            assert_eq!(
                pending.iter().map(|r| r.rsbu.amount.minor).sum::<i64>(),
                pending_left
            );
            assert!(pending.iter().all(|r| r.rsbu == r.nu && r.rsbu == r.mgmt));
        }
    }
}

#[test]
fn closed_quarter_credits_use_the_historical_rounding_and_terminal_vat_remainder() {
    let first = signed(3, "0.02", |w| {
        w["taxContext"]["vatRateCode"] = json!("VAT_22")
    });
    let mut balance = invoice_balance(&first, 4, 1);
    let last = signed_credit(&balance.invoice_ref, "2026-04-06", 10406, "0.02");
    let mut tx = Snapshot::new(&first, rule("VAT_22", 22, 122));
    let mut historical = tx.state.vat.clone();
    historical.pinned.rounding = RoundingMode::HalfEven;
    for (note, vat, gross_left) in [(&first, 0, 2), (&last, 1, 0)] {
        tx.insert_original(
            note,
            OriginalEffect::Invoice {
                vat: historical.clone(),
                balance,
                pending_recognition: None,
                period: period("2026-01-01", "2026-03-31", PeriodLockState::HardClosed),
            },
        );
        let plan = tx.plan(note);
        if vat == 0 {
            assert_journal(&plan, &[("91.02", "62.01", 2)]);
        } else {
            assert_journal(&plan, &[("91.02", "62.01", 2), ("68.02", "91.01", 1)]);
        }
        assert_vat(&plan, EntryKind::TaxInput, "18", vat);
        balance = plan.invoice_balance.unwrap();
        assert_eq!(balance, invoice_balance(note, gross_left, 1 - vat));
    }
}
