//! Conservation across partial credits, recognition and advance reversals.
#![cfg(test)]
#![forbid(unsafe_code)]
use aifina_bridges::finbridge::*;
use aifina_core::{RoundingMode, canonicalize_jcs_bytes, jcs_sha256_hex};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::SigningKey;
use proptest::test_runner::{Config, RngSeed, TestRunner};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[path = "../src/finbridge/tests/signed.rs"]
mod signed;
#[path = "../src/finbridge/tests/snapshot.rs"]
mod snapshot;
use signed::*;
use snapshot::{Snapshot, lot, money, rule, signed};

fn amount(n: i64) -> String {
    format!("{}.{:02}", n / 100, n % 100)
}

#[test]
fn signed_partitions_exhaust_the_original_books() {
    use RoundingMode::*;
    let mut runner = TestRunner::new(Config {
        cases: 1000,
        rng_seed: RngSeed::Fixed(0xacc6_2026),
        failure_persistence: None,
        ..Config::default()
    });
    let accepted = std::cell::Cell::new(0);
    runner
        .run(
            &(1_i64..500, 1_i64..500, 1_i64..500, 1_usize..12, 0_usize..5),
            |(a, b, c, elapsed, cut)| {
                // Extra VAT on the first cut at 22/122, independent of both allocators.
                let extra = [0, 1, 3, 61, 99][cut];
                // Totals have exact VAT at 22/122. Uneven cuts force intermediate rounding.
                let units = a + b + c;
                let gross = units * 12200;
                let invoice = signed(2, &amount(gross), |w| {
                    w["servicePeriod"] = json!({"startDate":"2026-01-01","endDate":"2026-12-31"});
                    w["settledAdvanceRefs"] = json!([]);
                    w["advancePaymentRefs"] = json!([]);
                    w["taxContext"]["vatRateCode"] = json!("VAT_22");
                });
                let parts = [a * 12200 + extra, b * 12200 - extra, c * 12200];
                let facts = parts.map(|n| {
                    let text = amount(n);
                    let advance =
                        |w: &mut Value| w["taxContext"]["vatRateCode"] = json!("VAT_22_122");
                    (
                        signed(3, &text, |w| {
                            w["originalFactRef"] = json!(invoice.details().source_fact_ref);
                            w["taxContext"]["vatRateCode"] = json!("VAT_22");
                        }),
                        signed(5, &text, advance),
                        signed(6, &text, advance),
                    )
                });
                for (mode, vat_delta) in [
                    (HalfUp, [0, 0, 1, 11, 18]),
                    (HalfEven, [0, 0, 1, 11, 18]),
                    (Floor, [0, 0, 0, 11, 17]),
                    (Ceil, [0, 1, 1, 11, 18]),
                    (WholeUnitHalfUp, [0; 5]),
                ] {
                    let mut vat = rule("VAT_22", 22, 122);
                    vat.pinned.rounding = mode;
                    let mut basis = rule("VAT_22_122", 22, 122);
                    basis.pinned.rounding = mode;
                    let issued = Snapshot::new(&invoice, vat.clone()).plan(&invoice);
                    let mut balance = issued.invoice_balance.unwrap();
                    assert_eq!(
                        (balance.gross, balance.vat),
                        (money(gross), money(units * 2200))
                    );
                    assert_eq!(issued.schedule.len(), 12);
                    let mut pending = BTreeMap::new();
                    let mut recognized = 0;
                    for (i, row) in issued.schedule.iter().enumerate() {
                        assert_eq!(row.nu.amount, row.rsbu.amount);
                        assert_eq!(row.mgmt.amount, row.rsbu.amount);
                        if i < elapsed {
                            recognized += row.rsbu.amount.minor;
                        } else {
                            pending.insert(row.date, row.rsbu.amount);
                        }
                    }
                    let net = units * 10000;
                    assert_eq!(
                        recognized + pending.values().map(|m| m.minor).sum::<i64>(),
                        net
                    );
                    let (mut advance, mut tax, mut restored, mut restored_tax) =
                        (gross, units * 2200, 0, 0);
                    for (n, (credit, apply, reverse)) in parts.into_iter().zip(&facts) {
                        let mut tx = Snapshot::new(credit, rule("VAT_22", 5, 105));
                        tx.insert_original(
                            credit,
                            OriginalEffect::Invoice {
                                vat: vat.clone(),
                                balance,
                                pending_recognition: Some(pending.clone()),
                                period: issued.target_period.clone(),
                            },
                        );
                        let plan = tx.plan(credit);
                        let deducted = plan.vat_entry.unwrap().amount.minor;
                        if advance == gross {
                            assert_eq!(deducted, a * 2200 + vat_delta[cut]);
                        }
                        balance = plan.invoice_balance.unwrap();
                        assert_eq!(plan.vat_rule.pinned.rounding, mode);
                        for (date, cut) in plan.schedule_reduction.unwrap().installments {
                            let left = pending.get_mut(&date).unwrap();
                            *left = left.checked_sub(cut).unwrap();
                            assert!(left.minor >= 0);
                        }
                        for movement in plan.movements.iter().filter(|m| m.credit == "90.01.1") {
                            assert!(movement.is_red_storno);
                            recognized += movement.amount.minor;
                        }
                        assert!(recognized >= 0);
                        let mut tx = Snapshot::new(apply, basis.clone());
                        tx.state.lot = Some(lot("advance", advance, tax, basis.clone()));
                        let change = tx.plan(apply).lot.unwrap();
                        assert_eq!((change.gross, change.vat), (money(-n), money(-deducted)));
                        advance -= n;
                        tax -= deducted;
                        assert!((0..=advance).contains(&tax));
                        assert_eq!(balance, snapshot::invoice_balance(credit, advance, tax));
                        assert_eq!(
                            recognized + pending.values().map(|m| m.minor).sum::<i64>(),
                            advance - tax
                        );
                        let mut tx = Snapshot::new(reverse, basis.clone());
                        tx.insert_original(
                            reverse,
                            OriginalEffect::Allocation(lot("advance", n, deducted, basis.clone())),
                        );
                        let reversal = tx.plan(reverse);
                        assert_eq!(reversal.movements[0].amount, money(-n));
                        let restored_lot = reversal.lot.unwrap();
                        assert_eq!(
                            (restored_lot.gross, restored_lot.vat),
                            (money(n), money(deducted))
                        );
                        restored += restored_lot.gross.minor;
                        restored_tax += restored_lot.vat.minor;
                    }
                    assert_eq!(
                        (advance, tax, recognized, restored, restored_tax),
                        (0, 0, 0, gross, units * 2200)
                    );
                }
                accepted.set(accepted.get() + 1);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(accepted.get(), 1000);
}

#[test]
fn half_lot_uses_the_original_mode_and_releases_the_remainder() {
    use RoundingMode::*;
    let piece = signed(5, "2.00", |w| {
        w["taxContext"]["vatRateCode"] = json!("VAT_22_122")
    });
    // The pinned balance carries 101 of VAT on 400 gross after earlier tranches.
    for (mode, first, last) in [
        (HalfUp, 51, 50),
        (HalfEven, 50, 51),
        (Floor, 50, 51),
        (Ceil, 51, 50),
        (WholeUnitHalfUp, 100, 1),
    ] {
        let mut original = rule("VAT_22_122", 22, 122);
        original.pinned.rounding = mode;
        let mut tx = Snapshot::new(&piece, rule("VAT_22_122", 5, 105));
        for (gross, tax, expected) in [(400, 101, first), (200, last, last)] {
            tx.state.lot = Some(lot("advance", gross, tax, original.clone()));
            let plan = tx.plan(&piece);
            assert_eq!(plan.vat_rule.pinned.rounding, mode);
            assert_eq!(plan.lot.unwrap().vat, money(-expected));
        }
    }
}

#[test]
fn canonical_evidence_matches_the_statutory_vectors() -> Result<(), Box<dyn std::error::Error>> {
    let utf: Value = serde_json::from_str(include_str!(
        "../../../tools/statutory_harness/vectors/12_cross_lang_jcs_billium_seams/JCS-UTF16-SURROGATE-VS-E000-001.json"
    ))?;
    let input: Value = serde_json::from_str(
        utf["commands"][0]["facts"]["inputJsonText"]
            .as_str()
            .ok_or("missing input")?,
    )?;
    assert_eq!(
        aifina_core::canonicalize_jcs_string(&input)?,
        utf["expected_registers"]["expectedCanonicalJcs"]
    );
    assert_eq!(
        jcs_sha256_hex(&input)?,
        utf["expected_registers"]["expectedSha256"]
    );
    let vector: Value = serde_json::from_str(include_str!(
        "../../../tools/statutory_harness/vectors/12_cross_lang_jcs_billium_seams/JCS-FINBRIDGE-SOURCE-FACT-REF-009.json"
    ))?;
    let facts = &vector["commands"][0]["facts"];
    let expected = &vector["expected_registers"];
    let mut envelope = facts["envelopeWithoutRootDigest"].clone();
    assert_eq!(
        format!("sha256:{}", jcs_sha256_hex(&facts["sourceFactKeyTuple"])?),
        expected["expectedSourceFactRef"]
    );
    assert_eq!(
        aifina_core::canonicalize_jcs_string(&envelope)?,
        expected["expectedEnvelopeJcs"]
    );
    envelope["digest"] = expected["expectedEnvelopeDigest"].clone();
    let source = trusted_source("inst_axioma_cloud_ru1", "seller_axioma_ooo");
    let fact = validate(&source, &envelope)?;
    assert_eq!(
        fact.economic_content_sha256(),
        expected["expectedEconomicContentSha256"]
    );
    assert_eq!(fact.details().ledger_money()?, money(14_640_000));
    let checkpoint: Value = serde_json::from_str(include_str!(
        "../../../tools/statutory_harness/vectors/12_cross_lang_jcs_billium_seams/SEAM-BIL-ACC62-RECON-002.json"
    ))?;
    let registers = &checkpoint["expected_registers"];
    assert_eq!(registers["atCursorSeq"], "10450");
    let ar = &registers["aifinaGlSnapshot"]["saldoDt62_01Minor"];
    let cash = &registers["aifinaGlSnapshot"]["saldoKt62_02Minor"];
    assert_eq!(ar, &json!({"currency":"RUB","minor":"8540000"}));
    assert_eq!(cash, &json!({"currency":"RUB","minor":"3900000"}));
    let scope = snapshot::owner();
    let row = |effect| BalanceRow {
        scope: &scope,
        origin: "finbridge",
        currency: aifina_core::CurrencyCode::RUB,
        cursor: 10450,
        effect,
    };
    let r = reconcile(
        BalanceCheckpoint {
            scope: scope.clone(),
            cursor: 10450,
            open_ar: serde_json::from_value(
                registers["billiumSubledgerSnapshot"]["openArMinor"].clone(),
            )?,
            unapplied_cash: serde_json::from_value(
                registers["billiumSubledgerSnapshot"]["unappliedCashMinor"].clone(),
            )?,
        },
        [
            row(BalanceEffect::Ar(14640000)),
            row(BalanceEffect::Ar(-6100000)),
            row(BalanceEffect::Cash(10000000)),
            row(BalanceEffect::Cash(-6100000)),
        ],
    )?;
    assert_eq!((r.delta_6201, r.delta_6202), (0, 0));
    Ok(())
}
