//! Tests for holding VGO elimination and B52a snapshot-independent consolidated HTTP routes.

use super::{CONSOLIDATED_PATH, ELIMINATE_PATH, consolidated::close_grand_total_envelope};
use crate::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId, jcs_sha256_hex,
};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery, UiSchemaDocument};
use aifina_studio::{adapters::yaml_loader, domain::catalog_guard::CatalogGuard};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

type DynErr = Box<dyn std::error::Error>;
type HoldingQueryFn = Arc<dyn Fn(&QueryRequest) -> Result<QueryPage, ProblemDetails> + Send + Sync>;

struct StubHoldingQuery {
    handler: HoldingQueryFn,
    calls: Arc<AtomicUsize>,
}

impl SemanticQuery for StubHoldingQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        let res = (self.handler)(&query);
        Box::pin(async move { res })
    }
}

fn setup_state() -> Result<(Arc<ApiState>, OrgId), DynErr> {
    let state = Arc::new(ApiState::new(
        ApiConfig::default(),
        CancellationToken::new(),
    ));
    let org_id = OrgId::from_parts(1, 0, 9);
    let actor_id = ActorId::from_parts(1, 0, 2);
    let persona = PersonaId::ChiefAccountant;
    state.authz.grant_role(
        UserRoleAssignment {
            id: "holding-fixture".into(),
            org_id: org_id.clone(),
            user_id: actor_id.to_string(),
            role_id: persona.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "holding consolidation route test".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session(
        "tok-holding",
        BearerSession {
            tenant_id: TenantId::from_parts(1, 0, 1),
            org_id: org_id.clone(),
            actor_id,
            actor_kind: ActorKind::Human,
            session_id: SessionId::from_parts(1, 0, 3),
            active_role_id: persona.as_str().into(),
            policy_epoch: 7,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    Ok((state, org_id))
}

async fn post_json(
    app: axum::Router,
    path: &'static str,
    key: Option<&str>,
    client_version: Option<&str>,
    body: Value,
) -> Result<(u16, Value), DynErr> {
    let mut b = Request::builder()
        .method("POST")
        .uri(path)
        .header("Authorization", "Bearer tok-holding")
        .header("Content-Type", "application/json");
    if let Some(k) = key {
        let full_key = if k.len() < 16 {
            format!("holding-b52a-key-{k}")
        } else {
            k.to_owned()
        };
        b = b.header("Idempotency-Key", full_key);
    }
    if let Some(v) = client_version {
        b = b.header("X-Aifina-Client-Version", v);
    }
    let resp = app.oneshot(b.body(Body::from(body.to_string()))?).await?;
    Ok((
        resp.status().as_u16(),
        serde_json::from_slice::<Value>(&to_bytes(resp.into_body(), 131_072).await?)?,
    ))
}

fn z141_rows() -> Vec<Value> {
    let mut rows = Vec::with_capacity(103);
    for i in 1..=100 {
        rows.push(json!({
            "lineId": format!("doc_{i:026}"),
            "level": "detail",
            "currency": "RUB",
            "mgmtNetMinor": "1000",
            "elimNetMinor": "0"
        }));
    }
    rows.push(json!({
        "lineId": "doc_subtotal_00000000000000",
        "level": "subtotal",
        "currency": "RUB",
        "mgmtNetMinor": "100000",
        "elimNetMinor": "0"
    }));
    rows.push(json!({
        "lineId": "doc_000000000000000000000101",
        "level": "detail",
        "currency": "RUB",
        "mgmtNetMinor": "5000",
        "elimNetMinor": "0"
    }));
    rows.push(json!({
        "lineId": "doc_elim_000000000000000001",
        "level": "detail",
        "currency": "RUB",
        "pairId": "pair_001",
        "pairStatus": "MATCHED_EXACT",
        "mgmtNetMinor": "0",
        "elimNetMinor": "-3000"
    }));
    // Duplicate pair occurrence must be deduplicated rather than double-subtracted.
    rows.push(json!({
        "lineId": "doc_elim_000000000000000001_dup",
        "level": "detail",
        "currency": "RUB",
        "pairId": "pair_001",
        "pairStatus": "MATCHED_EXACT",
        "mgmtNetMinor": "0",
        "elimNetMinor": "-3000"
    }));
    rows
}

fn state_with_stub(
    base: &Arc<ApiState>,
    handler: impl Fn(&QueryRequest) -> Result<QueryPage, ProblemDetails> + Send + Sync + 'static,
) -> (Arc<ApiState>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let stub = Arc::new(StubHoldingQuery {
        handler: Arc::new(handler),
        calls: Arc::clone(&calls),
    });
    let mut next = ApiState::new(ApiConfig::default(), CancellationToken::new());
    next.authz = base.authz.clone();
    next.semantic_query = stub;
    let org_id = OrgId::from_parts(1, 0, 9);
    let actor_id = ActorId::from_parts(1, 0, 2);
    next.register_bearer_session(
        "tok-holding",
        BearerSession {
            tenant_id: TenantId::from_parts(1, 0, 1),
            org_id,
            actor_id,
            actor_kind: ActorKind::Human,
            session_id: SessionId::from_parts(1, 0, 3),
            active_role_id: PersonaId::ChiefAccountant.as_str().into(),
            policy_epoch: 7,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    (Arc::new(next), calls)
}

#[tokio::test]
async fn holding_routes_slot_guard_empty_no_rub_and_studio_forms() -> Result<(), DynErr> {
    let (state, _) = setup_state()?;
    let app = build_router(state);
    let ok_req = json!({"orgKind":"VIRTUAL_ELIMINATION","bookCode":"MGMT_ELIM","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":["MATCHED_EXACT"],"totalEliminated":{"minor":"10000000","currency":"RUB"}});
    assert_eq!(
        post_json(app.clone(), ELIMINATE_PATH, None, None, ok_req.clone())
            .await?
            .0,
        400
    );
    let (st_r, p_r) = post_json(app.clone(), ELIMINATE_PATH, Some("holding-elim-rsbu-01"), None, json!({"orgKind":"LEGAL_ENTITY","bookCode":"RSBU","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":[],"totalEliminated":{"minor":"100","currency":"RUB"}})).await?;
    assert_eq!(
        (st_r, p_r["code"].as_str()),
        (403, Some("aifina.holding.rsbu_write_forbidden"))
    );
    let (st_d, p_d) = post_json(app.clone(), ELIMINATE_PATH, Some("holding-elim-diff-01"), None, json!({"orgKind":"VIRTUAL_ELIMINATION","bookCode":"MGMT_ELIM","postingPeriod":"2026-03","vgoClass":"TURNOVER_AND_TAX","icmrStatuses":["UNRESOLVED_DIFF"],"totalEliminated":{"minor":"100","currency":"RUB"}})).await?;
    assert_eq!(
        (st_d, p_d["code"].as_str()),
        (409, Some("aifina.holding.unresolved_icmr_diff"))
    );
    let (st_o, o_b) = post_json(
        app.clone(),
        ELIMINATE_PATH,
        Some("holding-elim-ok-0001"),
        None,
        ok_req.clone(),
    )
    .await?;
    assert_eq!(
        (st_o, o_b["data"]["slot"].as_str()),
        (200, Some("conf:holding_vgo"))
    );
    assert!(!serde_json::to_string(&o_b)?.contains("\"10000000\""));
    // Retry with identical Idempotency-Key returns same receipt without extra effect.
    let (st_rep, rep_b) = post_json(
        app.clone(),
        ELIMINATE_PATH,
        Some("holding-elim-ok-0001"),
        None,
        ok_req,
    )
    .await?;
    assert_eq!(st_rep, 200);
    assert_eq!(rep_b["data"], o_b["data"]);

    // Default empty SemanticQuery response must NOT invent RUB fallback or trust body totals.
    let (st_c, c_b) = post_json(
        app,
        CONSOLIDATED_PATH,
        Some("holding-consol-00001"),
        Some("1.0"),
        json!({"postingPeriod":"2026-03","grouping":"ROLLUP","mgmtTotal":{"minor":"6100000","currency":"RUB"},"elimTotal":{"minor":"-3100000","currency":"RUB"}}),
    )
    .await?;
    assert_eq!(st_c, 200);
    assert_eq!(c_b["scope"]["emptyKind"], json!("confirmed_empty"));
    assert_eq!(c_b["scope"]["complete"], json!(true));
    assert_eq!(c_b["currencies"], json!({}));
    assert_eq!(c_b["mgmtTotal"], Value::Null);
    assert_eq!(c_b["elimTotal"], Value::Null);
    assert_eq!(c_b["consolidatedTotal"], Value::Null);

    let yaml = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../configs/holding/studio/holding_forms.aifina.yaml"),
    )?;
    assert!(yaml.lines().count() <= 160);
    let doc: Value = serde_json::from_slice(&yaml_loader::load(&yaml)?.jcs)?;
    CatalogGuard::from_schema()
        .map_err(|e| format!("{e:?}"))?
        .validate_renderer_document(&UiSchemaDocument {
            form_key: "holding.consolidation_workbench".into(),
            version: 1,
            schema_sha256: jcs_sha256_hex(&doc)?,
            schema_json: doc,
        })?;
    Ok(())
}

#[tokio::test]
async fn z141_total_independent_of_page_size_ignores_subtotal_and_deduplicates()
-> Result<(), DynErr> {
    let (base, _) = setup_state()?;
    let all_rows = Arc::new(z141_rows());
    let rows_ref = Arc::clone(&all_rows);
    let (state, calls) = state_with_stub(&base, move |q| {
        let start: usize = q
            .cursor
            .as_deref()
            .and_then(|c| c.strip_prefix("off:"))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let limit = usize::try_from(q.limit).unwrap_or(100);
        let end = (start + limit).min(rows_ref.len());
        let slice = rows_ref[start..end].to_vec();
        let next_cursor = (end < rows_ref.len()).then(|| format!("off:{end}"));
        Ok(QueryPage {
            data: json!({"snapshotId": "snap_z141", "policyEpoch": 7, "rows": slice}),
            next_cursor,
        })
    });
    let app = build_router(state);
    let mut digests = Vec::new();
    for (idx, page_size) in [25u32, 50, 100, 200].into_iter().enumerate() {
        let (st, body) = post_json(
            app.clone(),
            CONSOLIDATED_PATH,
            Some(&format!("z141-ps-{idx}")),
            Some("1.0"),
            json!({
                "postingPeriod": "2026-03",
                "grouping": "ROLLUP",
                "pageSize": page_size,
                "mgmtTotal": {"minor": "999999999", "currency": "RUB"},
                "elimTotal": {"minor": "0", "currency": "RUB"}
            }),
        )
        .await?;
        assert_eq!(st, 200);
        assert_eq!(body["scope"]["complete"], json!(true));
        assert_eq!(body["ignoredSubtotalCount"], json!(1));
        assert_eq!(body["deduplicatedPairCount"], json!(1));
        assert_eq!(
            body["currencies"]["RUB"]["preElimTotal"],
            json!({"minor": "105000", "currency": "RUB"})
        );
        assert_eq!(
            body["currencies"]["RUB"]["elimTotal"],
            json!({"minor": "-3000", "currency": "RUB"})
        );
        assert_eq!(
            body["consolidatedTotal"],
            json!({"minor": "102000", "currency": "RUB"})
        );
        digests.push(body["reconciliationDigest"].clone());
    }
    assert!(digests.iter().all(|d| d == &digests[0] && !d.is_null()));
    assert!(calls.load(Ordering::Acquire) > 4);
    Ok(())
}

#[tokio::test]
async fn z142_multicurrency_missing_currency_dispute_and_incomplete_cursor() -> Result<(), DynErr> {
    let (base, _) = setup_state()?;
    let (state_mc, _) = state_with_stub(&base, |_| {
        let mut rows = z141_rows();
        rows.push(json!({
            "lineId": "doc_usd_001", "level": "detail", "currency": "USD",
            "mgmtNetMinor": "700", "elimNetMinor": "0"
        }));
        Ok(QueryPage {
            data: json!({
                "snapshotId": "snap_z142_mc",
                "policyEpoch": 7,
                "explainedExclusions": [{"orgId": "org_c", "reason": "outside_consolidation_perimeter", "basis": "board_policy"}],
                "rows": rows
            }),
            next_cursor: None,
        })
    });
    let app_mc = build_router(state_mc);
    let (st, body) = post_json(
        app_mc.clone(),
        CONSOLIDATED_PATH,
        Some("z142-mc-1"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(st, 200);
    assert_eq!(body["scope"]["complete"], json!(true));
    assert_eq!(
        body["currencies"]["RUB"]["consolidatedTotal"],
        json!({"minor": "102000", "currency": "RUB"})
    );
    assert_eq!(
        body["currencies"]["USD"]["consolidatedTotal"],
        json!({"minor": "700", "currency": "USD"})
    );
    assert_eq!(body["consolidatedTotal"], Value::Null);
    assert_eq!(
        body["explainedExclusions"].as_array().map(Vec::len),
        Some(1)
    );

    let (st_compat, p_compat) = post_json(
        app_mc,
        CONSOLIDATED_PATH,
        Some("z142-mc-old"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03", "supportsMultiCurrency": false}),
    )
    .await?;
    assert_eq!(
        (st_compat, p_compat["code"].as_str()),
        (426, Some("aifina.holding.multicurrency_unsupported"))
    );

    // Missing currency on one row suppresses grand total (no RUB fallback).
    let (state_nc, _) = state_with_stub(&base, |_| {
        Ok(QueryPage {
            data: json!({
                "snapshotId": "snap_z142_nc", "policyEpoch": 7,
                "rows": [
                    {"lineId": "r1", "level": "detail", "currency": "RUB", "mgmtNetMinor": "1000", "elimNetMinor": "0"},
                    {"lineId": "r2", "level": "detail", "mgmtNetMinor": "500", "elimNetMinor": "0"}
                ]
            }),
            next_cursor: None,
        })
    });
    let (st_nc, nc) = post_json(
        build_router(state_nc),
        CONSOLIDATED_PATH,
        Some("z142-nc-1"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(st_nc, 200);
    assert_eq!(nc["scope"]["complete"], json!(false));
    assert_eq!(nc["scope"]["reason"], json!("unknown_currency"));
    assert_eq!(nc["consolidatedTotal"], Value::Null);

    // Disputed pair suppresses grand total.
    let (state_disp, _) = state_with_stub(&base, |_| {
        Ok(QueryPage {
            data: json!({
                "snapshotId": "snap_z142_disp", "policyEpoch": 7,
                "rows": [
                    {"lineId": "e1", "level": "detail", "currency": "RUB", "pairId": "p1", "pairStatus": "UNRESOLVED_DIFF", "mgmtNetMinor": "1000", "elimNetMinor": "-300"}
                ]
            }),
            next_cursor: None,
        })
    });
    let (st_d, d) = post_json(
        build_router(state_disp),
        CONSOLIDATED_PATH,
        Some("z142-disp-1"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(st_d, 200);
    assert_eq!(d["scope"]["complete"], json!(false));
    assert_eq!(d["scope"]["reason"], json!("elimination_disputed"));
    assert_eq!(d["consolidatedTotal"], Value::Null);

    // Empty continuation page stops completion and returns recovery hint.
    let (state_empty_cont, _) = state_with_stub(&base, |q| {
        if q.cursor.is_none() {
            Ok(QueryPage {
                data: json!({"snapshotId": "snap_z142_gap", "policyEpoch": 7, "rows": [{"lineId": "r1", "currency": "RUB", "mgmtNetMinor": "1000", "elimNetMinor": "0"}]}),
                next_cursor: Some("cur_gap".into()),
            })
        } else {
            Ok(QueryPage {
                data: json!({"snapshotId": "snap_z142_gap", "policyEpoch": 7, "rows": []}),
                next_cursor: None,
            })
        }
    });
    let (st_gap, gap) = post_json(
        build_router(state_empty_cont),
        CONSOLIDATED_PATH,
        Some("z142-gap-1"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03", "lastConfirmedVersion": "v1"}),
    )
    .await?;
    assert_eq!(st_gap, 200);
    assert_eq!(gap["scope"]["complete"], json!(false));
    assert_eq!(gap["scope"]["reason"], json!("incomplete_read"));
    assert_eq!(gap["lastConfirmedVersion"], json!("v1"));
    assert!(gap["hint"].as_str().is_some());
    assert_eq!(gap["consolidatedTotal"], Value::Null);

    // Repeated cursor cycle returns 409 ERR_CURSOR_SCOPE_CHANGED.
    let (state_loop, _) = state_with_stub(&base, |_| {
        Ok(QueryPage {
            data: json!({"snapshotId": "snap_loop", "policyEpoch": 7, "rows": [{"lineId": "r1", "currency": "RUB", "mgmtNetMinor": "1000", "elimNetMinor": "0"}]}),
            next_cursor: Some("same_cur".into()),
        })
    });
    let (st_loop, p_loop) = post_json(
        build_router(state_loop),
        CONSOLIDATED_PATH,
        Some("z142-loop-1"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(
        (st_loop, p_loop["code"].as_str()),
        (409, Some("ERR_CURSOR_SCOPE_CHANGED"))
    );
    Ok(())
}

#[tokio::test]
async fn z143_revocation_epoch_change_forbidden_vs_empty_and_rollback() -> Result<(), DynErr> {
    let (base, _) = setup_state()?;
    let (state_b51, _) = state_with_stub(&base, |q| {
        if q.cursor.is_some() {
            return Ok(QueryPage {
                data: json!({
                    "contractVersion": "1",
                    "envelopeKind": "read_group_result",
                    "policyEpoch": 8,
                    "scope": {"snapshotId": "snap_p7", "complete": false, "restrictedScope": true, "emptyKind": "forbidden", "cursorValid": false, "reason": "permission_revoked"},
                    "currencies": {},
                    "rows": []
                }),
                next_cursor: None,
            });
        }
        Ok(QueryPage {
            data: json!({
                "contractVersion": "1",
                "envelopeKind": "read_group_result",
                "policyEpoch": 7,
                "scope": {"snapshotId": "snap_p7", "complete": false, "restrictedScope": true, "emptyKind": "not_empty", "cursorValid": true, "reason": "permission_revoked"},
                "currencies": {"RUB": {"complete": false, "preElimTotal": null, "elimTotal": null, "consolidatedTotal": null, "rollupCubeMatched": false, "incompleteReason": "permission_revoked"}},
                "rows": [{"lineId": "line_a", "orgId": "org_a", "directionId": "dir_a"}],
                "pairs": {"pair_001": {"sourceBookmarks": [{"lineId": "doc_101", "position": 101, "pageNumber": 2}]}}
            }),
            next_cursor: None,
        })
    });
    let app = build_router(state_b51);
    let started = Instant::now();
    let (st_old, p_old) = post_json(
        app.clone(),
        CONSOLIDATED_PATH,
        Some("z143-cur-1"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03", "cursor": "cur_p7"}),
    )
    .await?;
    assert_eq!(
        (st_old, p_old["code"].as_str()),
        (409, Some("ERR_CURSOR_EPOCH_CHANGED"))
    );
    assert!(!p_old.to_string().contains("org_b"));
    assert!(p_old["hint"].as_str().is_some());

    let (st_res, res) = post_json(
        app,
        CONSOLIDATED_PATH,
        Some("z143-dir-a"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    let recovery_secs = started.elapsed().as_secs_f64();
    eprintln!("B52A_Z143_RECOVERY_SECS={recovery_secs:.6}");
    assert_eq!(st_res, 200);
    assert_eq!(res["scope"]["restrictedScope"], json!(true));
    assert_eq!(res["scope"]["complete"], json!(false));
    assert_eq!(res["consolidatedTotal"], Value::Null);
    assert_eq!(
        res["pairs"]["pair_001"]["sourceBookmarks"][0]["position"],
        json!(101)
    );
    assert!(recovery_secs < 5.0);

    // Forbidden must be distinct from confirmed_empty.
    let (state_forb, _) = state_with_stub(&base, |_| {
        Ok(QueryPage {
            data: json!({"snapshotId": "snap_f", "policyEpoch": 7, "emptyKind": "forbidden", "restrictedScope": true, "rows": []}),
            next_cursor: None,
        })
    });
    let (st_f, forb) = post_json(
        build_router(state_forb),
        CONSOLIDATED_PATH,
        Some("z143-forb"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(st_f, 200);
    assert_eq!(forb["scope"]["emptyKind"], json!("forbidden"));
    assert_eq!(forb["scope"]["complete"], json!(false));

    // Rollback helper closes every grand total cleanly.
    // Rollback closes grand totals through HTTP when upstream marks unconfirmedRoute=true.
    let (state_unconf, _) = state_with_stub(&base, |_| {
        Ok(QueryPage {
            data: json!({
                "snapshotId": "snap_unconf", "policyEpoch": 7, "unconfirmedRoute": true,
                "rows": [{"lineId": "r1", "currency": "RUB", "mgmtNetMinor": "105000", "elimNetMinor": "-3000"}]
            }),
            next_cursor: None,
        })
    });
    let (st_u, u) = post_json(
        build_router(state_unconf),
        CONSOLIDATED_PATH,
        Some("z143-unconf"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(st_u, 200);
    assert_eq!(u["scope"]["complete"], json!(false));
    assert_eq!(u["scope"]["reason"], json!("grand_total_closed"));
    assert_eq!(u["consolidatedTotal"], Value::Null);
    assert_eq!(u["currencies"]["RUB"]["consolidatedTotal"], Value::Null);
    let mut env = json!({
        "scope": {"complete": true, "reason": null},
        "mgmtTotal": {"minor": "105000", "currency": "RUB"},
        "elimTotal": {"minor": "-3000", "currency": "RUB"},
        "consolidatedTotal": {"minor": "102000", "currency": "RUB"},
        "reconciliationDigest": "abc",
        "currencies": {"RUB": {"complete": true, "consolidatedTotal": {"minor": "102000", "currency": "RUB"}}}
    });
    close_grand_total_envelope(&mut env);
    assert_eq!(env["scope"]["complete"], json!(false));
    assert_eq!(env["scope"]["reason"], json!("grand_total_closed"));
    assert_eq!(env["consolidatedTotal"], Value::Null);
    assert_eq!(env["currencies"]["RUB"]["consolidatedTotal"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn z155_incompatible_clients_rejected_without_totals() -> Result<(), DynErr> {
    let (state, _) = setup_state()?;
    let app = build_router(state);
    // Admission layer rejects 0.9 on POST with 426.
    let (st_hdr, p_hdr) = post_json(
        app.clone(),
        CONSOLIDATED_PATH,
        Some("z155-hdr-09"),
        Some("0.9"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(
        (st_hdr, p_hdr["code"].as_str()),
        (426, Some("aifina.contract.incompatible_version"))
    );
    // Body clientVersion 0.9 rejected with 426.
    let (st_body, p_body) = post_json(
        app.clone(),
        CONSOLIDATED_PATH,
        Some("z155-body-09"),
        None,
        json!({"postingPeriod": "2026-03", "clientVersion": "0.9"}),
    )
    .await?;
    assert_eq!(
        (st_body, p_body["code"].as_str()),
        (426, Some("aifina.contract.incompatible_version"))
    );
    // Legacy consumer lacking completeness flag rejected with 426.
    let (st_nc, p_nc) = post_json(
        app.clone(),
        CONSOLIDATED_PATH,
        Some("z155-no-complete"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03", "supportsCompleteness": false}),
    )
    .await?;
    assert_eq!(
        (st_nc, p_nc["code"].as_str()),
        (426, Some("aifina.holding.client_missing_completeness"))
    );
    // Client omitting both version header/body and supportsCompleteness must be rejected with 426 (B52A-02).
    let (st_omit, p_omit) = post_json(
        app.clone(),
        CONSOLIDATED_PATH,
        Some("z155-omitted-compat"),
        None,
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(
        (st_omit, p_omit["code"].as_str()),
        (426, Some("aifina.holding.client_missing_completeness"))
    );
    assert!(p_omit["hint"].as_str().is_some());
    assert!(p_omit.get("consolidatedTotal").is_none());
    // Client omitting version header but explicitly passing supportsCompleteness: true is allowed.
    let (st_ok_flag, _) = post_json(
        app,
        CONSOLIDATED_PATH,
        Some("z155-flag-only"),
        None,
        json!({"postingPeriod": "2026-03", "supportsCompleteness": true}),
    )
    .await?;
    assert_eq!(st_ok_flag, 200);
    Ok(())
}

#[tokio::test]
async fn b52a_cursor_fallback_direction_filter_and_incomplete_clearing() -> Result<(), DynErr> {
    let (base, _) = setup_state()?;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let captured_in = std::sync::Arc::clone(&captured);
    let (state_mid, _) = state_with_stub(&base, move |req| {
        captured_in.lock().unwrap().push(req.filters.clone());
        Ok(QueryPage {
            data: json!({
                "snapshotId": "snap_mid",
                "policyEpoch": 7,
                "rows": [{"lineId": "r101", "currency": "RUB", "mgmtNetMinor": "5000", "elimNetMinor": "0"}]
            }),
            next_cursor: None,
        })
    });
    let (st_mid, mid) = post_json(
        build_router(state_mid),
        CONSOLIDATED_PATH,
        Some("b52a-mid-cursor"),
        Some("1.0"),
        json!({
            "postingPeriod": "2026-03",
            "cursor": "off:100",
            "directionId": "dir_a",
        }),
    )
    .await?;
    assert_eq!(st_mid, 200);
    assert_eq!(mid["scope"]["complete"], json!(false));
    assert_eq!(mid["scope"]["reason"], json!("incomplete_read"));
    assert_eq!(mid["consolidatedTotal"], Value::Null);
    assert_eq!(mid["currencies"]["RUB"]["preElimTotal"], Value::Null);
    assert_eq!(mid["currencies"]["RUB"]["elimTotal"], Value::Null);
    assert_eq!(mid["currencies"]["RUB"]["consolidatedTotal"], Value::Null);
    assert_eq!(
        captured.lock().unwrap()[0]["directionIds"],
        json!(["dir_a"])
    );

    // B51 envelope with restricted/incomplete scope clears preElimTotal and elimTotal too.
    let (state_b51, _) = state_with_stub(&base, |_| {
        Ok(QueryPage {
            data: json!({
                "contractVersion": "1",
                "envelopeKind": "read_group_result",
                "policyEpoch": 7,
                "scope": {
                    "snapshotId": "snap_r",
                    "complete": false,
                    "restrictedScope": true,
                    "reason": "permission_revoked",
                    "cursorValid": true,
                },
                "currencies": {
                    "RUB": {
                        "complete": false,
                        "preElimTotal": {"minor": "105000", "currency": "RUB"},
                        "elimTotal": {"minor": "-3000", "currency": "RUB"},
                        "consolidatedTotal": {"minor": "102000", "currency": "RUB"},
                    }
                },
                "rows": [],
            }),
            next_cursor: None,
        })
    });
    let (st_b51, env_b51) = post_json(
        build_router(state_b51),
        CONSOLIDATED_PATH,
        Some("b52a-b51-clear"),
        Some("1.0"),
        json!({"postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(st_b51, 200);
    assert_eq!(env_b51["scope"]["complete"], json!(false));
    assert_eq!(env_b51["currencies"]["RUB"]["preElimTotal"], Value::Null);
    assert_eq!(env_b51["currencies"]["RUB"]["elimTotal"], Value::Null);
    assert_eq!(
        env_b51["currencies"]["RUB"]["consolidatedTotal"],
        Value::Null
    );
    Ok(())
}
