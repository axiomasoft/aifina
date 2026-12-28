//! Unit regression tests for L08c cockpit adapter guards, provenance, spoofing, and fallbacks.
use super::adapter::{trusted_permissions_version, wants_verified_path};
use super::{render_verified, restricted_note};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, OrgId, SessionId, TenantCtx,
    TenantId, WireMoney,
};
use serde_json::{Value, json};
use aifina_treasury::adapters::sql::forecast::cockpit::{
    CockpitMeasures, ComparisonState, DAY_COMPOSITION_VIEW, DrilldownLink, SnapshotProvenance,
    SnapshotVerificationEvidence, VerifiedCockpitData, compute_metric_delta,
};
use aifina_treasury::forecast::{OwnerLiquidity, cash_gap_engine::DatedAmount};

fn ctx(visible_direction_ids: &str, policy_epoch: u64) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: OrgId::from_parts(1, 0, 10),
        actor_id: ActorId::from_parts(1, 0, 3),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: "owner".into(),
        policy_epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 5),
        visible_direction_ids: visible_direction_ids.into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn rub(minor: i64) -> WireMoney {
    WireMoney::new(minor, CurrencyCode::RUB)
}

fn day(d: i8) -> BusinessDate {
    BusinessDate::new(2026, 12, d).expect("valid business date")
}

fn verified_pair(
    owner: &TenantCtx,
    id: &str,
    first_day: i8,
    first_minor: i64,
    min_day: i8,
    min_minor: i64,
    include_comparison: bool,
) -> (VerifiedCockpitData, SnapshotVerificationEvidence) {
    let first_deficit = Some(DatedAmount {
        day: day(first_day),
        amount: rub(first_minor),
    });
    let minimum = Some(DatedAmount {
        day: day(min_day),
        amount: rub(min_minor),
    });
    let comparison = if include_comparison {
        let prior_day = day(14);
        let delta = compute_metric_delta(day(21), prior_day, rub(42_000_000), rub(48_500_000))
            .expect("valid delta");
        ComparisonState::Available {
            prior_as_of_day: prior_day,
            measures: CockpitMeasures {
                free_cash: rub(48_500_000),
                tax_reserve: rub(18_000_000),
                profit_mtd: rub(14_000_000),
                forecast_minimum: rub(-10_000_000),
                overdue_receivables: rub(0),
            },
            free_cash_delta: delta,
        }
    } else {
        ComparisonState::Disabled {
            reason: "comparison_disabled",
        }
    };
    let link = DrilldownLink {
        view_key: DAY_COMPOSITION_VIEW,
        org_id: owner.org_id.clone(),
        snapshot_id: id.into(),
        as_of_day: day(21),
        horizon_days: 30,
        currency: CurrencyCode::RUB,
        scenario: "p50",
        expected_scope: owner.visible_direction_ids.clone(),
        first_deficit,
        minimum,
    };
    let data = VerifiedCockpitData {
        org_id: owner.org_id.clone(),
        as_of_day: day(21),
        horizon_days: 30,
        currency: CurrencyCode::RUB,
        scope_token: owner.visible_direction_ids.clone(),
        profit_mtd: None,
        overdue_receivables: None,
        comparison,
        accounting_red: None,
        liquidity: Some(OwnerLiquidity {
            as_of_day: day(21),
            currency: CurrencyCode::RUB,
            free_cash: rub(42_000_000),
            tax_reserve: rub(18_000_000),
            tax_reserve_short: false,
            forecast_minimum: rub(min_minor),
            // Misleading text proves dates are never parsed from narrative_ru.
            narrative_ru: "Условный текст с неверной датой 15 января.".into(),
        }),
        restricted_minor: Some(5_000_000),
        provenance: SnapshotProvenance::VerifiedSnapshot {
            snapshot_id: id.into(),
            link,
            first_deficit,
            first_deficit_shortfall: Some(rub(-first_minor)),
            minimum,
            completeness_note: "persisted_snapshot_verified",
        },
        confirmation: false,
    };
    let evidence = SnapshotVerificationEvidence {
        org_id: owner.org_id.clone(),
        snapshot_id: Some(id.into()),
        as_of_day: day(21),
        horizon_days: 30,
        currency: CurrencyCode::RUB,
        scope_token: owner.visible_direction_ids.clone(),
        policy_epoch: owner.policy_epoch,
        permissions_version: trusted_permissions_version(owner),
        rules_version: "RU",
        source_as_of: Some(day(21)),
        completeness_confident: true,
        completeness_reasons: Vec::new(),
        series_verified: true,
        trace_reconciled: true,
        confident_conclusion_allowed: true,
        drilldown_allowed: true,
        excluded_currencies: Vec::new(),
    };
    (data, evidence)
}

#[test]
fn adapter_uses_trusted_epoch_and_rejects_spoofed_link_scenario_view_or_completeness() {
    let owner = ctx("*", 7);
    let args = json!({
        "profile": "signal_targets.v2",
        "snapshotId": "s7",
        "asOfDay": "2026-12-21",
    });

    // Valid s7 emits trusted epoch:7 and preserves provenance fields.
    let (s7, ev7) = verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
    let s7_json: Value =
        serde_json::from_str(&render_verified(&owner, &args, &s7, &ev7).expect("render s7"))
            .expect("json");
    let t7 = &s7_json["bindings"]["forecast_minimum"]["actionTargets"];
    assert_eq!(t7["firstGap"]["day"], "2026-12-26");
    assert_eq!(t7["minimum"]["day"], "2026-12-28");
    assert_eq!(t7["firstGap"]["permissionsVersion"], "epoch:7");
    assert_eq!(s7_json["provenance"]["viewKey"], DAY_COMPOSITION_VIEW);
    assert_eq!(s7_json["provenance"]["scenario"], "p50");
    assert_eq!(
        s7_json["provenance"]["completenessNote"],
        "persisted_snapshot_verified"
    );
    assert_eq!(s7_json["provenance"]["policyEpoch"], 7);
    assert_eq!(s7_json["provenance"]["drilldownAllowed"], true);
    assert_eq!(
        s7_json["bindings"]["free_cash"]["comparisonState"]["delta"]["minor"],
        "-6500000"
    );
    assert!(s7_json["bindings"].get("profit_mtd").is_none());
    assert!(s7_json["bindings"].get("overdue_receivables").is_none());
    assert!(
        s7_json["bindings"]["forecast_minimum"]["actionTargets"]
            .get("open_profit_mtd")
            .is_none()
    );

    // Client-spoofed permissionsVersion is denied with 403 (never echoed as trusted).
    let spoofed_args = json!({
        "profile": "signal_targets.v2",
        "snapshotId": "s7",
        "permissionsVersion": "p7",
        "asOfDay": "2026-12-21",
    });
    let err = render_verified(&owner, &spoofed_args, &s7, &ev7).expect_err("spoof denied");
    assert_eq!(err.status, 403);

    // Non-string permissionsVersion rejected with 422.
    let bad_type_perm = json!({
        "profile": "signal_targets.v2",
        "permissionsVersion": 7,
        "asOfDay": "2026-12-21",
    });
    assert!(render_verified(&owner, &bad_type_perm, &s7, &ev7).is_err());

    // Wrong view_key disables drilldown transition while preserving compatible read.
    let (mut bad_view, ev_view) =
        verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
    if let SnapshotProvenance::VerifiedSnapshot { link, .. } = &mut bad_view.provenance {
        link.view_key = "wrong.view";
    }
    let bv: Value =
        serde_json::from_str(&render_verified(&owner, &args, &bad_view, &ev_view).expect("bv"))
            .expect("json");
    assert!(
        bv["bindings"]["forecast_minimum"]
            .get("actionTargets")
            .is_none()
    );
    assert_eq!(bv["bindings"]["forecast_minimum"]["state"], "unavailable");
    assert_eq!(bv["provenance"]["drilldownAllowed"], false);

    // Wrong scenario disables drilldown transition.
    let (mut bad_scen, ev_scen) =
        verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
    if let SnapshotProvenance::VerifiedSnapshot { link, .. } = &mut bad_scen.provenance {
        link.scenario = "p10";
    }
    let bs: Value =
        serde_json::from_str(&render_verified(&owner, &args, &bad_scen, &ev_scen).expect("bs"))
            .expect("json");
    assert!(
        bs["bindings"]["forecast_minimum"]
            .get("actionTargets")
            .is_none()
    );
    assert_eq!(bs["provenance"]["drilldownAllowed"], false);

    // Empty completeness_note disables transition.
    let (mut bad_note, ev_note) =
        verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
    if let SnapshotProvenance::VerifiedSnapshot {
        completeness_note, ..
    } = &mut bad_note.provenance
    {
        *completeness_note = "";
    }
    let bn: Value =
        serde_json::from_str(&render_verified(&owner, &args, &bad_note, &ev_note).expect("bn"))
            .expect("json");
    assert!(
        bn["bindings"]["forecast_minimum"]
            .get("actionTargets")
            .is_none()
    );
    assert_eq!(bn["provenance"]["drilldownAllowed"], false);

    // Unreconciled trace or mismatched evidence policy_epoch disables transition.
    let (d_ev, mut ev_bad_trace) =
        verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
    ev_bad_trace.trace_reconciled = false;
    let bt: Value =
        serde_json::from_str(&render_verified(&owner, &args, &d_ev, &ev_bad_trace).expect("bt"))
            .expect("json");
    assert!(
        bt["bindings"]["forecast_minimum"]
            .get("actionTargets")
            .is_none()
    );
    assert_eq!(bt["provenance"]["traceReconciled"], false);
    assert_eq!(bt["provenance"]["drilldownAllowed"], false);

    let (d_ep, mut ev_bad_epoch) =
        verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
    ev_bad_epoch.policy_epoch = 99;
    let be: Value =
        serde_json::from_str(&render_verified(&owner, &args, &d_ep, &ev_bad_epoch).expect("be"))
            .expect("json");
    assert!(
        be["bindings"]["forecast_minimum"]
            .get("actionTargets")
            .is_none()
    );
    assert_eq!(be["provenance"]["drilldownAllowed"], false);
}

#[test]
fn missing_or_invalid_profile_never_promotes_to_v2_and_restricted_note_defense_in_depth() {
    let owner = ctx("*", 1);
    let (s7, ev7) = verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);

    // Missing profile, non-string profile, and unknown profile all fall back to LegacyV1.
    for args in [
        json!({ "snapshotId": "s7", "asOfDay": "2026-12-21" }),
        json!({ "profile": 123, "snapshotId": "s7", "asOfDay": "2026-12-21" }),
        json!({ "profile": "unknown.v99", "snapshotId": "s7", "asOfDay": "2026-12-21" }),
        json!({ "profile": "legacy.v1", "snapshotId": "s7", "asOfDay": "2026-12-21" }),
    ] {
        let raw = render_verified(&owner, &args, &s7, &ev7).expect("fallback render");
        assert!(!raw.contains("open_first_gap"), "{args}");
        assert!(!raw.contains("open_minimum"), "{args}");
        assert!(!raw.contains("cash.open_due"), "{args}");
        assert!(!raw.contains("actionTargets"), "{args}");
    }

    // Legacy caller without v2 fields stays on the legacy read path.
    assert!(!wants_verified_path(&json!({ "asOfDay": "2026-12-21" })));
    assert!(wants_verified_path(
        &json!({ "asOfDay": "2026-12-21", "expectedPolicyEpoch": 1 })
    ));
    assert!(wants_verified_path(
        &json!({ "asOfDay": "2026-12-21", "snapshotId": "s7" })
    ));

    // Defense-in-depth helper check: non-"*" scopes never format the restricted cash note.
    for scope in ["dir_alpha", ""] {
        let restricted = ctx(scope, 1);
        assert_eq!(restricted_note(&restricted, Some(5_000_000), "RUB"), "");
    }
    assert!(restricted_note(&owner, Some(5_000_000), "RUB").contains("5000000"));

    // confirmation=true never bypasses scope mismatch.
    let mut wrong_scope = verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
    wrong_scope.0.confirmation = true;
    wrong_scope.0.scope_token = "other_dir".into();
    let v2_args = json!({ "profile": "signal_targets.v2", "asOfDay": "2026-12-21" });
    let err = render_verified(&owner, &v2_args, &wrong_scope.0, &wrong_scope.1)
        .expect_err("scope mismatch denied");
    assert_eq!(err.status, 403);
}

#[test]
fn cockpit_proposal_preview_branch_wires_e15_diff_and_role_guards() {
    let owner = ctx("*", 1);
    let (data, ev) = verified_pair(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
    let scope_json = json!({
        "orgId": owner.org_id,
        "periodFrom": "2026-12-01",
        "periodTo": "2026-12-31",
        "basisRef": "stmt_S",
        "currency": "RUB",
    });
    let make_lines = |changed_cat: Option<&str>| -> Value {
        let mut arr = Vec::with_capacity(50);
        for i in 1..=47 {
            let cat = if i == 12 {
                changed_cat.unwrap_or("expense.operating")
            } else {
                "expense.operating"
            };
            arr.push(json!({
                "lineId": format!("line_{i:02}"),
                "categoryKey": cat,
                "amount": {"minor": "10000", "currency": "RUB"},
                "status": "proposed",
            }));
        }
        for i in 48..=50 {
            arr.push(json!({
                "lineId": format!("line_{i:02}"),
                "categoryKey": "",
                "amount": {"minor": "10000", "currency": "RUB"},
                "status": "excluded",
                "reason": "ambiguous_category",
            }));
        }
        Value::Array(arr)
    };

    // Legacy call without proposalPreview omits the new branch entirely.
    let legacy_args = json!({"profile": "legacy.v1", "asOfDay": "2026-12-21"});
    let legacy_val: Value =
        serde_json::from_str(&render_verified(&owner, &legacy_args, &data, &ev).expect("legacy"))
            .expect("json");
    assert!(legacy_val.get("proposalPreview").is_none());

    // Initial 47 + 3 preview through the real cockpit render path.
    let initial_lines = make_lines(None);
    let initial_args = json!({
        "profile": "signal_targets.v2",
        "asOfDay": "2026-12-21",
        "proposalPreview": { "scope": scope_json, "lines": initial_lines },
    });
    let initial_val: Value = serde_json::from_str(
        &render_verified(&owner, &initial_args, &data, &ev).expect("initial preview"),
    )
    .expect("json");
    let p = &initial_val["proposalPreview"];
    assert_eq!(p["consequence"]["totalLines"], 50);
    assert_eq!(p["consequence"]["proposedCount"], 47);
    assert_eq!(p["consequence"]["excludedCount"], 3);
    assert_eq!(p["consequence"]["proposedTotal"]["minor"], "470000");
    assert_eq!(p["consequence"]["excludedTotal"]["minor"], "30000");
    assert_eq!(p["consequence"]["sendsMoney"], false);
    assert_eq!(
        p["decisionPermission"],
        aifina_studio::personas::owner_cockpit_schema::PROPOSAL_DECISION_PERMISSION
    );
    let old_hash = p["revisionHash"].as_str().expect("hash").to_owned();

    // Drift on line_12 with stale expectedRevisionHash returns 409.
    let drifted_lines = make_lines(Some("expense.travel"));
    let stale_args = json!({
        "profile": "signal_targets.v2",
        "asOfDay": "2026-12-21",
        "proposalPreview": {
            "scope": scope_json,
            "lines": drifted_lines,
            "previousLines": initial_lines,
            "expectedRevisionHash": old_hash,
        },
    });
    let stale_err = render_verified(&owner, &stale_args, &data, &ev).expect_err("stale 409");
    assert_eq!(stale_err.status, 409);
    assert_eq!(stale_err.code, "aifina.studio.stale_proposal_revision");

    // View-only diff without expectedRevisionHash shows 46 unchanged + 1 changed + 3 excluded.
    let diff_args = json!({
        "profile": "signal_targets.v2",
        "asOfDay": "2026-12-21",
        "proposalPreview": {
            "scope": scope_json,
            "lines": drifted_lines,
            "previousLines": initial_lines,
        },
    });
    let diff_val: Value =
        serde_json::from_str(&render_verified(&owner, &diff_args, &data, &ev).expect("diff ok"))
            .expect("json");
    assert_eq!(diff_val["proposalDiff"]["changed"], true);
    assert_eq!(diff_val["proposalDiff"]["requiresReapproval"], true);
    assert_eq!(
        diff_val["proposalDiff"]["unchangedProposed"]
            .as_array()
            .expect("arr")
            .len(),
        46
    );
    assert_eq!(
        diff_val["proposalDiff"]["changedLines"][0]["lineId"],
        "line_12"
    );
    assert_eq!(
        diff_val["proposalDiff"]["changedLines"][0]["returnedForReview"],
        true
    );

    // Retry with 46 unchanged + 3 excluded succeeds with sendsMoney=false.
    let mut batch_46 = diff_val["proposalDiff"]["unchangedProposed"]
        .as_array()
        .expect("unchanged")
        .clone();
    batch_46.extend(
        diff_val["proposalDiff"]["excluded"]
            .as_array()
            .expect("excluded")
            .clone(),
    );
    let batch_preview_args = json!({
        "profile": "signal_targets.v2",
        "asOfDay": "2026-12-21",
        "proposalPreview": { "scope": scope_json, "lines": batch_46 },
    });
    let batch_preview_val: Value = serde_json::from_str(
        &render_verified(&owner, &batch_preview_args, &data, &ev).expect("batch 46 preview"),
    )
    .expect("json");
    let batch_hash = batch_preview_val["proposalPreview"]["revisionHash"]
        .as_str()
        .expect("hash")
        .to_owned();
    let approve_args = json!({
        "profile": "signal_targets.v2",
        "asOfDay": "2026-12-21",
        "proposalPreview": {
            "scope": scope_json,
            "lines": batch_46,
            "expectedRevisionHash": batch_hash,
        },
    });
    let approved_val: Value =
        serde_json::from_str(&render_verified(&owner, &approve_args, &data, &ev).expect("gate 46"))
            .expect("json");
    assert_eq!(approved_val["proposalDecisionGate"]["proposedCount"], 46);
    assert_eq!(approved_val["proposalDecisionGate"]["excludedCount"], 3);
    assert_eq!(approved_val["proposalDecisionGate"]["sendsMoney"], false);

    // Viewer without bank.draft.push_signed is denied on decision (403).
    let mut viewer = ctx("*", 1);
    viewer.active_role_id = "viewer".into();
    let viewer_err =
        render_verified(&viewer, &approve_args, &data, &ev).expect_err("viewer decide denied");
    assert_eq!(viewer_err.status, 403);

    // AI actor is denied on decision (403).
    let mut ai_ctx = ctx("*", 1);
    ai_ctx.actor_kind = ActorKind::Ai;
    let ai_err = render_verified(&ai_ctx, &approve_args, &data, &ev).expect_err("ai denied");
    assert_eq!(ai_err.status, 403);
    assert_eq!(ai_err.code, "aifina.auth.ai_execution_forbidden");
}
