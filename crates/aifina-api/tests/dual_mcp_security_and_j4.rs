//! Authenticated app tools, physical approval and one-time PG19 consumption.
#[path = "support/cp_pg_fixture.rs"]
#[expect(
    dead_code,
    reason = "Use the shared CP and pod placement without starting an external listener"
)]
mod cp;
#[path = "support/journal_host.rs"]
#[expect(
    dead_code,
    reason = "Shared licensing fixture needs the journal command dispatcher only"
)]
mod journal_host;
#[path = "support/jwt_harness.rs"]
mod jwt;
#[path = "support/licensed_bus.rs"]
mod licensed_bus;
use aifina_store_pg::metadata_database as database;
const DB: &str = "app_approval";

use aifina_api::{
    ApiConfig, ApiState, BearerSession, compute_stepup_binding_digest, sign_ed25519_jws,
};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
    PlacementRouter, PodRoute, PodTierKind,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use cp::Res as R;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
const NOW: i64 = 1_780_000_000;
const DOC: &str = "doc_01J00000000000000000000001";

async fn setup(ctx: &TenantCtx) -> R<(Arc<ApiState>, PgPool, String)> {
    let (db, _, cp, _) = cp::open_pg(DB, "app", ctx).await?;
    let dp = PgPool::connect(&db.dsn("aifina_runtime", "aifina_rt_pw")).await?;
    let router = Arc::new(PlacementRouter::with_control_plane(cp.clone()));
    router.register_pod_pools("app", dp.clone(), dp.clone());
    router.seed_l1_route(PodRoute {
        org_id: ctx.org_id.to_string(),
        pod_id: "app".into(),
        db_name: "app_approval".into(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: dp.clone(),
        ro_pool: dp,
    });
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus = Arc::new(licensed_bus::licensed_bus(
        PgCommandBus::new_pre_admitted(router.clone(), admission.clone()),
        router.clone(),
    )?);
    licensed_bus::activate_license(bus.as_ref(), ctx, 1).await?;
    let grant=bus.dispatch(ctx,CommandEnvelope{
        command_key:"lic.seat.acquire".into(),idempotency_key:"app-seat-acquire".into(),
        payload:json!({"productCode":aifina_licensing::PRODUCT_CODE,"executionContextId":"workbench","clientKind":"kiosk_pos"})
    }).await?.data;
    let header = aifina_core::canonicalize_jcs_string(&grant)?;
    aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
        Some(serde_json::from_value(grant)?),
        journal_host::command(
            bus.as_ref(),
            ctx,
            aifina_testkit::document_scenario::Call::new(
                "register.period.open",
                "period",
                json!({"date":"2026-03-01"}),
            ),
        ),
    )
    .await?;
    let query = Arc::new(PgSemanticQuery::new(router.clone()));
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router,
        admission,
        bus,
        query,
        Default::default(),
    );
    state.set_clock_override_epoch_secs(Some(NOW));
    for (alias, role) in [
        ("chief", "chief_accountant"),
        ("other", "chief_accountant"),
        ("owner", "owner"),
    ] {
        let c = if alias == "chief" {
            ctx.clone()
        } else {
            cp::human_ctx(role)
        };
        state.authz.grant_role(
            UserRoleAssignment {
                id: format!("asn_{alias}"),
                org_id: ctx.org_id.clone(),
                user_id: c.actor_id.to_string(),
                role_id: format!("builtin.{role}"),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: ctx.actor_id.to_string(),
                grant_reason: "document approval".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
        jwt::on(&state).reg(
            alias,
            BearerSession {
                tenant_id: ctx.tenant_id.clone(),
                org_id: ctx.org_id.clone(),
                actor_id: c.actor_id,
                actor_kind: c.actor_kind,
                session_id: c.session_id,
                active_role_id: role.into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
    }
    Ok((Arc::new(state), cp, header))
}

async fn rpc(app: &Router, actor: &str, method: &str, params: Value) -> R<(u16, Value)> {
    let body = canonicalize_jcs_bytes(
        &json!({"jsonrpc":"2.0","id":"read","method":method,"params":params}),
    )?;
    let req = Request::post("/api/v1/ai/mcp")
        .header("authorization", format!("Bearer {actor}"))
        .header("content-type", "application/json")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", method)
        .header("mcp-name", params["name"].as_str().unwrap_or("-"))
        .body(Body::from(body))?;
    let r = app.clone().oneshot(req).await?;
    let status = r.status().as_u16();
    let value: Value = serde_json::from_slice(&to_bytes(r.into_body(), 1024 * 1024).await?)?;
    if status == 403 {
        assert_eq!(value["status"], 403);
    }
    Ok((status, value))
}
fn tool(name: &str, args: Value) -> Value {
    json!({"name":name,"arguments":args})
}
async fn ok(app: &Router, name: &str, args: Value) -> R<Value> {
    let (sc, body) = rpc(app, "chief", "tools/call", tool(name, args)).await?;
    assert_eq!(sc, 200, "{name}: {body}");
    Ok(body)
}
fn invalid((sc, body): (u16, Value)) {
    assert_eq!(sc, 403, "{body}");
    assert_eq!(body["code"], "APPROVAL_TOKEN_INVALID");
}

#[tokio::test]
async fn authenticated_dual_mcp() -> R {
    assert!(
        aifina_api::build_canonical_openapi_jcs()
            == include_str!("../../../contracts/openapi/aifina-v1.openapi.json").trim_end(),
        "OpenAPI drift"
    );
    let ctx = cp::human_ctx("chief_accountant");
    let (state, cp, seat) = setup(&ctx).await?;
    let grant = axum::http::HeaderValue::from_str(&seat)?;
    let app = jwt::router(state.clone()).layer(axum::middleware::from_fn(
        move |mut r: axum::extract::Request, next: axum::middleware::Next| {
            if r.headers()
                .get("authorization")
                .is_some_and(|v| v == "Bearer chief")
            {
                r.headers_mut().insert("x-seat-grant", grant.clone());
            }
            next.run(r)
        },
    ));
    let (sc, list) = rpc(&app, "chief", "tools/list", json!({})).await?;
    assert_eq!(sc, 200, "{list}");
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .ok_or("tools")?
        .iter()
        .filter_map(|v| v["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "app__discover_capabilities",
            "data__run_semantic_query",
            "data__search_entities",
            "ui__navigate",
            "ui__open_report",
            "ui__render_inline_table",
            "doc__stage_draft",
            "doc__propose_commit"
        ]
    );
    for name in [
        "bank.payment.sign_send",
        "bank.draft.push_signed",
        "bank.draft.push_unsigned",
        "tax.declaration.sign_submit",
        "edo.document.sign_ukep",
        "ledger.period.hard_seal",
        "pii.subject.shred",
        "authz.role.grant",
        "lic.envelope.override",
    ] {
        let (sc, v) = rpc(&app, "chief", "tools/call", tool(name, json!({}))).await?;
        assert_eq!(
            (sc, v["code"].as_str()),
            (403, Some("aifina.auth.ai_execution_forbidden")),
            "{v}"
        );
    }
    let (sc, v) = rpc(
        &app,
        "owner",
        "tools/call",
        tool(
            "data__run_semantic_query",
            json!({"viewKey":"org.current","filters":{"category":"payroll_compensation"}}),
        ),
    )
    .await?;
    assert_eq!(
        (sc, v["code"].as_str()),
        (403, Some("aifina.auth.ai_execution_forbidden")),
        "{v}"
    );
    let controls = ok(&app, "app__discover_capabilities", json!({})).await?;
    assert!(
        controls["result"]["structuredContent"]["targets"]
            .as_array()
            .ok_or("targets")?
            .contains(&json!("studio.chief_workbench"))
    );
    for (name, target) in [
        ("ui__navigate", "studio.chief_workbench"),
        ("ui__open_report", "studio.journal"),
        ("ui__highlight_control", "doc.primary.post"),
    ] {
        let ui = ok(&app, name, json!({"target":target,"screenEpoch":"5"})).await?;
        assert_eq!(
            ui["result"]["_meta"]["uiDirective"]["expectedScreenEpoch"],
            5
        );
        assert_eq!(ui["result"]["content"], json!([]));
    }
    invalid(
        rpc(
            &app,
            "chief",
            "tools/call",
            json!({"name":"app__commit_approved","_meta":{"ui":{"visibility":["app"]}}}),
        )
        .await?,
    );
    ok(&app,"doc__stage_draft",json!({"draft":{"docId":DOC,"docType":"REGISTER_MOVEMENT","directionId":"dir_01J00000000000000000000001","economicDate":"2026-03-02","currency":"USD"}})).await?;
    let line = json!({"id":"lin_01J00000000000000000000001","quantity":"100000000000","amount":{"minor":"12500","currency":"USD"},"tax":{"minor":"0","currency":"USD"},"lineNo":1,"resource":{"scopeKind":"STOCK_SKU","warehouseId":"whs_01J00000000000000000000001","itemVariantId":"sku_01J00000000000000000000001"}});
    ok(&app,"doc__stage_draft",json!({"draft":{"docId":DOC,"expectedDraftRevision":0,"addedLines":[line],"updatedLines":[],"removedLineIds":[]}})).await?;
    ok(&app, "data__search_entities", json!({"query":"Invoice"})).await?;
    let read = json!({"viewKey":"doc.header","filters":{"docId":DOC},"screenEpoch":"9"});
    let table = ok(&app, "ui__render_inline_table", read).await?;
    assert_eq!(
        table["result"]["_meta"]["uiDirective"]["payload"]["status"],
        "DRAFT"
    );
    let proposal = ok(&app, "doc__propose_commit", json!({"docId":DOC})).await?;
    let hitl = &proposal["result"]["_meta"]["hitl"];
    assert_eq!(hitl["tainted"], true);
    assert_eq!(hitl["source"], "ServerResolved");
    let draft = &hitl["draft"];
    assert_eq!(draft["total"], json!({"minor":"12500","currency":"USD"}));
    let challenge = hitl["challenge"].as_str().ok_or("challenge")?;
    let digest = compute_stepup_binding_digest(
        challenge,
        &jcs_sha256_hex(draft)?,
        ctx.actor_id.as_str(),
        ctx.org_id.as_str(),
        None,
    )?;
    let sk = cp::test_signing_key();
    state
        .oidc_jwks
        .register_verifying_key("factor", sk.verifying_key());
    let proof = sign_ed25519_jws(
        "factor",
        Some("JWT"),
        &json!({"jti":"click","sub":ctx.actor_id,"org":ctx.org_id,"sid":ctx.session_id,"acr":"aal2","auth_time":NOW,"max_age":0,"exp":NOW+120,"binding_digest":digest,"action_command":challenge}),
        &sk,
    )?;
    invalid(
        rpc(
            &app,
            "chief",
            "app/approve",
            json!({"draft":draft,"proofToken":"unknown"}),
        )
        .await?,
    );
    let (sc, body) = rpc(
        &app,
        "chief",
        "app/approve",
        json!({"draft":draft,"proofToken":proof}),
    )
    .await?;
    assert_eq!(sc, 200, "{body}");
    let commit = tool(
        "app__commit_approved",
        json!({"draft":draft,"approval_token":body["result"]["_meta"]["approval_token"]}),
    );
    let mut altered = commit.clone();
    altered["arguments"]["draft"]["total"]["minor"] = json!("12501");
    let submit = async |actor: &str, p: Value| rpc(&app, actor, "tools/call", p).await;
    invalid(submit("chief", altered).await?);
    invalid(submit("other", commit.clone()).await?);
    state.set_clock_override_epoch_secs(Some(NOW + 60));
    invalid(submit("chief", commit.clone()).await?);
    state.set_clock_override_epoch_secs(Some(NOW + 1));
    let (a, b) = tokio::join!(
        submit("chief", commit.clone()),
        submit("chief", commit.clone())
    );
    let mut responses = [a?, b?];
    responses.sort_by_key(|r| r.0);
    let [success, replay] = responses;
    assert_eq!(success.0, 200, "{}", success.1);
    invalid(replay);
    invalid(submit("chief", commit).await?);
    let spent: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM aifina_cp.auth_jti_seen WHERE jti <> 'click'")
            .fetch_one(&cp)
            .await?;
    assert_eq!(spent, 1);
    let posted = ok(
        &app,
        "data__run_semantic_query",
        json!({"viewKey":"doc.header","filters":{"docId":DOC}}),
    )
    .await?;
    assert_eq!(posted["result"]["structuredContent"]["status"], "POSTED");
    let mut run = std::pin::pin!(state.authz.run_cancellable_read::<()>(
        &ctx,
        "read",
        std::future::pending()
    ));
    assert!(futures_util::poll!(&mut run).is_pending());
    let (sc, foreign) = rpc(&app, "other", "cancel_ai_run", json!({"id":"read"})).await?;
    assert_eq!(sc, 200);
    assert_eq!(foreign["result"]["cancelled"], false);
    assert!(futures_util::poll!(&mut run).is_pending());
    let r = app
        .oneshot(
            Request::post("/api/v1/ai/runs/read/cancel")
                .header("authorization", "Bearer chief")
                .header("content-type", "application/json")
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(r.status(), 200);
    assert_eq!(
        to_bytes(r.into_body(), 512).await?.as_ref(),
        br#"{"cancelled":true}"#
    );
    let e = run.await.unwrap_err();
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.ai.run_cancelled")
    );
    Ok(())
}
