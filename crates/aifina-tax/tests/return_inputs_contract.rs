//! Contract verification tests for versioned (`v2`) return-input bindings (`Z168`, `Z169`,
//! `Z173`, `Z183`, `Z184`, and rollback gate blocking fresh v1 compilation).

use aifina_core::{
    BusinessDate, CurrencyCode, OrgId, PrefixedUlid, RoundingMode, TaxId, WireMoney,
    canonicalize_jcs_string,
};
use aifina_tax::domain::pack_pinning::ReplayPolicy;
use aifina_tax::ports::contracts::{
    AppliedRuleRef, ClassifiedReturnRequest, ConstituentMonthInput, LEGACY_CLOSE_ORIGIN_UNKNOWN,
    LEGACY_RETURN_SCHEMA_V1, PackInputPin, RETURN_INPUTS_SCHEMA_V2, ReturnInputBundleV2,
    ReturnInputOrigin, ReturnOperationKind, ReturnOutcomeKind, ShiftHandoffBoundary,
    SourcePositionRef, classify_return_request, expected_constituent_months,
    legacy_snapshot_receipt, select_effective_rule,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn sha(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn rub(minor: i64) -> WireMoney {
    WireMoney {
        currency: CurrencyCode::RUB,
        minor,
    }
}

fn date(raw: &str) -> TestResult<BusinessDate> {
    Ok(BusinessDate::parse(raw)?)
}

fn run_id(raw: &str) -> TestResult<PrefixedUlid> {
    Ok(PrefixedUlid::parse(raw)?)
}

fn sample_bundle(
    intent_key: &str,
    close_run_id: PrefixedUlid,
    base_minor: i64,
    tax_minor: i64,
    source_count: i64,
    predecessor: Option<PrefixedUlid>,
) -> TestResult<ReturnInputBundleV2> {
    Ok(ReturnInputBundleV2 {
        schema_version: RETURN_INPUTS_SCHEMA_V2.to_owned(),
        intent_key: intent_key.to_owned(),
        operation_kind: ReturnOperationKind::Fresh,
        org_id: OrgId::generate(),
        filing_unit_id: TaxId::generate(),
        form_code: "REG_DECL_EXAMPLE".to_owned(),
        form_version: "1.0".to_owned(),
        tax_period: "2026-12".to_owned(),
        constituent_months: vec![ConstituentMonthInput {
            posting_period: "2026-12".to_owned(),
            book_code: "RSBU".to_owned(),
            close_run_id,
            financial_fingerprint: sha('a'),
            expected_predecessor_run_id: predecessor,
            is_complete: true,
            source_positions: vec![SourcePositionRef {
                source_kind: "TAX_LEDGER_ENTRY".to_owned(),
                source_id: TaxId::generate().to_string(),
                source_version: "v1".to_owned(),
                read_boundary_digest: sha('b'),
                verified_count: source_count,
                is_complete: true,
                source_digest: sha('c'),
                amount: Some(rub(base_minor)),
            }],
        }],
        reporting_currency: CurrencyCode::RUB,
        effective_date: date("2026-12-31")?,
        knowledge_cutoff_at_ms: 1_798_761_600_000,
        pack_ref: PackInputPin {
            pack_install_id: TaxId::generate(),
            pack_id: "example-pack".to_owned(),
            pack_semver: "1.0.0".to_owned(),
            pack_sha256: sha('1'),
            rule_snapshot_hash: sha('2'),
            xsd_sha256: sha('3'),
            cel_rules_sha256: sha('4'),
            engine_version: "0.1.0".to_owned(),
            wasm_module_sha256: Some(sha('5')),
            rule_trace_sha256: Some(sha('6')),
            replay_policy: ReplayPolicy::StrictHistoricalReplay,
            retroactive_audit_ref: None,
        },
        applied_rules: vec![AppliedRuleRef {
            rule_code: "base_rate".to_owned(),
            rate_num: 1,
            rate_den: 10,
            rounding_mode: RoundingMode::HalfUp,
            valid_from: date("2026-12-01")?,
            valid_to: Some(date("2027-01-01")?),
            registered_at_date: date("2026-12-01")?,
        }],
        base_snapshot_id: None,
        previous_file_sha256: None,
        amendment_justification: None,
        expected_base_amount: Some(rub(base_minor)),
        expected_tax_amount: Some(rub(tax_minor)),
        shift_handoff: None,
    })
}

#[test]
fn z168_r1_and_r2_same_month_are_distinguishable_before_calculation() -> TestResult {
    let m1 = run_id("mcr_01J00000000000000000000001")?;
    let m2 = run_id("mcr_01J00000000000000000000002")?;
    let r1 = sample_bundle("R1", m1.clone(), 900_000, 90_000, 1, None)?;
    let mut r2 = sample_bundle("R2", m2.clone(), 1_024_000, 102_400, 2, Some(m1.clone()))?;
    // Even if caller aligns org/unit/pack/intentKey, distinct close_run_id still separates them.
    r2.org_id = r1.org_id.clone();
    r2.filing_unit_id = r1.filing_unit_id.clone();
    r2.pack_ref = r1.pack_ref.clone();
    r2.intent_key = r1.intent_key.clone();

    let h1 = r1.require_complete()?;
    let h2 = r2.require_complete()?;
    assert_ne!(h1, h2, "R1(M1) and R2(M2) must differ before calculation");
    assert_eq!(r1.close_run_map().get("2026-12"), Some(&m1));
    assert_eq!(r2.close_run_map().get("2026-12"), Some(&m2));

    // Exact replay reproduces identical digest.
    assert_eq!(h1, r1.bundle_sha256()?);

    // Wire serialization must keep money as decimal strings (zero floats/numbers).
    let wire = canonicalize_jcs_string(&r2)?;
    assert!(wire.contains("\"minor\":\"1024000\""));
    assert!(wire.contains("\"minor\":\"102400\""));
    assert!(wire.contains("\"currency\":\"RUB\""));
    Ok(())
}

#[test]
fn z169_half_open_bitemporal_amendment_and_audit_requirements() -> TestResult {
    let r1_rule = AppliedRuleRef {
        rule_code: "rate".to_owned(),
        rate_num: 1,
        rate_den: 10,
        rounding_mode: RoundingMode::HalfUp,
        valid_from: date("2026-12-01")?,
        valid_to: Some(date("2027-01-01")?),
        registered_at_date: date("2026-12-01")?,
    };
    let r2_rule = AppliedRuleRef {
        rule_code: "rate".to_owned(),
        rate_num: 1,
        rate_den: 8,
        rounding_mode: RoundingMode::HalfUp,
        valid_from: date("2026-12-29")?,
        valid_to: Some(date("2026-12-31")?),
        registered_at_date: date("2027-01-05")?,
    };
    let rules = vec![r1_rule, r2_rule];
    let d28 = date("2026-12-28")?;
    let d29 = date("2026-12-29")?;
    let d30 = date("2026-12-30")?;
    let d31 = date("2026-12-31")?;
    let jan4 = date("2027-01-04")?;
    let jan6 = date("2027-01-06")?;

    // Knowledge on Jan 4 sees only r1 for every date.
    for d in [d28, d29, d30, d31] {
        assert_eq!(
            select_effective_rule(&rules, "rate", d, jan4).map(|r| r.rate_den),
            Some(10)
        );
    }
    // Knowledge on Jan 6 applies r2 strictly on half-open [2026-12-29, 2026-12-31).
    assert_eq!(
        select_effective_rule(&rules, "rate", d28, jan6).map(|r| r.rate_den),
        Some(10)
    );
    assert_eq!(
        select_effective_rule(&rules, "rate", d29, jan6).map(|r| r.rate_den),
        Some(8)
    );
    assert_eq!(
        select_effective_rule(&rules, "rate", d30, jan6).map(|r| r.rate_den),
        Some(8)
    );
    assert_eq!(
        select_effective_rule(&rules, "rate", d31, jan6).map(|r| r.rate_den),
        Some(10)
    );

    // Exact integer check: 900000 * 1/10 + 124000 * 1/8 = 90000 + 15500 = 105500; delta = 3100.
    let r2_tax = 90_000_i64 + 12_400;
    let r3_tax = 900_000_i64 / 10 + 124_000 / 8;
    assert_eq!(r2_tax, 102_400);
    assert_eq!(r3_tax, 105_500);
    assert_eq!(r3_tax - r2_tax, 3_100);

    // Amendment without justification and retroactive patch without audit ref must fail.
    let m2 = run_id("mcr_01J00000000000000000000002")?;
    let mut r3 = sample_bundle("R3", m2, 1_024_000, 105_500, 2, None)?;
    r3.operation_kind = ReturnOperationKind::Amendment;
    r3.base_snapshot_id = Some(TaxId::generate());
    assert!(r3.validate().is_err(), "amendment needs justification");
    r3.amendment_justification = Some("retroactive rule r2 from 2027-01-05".to_owned());
    r3.pack_ref.replay_policy = ReplayPolicy::ApplyRetroactivePatch;
    assert!(r3.validate().is_err(), "retroactive patch needs audit ref");
    r3.pack_ref.retroactive_audit_ref = Some("audit_ref_2027_01_05".to_owned());
    r3.require_complete()?;
    Ok(())
}

#[test]
fn z173_incomplete_slice_distinct_from_validation_and_blocks_substitution() -> TestResult {
    let m2 = run_id("mcr_01J00000000000000000000002")?;
    let mut incomplete = sample_bundle("R2-inc", m2.clone(), 1_024_000, 102_400, 2, None)?;
    incomplete.constituent_months[0].is_complete = false;
    let reasons = incomplete.validate()?;
    assert_eq!(reasons, vec!["month:2026-12:incomplete"]);
    let err = incomplete
        .require_complete()
        .err()
        .ok_or("must hold incomplete slice")?;
    assert_eq!(err.code, "aifina.tax.return_inputs_incomplete");
    assert_eq!(err.status, 409);

    // Replay file substitution check blocks issuing M1 file as R2.
    let mut replay = sample_bundle("R2-replay", m2, 1_024_000, 102_400, 2, None)?;
    replay.operation_kind = ReturnOperationKind::Replay;
    replay.base_snapshot_id = Some(TaxId::generate());
    replay.previous_file_sha256 = Some(sha('d'));
    replay.verify_file_digest(&sha('d'))?;
    let sub_err = replay
        .verify_file_digest(&sha('e'))
        .err()
        .ok_or("substitution blocked")?;
    assert_eq!(sub_err.code, "aifina.tax.return_file_substitution_blocked");
    assert_eq!(sub_err.status, 409);
    Ok(())
}

#[test]
fn z183_shift_handoff_remaining_holds_return_incomplete() -> TestResult {
    let m2 = run_id("mcr_01J00000000000000000000002")?;
    let mut b = sample_bundle("R2-shift", m2, 124_000, 12_400, 1, None)?;
    b.shift_handoff = Some(ShiftHandoffBoundary {
        seller_unit_ref: "unit_shift_example".to_owned(),
        expected_count: 1000,
        verified_count: 997,
        prior_recipient_remaining: 3,
        handoff_complete: false,
    });
    let reasons = b.validate()?;
    assert_eq!(reasons.len(), 1);
    assert!(reasons[0].contains("verified=997/1000:remaining=3"));
    assert_eq!(b.require_complete().err().ok_or("held")?.status, 409);

    b.shift_handoff = Some(ShiftHandoffBoundary {
        seller_unit_ref: "unit_shift_example".to_owned(),
        expected_count: 1000,
        verified_count: 1000,
        prior_recipient_remaining: 0,
        handoff_complete: true,
    });
    b.require_complete()?;
    Ok(())
}

#[test]
fn z184_rollback_gate_blocks_fresh_v1_and_keeps_legacy_replay_unknown_origin() -> TestResult {
    let unit = TaxId::generate();
    let snap = TaxId::generate();
    let fresh_v1 =
        format!(r#"{{"filingUnitId":"{unit}","period":"2026-12","formCode":"REG_DECL_EXAMPLE"}}"#);
    let replay_v1 = format!(
        r#"{{"filingUnitId":"{unit}","period":"2026-12","formCode":"REG_DECL_EXAMPLE","baseSnapshotId":"{snap}"}}"#
    );

    // Rollback gate ON: fresh v1 blocked, historical replay preserved.
    let blocked = classify_return_request(&fresh_v1, false)
        .err()
        .ok_or("v1 fresh blocked")?;
    assert_eq!(blocked.code, "aifina.tax.legacy_return_contract_blocked");
    assert_eq!(blocked.status, 422);
    assert!(matches!(
        classify_return_request(&replay_v1, false)?,
        ClassifiedReturnRequest::LegacyReplay(_)
    ));

    // Legacy snapshot read NEVER infers close_run_id from date.
    let receipt = legacy_snapshot_receipt(snap, Some(sha('f')));
    assert_eq!(receipt.schema_version, LEGACY_RETURN_SCHEMA_V1);
    assert_eq!(receipt.origin, ReturnInputOrigin::LegacyV1Unknown);
    assert_eq!(receipt.outcome, ReturnOutcomeKind::LegacyReadOnly);
    assert!(receipt.bound_close_run_ids.is_empty());
    assert!(receipt.input_bundle_sha256.is_none());
    assert_eq!(
        receipt.origin_note.as_deref(),
        Some(LEGACY_CLOSE_ORIGIN_UNKNOWN)
    );

    // Unknown schemaVersion rejected cleanly.
    let bad_ver = r#"{"schemaVersion":"99"}"#;
    let err = classify_return_request(bad_ver, false)
        .err()
        .ok_or("unsupported schema")?;
    assert_eq!(err.code, "aifina.tax.unsupported_return_schema");

    // V2 roundtrip through classifier.
    let m1 = run_id("mcr_01J00000000000000000000001")?;
    let v2_json = serde_json::to_string(&sample_bundle("R1", m1, 900_000, 90_000, 1, None)?)?;
    assert!(matches!(
        classify_return_request(&v2_json, false)?,
        ClassifiedReturnRequest::V2(_)
    ));
    Ok(())
}

#[test]
fn multi_month_period_requires_exact_constituent_months() -> TestResult {
    assert_eq!(
        expected_constituent_months("2026-Q4")?,
        vec!["2026-10", "2026-11", "2026-12"]
    );
    assert_eq!(expected_constituent_months("2026")?.len(), 12);
    assert!(expected_constituent_months("2026-13").is_err());

    let m1 = run_id("mcr_01J00000000000000000000001")?;
    let mut quarterly = sample_bundle("Q4", m1, 900_000, 90_000, 1, None)?;
    quarterly.tax_period = "2026-Q4".to_owned();
    assert!(quarterly.validate().is_err(), "missing 2026-10 and 2026-11");
    Ok(())
}

#[test]
fn currency_mismatch_and_unknown_fields_fail_closed() -> TestResult {
    let m1 = run_id("mcr_01J00000000000000000000001")?;
    let mut bad_cur = sample_bundle("bad-cur", m1.clone(), 900_000, 90_000, 1, None)?;
    bad_cur.expected_tax_amount = Some(WireMoney {
        currency: CurrencyCode::USD,
        minor: 90_000,
    });
    assert!(bad_cur.validate().is_err());

    let mut raw = serde_json::to_value(sample_bundle("extra", m1, 900_000, 90_000, 1, None)?)?;
    raw["unexpectedField"] = serde_json::json!(true);
    let err = classify_return_request(&raw.to_string(), false)
        .err()
        .ok_or("deny_unknown_fields")?;
    assert_eq!(err.code, "aifina.tax.invalid_return_inputs");
    Ok(())
}
