use std::cell::Cell;

use aifina_core::{CurrencyCode, WireMoney, canonicalize_jcs_bytes, jcs_sha256_hex};
use serde_json::{Value, json};

use super::{snapshot, *};

fn rehash_identity(mut wire: Value) -> Value {
    let identity = json!({
        "aggregateRef": wire["aggregateRef"],
        "environment": wire["environment"],
        "factType": wire["factType"],
        "installationRef": wire["installationRef"],
        "revision": wire["revision"],
        "sellerRef": wire["sellerRef"],
    });
    wire["sourceFactRef"] = json!(format!("sha256:{}", jcs_sha256_hex(&identity).unwrap()));
    with_digest(wire)
}

fn billium_validator() -> FactValidator {
    FactValidator::for_profile(&billium::profile()).unwrap()
}

fn validate_billium(wire: &Value) -> ValidatedFact {
    let bytes = canonicalize_jcs_bytes(wire).unwrap();
    billium_validator()
        .validate(&donor(), &bytes, &signature(&bytes))
        .unwrap()
}

fn payment_wire(cursor: i64, agg: &str, amount: &str, edit: impl FnOnce(&mut Value)) -> Value {
    let mut w = json!({
        "schema": "billium.accounting.fact.v1",
        "specRevision": "2026-12",
        "cursorSeq": cursor.to_string(),
        "installationRef": "inst_cloud_ru1",
        "environment": "prod",
        "sellerRef": "seller_example_ooo",
        "buyerPartyRef": "party_01",
        "contractRef": null,
        "billiumLegalDocId": null,
        "factType": "payment.captured",
        "aggregateRef": agg,
        "originalFactRef": null,
        "advancePaymentRefs": [],
        "settledAdvanceRefs": [],
        "revision": 1,
        "economicDate": "2026-04-12",
        "occurredAt": "2026-04-12T09:00:00Z",
        "money": { "amount": amount, "currency": "RUB" },
        "settlementChannel": "bank_wire",
        "revenueRecognitionPolicy": "NOT_APPLICABLE",
        "servicePeriod": null,
        "taxContext": {
            "taxabilityClass": "STANDARD_TAXABLE",
            "priceIncludesVat": true,
            "vatRateCode": "VAT_22_122"
        }
    });
    edit(&mut w);
    rehash_identity(w)
}

#[test]
fn seller_fact_scope_compares_the_authenticated_environment_verbatim() {
    let wire = payment_wire(1, "pay_1", "100.00", |wire| {
        wire["environment"] = json!("live")
    });
    let bytes = canonicalize_jcs_bytes(&wire).unwrap();
    let mut source = donor();
    let validator = billium_validator();
    assert!(
        validator
            .validate(&source, &bytes, &signature(&bytes))
            .is_err()
    );
    source.environment = "live".into();
    validator
        .validate(&source, &bytes, &signature(&bytes))
        .unwrap();
}

fn refund_wire(cursor: i64, agg: &str, amount: &str, original_ref: &str) -> Value {
    payment_wire(cursor, agg, amount, |w| {
        w["factType"] = json!("refund.succeeded");
        w["originalFactRef"] = json!(original_ref);
        w["occurredAt"] = json!("2026-04-12T10:00:00Z");
    })
}

fn proven_41() -> SequenceStart {
    SequenceStart::ProvenImport {
        first_cursor: 41,
        proof_ref: "import-manifest:seller_example_ooo:41".into(),
    }
}

#[test]
fn j11_gap_swap_empty_and_proven_import_start_gate_calculation() {
    let f40 = validate_billium(&payment_wire(40, "pay_40", "100.00", |_| {}));
    let f41 = validate_billium(&payment_wire(41, "pay_41", "100.00", |_| {}));
    let f42 = validate_billium(&payment_wire(42, "pay_42", "200.00", |_| {}));
    let f43 = validate_billium(&payment_wire(43, "pay_43", "300.00", |_| {}));
    let reference = [&f41, &f42, &f43];

    // Valid proven import starting at 41 requires no fabricated position 1.
    let calls = Cell::new(0usize);
    let (ok_report, ok_total) =
        compare_fact_sequences_then(proven_41(), 43, &reference, &reference, |unique, _| {
            calls.set(calls.get() + 1);
            Ok(unique.len())
        })
        .unwrap();
    assert!(ok_report.totals_calculation_allowed());
    assert_eq!(ok_report.matched_cursors, [41, 42, 43]);
    assert_eq!(ok_report.last_matched_cursor, 43);
    assert_eq!(ok_report.first_discrepancy, None);
    assert_eq!(ok_report.replay_request, None);
    assert_eq!(ok_total, Some(3));
    assert_eq!(calls.get(), 1);

    // Missing known 42 -> preserved first discrepancy, replay from last match (41), 0 calculations.
    let blocked_calls = Cell::new(0usize);
    let (gap_report, gap_total) =
        compare_fact_sequences_then(proven_41(), 43, &reference, &[&f41, &f43], |_, _| {
            blocked_calls.set(blocked_calls.get() + 1);
            Ok(())
        })
        .unwrap();
    assert!(!gap_report.totals_calculation_allowed());
    assert_eq!(gap_total, None);
    assert_eq!(gap_report.last_matched_cursor, 41);
    assert_eq!(
        gap_report.first_discrepancy,
        Some(SequenceDiscrepancy {
            index: 1,
            last_matched_cursor: 41,
            mismatch: SequenceMismatch::MissingPosition {
                expected_cursor: 42,
                observed_cursor: Some(43),
            },
        })
    );
    assert_eq!(
        gap_report
            .replay_request
            .as_ref()
            .map(|r| (r.after_cursor, r.through_cursor)),
        Some((41, 43))
    );

    // Swapped 42 and 43 -> out-of-order detected before calculation, replay from 41.
    let (swap_report, swap_total) =
        compare_fact_sequences_then(proven_41(), 43, &reference, &[&f41, &f43, &f42], |_, _| {
            blocked_calls.set(blocked_calls.get() + 1);
            Ok(())
        })
        .unwrap();
    assert!(!swap_report.totals_calculation_allowed());
    assert_eq!(swap_total, None);
    assert_eq!(
        swap_report.first_discrepancy.as_ref().map(|d| &d.mismatch),
        Some(&SequenceMismatch::OutOfOrder {
            previous_cursor: 43,
            observed_cursor: 42,
        })
    );
    assert_eq!(
        swap_report
            .replay_request
            .as_ref()
            .map(|r| (r.after_cursor, r.through_cursor)),
        Some((41, 43))
    );

    // Empty stream before H=43 -> blocked immediately, replay from 40.
    let (empty_report, empty_total) =
        compare_fact_sequences_then(proven_41(), 43, &reference, &[], |_, _| {
            blocked_calls.set(blocked_calls.get() + 1);
            Ok(())
        })
        .unwrap();
    assert!(!empty_report.totals_calculation_allowed());
    assert_eq!(empty_total, None);
    assert_eq!(
        empty_report.first_discrepancy.as_ref().map(|d| &d.mismatch),
        Some(&SequenceMismatch::EmptyBeforeWatermark {
            after_cursor: 40,
            upper_bound: 43,
        })
    );
    assert_eq!(
        empty_report
            .replay_request
            .as_ref()
            .map(|r| (r.after_cursor, r.through_cursor)),
        Some((40, 43))
    );

    // Truncated before H=43 -> missing trailing 43, replay from 42.
    let (trunc_report, trunc_total) =
        compare_fact_sequences_then(proven_41(), 43, &reference, &[&f41, &f42], |_, _| {
            blocked_calls.set(blocked_calls.get() + 1);
            Ok(())
        })
        .unwrap();
    assert!(!trunc_report.totals_calculation_allowed());
    assert_eq!(trunc_total, None);
    assert_eq!(
        trunc_report.first_discrepancy.as_ref().map(|d| &d.mismatch),
        Some(&SequenceMismatch::MissingPosition {
            expected_cursor: 43,
            observed_cursor: None,
        })
    );
    assert_eq!(
        trunc_report.replay_request.as_ref().unwrap().after_cursor,
        42
    );

    // Missing proven start 41 and pre-start cursor 40 are both rejected before calculation.
    let (no_start, _) =
        compare_fact_sequences_then(proven_41(), 43, &reference, &[&f42, &f43], |_, _| {
            blocked_calls.set(blocked_calls.get() + 1);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        no_start.first_discrepancy.as_ref().map(|d| &d.mismatch),
        Some(&SequenceMismatch::MissingPosition {
            expected_cursor: 41,
            observed_cursor: Some(42),
        })
    );
    let (before_start, _) = compare_fact_sequences_then(
        proven_41(),
        43,
        &reference,
        &[&f40, &f41, &f42, &f43],
        |_, _| {
            blocked_calls.set(blocked_calls.get() + 1);
            Ok(())
        },
    )
    .unwrap();
    assert!(matches!(
        before_start.first_discrepancy.as_ref().map(|d| &d.mismatch),
        Some(SequenceMismatch::OutOfWindow { cursor: 40, .. })
    ));
    assert_eq!(blocked_calls.get(), 0);

    // Invalid proven import start parameters fail closed.
    assert!(matches!(
        compare_fact_sequences(
            SequenceStart::ProvenImport {
                first_cursor: 0,
                proof_ref: "proof".into(),
            },
            43,
            &reference,
            &reference,
        ),
        Err(ProjectionError::State(_))
    ));
    assert!(matches!(
        compare_fact_sequences(
            SequenceStart::ProvenImport {
                first_cursor: 41,
                proof_ref: "   ".into(),
            },
            43,
            &reference,
            &reference,
        ),
        Err(ProjectionError::State(_))
    ));

    // Origin watermark 0 is valid when both streams are empty.
    let empty_zero = compare_fact_sequences(SequenceStart::Origin, 0, &[], &[]).unwrap();
    assert!(empty_zero.totals_calculation_allowed());
}

#[test]
fn j11_compares_key_operation_version_amount_currency_and_return_link_per_position() {
    let base_pay_w = payment_wire(1, "pay_1", "1000.00", |_| {});
    let base_pay = validate_billium(&base_pay_w);
    let pay_ref = base_pay.details().source_fact_ref.clone();
    let other_pay = validate_billium(&payment_wire(1, "pay_other", "1000.00", |_| {}));
    let other_ref = other_pay.details().source_fact_ref.clone();
    let base_refund = validate_billium(&refund_wire(2, "ref_1", "250.00", &pay_ref));
    let reference = [&base_pay, &base_refund];

    let diff_key = validate_billium(&payment_wire(1, "pay_2", "1000.00", |_| {}));
    let diff_op = validate_billium(&payment_wire(1, "pay_1", "1000.00", |w| {
        w["factType"] = json!("refund.succeeded");
        w["originalFactRef"] = json!(other_ref);
    }));
    let diff_rev = validate_billium(&payment_wire(1, "pay_1", "1000.00", |w| {
        w["revision"] = json!(2);
    }));
    let diff_spec = validate_billium(&payment_wire(1, "pay_1", "1000.00", |w| {
        w["specRevision"] = json!("2027-01");
    }));
    let diff_currency = validate_billium(&payment_wire(1, "pay_1", "1000.00", |w| {
        w["money"]["currency"] = json!("USD");
    }));
    let diff_amount = validate_billium(&payment_wire(1, "pay_1", "1000.01", |_| {}));
    let diff_return_link = validate_billium(&refund_wire(2, "ref_1", "250.00", &other_ref));
    let diff_date = validate_billium(&payment_wire(1, "pay_1", "1000.00", |w| {
        w["economicDate"] = json!("2026-04-13");
        w["occurredAt"] = json!("2026-04-13T09:00:00Z");
    }));
    let diff_time = validate_billium(&payment_wire(1, "pay_1", "1000.00", |w| {
        w["occurredAt"] = json!("2026-04-12T09:00:01Z");
    }));

    let cases = [
        ([&diff_key, &base_refund], FactField::SourceFactRef, 0),
        ([&diff_op, &base_refund], FactField::SourceFactRef, 0),
        ([&diff_rev, &base_refund], FactField::SourceFactRef, 0),
        ([&diff_spec, &base_refund], FactField::SpecRevision, 0),
        ([&diff_currency, &base_refund], FactField::Currency, 0),
        ([&diff_amount, &base_refund], FactField::AmountMinor, 0),
        (
            [&base_pay, &diff_return_link],
            FactField::OriginalFactRef,
            1,
        ),
        ([&diff_date, &base_refund], FactField::EconomicDate, 0),
        ([&diff_time, &base_refund], FactField::OccurredAt, 0),
    ];

    let blocked = Cell::new(0usize);
    for (candidate, expected_field, expected_last_match) in cases {
        let (report, calc) = compare_fact_sequences_then(
            SequenceStart::Origin,
            2,
            &reference,
            &candidate,
            |_, _| {
                blocked.set(blocked.get() + 1);
                Ok(())
            },
        )
        .unwrap();
        assert!(!report.totals_calculation_allowed());
        assert_eq!(calc, None);
        assert_eq!(report.last_matched_cursor, expected_last_match);
        assert_eq!(
            report.replay_request.as_ref().unwrap().after_cursor,
            expected_last_match
        );
        match &report.first_discrepancy.as_ref().unwrap().mismatch {
            SequenceMismatch::FieldMismatch { field, .. } => assert_eq!(*field, expected_field),
            other => panic!("expected FieldMismatch({expected_field:?}), got {other:?}"),
        }
    }

    // Operation & version mismatch on valid signed envelopes are caught as identity key divergence
    // because sourceFactRef binds (aggregateRef, environment, factType, installationRef, revision, sellerRef).
    // Test servicePeriod comparison on invoice.issued as well.
    let inv_base = validate_billium(&payment_wire(1, "inv_1", "1000.00", |w| {
        w["factType"] = json!("invoice.issued");
        w["settlementChannel"] = json!("none");
        w["revenueRecognitionPolicy"] = json!("UPFRONT_ACT_DEFERRED_98_01");
        w["servicePeriod"] = json!({ "startDate": "2026-04-01", "endDate": "2026-04-30" });
    }));
    let inv_diff_period = validate_billium(&payment_wire(1, "inv_1", "1000.00", |w| {
        w["factType"] = json!("invoice.issued");
        w["settlementChannel"] = json!("none");
        w["revenueRecognitionPolicy"] = json!("UPFRONT_ACT_DEFERRED_98_01");
        w["servicePeriod"] = json!({ "startDate": "2026-04-01", "endDate": "2026-05-31" });
    }));
    assert!(matches!(
        compare_fact_sequences(SequenceStart::Origin, 1, &[&inv_base], &[&inv_diff_period])
            .unwrap()
            .first_discrepancy
            .unwrap()
            .mismatch,
        SequenceMismatch::FieldMismatch {
            cursor: 1,
            field: FactField::ServicePeriod,
            ..
        }
    ));

    // Replay recovery after gap: request original sequence after last_matched_cursor (41) -> matches.
    let recovery = compare_fact_sequences(
        SequenceStart::ProvenImport {
            first_cursor: 42,
            proof_ref: "replay-after:41".into(),
        },
        43,
        &[
            &validate_billium(&payment_wire(42, "pay_42", "200.00", |_| {})),
            &validate_billium(&payment_wire(43, "pay_43", "300.00", |_| {})),
        ],
        &[
            &validate_billium(&payment_wire(42, "pay_42", "200.00", |_| {})),
            &validate_billium(&payment_wire(43, "pay_43", "300.00", |_| {})),
        ],
    )
    .unwrap();
    assert!(recovery.totals_calculation_allowed());
    assert_eq!(recovery.matched_cursors, [42, 43]);
    assert_eq!(blocked.get(), 0);
}

#[test]
fn j12_idempotent_payment_replay_yields_750_rub_and_one_kopeck_conflict_halts_cutover() {
    let pay_1 = validate_billium(&payment_wire(1, "pay_j12", "1000.00", |_| {}));
    let pay_ref = pay_1.details().source_fact_ref.clone();
    // Same sourceFactRef redelivered at cursor 2 with updated transport timestamp/specRevision.
    let pay_replay = validate_billium(&payment_wire(2, "pay_j12", "1000.00", |w| {
        w["specRevision"] = json!("2027-01");
        w["occurredAt"] = json!("2026-04-12T09:05:00Z");
    }));
    assert_eq!(
        pay_1.details().source_fact_ref,
        pay_replay.details().source_fact_ref
    );
    assert!(pay_1.same_economic_content(&pay_replay));

    let refund = validate_billium(&refund_wire(3, "ref_j12", "250.00", &pay_ref));
    let series = [&pay_1, &pay_replay, &refund];

    let (report, summary) =
        compare_fact_sequences_then(SequenceStart::Origin, 3, &series, &series, |unique, cmp| {
            assert_eq!(unique.len(), 2);
            assert_eq!(cmp.duplicate_replays.len(), 1);
            assert_eq!(cmp.duplicate_replays[0].first_cursor, 1);
            assert_eq!(cmp.duplicate_replays[0].replayed_cursor, 2);

            let vat = snapshot::rule("VAT_22_122", 22, 122);
            let pay_tx = snapshot::Snapshot::new(unique[0], vat.clone());
            let pay_plan = pay_tx.plan(unique[0]);
            let mut ref_tx = snapshot::Snapshot::new(unique[1], vat.clone());
            ref_tx.insert_original(unique[1], OriginalEffect::Fact(FactType::PaymentCaptured));
            ref_tx.state.lot = Some(snapshot::lot(&pay_ref, 100000, 18033, vat));
            let ref_plan = ref_tx.plan(unique[1]);

            summarize_account_basis(
                &snapshot::owner(),
                3,
                CurrencyCode::RUB,
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                [
                    RecordedPosting {
                        cursor: unique[0].details().cursor_seq,
                        plan: &pay_plan,
                    },
                    RecordedPosting {
                        cursor: unique[1].details().cursor_seq,
                        plan: &ref_plan,
                    },
                ],
            )
        })
        .unwrap();

    assert!(report.totals_calculation_allowed());
    assert_eq!(report.unique_fact_refs.len(), 2);
    let local = summary.unwrap();
    assert_eq!(
        (
            local.comparable_receivables,
            local.comparable_unapplied_cash,
            local.open_exposures_total,
        ),
        (0, 75000, 0)
    );
    let three_way = compare_three_way(
        &local,
        WireMoney::new(0, CurrencyCode::RUB),
        WireMoney::new(75000, CurrencyCode::RUB),
        Some(WireMoney::new(0, CurrencyCode::RUB)),
        Some(&[]),
    )
    .unwrap();
    assert_eq!(three_way.status, ThreeWayStatus::Verified);
    assert!(three_way.status.cutover_allowed());

    // Compatibility check against existing reconcile() on the same 2 unique movements.
    let legacy = reconcile(
        BalanceCheckpoint {
            scope: snapshot::owner(),
            cursor: 3,
            open_ar: WireMoney::new(0, CurrencyCode::RUB),
            unapplied_cash: WireMoney::new(75000, CurrencyCode::RUB),
        },
        [
            BalanceRow {
                scope: &local.scope,
                origin: "finbridge",
                cursor: 1,
                currency: CurrencyCode::RUB,
                effect: BalanceEffect::Cash(100000),
            },
            BalanceRow {
                scope: &local.scope,
                origin: "finbridge",
                cursor: 3,
                currency: CurrencyCode::RUB,
                effect: BalanceEffect::Cash(-25000),
            },
        ],
    )
    .unwrap();
    assert!(!legacy.drift_detected());
    assert_eq!(legacy.gl_cash, local.comparable_unapplied_cash);

    // Mutate repeated payment by +1 kopeck under the exact same sourceFactRef -> halts cutover.
    let mutated_repeat = validate_billium(&payment_wire(2, "pay_j12", "1000.01", |w| {
        w["specRevision"] = json!("2027-01");
        w["occurredAt"] = json!("2026-04-12T09:05:00Z");
    }));
    assert_eq!(
        pay_1.details().source_fact_ref,
        mutated_repeat.details().source_fact_ref
    );
    assert!(!pay_1.same_economic_content(&mutated_repeat));

    let poisoned = [&pay_1, &mutated_repeat, &refund];
    let blocked = Cell::new(0usize);
    for (ref_seq, cand_seq) in [(series, poisoned), (poisoned, poisoned)] {
        let (bad_report, bad_sum) =
            compare_fact_sequences_then(SequenceStart::Origin, 3, &ref_seq, &cand_seq, |_, _| {
                blocked.set(blocked.get() + 1);
                Ok(())
            })
            .unwrap();
        assert!(!bad_report.totals_calculation_allowed());
        assert_eq!(bad_sum, None);
        assert_eq!(bad_report.last_matched_cursor, 1);
        assert_eq!(
            bad_report.first_discrepancy,
            Some(SequenceDiscrepancy {
                index: 1,
                last_matched_cursor: 1,
                mismatch: SequenceMismatch::ConflictingDuplicateKey {
                    cursor: 2,
                    first_cursor: 1,
                    source_fact_ref: pay_ref.clone(),
                    field: FactField::AmountMinor,
                    first_value: "100000".into(),
                    repeated_value: "100001".into(),
                },
            })
        );
        assert_eq!(
            bad_report
                .replay_request
                .as_ref()
                .map(|r| (r.after_cursor, r.through_cursor)),
            Some((1, 3))
        );
    }
    assert_eq!(blocked.get(), 0);
}
