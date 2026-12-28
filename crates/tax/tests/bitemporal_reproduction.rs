//! Dual-knowledge reproduction tests for Z168, Z169, and Z170 (strict replay vs explicit audit).

use aifina_core::{
    ActorId, BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, RoundingMode, TaxId, TenantId,
};
use serde_json::json;
use aifina_tax::adapters::events::read_committed_quote;
use aifina_tax::domain::bitemporal_repro::{
    ReproLineInput, compare_dual_knowledge, reproduce_with_policy,
};
use aifina_tax::domain::pack_pinning::{
    PackPinRecord, PeriodPinStatus, PinResolutionRequest, ReplayPolicy, RetroactivePatchAudit,
};
use aifina_tax::domain::return_inputs::AppliedRuleRef;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn d(y: i16, m: i8, day: i8) -> Res<BusinessDate> {
    Ok(BusinessDate::new(y, m, day)?)
}

fn rub(minor: i64) -> Res<Money> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn utc_ms(raw: &str) -> Res<i64> {
    Ok(raw.parse::<jiff::Timestamp>()?.as_millisecond())
}

#[test]
fn z168_z169_dual_knowledge_explains_3100_delta_and_refuses_implicit_switch() -> Res {
    let tenant = TenantId::from_parts(1, 0, 1);
    let org = OrgId::from_parts(1, 0, 2);
    let actor = ActorId::from_parts(1, 0, 3);
    let pin_r1 = PrefixedUlid::parse("pin_01J00000000000000000000001")?;
    let pin_r2 = PrefixedUlid::parse("pin_01J00000000000000000000002")?;

    let pins = vec![
        PackPinRecord {
            id: pin_r1.clone(),
            tenant_id: tenant.clone(),
            org_id: org.clone(),
            jurisdiction_code: "XX".into(),
            pack_family: "tax".into(),
            pack_id: "base-xx".into(),
            pack_semver: "1.0.0".into(),
            pinned_pack_sha256: "a".repeat(64),
            calc_wasm_sha256: None,
            rule_trace_sha256: None,
            retroactive_amendment_of: None,
            replay_policy: ReplayPolicy::StrictHistoricalReplay,
            valid_from: d(2026, 12, 1)?,
            valid_to: Some(d(2027, 1, 1)?),
            recorded_at_ms: utc_ms("2027-01-04T00:00:00Z")?,
            superseded_by_id: Some(pin_r2.clone()),
            superseded_at_ms: Some(utc_ms("2027-01-05T00:00:00Z")?),
        },
        PackPinRecord {
            id: pin_r2.clone(),
            tenant_id: tenant.clone(),
            org_id: org,
            jurisdiction_code: "XX".into(),
            pack_family: "tax".into(),
            pack_id: "base-xx".into(),
            pack_semver: "1.1.0".into(),
            pinned_pack_sha256: "b".repeat(64),
            calc_wasm_sha256: None,
            rule_trace_sha256: None,
            retroactive_amendment_of: Some(pin_r1.clone()),
            replay_policy: ReplayPolicy::ApplyRetroactivePatch,
            valid_from: d(2026, 12, 29)?,
            valid_to: Some(d(2026, 12, 31)?),
            recorded_at_ms: utc_ms("2027-01-05T00:00:00Z")?,
            superseded_by_id: None,
            superseded_at_ms: None,
        },
    ];

    let rules = vec![
        AppliedRuleRef {
            rule_code: "sales".into(),
            rate_num: 1,
            rate_den: 10,
            rounding_mode: RoundingMode::HalfUp,
            valid_from: d(2026, 12, 1)?,
            valid_to: Some(d(2027, 1, 1)?),
            registered_at_date: d(2026, 12, 1)?,
        },
        AppliedRuleRef {
            rule_code: "sales".into(),
            rate_num: 1,
            rate_den: 8,
            rounding_mode: RoundingMode::HalfUp,
            valid_from: d(2026, 12, 29)?,
            valid_to: Some(d(2026, 12, 31)?),
            registered_at_date: d(2027, 1, 5)?,
        },
    ];

    let m1 = vec![ReproLineInput {
        source_id: "doc_dec12".into(),
        rule_code: "sales".into(),
        operation_date: d(2026, 12, 12)?,
        base: rub(900_000)?,
    }];
    let m2 = vec![
        m1[0].clone(),
        ReproLineInput {
            source_id: "doc_dec30".into(),
            rule_code: "sales".into(),
            operation_date: d(2026, 12, 30)?,
            base: rub(124_000)?,
        },
    ];

    let base_req = PinResolutionRequest {
        tenant_id: tenant,
        jurisdiction_code: "XX".into(),
        pack_family: Some("tax".into()),
        valid_date: d(2026, 12, 30)?,
        period_status: PeriodPinStatus::Closed,
        requested_policy: None,
        retroactive_audit: None,
    };

    // Z168: M1=90000, M2=102400, delta=12400.
    let r1 = reproduce_with_policy(
        &pins,
        &base_req,
        &rules,
        CurrencyCode::RUB,
        d(2027, 1, 4)?,
        &m1,
    )?;
    assert_eq!(r1.total_base, rub(900_000)?);
    assert_eq!(r1.total_tax, rub(90_000)?);
    assert_eq!(r1.effective_policy, ReplayPolicy::StrictHistoricalReplay);

    let r2_default = reproduce_with_policy(
        &pins,
        &base_req,
        &rules,
        CurrencyCode::RUB,
        d(2027, 1, 6)?,
        &m2,
    )?;
    // Even on Jan 6, default StrictHistoricalReplay MUST NOT apply r2 implicitly!
    assert_eq!(r2_default.total_base, rub(1_024_000)?);
    assert_eq!(r2_default.total_tax, rub(102_400)?);
    assert_eq!(
        r2_default.total_tax.checked_sub(r1.total_tax)?,
        rub(12_400)?
    );

    // Implicit switch without audit is refused with 403.
    let implicit_err = reproduce_with_policy(
        &pins,
        &PinResolutionRequest {
            requested_policy: Some(ReplayPolicy::ApplyRetroactivePatch),
            retroactive_audit: None,
            ..base_req.clone()
        },
        &rules,
        CurrencyCode::RUB,
        d(2027, 1, 6)?,
        &m2,
    )
    .err()
    .ok_or("implicit switch must fail")?;
    assert_eq!(
        (implicit_err.status, implicit_err.code.as_str()),
        (403, "aifina.tax.retroactive_audit_required")
    );

    // Explicit audited switch on Jan 6 produces R3=105500 and explains exact 3100 delta on doc_dec30.
    let audit = RetroactivePatchAudit {
        actor_id: actor,
        reason: "Apply amended rate for Dec 29-30".into(),
        legal_basis: "Synthetic Z169 order".into(),
        target_patch_pin_id: pin_r2,
        approved_at_ms: utc_ms("2027-01-06T09:00:00Z")?,
    };
    let cmp = compare_dual_knowledge(
        &pins,
        &base_req,
        audit,
        &rules,
        CurrencyCode::RUB,
        d(2027, 1, 4)?,
        d(2027, 1, 6)?,
        &m2,
    )?;
    assert_eq!(cmp.baseline.total_tax, rub(102_400)?);
    assert_eq!(cmp.amended.total_tax, rub(105_500)?);
    assert_eq!(cmp.total_delta, rub(3_100)?);
    assert_eq!(cmp.changed_lines.len(), 1);
    assert_eq!(cmp.changed_lines[0].source_id, "doc_dec30");
    assert_eq!(cmp.changed_lines[0].previous_rate, (1, 10));
    assert_eq!(cmp.changed_lines[0].amended_rate, (1, 8));
    assert_eq!(cmp.changed_lines[0].tax_delta, rub(3_100)?);
    assert!(cmp.amended.retroactive_audit_sha256.is_some());

    // Return check: dropping the retroactive override restores R2=102400 identically.
    let restored = reproduce_with_policy(
        &pins,
        &base_req,
        &rules,
        CurrencyCode::RUB,
        d(2027, 1, 6)?,
        &m2,
    )?;
    assert_eq!(restored.total_tax, rub(102_400)?);
    assert_eq!(
        restored.effective_policy,
        ReplayPolicy::StrictHistoricalReplay
    );

    // Boundary dates Dec 28 and Dec 31 stay on r1 even under explicit Jan 6 evaluation.
    let boundary_lines = vec![
        ReproLineInput {
            source_id: "doc_dec28".into(),
            rule_code: "sales".into(),
            operation_date: d(2026, 12, 28)?,
            base: rub(1_000)?,
        },
        ReproLineInput {
            source_id: "doc_dec31".into(),
            rule_code: "sales".into(),
            operation_date: d(2026, 12, 31)?,
            base: rub(1_000)?,
        },
    ];
    let boundary_eval = reproduce_with_policy(
        &pins,
        &PinResolutionRequest {
            requested_policy: Some(ReplayPolicy::ApplyRetroactivePatch),
            retroactive_audit: Some(RetroactivePatchAudit {
                actor_id: ActorId::from_parts(1, 0, 3),
                reason: "Boundary check".into(),
                legal_basis: "Synthetic Z169".into(),
                target_patch_pin_id: PrefixedUlid::parse("pin_01J00000000000000000000002")?,
                approved_at_ms: utc_ms("2027-01-06T09:00:00Z")?,
            }),
            ..base_req
        },
        &rules,
        CurrencyCode::RUB,
        d(2027, 1, 6)?,
        &boundary_lines,
    )?;
    assert_eq!(boundary_eval.lines[0].rate_den, 10);
    assert_eq!(boundary_eval.lines[1].rate_den, 10);
    assert_eq!(boundary_eval.total_tax, rub(200)?);

    // Committed snapshot evidence remains readable via read_committed_quote without new pack.
    let rid = TaxId::generate();
    let snap = json!([{}, {}, {
        rid.as_str(): {
            "rule_code": "sales",
            "rate_num": 1,
            "rate_den": 10,
            "rounding_mode": "HALF_UP"
        }
    }, {
        "basis": {
            "amount": rub(1_024_000)?,
            "reporting_amount": rub(1_024_000)?,
            "exponent": 2,
            "reporting_exponent": 2
        },
        "legs": [{
            "rule_id": rid,
            "tag": "sales_out",
            "base": rub(1_024_000)?,
            "tax": rub(102_400)?,
            "reporting_tax": rub(102_400)?
        }]
    }]);
    let (terms, quote) = read_committed_quote(&snap.to_string())?;
    assert_eq!((terms[&rid].rate_num, terms[&rid].rate_den), (1, 10));
    assert_eq!(quote.legs[0].reporting_tax, rub(102_400)?);
    Ok(())
}
