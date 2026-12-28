//! Regression tests for `POST /federated/v1/reconciliation/compare` (`C67b`, `Z307`, `Z311`).
//!
//! Verifies the accepted `reconciliation.comparison.v1` contract from `C67a` through real
//! `build_router(state)` with explicit `StubQuery` and `CountingCommandBus` neighbor doubles.

use super::*;
use crate::{
    build_router,
    routes::federated_reads::test_support::{
        COMPANY_REF, CONTRACT_A, CountingCommandBus, ORG_A, ORG_B, PARTY_A, StubQuery, TOK_FULL,
        TOK_OWNER, TestResult, get_json, make_state, post_json,
    },
};
use aifina_ports::{QueryPage, SemanticQuery};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const DOC_A: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V183";
const DOC_B: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V184";

fn valid_req(ccy: &str) -> Value {
    json!({
        "companyRef": COMPANY_REF,
        "partyId": PARTY_A,
        "contractId": CONTRACT_A,
        "bookCode": "RSBU",
        "periodStart": "2026-12-01",
        "periodEnd": "2026-12-31",
        "timeZone": "Europe/Moscow",
        "currency": ccy,
    })
}

fn comparison_payload(ccy: &str) -> Value {
    json!({
        "orgId": ORG_A,
        "pairLinked": true,
        "currency": ccy,
        "ourSource": {
            "sourceId": "aifina-rsbu-r12",
            "owner": "aifina-store-pg/settlement",
            "sourceKind": "aifina.settlement.rsbu",
            "sourceVersion": "r12",
            "capturedAtUtc": "2026-12-16T12:00:00Z",
            "verified": true,
            "pinnedWatermark": "wm_2026_12_r12",
        },
        "counterpartySource": {
            "sourceId": "cp-act-501-2026-12",
            "owner": "counterparty-edo-confirmed",
            "sourceKind": "counterparty.confirmed_act_501",
            "sourceVersion": "cp_v2",
            "capturedAtUtc": "2026-12-16T12:05:00Z",
            "verified": true,
            "pinnedWatermark": "cp_wm_2026_12",
        },
        "rows": [
            {
                "rowKey": format!("{ORG_A}|{PARTY_A}|{CONTRACT_A}|{DOC_A}|{ccy}"),
                "basisDocumentId": DOC_A,
                "basisNumber": "183",
                "occurredOn": "2026-12-10",
                "entryId": "jrn_01J9Z8K4M2N6P8Q0R2S4T6V183",
                "currency": ccy,
                "ourAmount": { "minor": "300000", "currency": ccy },
                "counterpartyAmount": { "minor": "300000", "currency": ccy },
                "discrepancy": { "minor": "0", "currency": ccy },
                "signRule": "OUR_MINUS_COUNTERPARTY",
            },
            {
                "rowKey": format!("{ORG_A}|{PARTY_A}|{CONTRACT_A}|{DOC_B}|{ccy}"),
                "basisDocumentId": DOC_B,
                "basisNumber": "184",
                "occurredOn": "2026-12-12",
                "entryId": "jrn_01J9Z8K4M2N6P8Q0R2S4T6V184",
                "currency": ccy,
                "ourAmount": { "minor": "250000", "currency": ccy },
                "counterpartyAmount": { "minor": "249999", "currency": ccy },
                "discrepancy": { "minor": "1", "currency": ccy },
                "signRule": "OUR_MINUS_COUNTERPARTY",
            },
        ],
    })
}

#[tokio::test]
async fn z307_explains_one_kopeck_discrepancy_on_second_row_and_matches_c67a() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let mode = Arc::new(AtomicUsize::new(0));
    let m = mode.clone();
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(move |_ctx, req| {
        assert_eq!(req.view_key, COMPARISON_VIEW);
        match m.load(Ordering::SeqCst) {
            0 => Ok(QueryPage {
                data: comparison_payload("RUB"),
                next_cursor: None,
            }),
            1 => Ok(QueryPage {
                data: json!({ "orgId": ORG_A, "pairLinked": false }),
                next_cursor: None,
            }),
            2 => Ok(QueryPage {
                data: json!({
                    "orgId": ORG_A,
                    "pairLinked": true,
                    "currency": "RUB",
                    "ourSource": comparison_payload("RUB")["ourSource"],
                    "counterpartySource": Value::Null,
                }),
                next_cursor: None,
            }),
            _ => Ok(QueryPage {
                data: comparison_payload("EUR"),
                next_cursor: None,
            }),
        }
    })));
    let state = make_state(query, cmds.clone(), 7, None)?;
    let app = build_router(state);

    // Happy path: row 2 (basis 184 / b) explains +1 kopeck discrepancy.
    let (s0, b0) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(s0, 200, "{b0}");
    assert_eq!(b0["contractVersion"], "reconciliation.comparison.v1");
    assert_eq!(b0["kind"], "comparison");
    assert_eq!(b0["comparisonStatus"], "COMPARED_WITH_DISCREPANCIES");
    assert_eq!(b0["signRule"], "OUR_MINUS_COUNTERPARTY");
    assert_eq!(b0["requiredCapability"], "aifina.reconciliation.read");
    assert_eq!(b0["rows"][1]["basisNumber"], "184");
    assert_eq!(
        b0["rows"][1]["discrepancy"],
        json!({"minor": "1", "currency": "RUB"})
    );
    assert_eq!(
        b0["totals"]["totalDiscrepancy"],
        json!({"minor": "1", "currency": "RUB"})
    );
    assert_eq!(b0["effectsCount"], 0);
    assert_eq!(b0["rollbackSupportedTo"], "reports.reconciliation.v1");

    // Broken pair link -> 409 pair_link_missing, periodHidden=false, rowsHidden=true.
    mode.store(1, Ordering::SeqCst);
    let (s1, b1) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(s1, 409, "{b1}");
    assert_eq!(b1["code"], "aifina.reconciliation.pair_link_missing");
    assert_eq!(b1["periodHidden"], false);
    assert_eq!(b1["rowsHidden"], true);
    assert_eq!(b1["recoveryAction"], "setup_or_contact_admin");

    // Missing counterparty source -> NO_COUNTERPARTY_DATA, null totals, zero substitution forbidden.
    mode.store(2, Ordering::SeqCst);
    let (s2, b2) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(s2, 200, "{b2}");
    assert_eq!(b2["comparisonStatus"], "NO_COUNTERPARTY_DATA");
    assert_eq!(b2["totals"], Value::Null);
    assert_eq!(b2["rows"], json!([]));
    assert_eq!(b2["displayMessage"], NO_COUNTERPARTY_MSG);

    // Currency mismatch (RUB requested vs EUR source) -> 422 currency_mismatch.
    mode.store(3, Ordering::SeqCst);
    let (s3, b3) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(s3, 422, "{b3}");
    assert_eq!(b3["code"], "aifina.reconciliation.currency_mismatch");
    assert_eq!(b3["rowsHidden"], true);
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn z311_balance_only_role_org_mismatch_and_bad_sign_rule_fail_closed() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(|_ctx, _req| {
        let mut p = comparison_payload("RUB");
        // Tamper discrepancy sign (-1 instead of +1).
        p["rows"][1]["discrepancy"] = json!({"minor": "-1", "currency": "RUB"});
        Ok(QueryPage {
            data: p,
            next_cursor: None,
        })
    })));
    let state = make_state(query, cmds.clone(), 7, None)?;
    let app = build_router(state);

    // Owner has report.statutory.read but lacks doc.primary.read -> 403 periodHidden=true, rowsHidden=true.
    let (sf, bf) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_OWNER}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(sf, 403, "{bf}");
    assert_eq!(bf["code"], "aifina.reconciliation.access_denied");
    assert_eq!(bf["periodHidden"], true);
    assert_eq!(bf["rowsHidden"], true);

    // Foreign expectedOrgId -> 403 periodHidden=true, rowsHidden=true.
    let mut bad_org = valid_req("RUB");
    bad_org["expectedOrgId"] = json!(ORG_B);
    let (so, bo) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &bad_org,
    )
    .await?;
    assert_eq!(so, 403, "{bo}");
    assert_eq!(bo["periodHidden"], true);
    assert_eq!(bo["rowsHidden"], true);

    // Invalid period (start > end) -> 422 period_invalid.
    let mut bad_period = valid_req("RUB");
    bad_period["periodStart"] = json!("2026-12-31");
    bad_period["periodEnd"] = json!("2026-12-01");
    let (sp, bp) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &bad_period,
    )
    .await?;
    assert_eq!(sp, 422, "{bp}");
    assert_eq!(bp["code"], "aifina.reconciliation.period_invalid");

    // Sign-rule mismatch (-1 instead of 250000 - 249999 = +1) -> 409 snapshot_stale.
    let (ss, bs) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(ss, 409, "{bs}");
    assert_eq!(bs["rowsHidden"], true);
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn z311_balance_only_custom_role_and_midflight_epoch_bump_denied() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let state_slot: Arc<std::sync::Mutex<Option<Arc<ApiState>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let slot_for_q = state_slot.clone();
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(move |_ctx, _req| {
        if let Some(st) = slot_for_q.lock().expect("lock").as_ref() {
            st.set_policy_epoch(&aifina_core::OrgId::parse(ORG_A).expect("org"), 8);
        }
        Ok(QueryPage {
            data: comparison_payload("RUB"),
            next_cursor: None,
        })
    })));
    // Role holds ledger.entry.read + doc.primary.read ONLY (NO report.statutory.read).
    let state = make_state(
        query,
        cmds.clone(),
        7,
        Some(&["ledger.entry.read", "doc.primary.read"]),
    )?;
    *state_slot.lock().expect("lock") = Some(state.clone());
    let app = build_router(state);
    let tok_balance_only = crate::routes::federated_reads::test_support::TOK_CUSTOM;

    let (sb, bb) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {tok_balance_only}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(sb, 403, "{bb}");
    assert_eq!(bb["code"], "aifina.reconciliation.access_denied");
    assert_eq!(bb["periodHidden"], true);
    assert_eq!(bb["rowsHidden"], true);
    assert_eq!(bb["effectsCount"], 0);

    // Mid-flight epoch bump (7 -> 8) MUST hide period and rows with 409 snapshot_stale.
    let (sm, bm) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(sm, 409, "{bm}");
    assert_eq!(bm["code"], "aifina.reconciliation.snapshot_stale");
    assert_eq!(bm["periodHidden"], true);
    assert_eq!(bm["rowsHidden"], true);
    assert!(bm.get("rows").is_none());
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn c67b_b1_supports_get_with_bearer_sibling_token_and_openapi_security() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(|_ctx, req| {
        assert_eq!(req.view_key, COMPARISON_VIEW);
        Ok(QueryPage {
            data: comparison_payload("RUB"),
            next_cursor: None,
        })
    })));
    let mut state =
        ApiState::with_inner_cqrs(Default::default(), cmds.clone(), query, Default::default());
    let (_dir, _host) = crate::wire::sibling_host::configure(&mut state).await?;
    state.set_clock_override_epoch_secs(Some(1_800_000_000));
    let org = aifina_core::OrgId::parse(ORG_A)?;
    state.set_policy_epoch(&org, 7);
    state.authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: "grant-c67b-get-full".into(),
            org_id: org.clone(),
            user_id: crate::routes::federated_reads::test_support::USER_FULL.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c67b-get-test".into(),
        },
        aifina_authz::SodGovernanceMode::SoloFasttrack,
    )?;
    state.authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: "grant-c67b-get-owner".into(),
            org_id: org,
            user_id: crate::routes::federated_reads::test_support::USER_OWNER.into(),
            role_id: "builtin.owner".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "c67b-get-test".into(),
        },
        aifina_authz::SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session(
        TOK_FULL,
        crate::routes::federated_reads::test_support::session(
            crate::routes::federated_reads::test_support::USER_FULL,
            "builtin.chief_accountant",
            7,
        )?,
    );
    state.register_bearer_session(
        TOK_OWNER,
        crate::routes::federated_reads::test_support::session(
            crate::routes::federated_reads::test_support::USER_OWNER,
            "builtin.owner",
            7,
        )?,
    );
    state.sibling_verifying_keys =
        crate::wire::sibling_test_token(1_800_000_000, 1_800_000_045, |_| {}).1;
    let app = build_router(Arc::new(state));

    let qs = format!(
        "companyRef={COMPANY_REF}&partyId={PARTY_A}&contractId={CONTRACT_A}&bookCode=RSBU&periodStart=2026-12-01&periodEnd=2026-12-31&timeZone=Europe/Moscow&currency=RUB"
    );
    let uri = format!("{PATH}?{qs}");

    // 1) Bearer GET succeeds and matches C67a contract.
    let (sb, bb) = get_json(&app, &uri, "Authorization", &format!("Bearer {TOK_FULL}")).await?;
    assert_eq!(sb, 200, "{bb}");
    assert_eq!(bb["contractVersion"], "reconciliation.comparison.v1");
    assert_eq!(bb["comparisonStatus"], "COMPARED_WITH_DISCREPANCIES");
    assert_eq!(
        bb["rows"][1]["discrepancy"],
        json!({"minor": "1", "currency": "RUB"})
    );
    assert_eq!(
        bb["totals"]["totalDiscrepancy"],
        json!({"minor": "1", "currency": "RUB"})
    );
    assert_eq!(bb["effectsCount"], 0);

    // 2) X-Axioma-Sibling-Token GET succeeds through build_router.
    let (sib_ok, _) = crate::wire::sibling_test_token(1_800_000_000, 1_800_000_045, |c| {
        c["jti"] = json!("c67b-sib-get-ok");
        c["active_role_id"] = json!("role_chief_accountant");
        c["aifina_policy_epoch"] = json!(7);
    });
    let (ss, bs) = get_json(&app, &uri, "X-Axioma-Sibling-Token", &sib_ok).await?;
    assert_eq!(ss, 200, "{bs}");
    assert_eq!(bs["contractVersion"], "reconciliation.comparison.v1");
    assert_eq!(bs["effectsCount"], 0);

    // 3) Unauthorized role with malformed query still returns 403 before 422.
    let (sf, bf) = get_json(
        &app,
        &format!("{PATH}?bad=1"),
        "Authorization",
        &format!("Bearer {TOK_OWNER}"),
    )
    .await?;
    assert_eq!(sf, 403, "{bf}");
    assert_eq!(bf["code"], "aifina.reconciliation.access_denied");
    assert_eq!(bf["periodHidden"], true);
    assert_eq!(bf["rowsHidden"], true);

    // 4) Authorized role with missing query params returns 422 JSON problem.
    let (sm, bm) = get_json(
        &app,
        &format!("{PATH}?currency=RUB"),
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
    )
    .await?;
    assert_eq!(sm, 422, "{bm}");
    assert_eq!(bm["code"], "aifina.reconciliation.period_invalid");
    assert_eq!(bm["rowsHidden"], true);

    // 5) OpenAPI security declares Bearer, BFF cookie, and Sibling token for GET and POST.
    let mut doc = json!({
        "components": {},
        "paths": { PATH: { "get": {}, "post": {} } }
    });
    crate::openapi::apply_security(&mut doc);
    let expected = json!([
        { "bearerAuth": [] },
        { "bffSessionCookie": [] },
        { "siblingToken": [] }
    ]);
    assert_eq!(doc["paths"][PATH]["get"]["security"], expected);
    assert_eq!(doc["paths"][PATH]["post"]["security"], expected);
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn c67b_b2_missing_currency_and_total_overflow_fail_closed() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let mode = Arc::new(AtomicUsize::new(0));
    let m = mode.clone();
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(move |_ctx, _req| {
        let mut p = comparison_payload("RUB");
        let max = i64::MAX.to_string();
        match m.load(Ordering::SeqCst) {
            // Mode 0: row missing currency -> MUST fail closed with 422 currency_mismatch (not skip).
            0 => {
                p["rows"][0]
                    .as_object_mut()
                    .expect("row obj")
                    .remove("currency");
            }
            // Mode 1: our_total overflows i64 -> 409 snapshot_stale.
            1 => {
                p["rows"][0]["ourAmount"] = json!({"minor": &max, "currency": "RUB"});
                p["rows"][0]["counterpartyAmount"] = json!({"minor": &max, "currency": "RUB"});
                p["rows"][0]["discrepancy"] = json!({"minor": "0", "currency": "RUB"});
                p["rows"][1]["ourAmount"] = json!({"minor": "1", "currency": "RUB"});
                p["rows"][1]["counterpartyAmount"] = json!({"minor": "1", "currency": "RUB"});
                p["rows"][1]["discrepancy"] = json!({"minor": "0", "currency": "RUB"});
            }
            // Mode 2: cp_total overflows i64 (while our_total fits) -> 409 snapshot_stale.
            2 => {
                p["rows"][0]["ourAmount"] = json!({"minor": "0", "currency": "RUB"});
                p["rows"][0]["counterpartyAmount"] = json!({"minor": &max, "currency": "RUB"});
                p["rows"][0]
                    .as_object_mut()
                    .expect("row")
                    .remove("discrepancy");
                p["rows"][1]["ourAmount"] = json!({"minor": "0", "currency": "RUB"});
                p["rows"][1]["counterpartyAmount"] = json!({"minor": "1", "currency": "RUB"});
                p["rows"][1]
                    .as_object_mut()
                    .expect("row")
                    .remove("discrepancy");
            }
            // Mode 3: diff_total overflows i64 (both our and cp totals fit) -> 409 snapshot_stale.
            _ => {
                let half_max_plus_1 = ((i64::MAX / 2) + 1).to_string();
                let neg_half_max = (-(i64::MAX / 2)).to_string();
                p["rows"][0]["ourAmount"] = json!({"minor": &half_max_plus_1, "currency": "RUB"});
                p["rows"][0]["counterpartyAmount"] =
                    json!({"minor": &neg_half_max, "currency": "RUB"});
                p["rows"][0]
                    .as_object_mut()
                    .expect("row")
                    .remove("discrepancy");
                p["rows"][1]["ourAmount"] = json!({"minor": "1", "currency": "RUB"});
                p["rows"][1]["counterpartyAmount"] = json!({"minor": "-1", "currency": "RUB"});
                p["rows"][1]
                    .as_object_mut()
                    .expect("row")
                    .remove("discrepancy");
            }
        }
        Ok(QueryPage {
            data: p,
            next_cursor: None,
        })
    })));
    let state = make_state(query, cmds.clone(), 7, None)?;
    let app = build_router(state);

    // Missing currency on row -> 422 currency_mismatch, rowsHidden=true.
    let (s0, b0) = post_json(
        &app,
        PATH,
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
        &valid_req("RUB"),
    )
    .await?;
    assert_eq!(s0, 422, "{b0}");
    assert_eq!(b0["code"], "aifina.reconciliation.currency_mismatch");
    assert_eq!(b0["rowsHidden"], true);
    assert_eq!(b0["effectsCount"], 0);

    // our_total, cp_total, diff_total overflows -> 409 snapshot_stale, rowsHidden=true.
    for m_idx in [1_usize, 2, 3] {
        mode.store(m_idx, Ordering::SeqCst);
        let (so, bo) = post_json(
            &app,
            PATH,
            "Authorization",
            &format!("Bearer {TOK_FULL}"),
            &valid_req("RUB"),
        )
        .await?;
        assert_eq!(so, 409, "mode={m_idx} body={bo}");
        assert_eq!(bo["code"], "aifina.reconciliation.snapshot_stale");
        assert_eq!(bo["rowsHidden"], true);
        assert_eq!(bo["effectsCount"], 0);
    }
    assert_eq!(cmds.count(), 0);
    Ok(())
}
