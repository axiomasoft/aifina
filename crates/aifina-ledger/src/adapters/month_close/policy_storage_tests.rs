use aifina_core::{BusinessDate, CurrencyCode, RationalRate, RoundingMode};

use super::{
    OrgPackBinding, PackRuleCandidate, REQUIRED_CLOSE_TAX_CODES, assemble_pinned_close_policy,
};
use crate::domain::month_close::inputs::{NormativeExpenseInput, Vat170Input};
use crate::domain::month_close::stages_ops::evaluate_stage_4_normative_expenses;
use crate::domain::month_close::stages_tax::{
    plan_stage_8_current_tax, resolve_period_vat_170_plan,
};
use crate::domain::periods::statutory_policy::{
    EXTRA_CLOSE_ROLES, MonthCloseAccountRoles, OrgClosePolicyElections, REQUIRED_CLOSE_ROLES,
};

fn test_roles() -> MonthCloseAccountRoles {
    let pairs: Vec<(&str, &str)> = REQUIRED_CLOSE_ROLES
        .into_iter()
        .chain(EXTRA_CLOSE_ROLES)
        .map(|k| (k, "26"))
        .collect();
    MonthCloseAccountRoles::from_pairs(&pairs)
}

fn test_elections(regime: Option<&str>) -> OrgClosePolicyElections {
    OrgClosePolicyElections {
        direct_costing_enabled: false,
        vat_fallbacks: Default::default(),
        transit_max_business_days: 3,
        special_tax_regime: false,
        tax_regime_code: regime.map(str::to_owned),
        vat_5pct_rule_enabled: true,
        vat_os_monthly_proportion: true,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "concise test builder for 8-rule pack fixtures"
)]
fn make_pack(
    pkg_id: &str,
    pack_sha: &str,
    regime: &str,
    prio: i64,
    pt_pair: ((i64, i64), (i64, i64), (i64, i64)),
    fot_rate: (i64, i64),
    fot_rnd: &str,
    rev_rnd: &str,
    loss_rnd: &str,
) -> Vec<PackRuleCandidate> {
    REQUIRED_CLOSE_TAX_CODES
        .into_iter()
        .enumerate()
        .map(|(idx, code)| {
            let ((num, den), rnd) = match code {
                "PROFIT_TAX" => (pt_pair.0, "HALF_UP"),
                "PROFIT_TAX_FB" => (pt_pair.1, "HALF_UP"),
                "PROFIT_TAX_RB" => (pt_pair.2, "HALF_UP"),
                "VAT_170_BARRIER" => ((5, 100), "HALF_UP"),
                "LOSS_CARRYFORWARD_CAP" => ((1, 2), loss_rnd),
                "FSBU10_FORCE_PERIOD_COST" => ((1, 1), "HALF_UP"),
                "NORMATIVE_4PCT_FOT" => (fot_rate, fot_rnd),
                "NORMATIVE_1PCT_REV" => ((1, 2), rev_rnd),
                _ => ((1, 1), "HALF_UP"),
            };
            PackRuleCandidate {
                id: format!("tax_01J000000000000000000{prio:03}{idx:02}"),
                tax_code: code.to_owned(),
                regime_code: Some(regime.to_owned()),
                valid_from: "2026-01-01".to_owned(),
                rate_num: num,
                rate_den: den,
                rounding_mode: rnd.to_owned(),
                priority: prio,
                is_org_scoped: false,
                content_package_id: pkg_id.to_owned(),
                pack_sha256: pack_sha.to_owned(),
            }
        })
        .collect()
}

#[test]
fn conflicting_packs_bind_single_regime_and_preserve_per_rule_rounding() -> Result<(), String> {
    let as_of = BusinessDate::parse("2026-03-31").map_err(|e| e.to_string())?;
    let sha_a = "a".repeat(64);
    let sha_b = "b".repeat(64);
    let pack_a = make_pack(
        "pkg_01J00000000000000000000001",
        &sha_a,
        "GENERAL",
        100,
        ((25, 100), (8, 100), (17, 100)),
        (1, 2),
        "FLOOR",
        "CEIL",
        "FLOOR",
    );

    // 1. A second pack with a higher-priority partial rule for another regime cannot hijack Pack A.
    let mut partial_conflict = pack_a.clone();
    partial_conflict.push(PackRuleCandidate {
        id: "tax_01J00000000000000000999099".into(),
        tax_code: "NORMATIVE_4PCT_FOT".into(),
        regime_code: Some("ALT_REGIME".into()),
        valid_from: "2026-01-01".into(),
        rate_num: 99,
        rate_den: 100,
        rounding_mode: "CEIL".into(),
        priority: 999,
        is_org_scoped: false,
        content_package_id: "pkg_01J00000000000000000000002".into(),
        pack_sha256: sha_b.clone(),
    });
    let pol = assemble_pinned_close_policy(
        as_of,
        test_elections(None),
        test_roles(),
        &OrgPackBinding::default(),
        &partial_conflict,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(pol.pack_sha256, sha_a);
    assert_eq!(
        pol.normative_fot_cap_rate,
        RationalRate::new(1, 2).map_err(|e| e.to_string())?
    );
    assert_eq!(pol.rounding, RoundingMode::HalfUp);
    assert_eq!(pol.normative_fot_rounding, RoundingMode::Floor);
    assert_eq!(pol.normative_rev_rounding, RoundingMode::Ceil);
    assert_eq!(pol.loss_carryforward_rounding, RoundingMode::Floor);

    // 2. Two simultaneously valid complete packs fail closed if unbound, and resolve strictly when bound.
    let mut two_packs = pack_a;
    two_packs.extend(make_pack(
        "pkg_01J00000000000000000000002",
        &sha_b,
        "ALT_REGIME",
        999,
        ((15, 100), (5, 100), (10, 100)),
        (10, 100),
        "CEIL",
        "HALF_UP",
        "CEIL",
    ));
    let amb = assemble_pinned_close_policy(
        as_of,
        test_elections(None),
        test_roles(),
        &OrgPackBinding::default(),
        &two_packs,
    )
    .err()
    .ok_or("expected ambiguous_tax_pack")?;
    assert_eq!(amb.code, "aifina.ledger.ambiguous_tax_pack");

    let by_pack = assemble_pinned_close_policy(
        as_of,
        test_elections(None),
        test_roles(),
        &OrgPackBinding {
            pack_sha256: Some(sha_a.clone()),
            regime_code: None,
        },
        &two_packs,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(by_pack.pack_sha256, sha_a);
    assert_eq!(by_pack.normative_fot_rounding, RoundingMode::Floor);

    let by_regime = assemble_pinned_close_policy(
        as_of,
        test_elections(Some("ALT_REGIME")),
        test_roles(),
        &OrgPackBinding::default(),
        &two_packs,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(by_regime.pack_sha256, sha_b);
    assert_eq!(
        by_regime.normative_fot_cap_rate,
        RationalRate::new(10, 100).map_err(|e| e.to_string())?
    );

    // 3. Per-rule rounding carries into Stage 4 (FLOOR=50 vs CEIL=51 on 101 * 1/2) & Stage 8 (loss FLOOR=50, tax HALF_UP=13).
    let s4 = evaluate_stage_4_normative_expenses(
        &[
            NormativeExpenseInput {
                norm_code: "NORMATIVE_4PCT_FOT".into(),
                ytd_actual_bu_minor: 100,
                ytd_base_minor: 0,
                already_admitted_nu_minor: 0,
                period_booked_nu_minor: 0,
            },
            NormativeExpenseInput {
                norm_code: "NORMATIVE_1PCT_REV".into(),
                ytd_actual_bu_minor: 100,
                ytd_base_minor: 101,
                already_admitted_nu_minor: 0,
                period_booked_nu_minor: 0,
            },
        ],
        101,
        &by_pack,
        CurrencyCode::RUB,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(s4.outcomes[0].norm_code, "NORMATIVE_1PCT_REV");
    assert_eq!(s4.outcomes[0].ytd_cap_minor, 51);
    assert_eq!(s4.outcomes[1].norm_code, "NORMATIVE_4PCT_FOT");
    assert_eq!(s4.outcomes[1].ytd_cap_minor, 50);

    let s8 = plan_stage_8_current_tax(0, 101, 0, 100, &by_pack, CurrencyCode::RUB)
        .map_err(|e| e.detail)?;
    // Loss cap = FLOOR(101 * 1/2) = 50 -> taxable base = 51 -> tax = HALF_UP(51 * 25/100) = 13.
    assert_eq!(s8.period_current_tax_minor, 13);
    Ok(())
}

#[test]
fn stage4_aggregates_by_rule_before_ceiling_and_quarter_end_vat_requires_schedule()
-> Result<(), String> {
    let as_of = BusinessDate::parse("2026-03-31").map_err(|e| e.to_string())?;
    let sha = "c".repeat(64);
    let pack = make_pack(
        "pkg_01J00000000000000000000003",
        &sha,
        "GENERAL",
        100,
        ((25, 100), (8, 100), (17, 100)),
        (4, 100),
        "HALF_UP",
        "HALF_UP",
        "HALF_UP",
    );
    let pol = assemble_pinned_close_policy(
        as_of,
        test_elections(None),
        test_roles(),
        &OrgPackBinding::default(),
        &pack,
    )
    .map_err(|e| e.detail)?;

    // Base 10,000 -> 4% ceiling = 400. Two rows each claiming 400 must admit 400 total (never 800!).
    let two_rows = [
        NormativeExpenseInput {
            norm_code: "NORMATIVE_4PCT_FOT".into(),
            ytd_actual_bu_minor: 400,
            ytd_base_minor: 0,
            already_admitted_nu_minor: 0,
            period_booked_nu_minor: 0,
        },
        NormativeExpenseInput {
            norm_code: "NORMATIVE_4PCT_FOT".into(),
            ytd_actual_bu_minor: 400,
            ytd_base_minor: 0,
            already_admitted_nu_minor: 0,
            period_booked_nu_minor: 0,
        },
    ];
    let s4 = evaluate_stage_4_normative_expenses(&two_rows, 10_000, &pol, CurrencyCode::RUB)
        .map_err(|e| e.detail)?;
    assert_eq!(s4.outcomes.len(), 1);
    assert_eq!(s4.outcomes[0].ytd_cap_minor, 400);
    assert_eq!(s4.total_period_admitted_nu_minor, 400);
    assert_eq!(s4.total_permanent_excess_minor, 400);
    let nu_journal_total: i64 = s4.entries.iter().map(|e| e.nu_minor).sum();
    assert_eq!(nu_journal_total, 400);

    // Conflicting nonzero ytd_base_minor across duplicate rows for the same rule fails closed.
    let mut conflicting = two_rows;
    conflicting[0].ytd_base_minor = 10_000;
    conflicting[1].ytd_base_minor = 15_000;
    assert!(evaluate_stage_4_normative_expenses(&conflicting, 0, &pol, CurrencyCode::RUB).is_err());

    // Quarter-end omitted VAT 170 schedule fails closed; explicit all-zero schedule succeeds!
    let err = resolve_period_vat_170_plan("2026-03", None, &pol, CurrencyCode::RUB)
        .err()
        .ok_or("expected missing_vat170_schedule")?;
    assert_eq!(err.code, "aifina.ledger.missing_vat170_schedule");

    let zero = Vat170Input::default();
    let ok_zero = resolve_period_vat_170_plan("2026-03", Some(&zero), &pol, CurrencyCode::RUB)
        .map_err(|e| e.detail)?
        .ok_or("expected quarter-end plan")?;
    assert_eq!(ok_zero.snapshot.vat_period, "2026-Q1");
    assert!(ok_zero.entries.is_empty());
    assert_eq!(ok_zero.snapshot.deductible_6802_minor, 0);

    assert!(
        resolve_period_vat_170_plan("2026-02", None, &pol, CurrencyCode::RUB)
            .map_err(|e| e.detail)?
            .is_none()
    );
    Ok(())
}
