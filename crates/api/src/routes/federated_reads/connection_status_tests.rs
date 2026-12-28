//! Regression tests for `GET /federated/v1/connection/status` (`C69a`, `Z309`, `Z311`).
//!
//! Verifies clear separation between service unavailability (`503`), missing seat (`200 seat=missing`),
//! and access denial (`403`), unknown `o4` warning, no rebinding, and zero secret/requisite leakage.

use super::*;
use crate::{
    build_router,
    routes::federated_reads::test_support::{
        CountingCommandBus, ORG_A, ORG_B, StubQuery, TOK_FULL, TestResult, get_json, make_state,
    },
};
use aifina_core::ProblemDetails;
use aifina_ports::{QueryPage, SemanticQuery};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
async fn z309_warns_on_unknown_o4_distinguishes_503_missing_seat_and_forbids_rebind() -> TestResult
{
    let cmds = Arc::new(CountingCommandBus::new());
    let mode = Arc::new(AtomicUsize::new(0));
    let m = mode.clone();
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(move |_ctx, req| {
        match (m.load(Ordering::SeqCst), req.view_key.as_str()) {
            // Mode 0: active seat + unknown o4 warning on m3.
            (0, SEATS_VIEW) => Ok(QueryPage {
                data: json!([{ "leaseId": "lse_01J00000000000000000000001", "status": "ACTIVE" }]),
                next_cursor: None,
            }),
            (0, DIAGNOSTICS_VIEW) => Ok(QueryPage {
                data: json!({
                    "org_id": ORG_A,
                    "installation_id": "inst_01",
                    "mapping_version": "m3",
                    "assignment_epoch": 8,
                    "last_reconciliation_position": 12,
                    "has_unknown_o4": true,
                    "unfinished_intent_count": 1,
                    "q4_verified": false,
                }),
                next_cursor: None,
            }),
            // Mode 1: missing seat (200, NOT 503 and NOT 403).
            (1, SEATS_VIEW) => Ok(QueryPage {
                data: json!([]),
                next_cursor: None,
            }),
            (1, DIAGNOSTICS_VIEW) => Ok(QueryPage {
                data: json!({
                    "org_id": ORG_A,
                    "installation_id": "inst_01",
                    "mapping_version": "m3",
                    "assignment_epoch": 8,
                    "last_reconciliation_position": 12,
                    "has_unknown_o4": false,
                    "unfinished_intent_count": 0,
                    "q4_verified": true,
                }),
                next_cursor: None,
            }),
            // Mode 2: upstream diagnostics API unavailable (503).
            (2, SEATS_VIEW) => Ok(QueryPage {
                data: json!([{ "leaseId": "lse_01J00000000000000000000001", "status": "ACTIVE" }]),
                next_cursor: None,
            }),
            (2, DIAGNOSTICS_VIEW) => Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "api down",
            )
            .with_status(503)),
            // Mode 3: licensing service unavailable (503).
            (3, SEATS_VIEW) => Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "lic down",
            )
            .with_status(503)),
            // Mode 4: foreign org returned by upstream diagnostic probe -> 409 pair mismatch.
            (4, SEATS_VIEW) => Ok(QueryPage {
                data: json!([]),
                next_cursor: None,
            }),
            (4, DIAGNOSTICS_VIEW) => Ok(QueryPage {
                data: json!({ "org_id": ORG_B, "mapping_version": "m3" }),
                next_cursor: None,
            }),
            _ => Err(
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "unexpected")
                    .with_status(503),
            ),
        }
    })));
    let state = make_state(query, cmds.clone(), 7, None)?;
    let app = build_router(state);
    let uri = format!("{PATH}?installation_id=inst_01&mapping_version=m3&assignment_epoch=8");

    // Mode 0: active seat + unknown o4 warning + zero secrets/rebind.
    let (s0, b0) = get_json(&app, &uri, "Authorization", &format!("Bearer {TOK_FULL}")).await?;
    assert_eq!(s0, 200, "{b0}");
    assert_eq!(b0["reachable"], true);
    assert_eq!(b0["mapping_version"], "m3");
    assert_eq!(b0["has_unknown_o4"], true);
    assert_eq!(b0["allows_rebind"], false);
    assert_eq!(b0["effects_created"], 0);
    assert_eq!(b0["seat"]["status"], "active");
    assert!(
        b0["warnings"]
            .as_array()
            .expect("w")
            .contains(&json!("unfinished_intent_o4_unknown"))
    );
    assert!(!contains_forbidden_key(&b0));

    // Mode 1: missing seat -> 200 seat.status == "missing", warning "seat_missing".
    mode.store(1, Ordering::SeqCst);
    let (s1, b1) = get_json(&app, &uri, "Authorization", &format!("Bearer {TOK_FULL}")).await?;
    assert_eq!(s1, 200, "{b1}");
    assert_eq!(b1["seat"]["status"], "missing");
    assert!(
        b1["warnings"]
            .as_array()
            .expect("w")
            .contains(&json!("seat_missing"))
    );

    // Mode 2: API unavailable -> 503 api_unavailable (distinct from missing seat and 403).
    mode.store(2, Ordering::SeqCst);
    let (s2, b2) = get_json(&app, &uri, "Authorization", &format!("Bearer {TOK_FULL}")).await?;
    assert_eq!(s2, 503, "{b2}");
    assert_eq!(b2["error_code"], "api_unavailable");
    assert_eq!(b2["reachable"], false);

    // Mode 3: licensing unavailable -> 503 licensing_unavailable.
    mode.store(3, Ordering::SeqCst);
    let (s3, b3) = get_json(&app, &uri, "Authorization", &format!("Bearer {TOK_FULL}")).await?;
    assert_eq!(s3, 503, "{b3}");
    assert_eq!(b3["error_code"], "licensing_unavailable");

    // Mode 4: foreign org in probe -> 409 pair_mismatch.
    mode.store(4, Ordering::SeqCst);
    let (s4, b4) = get_json(&app, &uri, "Authorization", &format!("Bearer {TOK_FULL}")).await?;
    assert_eq!(s4, 409, "{b4}");
    assert_eq!(b4["code"], "aifina.connection_pair_mismatch");

    // Rebind attempt via action=rebind -> 403 connection_rebind_forbidden.
    let (sr, br) = get_json(
        &app,
        &format!("{PATH}?action=rebind"),
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
    )
    .await?;
    assert_eq!(sr, 403, "{br}");
    assert_eq!(br["code"], "aifina.connection_rebind_forbidden");
    assert_eq!(br["allows_rebind"], false);
    assert_eq!(br["existing_pair_preserved"], true);

    // Organization switch attempt via expected_org_id=ORG_B -> 403 connection_org_mismatch.
    let (so, bo) = get_json(
        &app,
        &format!("{PATH}?expected_org_id={ORG_B}"),
        "Authorization",
        &format!("Bearer {TOK_FULL}"),
    )
    .await?;
    assert_eq!(so, 403, "{bo}");
    assert_eq!(bo["code"], "aifina.connection_org_mismatch");
    assert_eq!(bo["existing_pair_preserved"], true);
    assert_eq!(cmds.count(), 0);
    Ok(())
}

#[tokio::test]
async fn z311_access_denied_distinct_from_503_and_secret_scrub_enforced() -> TestResult {
    let cmds = Arc::new(CountingCommandBus::new());
    let query: Arc<dyn SemanticQuery> = Arc::new(StubQuery::new(Box::new(|_ctx, _req| {
        Ok(QueryPage {
            data: json!([]),
            next_cursor: None,
        })
    })));
    // Custom role without lic.envelope.read -> 403 distinct from 503 and missing seat.
    let state = make_state(query, cmds.clone(), 7, Some(&["ledger.entry.read"]))?;
    let app = build_router(state);
    let tok_no_lic = crate::routes::federated_reads::test_support::TOK_CUSTOM;

    let (sd, bd) = get_json(&app, PATH, "Authorization", &format!("Bearer {tok_no_lic}")).await?;
    assert_eq!(sd, 403, "{bd}");
    assert_eq!(bd["code"], "aifina.connection_status_access_denied");
    assert_eq!(bd["allows_rebind"], false);
    assert_eq!(bd["effects_created"], 0);

    // Negative check on secret/requisite scrub helper.
    assert!(contains_forbidden_key(
        &json!({ "nested": { "token": "redacted" } })
    ));
    assert!(contains_forbidden_key(&json!({ "inn": "0000000000" })));
    assert!(!contains_forbidden_key(
        &json!({ "mapping_version": "m3", "seat": { "status": "missing" } })
    ));
    assert_eq!(cmds.count(), 0);
    Ok(())
}
