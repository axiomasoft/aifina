mod credit_notes;

use super::{snapshot::*, *};
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_tax::domain::entry_kind::EntryKind;

fn assert_journal(plan: &PostingPlan, expected: &[(&str, &str, i64)]) {
    assert_eq!(plan.movements.len(), expected.len());
    for (m, &(debit, credit, minor)) in plan.movements.iter().zip(expected) {
        assert_eq!(
            (m.debit, m.credit, m.amount, m.is_red_storno),
            (debit, credit, money(minor), minor < 0)
        );
    }
}

fn assert_vat(plan: &PostingPlan, kind: EntryKind, kvo: &str, minor: i64) {
    let entry = plan.vat_entry.as_ref().unwrap();
    assert_eq!(
        (entry.kind, entry.kvo, entry.amount),
        (kind, kvo, money(minor))
    );
}

#[test]
fn payment_refund_and_final_allocation_close_the_original_lot() {
    let rate = rule("VAT_22_122", 22, 122);
    let payment = signed(0, "146400.00", |_| {});
    let mut tx = Snapshot::new(&payment, rate.clone());
    let captured = tx.plan(&payment);
    assert_journal(
        &captured,
        &[("51", "62.02", 14_640_000), ("76.АВ", "68.02", 2_640_000)],
    );
    assert_vat(&captured, EntryKind::TaxAdvance, "02", 2_640_000);
    let income = captured.income.unwrap();
    assert_eq!(
        (income.date, income.amount),
        (day("2026-04-12"), money(12_000_000))
    );
    let opened = captured.lot.unwrap();
    assert_eq!(opened.payment_ref, payment.details().source_fact_ref);
    assert_eq!(
        (opened.gross, opened.vat),
        (money(14_640_000), money(2_640_000))
    );

    let refund = signed(1, "24400", |_| {});
    tx.state.posting_date = refund.details().economic_date;
    tx.insert_original(&refund, OriginalEffect::Fact(FactType::PaymentCaptured));
    tx.state.lot = Some(lot(
        &opened.payment_ref,
        opened.gross.minor,
        opened.vat.minor,
        rate.clone(),
    ));
    let refunded = tx.plan(&refund);
    assert_journal(
        &refunded,
        &[("62.02", "51", 2_440_000), ("68.02", "76.АВ", 440_000)],
    );
    assert_vat(&refunded, EntryKind::TaxInput, "22", 440_000);
    let income = refunded.income.unwrap();
    assert_eq!(
        (income.date, income.amount),
        (refund.details().economic_date, money(-2_000_000))
    );
    let released = refunded.lot.unwrap();
    assert_eq!(released.payment_ref, opened.payment_ref);
    assert_eq!(
        (released.gross, released.vat),
        (money(-2_440_000), money(-440_000))
    );

    let allocation = signed(5, "122000", |w| {
        w["taxContext"]["vatRateCode"] = json!("VAT_22_122")
    });
    let mut tx = Snapshot::new(&allocation, rate.clone());
    let balance = lot(
        &opened.payment_ref,
        opened.gross.minor + released.gross.minor,
        opened.vat.minor + released.vat.minor,
        rate,
    );
    tx.state.lot = Some(balance.clone());
    let allocated = tx.plan(&allocation);
    assert_journal(
        &allocated,
        &[
            ("62.02", "62.01", 12_200_000),
            ("68.02", "76.АВ", 2_200_000),
        ],
    );
    assert_vat(&allocated, EntryKind::TaxInput, "22", 2_200_000);
    assert!(allocated.vat_entry.unwrap().column_7a);
    let change = allocated.lot.unwrap();
    assert_eq!(change.payment_ref, opened.payment_ref);
    assert_eq!(
        (
            balance.gross.minor + change.gross.minor,
            balance.vat.minor + change.vat.minor
        ),
        (0, 0)
    );
}

#[test]
fn cash_channels_and_partial_clearance_use_independent_inputs() {
    for channel in ["card_acquiring", "sbp"] {
        let f = signed(0, "146400", |w| w["settlementChannel"] = json!(channel));
        let p = Snapshot::new(&f, rule("VAT_22_122", 22, 122)).plan(&f);
        assert_journal(
            &p,
            &[
                ("57.03", "62.02", 14_640_000),
                ("76.АВ", "68.02", 2_640_000),
            ],
        );
        let f = signed(1, "24400", |w| w["settlementChannel"] = json!(channel));
        let rate = rule("VAT_22_122", 22, 122);
        let mut tx = Snapshot::new(&f, rate.clone());
        tx.insert_original(&f, OriginalEffect::Fact(FactType::PaymentCaptured));
        tx.state.lot = Some(lot(
            f.details().original_fact_ref.as_deref().unwrap(),
            14_640_000,
            2_640_000,
            rate,
        ));
        assert_journal(
            &tx.plan(&f),
            &[("62.02", "57.03", 2_440_000), ("68.02", "76.АВ", 440_000)],
        );
    }
    let f = signed(5, "0.01", |_| {});
    let rate = rule("VAT_5_105", 5, 105);
    let mut tx = Snapshot::new(&f, rate.clone());
    // One cent of VAT remains after earlier tranches. The nominal rate on a cent gives zero.
    tx.state.lot = Some(lot("payment", 2, 1, rate));
    let p = tx.plan(&f);
    assert_journal(&p, &[("62.02", "62.01", 1), ("68.02", "76.АВ", 1)]);
    assert_eq!(p.lot.unwrap().vat, money(-1));
    let remaining = tx.state.lot.as_mut().unwrap();
    remaining.gross = money(1);
    remaining.vat = money(0);
    let terminal = tx.plan(&f);
    assert_journal(&terminal, &[("62.02", "62.01", 1)]);
    assert_eq!(terminal.lot.unwrap().vat, money(0));
}

#[test]
fn act_quarter_vat_and_service_month_hamilton_match_three_books() {
    let f = signed(2, "122000", |w| {
        w["servicePeriod"] = json!({"startDate":"2026-01-01","endDate":"2026-12-31"});
        w["settledAdvanceRefs"][0]["settledGrossMinor"] = json!("6100000");
        w["settledAdvanceRefs"][1]["settledGrossMinor"] = json!("6100000");
    });
    let p = Snapshot::new(&f, rule("VAT_22", 22, 122)).plan(&f);
    assert_journal(
        &p,
        &[
            ("62.01", "98.01", 12_200_000),
            ("98.01", "68.02", 2_200_000),
        ],
    );
    assert_vat(&p, EntryKind::TaxOutput, "01", 2_200_000);
    assert_eq!(p.vat_entry.unwrap().quarter, "2026-Q2");
    let oracle = [
        849315, 767123, 849315, 821918, 849315, 821918, 849315, 849315, 821918, 849315, 821918,
        849315,
    ];
    let mut balance = 10_000_000;
    assert_eq!(p.schedule.len(), 12);
    for (index, (month, amount)) in p.schedule.iter().zip(oracle).enumerate() {
        assert_eq!(month.date.inner().month(), i8::try_from(index + 1).unwrap());
        assert_eq!(month.date.inner().day(), month.date.inner().days_in_month());
        assert_eq!(month.rsbu, month.nu);
        assert_eq!(month.nu, month.mgmt);
        assert_eq!(
            (month.rsbu.debit, month.rsbu.credit, month.rsbu.amount),
            ("98.01", "90.01.1", money(amount))
        );
        balance -= month.rsbu.amount.minor;
    }
    assert_eq!(balance, 0);
    let docs: Vec<_> = p
        .settled_advances
        .iter()
        .map(|a| (a.doc_no.as_str(), a.doc_date))
        .collect();
    assert_eq!(
        docs,
        [
            ("АВ-2026/0401", day("2026-04-02")),
            ("АВ-2026/0402", day("2026-04-03"))
        ]
    );
}

#[test]
fn open_credit_reduces_the_linked_deferred_installments_in_each_book() {
    let invoice = signed(2, "74.42", |w| {
        w["servicePeriod"] = json!({"startDate":"2026-05-01","endDate":"2026-06-30"});
        w["settledAdvanceRefs"] = json!([]);
    });
    let rate = rule("VAT_22", 22, 122);
    let issued = Snapshot::new(&invoice, rate.clone()).plan(&invoice);
    let pending = issued.schedule.iter().map(|r| (r.date, r.rsbu.amount));
    for (amount, gross, vat, remaining) in [
        ("74.42", 7442, 1342, [0, 0]),
        ("37.21", 3721, 671, [1550, 1500]),
    ] {
        let credit = signed(3, amount, |w| {
            w["originalFactRef"] = json!(issued.source_fact_ref);
            w["taxContext"]["vatRateCode"] = json!("VAT_22");
        });
        let mut tx = Snapshot::new(&credit, rate.clone());
        tx.insert_original(
            &credit,
            OriginalEffect::Invoice {
                vat: rate.clone(),
                balance: issued.invoice_balance.clone().unwrap(),
                pending_recognition: Some(pending.clone().collect()),
                period: issued.target_period.clone(),
            },
        );
        let plan = tx.plan(&credit);
        assert_journal(
            &plan,
            &[("62.01", "98.01", -gross), ("98.01", "68.02", -vat)],
        );
        let reduction = plan.schedule_reduction.unwrap();
        assert_eq!(reduction.invoice_ref, issued.source_fact_ref);
        assert_eq!(reduction.installments.len(), 2);
        for (row, left) in issued.schedule.iter().zip(remaining) {
            assert!(row.date > plan.posting_date);
            for book in [&row.rsbu, &row.nu, &row.mgmt] {
                assert_eq!(
                    book.amount
                        .checked_sub(reduction.installments[&row.date])
                        .unwrap(),
                    money(left)
                );
            }
        }
    }
}

#[test]
fn immediate_act_and_historical_credit_notes_use_their_own_rules() {
    let invoice = signed(2, "122000", |w| {
        w["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE")
    });
    let current = rule("VAT_22", 22, 122);
    let mut tx = Snapshot::new(&invoice, current.clone());
    for (individual, kvo) in [(false, "01"), (true, "26")] {
        tx.state.individual_buyer = individual;
        let p = tx.plan(&invoice);
        assert_journal(
            &p,
            &[
                ("62.01", "90.01.1", 12_200_000),
                ("90.03", "68.02", 2_200_000),
            ],
        );
        assert_vat(&p, EntryKind::TaxOutput, kvo, 2_200_000);
        assert!(p.schedule.is_empty());
        assert_eq!(p.settled_advances.len(), 2);
    }

    for (historical, source_dates, amount, minor, vat) in [
        (
            rule("VAT_20_ARCHIVE_2025", 20, 120),
            ("2025-10-01", "2025-12-31"),
            "12000",
            1_200_000,
            200_000,
        ),
        (
            current.clone(),
            ("2026-01-01", "2026-03-31"),
            "-12200",
            1_220_000,
            220_000,
        ),
        (
            current.clone(),
            ("2026-01-01", "2026-03-31"),
            "12200",
            1_220_000,
            220_000,
        ),
    ] {
        let credit = signed(3, amount, |w| {
            w["taxContext"]["vatRateCode"] = json!(historical.hint_codes[0])
        });
        let mut tx = Snapshot::new(&credit, current.clone());
        for lock in [PeriodLockState::Open, PeriodLockState::HardClosed] {
            let period = period(source_dates.0, source_dates.1, lock);
            tx.insert_original(
                &credit,
                OriginalEffect::Invoice {
                    vat: historical.clone(),
                    balance: invoice_balance(&credit, minor, vat),
                    pending_recognition: None,
                    period,
                },
            );
            let p = tx.plan(&credit);
            assert_eq!(p.vat_rule.pinned, historical.pinned);
            if lock == PeriodLockState::Open {
                assert_journal(
                    &p,
                    &[("62.01", "90.01.1", -minor), ("90.03", "68.02", -vat)],
                );
            } else {
                assert_journal(&p, &[("91.02", "62.01", minor), ("68.02", "91.01", vat)]);
                assert_eq!(
                    p.target_period.lock_epoch,
                    tx.state.target_period.lock_epoch
                );
                assert_eq!(p.ukd_version, Some("5.02"));
                assert_vat(&p, EntryKind::TaxInput, "18", vat);
                assert_eq!(p.vat_entry.unwrap().quarter, "2026-Q2");
            }
        }
    }
}

#[test]
fn reversal_write_off_and_exposures_carry_separate_effects() {
    let rate = rule("VAT_22_122", 22, 122);
    let reversal = signed(6, "12200", |w| {
        w["taxContext"]["vatRateCode"] = json!("VAT_22_122")
    });
    let mut tx = Snapshot::new(&reversal, rate.clone());
    tx.insert_original(
        &reversal,
        OriginalEffect::Allocation(lot("original-payment", 1_220_000, 220_000, rate.clone())),
    );
    let p = tx.plan(&reversal);
    assert_journal(
        &p,
        &[("62.02", "62.01", -1_220_000), ("76.АВ", "68.02", 220_000)],
    );
    assert_vat(&p, EntryKind::TaxAdvance, "21", 220_000);
    let restored = p.lot.unwrap();
    assert_eq!(
        (restored.payment_ref.as_str(), restored.gross, restored.vat),
        ("original-payment", money(1_220_000), money(220_000))
    );

    let write_off = signed(4, "6100", |_| {});
    let mut tx = Snapshot::new(&write_off, rule("VAT_22", 22, 122));
    for (reserve, debit) in [(true, "63"), (false, "91.02")] {
        tx.state.use_reserve = reserve;
        let p = tx.plan(&write_off);
        assert_journal(&p, &[(debit, "62.01", 610_000)]);
        let obs = p.observation.unwrap();
        assert_eq!(
            (
                obs.movement.debit,
                obs.movement.credit,
                obs.movement.amount,
                obs.years
            ),
            ("007", "000.OB", money(610_000), 5)
        );
        assert!(p.vat_entry.is_none());
    }
    let refund = signed(7, "500", |_| {});
    let mut tx = Snapshot::new(&refund, rate.clone());
    tx.insert_original(&refund, OriginalEffect::Fact(FactType::PaymentCaptured));
    assert_journal(&tx.plan(&refund), &[("76.02", "62.02", 50_000)]);
    let capture = signed(8, "500", |w| {
        w["taxContext"]["vatRateCode"] = json!("VAT_22_122")
    });
    let mut tx = Snapshot::new(&capture, rate.clone());
    tx.state.lot = Some(lot("duplicate-payment", 50_000, 9_016, rate));
    let p = tx.plan(&capture);
    assert_journal(
        &p,
        &[("62.02", "76.09", 50_000), ("76.АВ", "68.02", -9_016)],
    );
    assert_eq!(p.lot.unwrap().vat, money(-9_016));
    assert!(p.income.is_none());

    let discrepancy = signed(9, "1", |_| {});
    let mut tx = Snapshot::new(&discrepancy, rule("VAT_7", 7, 107));
    for (direction, debit, credit) in [
        (EvidenceDirection::Shortage, "76.19", "62.01"),
        (EvidenceDirection::Excess, "62.02", "76.19"),
    ] {
        tx.state.discrepancy = Some(direction);
        assert_journal(&tx.plan(&discrepancy), &[(debit, credit, 100)]);
    }
}

#[test]
fn frozen_donor_envelopes_reach_the_offline_projector() {
    let rules = [
        ("VAT_22_122", 22, 122),
        ("VAT_22_122", 22, 122),
        ("VAT_22", 22, 122),
        ("VAT_20_ARCHIVE_2025", 20, 120),
        ("VAT_22", 22, 122),
        ("VAT_5_105", 5, 105),
        ("VAT_7_107", 7, 107),
        ("VAT_22_122", 22, 122),
        ("VAT_5", 5, 105),
        ("VAT_7", 7, 107),
    ];
    let pairs = [
        ("51", "62.02", 7_320_000),
        ("62.02", "51", 1_220_000),
        ("62.01", "98.01", 14_640_000),
        ("62.01", "90.01.1", -1_200_000),
        ("63", "62.01", 500_000),
        ("62.02", "62.01", 1_050_000),
        ("62.02", "62.01", -1_070_000),
        ("76.02", "62.02", 50_000),
        ("62.02", "76.09", 105_000),
        ("76.19", "62.01", 107_000),
    ];
    for (([header, _, body], (code, num, den)), (debit, credit, amount)) in
        fixtures().into_iter().zip(rules).zip(pairs)
    {
        let f = VALIDATOR
            .validate(&donor(), body.as_bytes(), header)
            .unwrap();
        let basis = rule(code, num, den);
        let mut tx = Snapshot::new(&f, basis.clone());
        let d = f.details();
        match d.fact_type {
            FactType::RefundSucceeded | FactType::ExposureOverRefund => {
                tx.insert_original(&f, OriginalEffect::Fact(FactType::PaymentCaptured));
                tx.state.lot = Some(lot(
                    d.original_fact_ref.as_deref().unwrap(),
                    7_320_000,
                    1_320_000,
                    basis,
                ));
            }
            FactType::CreditNoteIssued => {
                tx.insert_original(
                    &f,
                    OriginalEffect::Invoice {
                        vat: basis,
                        balance: invoice_balance(&f, 1_200_000, 200_000),
                        pending_recognition: None,
                        period: period("2025-10-01", "2025-12-31", PeriodLockState::Open),
                    },
                );
            }
            FactType::AllocationApplied => {
                tx.state.lot = Some(lot("payment", 1_050_000, 50_000, basis))
            }
            FactType::AllocationReversed => tx.insert_original(
                &f,
                OriginalEffect::Allocation(lot("payment", 1_070_000, 70_000, basis)),
            ),
            FactType::ExposureOverCapture => {
                tx.state.lot = Some(lot("payment", 105_000, 5_000, basis))
            }
            FactType::ExposureDiscrepancy => {
                tx.state.discrepancy = Some(EvidenceDirection::Shortage)
            }
            _ => {}
        }
        let decision =
            project_envelope(&VALIDATOR, &donor(), body.as_bytes(), header, &tx).unwrap();
        let ProjectionDecision::Planned(p) = decision else {
            unreachable!("expected plan for {code}")
        };
        let m = &p.movements[0];
        assert_eq!(
            (m.debit, m.credit, m.amount, m.is_red_storno),
            (debit, credit, money(amount), amount < 0)
        );
    }
}
